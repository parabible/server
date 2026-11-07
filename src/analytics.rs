//! First-party analytics: the clients' page views and the features they use,
//! kept in a SQLite file that Grafana reads. No cookies and no addresses
//! stored: a visitor is a hash of the day's salt, the address and the user
//! agent, so one person is one visitor for a day and a stranger the next.
//! The salt lives in the database, so a restart keeps a day's visitors whole,
//! and the day before's is deleted with the first event of a new day.
//!
//! The file is opened in rollback-journal mode, not WAL, so Grafana can read
//! it from a read-only mount: a WAL reader needs to write the `-shm` file.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    ts       INTEGER NOT NULL, -- unix seconds
    app      TEXT NOT NULL,    -- desktop | mobile
    visitor  TEXT NOT NULL,    -- the day's hash of address and user agent
    session  TEXT NOT NULL,    -- the client's, one per tab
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
pub struct Visit<'a> {
    pub app: &'a str,
    pub session: &'a str,
    pub device: &'a str,
    pub address: &'a str,
    pub user_agent: &'a str,
    pub country: Option<&'a str>,
}

pub struct Event {
    pub name: String,
    pub path: Option<String>,
    pub referrer: Option<String>,
    pub props: Option<String>,
}

/// The event store, or nothing when `ANALYTICS_DB` is unset (dev, tests):
/// events are then accepted and dropped.
pub struct Analytics {
    db: Option<Mutex<Connection>>,
}

impl Analytics {
    pub fn disabled() -> Self {
        Self { db: None }
    }

    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { db: Some(Mutex::new(conn)) })
    }

    pub fn record(&self, visit: &Visit, events: &[Event]) -> rusqlite::Result<()> {
        let Some(db) = &self.db else { return Ok(()) };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        let mut conn = db.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = conn.transaction()?;
        let visitor = visitor(&salt(&tx, now / 86_400)?, visit.address, visit.user_agent);
        let (browser, os) = (browser(visit.user_agent), os(visit.user_agent));
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO events (ts, app, visitor, session, name, path, referrer, country, device, browser, os, props)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            for event in events {
                insert.execute(params![
                    now,
                    visit.app,
                    visitor,
                    visit.session,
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
        tx.commit()
    }
}

/// The day's salt, made on its first event; earlier days' are deleted, so
/// no hash can be recomputed once its day is over.
fn salt(conn: &Connection, day: i64) -> rusqlite::Result<Vec<u8>> {
    conn.execute("DELETE FROM salts WHERE day < ?1", [day])?;
    conn.execute("INSERT OR IGNORE INTO salts (day, salt) VALUES (?1, randomblob(32))", [day])?;
    conn.query_row("SELECT salt FROM salts WHERE day = ?1", [day], |row| row.get(0))
}

fn visitor(salt: &[u8], address: &str, user_agent: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(address.as_bytes());
    hash.update([0]);
    hash.update(user_agent.as_bytes());
    hash.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Crawlers, link unfurlers, monitors and scripts. Cloudflare turns most
/// away before they reach the server; these are the ones that run script.
pub fn is_bot(user_agent: &str) -> bool {
    let ua = user_agent.to_ascii_lowercase();
    ua.is_empty()
        || [
            "bot", "crawl", "spider", "slurp", "headless", "lighthouse", "pagespeed", "preview",
            "facebookexternalhit", "curl", "wget", "python", "go-http", "node-fetch", "axios",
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

    fn visit<'a>(address: &'a str, user_agent: &'a str) -> Visit<'a> {
        Visit { app: "desktop", session: "s1", device: "desktop", address, user_agent, country: Some("ZA") }
    }

    fn event(name: &str) -> Event {
        Event { name: name.into(), path: Some("/".into()), referrer: None, props: None }
    }

    #[test]
    fn one_visitor_per_address_and_agent_within_a_day() {
        let analytics = Analytics::open(":memory:").unwrap();
        analytics.record(&visit("1.2.3.4", CHROME_MAC), &[event("pageview"), event("search")]).unwrap();
        analytics.record(&visit("1.2.3.4", CHROME_MAC), &[event("pageview")]).unwrap();
        analytics.record(&visit("5.6.7.8", CHROME_MAC), &[event("pageview")]).unwrap();
        let conn = analytics.db.as_ref().unwrap().lock().unwrap();
        let (events, visitors): (i64, i64) = conn
            .query_row("SELECT count(*), count(DISTINCT visitor) FROM events", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((events, visitors), (4, 2));
        let salts: i64 = conn.query_row("SELECT count(*) FROM salts", [], |r| r.get(0)).unwrap();
        assert_eq!(salts, 1);
    }

    #[test]
    fn a_new_day_drops_the_old_salt() {
        let analytics = Analytics::open(":memory:").unwrap();
        let conn = analytics.db.as_ref().unwrap().lock().unwrap();
        let yesterday = salt(&conn, 100).unwrap();
        let today = salt(&conn, 101).unwrap();
        assert_ne!(yesterday, today);
        assert_eq!(salt(&conn, 101).unwrap(), today);
        let days: Vec<i64> =
            conn.prepare("SELECT day FROM salts").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(days, [101]);
    }

    #[test]
    fn reads_browser_and_os() {
        assert_eq!((browser(CHROME_MAC), os(CHROME_MAC)), ("Chrome", "macOS"));
        assert_eq!((browser(SAFARI_IPHONE), os(SAFARI_IPHONE)), ("Safari", "iOS"));
        assert!(is_bot("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"));
        assert!(is_bot("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/140.0.0.0 Safari/537.36"));
        assert!(!is_bot(SAFARI_IPHONE));
    }
}
