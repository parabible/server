//! First-party analytics: the clients' page views and the features they use,
//! kept in a SQLite file that Grafana reads. No cookies and no addresses
//! stored: a visitor is a hash of the day's salt, the address and the user
//! agent, so one person is one visitor for a day and a stranger the next.
//! The salt lives in the database, so a restart keeps a day's visitors whole,
//! and the previous salt is removed on the next successful daily write.
//!
//! The file is opened in rollback-journal mode, not WAL, so Grafana can read
//! it from a read-only mount: a WAL reader needs to write the `-shm` file.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    ts       INTEGER NOT NULL, -- unix seconds
    app      TEXT NOT NULL,    -- desktop | mobile
    visitor  TEXT NOT NULL,    -- the day's hash of address and user agent
    session  TEXT NOT NULL,    -- daily hash of the client's tab id
    name     TEXT NOT NULL,    -- pageview, search, ...
    path     TEXT,
    referrer TEXT,             -- a host, or a campaign's utm_source
    country  TEXT,
    device   TEXT NOT NULL,    -- phone | tablet | desktop, as the client measures it
    browser  TEXT NOT NULL,
    os       TEXT NOT NULL,
    props    TEXT              -- JSON object
);
CREATE INDEX IF NOT EXISTS events_ts ON events (ts);
CREATE TABLE IF NOT EXISTS salts (
    day  INTEGER PRIMARY KEY,  -- unix days
    salt BLOB NOT NULL
);
";

/// Who sent a batch, as the request says it.
pub struct Visit {
    pub app: String,
    pub session: String,
    pub device: String,
    pub address: String,
    pub user_agent: String,
    pub country: Option<String>,
}

pub struct Event {
    pub name: String,
    pub path: Option<String>,
    pub referrer: Option<String>,
    pub props: Option<String>,
}

/// One request's events, stamped when they arrived.
pub struct Submission {
    pub ts: i64,
    pub visit: Visit,
    pub events: Vec<Event>,
}

impl Submission {
    pub fn now(visit: Visit, events: Vec<Event>) -> Self {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        Self { ts, visit, events }
    }
}

/// Submissions waiting for the writer. The endpoint takes at most 16 KB a
/// request, so a full queue holds at most 16 MB; past it events are dropped.
const QUEUE: usize = 1_000;
/// The writer commits once this many events are waiting...
const FLUSH_EVENTS: usize = 500;
/// ...or once the oldest has waited this long, whichever comes first.
const FLUSH_AFTER: Duration = Duration::from_secs(5);

enum Message {
    Submit(Submission),
    Stop,
}

/// The event store, or nothing when `ANALYTICS_DB` is unset (dev, tests):
/// events are then accepted and dropped.
///
/// A request only queues its events. One writer thread owns the connection
/// and commits them in batches, by count or by age, so a burst of beacons is
/// a few transactions rather than a thread and a lock wait each, and a flood
/// fills a bounded queue rather than memory.
pub struct Analytics {
    queue: Option<SyncSender<Message>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    dropped: AtomicU64,
}

impl Analytics {
    pub fn enabled(&self) -> bool {
        self.queue.is_some()
    }

    pub fn disabled() -> Self {
        Self {
            queue: None,
            writer: Mutex::new(None),
            dropped: AtomicU64::new(0),
        }
    }

    /// The store at `path`, never grown past `max_bytes`: an event is about
    /// 150 bytes, so a gigabyte is some seven million. Past the cap SQLite
    /// refuses the writes and events are dropped, which keeps the history a
    /// flood would otherwise push out; nothing is deleted.
    pub fn open(path: &str, max_bytes: u64) -> rusqlite::Result<Self> {
        Self::open_flushing_after(path, max_bytes, FLUSH_AFTER)
    }

    fn open_flushing_after(
        path: &str,
        max_bytes: u64,
        flush_after: Duration,
    ) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.execute_batch(SCHEMA)?;
        // Per connection, and only the writer's grows the file. A cap below
        // the current size holds it where it is.
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let max_bytes = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        conn.pragma_update(
            None,
            "max_page_count",
            (max_bytes / page_size.max(1)).max(1),
        )?;
        let (queue, inbox) = mpsc::sync_channel(QUEUE);
        let writer = std::thread::Builder::new()
            .name("analytics-writer".into())
            .spawn(move || write_until_stopped(conn, inbox, flush_after))
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
        Ok(Self {
            queue: Some(queue),
            writer: Mutex::new(Some(writer)),
            dropped: AtomicU64::new(0),
        })
    }

    /// Queue a request's events for the writer, or drop them if it is behind.
    pub fn submit(&self, submission: Submission) {
        let Some(queue) = &self.queue else { return };
        if let Err(TrySendError::Full(_)) = queue.try_send(Message::Submit(submission)) {
            let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            // 1, 2, 4, 8, ...: a flood is visible in the log without filling it.
            if dropped.is_power_of_two() {
                tracing::warn!(dropped, "analytics queue full; dropping events");
            }
        }
    }

    /// Commit what is queued and stop the writer. For shutdown; later
    /// submissions are dropped.
    pub fn close(&self) {
        if let Some(queue) = &self.queue {
            let _ = queue.send(Message::Stop);
        }
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
    }
}

fn write_until_stopped(mut conn: Connection, inbox: Receiver<Message>, flush_after: Duration) {
    let mut full_batches: u64 = 0;
    let mut pending: Vec<Submission> = Vec::new();
    let mut events = 0;
    let mut oldest: Option<Instant> = None;
    loop {
        let wait = oldest.map_or(Duration::from_secs(3_600), |at| {
            flush_after.saturating_sub(at.elapsed())
        });
        let stop = match inbox.recv_timeout(wait) {
            Ok(Message::Submit(submission)) => {
                events += submission.events.len();
                pending.push(submission);
                oldest.get_or_insert_with(Instant::now);
                false
            }
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => true,
            Err(RecvTimeoutError::Timeout) => false,
        };
        let due = oldest.is_some_and(|at| at.elapsed() >= flush_after);
        if !pending.is_empty() && (stop || due || events >= FLUSH_EVENTS) {
            match write(&mut conn, &pending) {
                Ok(()) => {}
                Err(rusqlite::Error::SqliteFailure(failure, _))
                    if failure.code == rusqlite::ErrorCode::DiskFull =>
                {
                    full_batches += 1;
                    // 1, 2, 4, 8, ...: loud enough to notice, never a flood of its own.
                    if full_batches.is_power_of_two() {
                        tracing::warn!(
                            events,
                            full_batches,
                            "analytics database at ANALYTICS_MAX_MB; dropping events"
                        );
                    }
                }
                Err(err) => tracing::warn!(%err, events, "could not record analytics events"),
            }
            pending.clear();
            events = 0;
            oldest = None;
        }
        if stop {
            break;
        }
    }
}

/// Every submission in one transaction.
fn write(conn: &mut Connection, submissions: &[Submission]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO events (ts, app, visitor, session, name, path, referrer, country, device, browser, os, props)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for Submission { ts, visit, events } in submissions {
            let daily = salt(&tx, ts / 86_400)?;
            let visitor = identifier(&daily, &visit.address, &visit.user_agent);
            // A tab may stay open across midnight. Never persist its raw ID.
            let session = identifier(&daily, "session", &visit.session);
            let (browser, os) = (browser(&visit.user_agent), os(&visit.user_agent));
            for event in events {
                insert.execute(params![
                    ts,
                    visit.app,
                    visitor,
                    session,
                    event.name,
                    event.path,
                    event.referrer,
                    visit.country,
                    visit.device,
                    browser,
                    os,
                    event.props,
                ])?;
            }
        }
    }
    tx.commit()
}

/// The day's salt, made on its first event; earlier days' are deleted, so
/// no hash can be recomputed once its day is over.
fn salt(conn: &Connection, day: i64) -> rusqlite::Result<Vec<u8>> {
    conn.execute("DELETE FROM salts WHERE day < ?1", [day])?;
    conn.execute(
        "INSERT OR IGNORE INTO salts (day, salt) VALUES (?1, randomblob(32))",
        [day],
    )?;
    conn.query_row("SELECT salt FROM salts WHERE day = ?1", [day], |row| {
        row.get(0)
    })
}

fn identifier(salt: &[u8], key: &str, value: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(key.as_bytes());
    hash.update([0]);
    hash.update(value.as_bytes());
    hash.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Crawlers, link unfurlers, monitors and scripts. Cloudflare turns most
/// away before they reach the server; these are the ones that run script.
pub fn is_bot(user_agent: &str) -> bool {
    let ua = user_agent.to_ascii_lowercase();
    ua.is_empty()
        || [
            "bot",
            "crawl",
            "spider",
            "slurp",
            "headless",
            "lighthouse",
            "pagespeed",
            "preview",
            "facebookexternalhit",
            "curl",
            "wget",
            "python",
            "go-http",
            "node-fetch",
            "axios",
        ]
        .iter()
        .any(|marker| ua.contains(marker))
}

/// Order matters: Edge and Opera say Chrome, Chrome says Safari.
fn browser(ua: &str) -> &'static str {
    [
        ("Edg", "Edge"),
        ("OPR", "Opera"),
        ("SamsungBrowser", "Samsung"),
        ("Firefox", "Firefox"),
        ("FxiOS", "Firefox"),
        ("CriOS", "Chrome"),
        ("Chrome", "Chrome"),
        ("Safari", "Safari"),
    ]
    .iter()
    .find(|(marker, _)| ua.contains(marker))
    .map_or("Other", |(_, name)| name)
}

/// Order matters: Android says Linux, iOS says Mac OS X.
fn os(ua: &str) -> &'static str {
    [
        ("Android", "Android"),
        ("iPhone", "iOS"),
        ("iPad", "iOS"),
        ("CrOS", "ChromeOS"),
        ("Windows", "Windows"),
        ("Mac OS X", "macOS"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(marker, _)| ua.contains(marker))
    .map_or("Other", |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
    const SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1";

    fn visit(address: &str, user_agent: &str) -> Visit {
        Visit {
            app: "desktop".into(),
            session: "s1".into(),
            device: "desktop".into(),
            address: address.into(),
            user_agent: user_agent.into(),
            country: Some("ZA".into()),
        }
    }

    fn submission(address: &str, names: &[&str]) -> Submission {
        Submission::now(
            visit(address, CHROME_MAC),
            names.iter().map(|n| event(n)).collect(),
        )
    }

    fn memory() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn event_count(path: &std::path::Path) -> i64 {
        let conn = Connection::open(path).unwrap();
        conn.busy_timeout(Duration::from_secs(2)).unwrap();
        conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    }

    fn scratch_db(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pb3-analytics-{name}-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn event(name: &str) -> Event {
        Event {
            name: name.into(),
            path: Some("/".into()),
            referrer: None,
            props: None,
        }
    }

    #[test]
    fn one_visitor_per_address_and_agent_within_a_day() {
        let mut conn = memory();
        let batch = [
            submission("1.2.3.4", &["pageview", "search"]),
            submission("1.2.3.4", &["pageview"]),
            submission("5.6.7.8", &["pageview"]),
        ];
        write(&mut conn, &batch).unwrap();
        let (events, visitors): (i64, i64) = conn
            .query_row(
                "SELECT count(*), count(DISTINCT visitor) FROM events",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((events, visitors), (4, 2));
        let salts: i64 = conn
            .query_row("SELECT count(*) FROM salts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(salts, 1);
    }

    #[test]
    fn closing_commits_what_is_queued() {
        let path = scratch_db("close");
        let analytics = Analytics::open(path.to_str().unwrap(), 1 << 30).unwrap();
        analytics.submit(submission("1.2.3.4", &["pageview", "search"]));
        analytics.submit(submission("5.6.7.8", &["pageview"]));
        analytics.close();
        assert_eq!(event_count(&path), 3);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_store_stops_growing_at_its_cap() {
        let path = scratch_db("cap");
        // Allow one full transaction including the index and daily session
        // hashes. A smaller cap can reject even the very first batch.
        let cap = 128 * 1024;
        let analytics = Analytics::open(path.to_str().unwrap(), cap).unwrap();
        for i in 0..2_000 {
            analytics.submit(submission(
                &format!("10.0.{}.{}", i / 256, i % 256),
                &["pageview", "search"],
            ));
        }
        analytics.close();
        assert!(std::fs::metadata(&path).unwrap().len() <= cap);
        let kept = event_count(&path);
        assert!((FLUSH_EVENTS as i64..2_000).contains(&kept), "kept {kept}");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_waiting_event_is_committed_once_it_is_old_enough() {
        let path = scratch_db("age");
        let analytics = Analytics::open_flushing_after(
            path.to_str().unwrap(),
            1 << 30,
            Duration::from_millis(100),
        )
        .unwrap();
        analytics.submit(submission("1.2.3.4", &["pageview"]));
        let started = Instant::now();
        while event_count(&path) == 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "never committed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        analytics.close();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn one_tab_gets_a_different_stored_id_each_utc_day() {
        let mut conn = memory();
        let rows = [1, 2, 86_400].map(|ts| Submission {
            ts,
            ..submission("1.2.3.4", &["pageview"])
        });
        write(&mut conn, &rows).unwrap();
        let mut stmt = conn
            .prepare("SELECT session FROM events ORDER BY ts")
            .unwrap();
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
        assert!(ids.iter().all(|id| id != "s1"));
    }

    #[test]
    fn a_new_day_drops_the_old_salt() {
        let conn = memory();
        let yesterday = salt(&conn, 100).unwrap();
        let today = salt(&conn, 101).unwrap();
        assert_ne!(yesterday, today);
        assert_eq!(salt(&conn, 101).unwrap(), today);
        let days: Vec<i64> = conn
            .prepare("SELECT day FROM salts")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(days, [101]);
    }

    #[test]
    fn reads_browser_and_os() {
        assert_eq!((browser(CHROME_MAC), os(CHROME_MAC)), ("Chrome", "macOS"));
        assert_eq!(
            (browser(SAFARI_IPHONE), os(SAFARI_IPHONE)),
            ("Safari", "iOS")
        );
        assert!(is_bot(
            "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"
        ));
        assert!(is_bot("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/140.0.0.0 Safari/537.36"));
        assert!(!is_bot(SAFARI_IPHONE));
    }
}
