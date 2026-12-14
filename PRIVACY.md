# Privacy

This says what the Parabible API server records about the people who use it,
and how the copy of it behind parabible.com is run. Every statement about the
server can be checked against the code in this repository; the files are named
where they apply. Anyone else running this software decides for themselves
what to keep, with the settings described at the end.

In short: there are no accounts and no cookies, no address is stored, and
nothing recorded is tied to a person from one day to the next.

## What the server records

### Usage events

The Parabible apps tell the server which pages are viewed and which features
are used, so that we can see what is worth working on. The apps send these to
`POST /v1/e` (`src/api/handlers/events.rs`, `src/analytics.rs`). For each
event the server stores:

| Stored | What it is |
|---|---|
| time | when the event arrived, to the second |
| app | `desktop` or `mobile` |
| visitor | a one-day identifier, explained below |
| session | a random string the app makes for one browser tab, forgotten when the tab closes |
| name | the kind of event: `pageview`, `search`, `share`, and the like |
| path | for a page view, the page's path, which names the passage (`/GEN/1`) |
| referrer | for the first page view of a visit, the site it came from (its host name only) or a campaign's `utm_source` |
| country | a two-letter country code, as Cloudflare reports it |
| device | `phone`, `tablet` or `desktop`, as the app measures the screen |
| browser, os | the family of each (`Firefox`, `Android`), worked out from the browser's user agent, which is not itself stored |
| props | a few details of the event: the texts on screen, a search's scope and range and how many terms it has and which features they use, which guide was opened |

A search event records the shape of the search, not the words searched for.

**The visitor identifier.** To count visitors without knowing who they are,
the server hashes together the requesting address, the browser's user agent
and a random value made fresh each day (SHA-256; `visitor` in
`src/analytics.rs`). Only the hash is stored. The day's random value is
deleted when the next day's first event arrives, after which no one, we
included, can work out which address a stored hash came from, or tell that
two days' visits were the same person's. The address is used for this and is
not stored.

Events from known crawlers are dropped. The apps send nothing while being
developed or driven by automation. There is no setting in the apps to turn
events off; blocking requests to `/v1/e` stops them and breaks nothing.

### Request logs

For each request it answers, the server writes a log line saying what was
asked for: the passage and texts of a reading request; the terms, scope,
range and number of results of a search; the word of a lexeme profile. These
lines hold no address, no user agent and no identifier, so they say what was
read and searched for but not by whom.

### What the server does not do

It sets no cookies, has no accounts or sign-in, and sends nothing to
advertising or analytics companies.

## How parabible.com runs it

- Usage events are kept in a database file on the machine that runs the API,
  read only by a private dashboard. They are not deleted on a schedule; the
  file stops growing at a fixed size (one gigabyte unless set otherwise),
  after which new events are dropped rather than old ones removed.
- Request logs are kept on the same machine.
- Requests reach the API, and the apps reach their readers, through
  Cloudflare, which as the network provider handles the address of every
  request and keeps copies of responses to answer repeat requests faster.
  The country code above comes from Cloudflare. Cloudflare's own privacy
  policy covers what it does with that traffic.
- Nothing recorded is sold or shared.

## In the apps

The apps keep your settings (which texts are open, and the like) in your
browser's storage, on your device; the mobile app also keeps copies of what
you have read so it can work offline. None of that is sent to us. The desktop
app and the Support page load the Ubuntu typeface from Google Fonts, so
Google receives those requests. The Support page shows a donation form
provided by Donorbox; giving through it is between you and Donorbox.

## Running your own copy

- `ANALYTICS_DB` names the file usage events are stored in. Unset, the
  server accepts events and discards them.
- `ANALYTICS_MAX_MB` caps that file's size.
- `RUST_LOG` sets how much is logged.

## Questions

Write to james@parabible.com.

*Last revised 14 December 2026.*
