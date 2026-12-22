# Privacy

This says what the Parabible API server records about the people who use it,
and how the copy of it behind parabible.com is run. Every statement about the
server can be checked against the code in this repository; the files are named
where they apply. Anyone else running this software decides for themselves
what to keep, with the settings described at the end.

It also says what Parabible keeps when you send feedback or give. That is
handled by a separate system whose code is not in this repository.

In short: reading and searching need no account and set no cookies, no
network address is stored, and nothing recorded about your use is tied to you
from one day to the next. The exceptions are the two things you choose to
tell us: a message you send, and a gift you give.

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
| props | a few details of the event: the texts on screen, a search's scope and range and how many terms it has and which features they use, which guide was opened, that the feedback form was opened or a message sent (never what it said) |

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
  read only by a private dashboard. Counts drawn from them (how many
  visitors, which books, which countries) are also shown on a private page
  kept with the feedback, which asks for them each time it is opened and
  stores none of them. They are not deleted on a schedule; the
  file stops growing at a fixed size (one gigabyte unless set otherwise),
  after which new events are dropped rather than old ones removed.
- Request logs are kept on the same machine.
- Requests reach the API, and the apps reach their readers, through
  Cloudflare, which as the network provider handles the address of every
  request and keeps copies of responses to answer repeat requests faster.
  The country code above comes from Cloudflare. Cloudflare's own privacy
  policy covers what it does with that traffic.
- Nothing recorded is sold or shared.

## Feedback

You can send feedback from inside the apps or at feedback.parabible.com. What
you send is kept so that someone can read and reply to it:

- your message, and what you said it was about (a bug, an idea, a question);
- your name and email address, if you give them;
- which app or page the form was on;
- from inside an app, the address of what you had open (the passage, the
  texts, and the terms of a search if one was open), unless you switch off
  "Include what I have open" before sending.

The form does not store your network address, and nothing about your browser
or device. Your address is used for about a minute to stop one sender
flooding the form, and is not kept. Cloudflare carries the request, as it
does every request to Parabible, and handles your address in doing so.

**The check that you are a person.** The form uses Cloudflare Turnstile to
keep out automated spam. It loads a script from Cloudflare, which looks at
your browser and network address and tells us only whether to accept the
message. Cloudflare's privacy policy covers what it does with that. In the
apps the script is loaded only when you open the feedback form.

**On your device.** An unfinished message stays in your browser until you
send it or close the tab. If you give a name or email address, the app
remembers them on your device for next time; sending a message with both
left empty forgets them.

**Replies.** A reply comes from a parabible.com address and is sent through
Resend, an email delivery service, which handles your address and the reply
in order to deliver it.

## Gifts

The Support page shows a donation form provided by Donorbox. Donorbox and its
payment processor, Stripe, take the payment and keep their own records under
their own policies. Parabible never sees your card details.

Stripe tells Parabible of each gift, and Parabible keeps a record of it: the
name and email address given with the gift, the amount, the date, and whether
it is part of a regular plan. It does not keep your postal address or
anything about your card. The record is used to thank donors and to know
what Parabible has received. Gifts made since 2020 are in it.

If you ticked "Send me a few notes a year" when giving, James may note that
beside your name. No one is sent those notes unless they said yes.

## Where feedback and gifts are kept

- Messages and gift records are kept in a database at Cloudflare, behind a
  sign-in that only James has. If you have both written and given, the two
  are kept together under your email address.
- New messages and gifts are summarised in a daily email to James, sent
  through Resend to his mailbox at Google.
- They are kept until deleted. Write to james@parabible.com and he will
  delete what Parabible holds about you. Donorbox and Stripe keep their own
  records of a gift, which Parabible cannot delete.
- Nothing is sold or shared.

## In the apps

The apps keep your settings (which texts are open, and the like) in your
browser's storage, on your device; the mobile app also keeps copies of what
you have read so it can work offline. None of that is sent to us. The desktop
app and the Support page load the Ubuntu typeface from Google Fonts, so
Google receives those requests. Sending feedback and giving are described
above.

## Running your own copy

- `ANALYTICS_DB` names the file usage events are stored in. Unset, the
  server accepts events and discards them.
- `ANALYTICS_MAX_MB` caps that file's size.
- `RUST_LOG` sets how much is logged.

## Questions

Write to james@parabible.com.

*Last revised 16 December 2026.*
