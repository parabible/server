# Privacy

This describes what the Parabible API server records and how the service
at parabible.com is run. Other operators choose their own settings. The
apps, hosting infrastructure, feedback and gifts use systems outside this
repository.

Reading and searching through the API need no account. The server sets no
cookies. Parabible keeps usage events and request logs. Both can describe
what you read. Request logs also contain words you searched for or looked up. The API
uses network addresses to count visitors but has no address field in its
events table. Feedback and gifts can include your contact details.

## What the server records

### Usage events

The Parabible apps tell the server which pages are viewed and which features
are used, so that we can see what is worth working on. The apps send these to
`POST /v1/e`. See the [event filters](src/api/handlers/events.rs) and
[database writer](src/analytics.rs) for the fields below.

| Stored | What it is |
|---|---|
| time | when the event arrived, to the second |
| app | `desktop` or `mobile` |
| visitor | a one-day identifier, explained below |
| session | a daily hash of a random identifier the app keeps for the browser tab |
| name | the kind of event: `pageview`, `search`, `share`, and the like |
| path | for a page view, the page's path, which names the passage (`/GEN/1`) |
| referrer | for the first page view of a visit, a referring host name or short campaign label from `utm_source` |
| country | a two-letter country code, as Cloudflare reports it |
| device | `phone`, `tablet` or `desktop`, as the app measures the screen |
| browser, os | the family of each (`Firefox`, `Android`), worked out from the browser's user agent, which is not itself stored |
| props | selected details such as editions, search features, scope, range, term and result counts, an error code, which guide was opened, how a link was shared, or the category of feedback |

The API accepts known events and filters the properties allowed for each.
Search events describe how a search was set up. The server discards properties
for search words, feedback messages and contact details. A page view can
include a passage path and a referring host or campaign label. Clients supply
these values, so a distinctive label or combination of events could still
identify someone.

**Visitor and session counts.** The API computes separate visitor and session
identifiers using SHA-256 and a daily random value. The visitor count uses
the address supplied by the proxy and the browser’s user agent. The session
count uses the app’s tab identifier. Incoming batches wait briefly in memory
before the writer saves the hashes in SQLite. It keeps the random value
in the same database and deletes older values on a successful write for
a new UTC day. A tab left open across midnight gets a different stored
identifier. Timing, passages, device information and other details may still
allow activity to be linked.

These changes apply to newly recorded events once this version is deployed.
Older records may contain the original tab identifier, additional properties
and less restricted paths or referral information. Upgrading does not
rewrite those records.

The API filters common crawler user agents. The apps send nothing while being
developed or driven by automation. There is no setting in the apps to turn
events off; blocking requests to `/v1/e` stops them and breaks nothing.

### Request logs

At the default log level the server records details of some requests, including
passages, editions, lexeme lookups, and searches: the words and grammatical
features searched for, the scope and range, and how many results there were.
We read these to see what people look for and where searches fail. These
records carry no network address and no visitor or session identifier, but
logs and events can sometimes be correlated by time. Debug logging can also
include full request URLs. Error messages may include input supplied in a
request. Proxy and hosting logs are configured separately.

### What the server does not do

It sets no cookies, has no accounts or sign-in, and sends nothing to
advertising or analytics companies.

## How parabible.com runs it

- Usage events are kept in a database file on the machine that runs the API,
  read only by a private dashboard. Counts drawn from them (how many
  visitors, which books, which countries) are also shown on a private page
  kept with the feedback, which asks for them each time it is opened and
  stores none of them. There is no scheduled deletion. The
  main database has a growth limit (1,024 MiB by default). Batches that
  would exceed it are dropped. Old events stay in the file.
- Request logs are kept on the same machine.
- Requests reach the API, and the apps reach their readers, through
  Cloudflare, which as the network provider handles the address of every
  request and keeps copies of responses to answer repeat requests faster.
  The country code above comes from Cloudflare. Cloudflare's own privacy
  policy covers what it does with that traffic.
- Parabible does not sell usage records. The service providers described here process data to run the service.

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
- Parabible does not sell feedback or gift records.

## In the apps

The apps keep settings such as open texts in your browser’s storage. The
mobile app also keeps copies of what you have read so it can work offline.
The API receives requests for the texts you open, and usage events can
include the editions on display. The desktop app and the Support page load
the Ubuntu typeface from Google Fonts, so Google receives those requests. Sending feedback and giving are described
above.

## Running your own copy

- `ANALYTICS_DB` names the file usage events are stored in. Unset, the
  server accepts events and discards them.
- `ANALYTICS_MAX_MB` limits growth of the main database in MiB. It defaults
  to 1024 (1 GiB). Allow separate space for journals, logs and backups.
  Lowering the setting does not shrink an existing file or remove events.
- Protect the database, dashboard and backups. If you use analytics, have
  your reverse proxy replace client-supplied forwarding and country headers
  and restrict direct access to the server.
- `RUST_LOG` sets how much is logged.

## Questions

Write to james@parabible.com.

*Last revised 22 December 2026.*
