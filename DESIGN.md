# Parabible API Server - Technical Design Document

## 1. Overview

This document describes the technical architecture and design decisions for the Parabible API server. The server provides a REST API for accessing biblical texts, morphological data, and advanced search capabilities across multiple editions and languages.

Everything the server serves is read from **compiled artifacts** built by `data3`
(`rebuild-artifacts.sh` / `pb3-compile`) and memory-mapped at startup. There is
no database for reads or searches. Optional analytics use a separate SQLite file.
The server served from ClickHouse until October 2026.
[INDEX_REDESIGN.archive.md](INDEX_REDESIGN.archive.md) and [MIGRATION_PLAN.archive.md](MIGRATION_PLAN.archive.md)
record the measurements behind the move and how it was made.

## 2. Technology Stack

### 2.1 Core Technologies

| Technology | Version | Purpose |
|------------|---------|---------|
| **Rust** | 2021 edition | Systems programming language with memory safety |
| **Axum** | 0.8 | Async web framework built on Tower/Hyper |
| **Serving artifacts** | memmap2, CRoaring (pinned `=2.6.0`), roaring | Read-only data built by `data3`, mapped rather than loaded |
| **Tokio** | 1.x | Async runtime |

### 2.2 Why These Choices?

**Rust over Node.js/Python:**
- Memory safety without garbage collection pauses
- Predictable latency for API responses
- Strong type system catches errors at compile time
- Excellent async performance

**Axum over Actix-web/Rocket:**
- Built on Tower middleware ecosystem (composable, well-tested)
- First-class async/await support
- Excellent ergonomics with extractors
- Strong community and Tokio team backing

**Compiled artifacts over a database:**
- The data changes only on release, so it can be compiled into the shapes the
  endpoints read: a passage is a slice of a spine, a search term is a bitmap
- Lookups are binary searches and slices of mapped files, microseconds rather
  than query round trips
- Mapped pages are file-backed and evictable, and replicas on one host share them
- One fewer service to deploy; a release is a directory swap

## 3. Serving Artifacts

`ARTIFACT_DIR` (default `/artifacts`) names a directory written by `pb3-compile`.
`MANIFEST.json` carries a `schema_version`; the server refuses to start unless it
equals `SUPPORTED_SCHEMA_VERSION` in `src/artifacts/mod.rs`, or if the directory
cannot be read.

### 3.1 Components

| Component | Reader | Serves |
|-----------|--------|--------|
| Search postings and scopes | `crates/search-index` (`mapped.rs`); layout in `data3/compile/src/search.rs` | `/v1/search`, lexeme profiles |
| Positional spine | `src/artifacts/range.rs` | reference resolution, passage windows, navigation, `range=`, `/v1/corpora`, `/v1/structure` |
| Rendered text units | `src/artifacts/hydrate.rs` | the content of `/v1/text` and search rows |
| Documents | `src/artifacts/documents.rs` | `/v1/page`: an edition as its own text, by chapter |
| Token detail, footnotes, `meta.json` | `src/artifacts/docs.rs` | tokens, notes, `/v1/editions`, `/v1/resources`, traditions and corpora |
| Lexicon entries and lookups | `src/artifacts/lexicon.rs` | `/v1/lexicons/*`, `?include=lexicon` |
| Word alignment | `src/artifacts/align.rs` | `aligned.*` search predicates, token parents, equivalents |
| Families, relations, aliases | `src/artifacts/families.rs` | `related` in lexeme profiles |
| Surfaces and lemmas | `src/artifacts/surfaces.rs`, `lemmas.rs` | `features.surface`, rendering groups |

### 3.2 Key Design Decisions

**One set of dictionaries.** Every stage of the compile interns against the same
dictionaries. A text unit's slug id (`slugs.txt`) is at once its id in the
spine, its parallel-scope id in the search index and the key its content is
stored under, so a range resolved on the spine is a search mask without
translation.

**Text unit slugs align editions.** Each verse row of an edition names the
canonical text units it carries; two editions' rows share a line of the
parallel text when they share a unit. Versification differences live in which
units a row names, not in the server.

**A spine per (edition, order tradition).** Each edition's verse rows are stored
in the slot order of each reading tradition (`default`, `bhs`, `lxx`), with
their references, text units, corpus rank and position. Resolving a reference
or windowing a passage is a search and a slice.

**Edition-contiguous token numbers.** Tokens are numbered in (edition, verse,
token) order, so an edition owns one contiguous run, and its token mask is a
range rather than a stored posting list.

## 4. API Design

### 4.1 Endpoint Overview

| Endpoint | Method | Purpose |
|----------|--------|---------|
| `/health` | GET | Health check |
| `/v1/corpora` | GET | List available corpora and books |
| `/v1/editions` | GET | List available text editions |
| `/v1/text` | GET | Retrieve parallel text for reading |
| `/v1/page` | GET | One chapter of one edition as its own document (USJ) |
| `/v1/editions/{slug}/tokens/{id}` | GET | Get full token data |
| `/v1/editions/{slug}/notes/{id}` | GET | Get footnote content |
| `/v1/search` | GET | Advanced multi-term search |
| `/v1/features` | GET | What a search can ask of some editions: their features, values with counts, and scopes |
| `/v1/lexemes/{lexeme}` | GET | Usage profile of a lexeme across the texts in its language: distribution, paradigm heatmaps, collocations |

### 4.2 Reference Format

References use a controlled vocabulary format:

```
BOOK CHAPTER[:VERSE[-[CHAPTER:]VERSE]]

Examples:
  MAT 5           -> Matthew chapter 5
  MAT 5:1         -> Matthew 5:1
  MAT 5:1-10      -> Matthew 5:1-10
  MAT 5:1-6:13    -> Matthew 5:1 through 6:13
```

Book identifiers map to numeric IDs:
- Genesis = 1, Exodus = 2, ..., Malachi = 39
- Matthew = 40, Mark = 41, ..., Revelation = 66
- 1 Clement = 1001, ..., Shepherd of Hermas = 1013

A book goes by one name and one number everywhere, and the data decides them
(data3's `lib/work_ids.py`): the token its references use is its `abbrev` in
`src/data/books.json`, so `/v1/corpora`, `/v1/structure`, an edition's `books`
and the first part of a `display_ref` agree, and the clients' book tables are
keyed the same way. A token is one word with no period in it, since a
reference divides its numbers with periods: the USFM code for a book of the
Bible (`GEN`, `1MA`), and for the Apostolic Fathers, Philo and Josephus the SBL
Handbook abbreviation without its periods and spaces (`IgnEph`, `Barn`, `Opif`,
`Ant`, `JW`).
Whatever else a book has gone by is an alias there and still read in a
reference: the Fathers' and Josephus's tokens until November 2026 (`Ign.Eph`, `Barnabas`,
`AJ`, `Vita`) and the abbreviations this table once had of its own (`IgnMag`,
`Diog`). `api/catalogue_tests.rs` reads the artifacts' reference dictionary
and fails when it names a book otherwise, as artifacts built before a renaming
do.

### 4.3 Response Format

All responses use JSON. Text retrieval returns rows aligned by master_ref_start:

```json
{
  "range": { "start": "MAT 5:1", "end": "MAT 5:10" },
  "rows": [
    [
      {
        "edition": "bible.sblgnt",
        "display_ref": ["Matt", "5", "1"],
        "type": "content",
        "content_json": [...]
      },
      {
        "edition": "bible.net",
        "display_ref": ["Matt", "5", "1"],
        "type": "content",
        "content_html": "..."
      }
    ]
  ]
}
```

### 4.4 Search Term Format

Search terms are passed as query parameters with dot notation:

```
t.{index}.{field}={value}
t.{index}.inverted={true|false}
t.{index}.features.{feature}={value}
t.{index}.features.surface={form}
t.{index}.aligned.{feature}={value}
t.{index}.aligned.surface={form}
t.{index}.aligned.rendering={phrase}
t.{index}.aligned.rendering_group={form}
t.{index}.aligned.edition={slug,...}
t.{index}.unaligned.{feature}={value}
t.{index}.unaligned.edition={slug,...}

Example:
?t.0.features.part_of_speech=noun&t.0.features.case=nom&t.1.features.part_of_speech=verb&t.1.features.tense=aor
```

Feature names and values are whatever the artifacts hold, so the API states
them rather than its documentation: `/v1/features` reads them off the
postings (`MappedIndex::vocabulary`, one pass, cached on first request) with
per-edition counts and the scopes each edition has. A feature *name* the
index lacks is refused (400, `UNKNOWN_FEATURE`); a *value* it lacks is an
empty term, not an error, since many features are open-ended, and a scope an
edition lacks is empty too, so this is where a client checks a query that
finds nothing. The `/v1/search` description in the OpenAPI document
(`/swagger-ui`) is the user-facing guide to the term grammar; every sample
request in that document is run against the artifacts by
`src/api/doc_examples.rs`, so a sample the data has outgrown fails a test.

**Alignment predicates.** `aligned.*` restricts a term to occurrences aligned
to a word like the one described: the `aligned.*` features hold of one partner
word (as a term's features hold of one word), and `aligned.edition` says where
it may come from (any edition with alignment data when omitted). `unaligned.*`
is the same description negated. Two words are aligned when their coordinate
sets intersect -- directly, or through the original both render -- which is
the same test the client's `data-h` highlighting applies and the same walk
(`AlignIndex::family`) the lexeme profile's equivalents and renderings use, so
a figure in the profile is one search here:

```
?t.0.features.lexeme_normalized=שׁמע&t.0.aligned.lexeme_normalized=ακουω&t.0.aligned.edition=bible.rahlfs_lxx
```

finds the occurrences of שׁמע the Septuagint renders with ἀκούω (not the
verses where both merely occur), and `unaligned` in its place the ones it
renders otherwise. The predicate is a filter on one term's tokens, resolved in
`SearchService` against the alignment artifacts before the engine runs, so the
engine sees a smaller term and nothing else changes: scopes, inverted terms,
ranges, ordering and the Hall shortcut all apply as usual, and a partner in the
next verse (a translation running two verses together) is still found because
it is reached through the alignment, not the scope. Partner words come back
hot alongside the term's own; when their edition is not displayed it is named
in `hidden_match_editions`.

**Surface forms and renderings.** `surface` is a feature without postings:
the artifacts store every token's surface but 291k spellings would not fit
the two-byte value ids, and most differ only by punctuation. So surfaces are
*folded* -- punctuation trimmed, Hebrew cantillation dropped, case lowered
(`artifacts/surfaces.rs`) -- into a table built at startup, and a query for a
form scans the searched editions' surfaces against one folded id: a few
milliseconds for a million-word translation, no artifact to build. It works
as a term's own feature (`t.0.features.surface=downcast` over `bible.bsb`:
every verse the BSB has the word), and as a partner's (`aligned.surface=said`:
occurrences one of whose aligned words is "said"). `aligned.rendering=he said`
is different in kind: it names the phrase an anchor's aligned words in the
edition form *together*, in reading order (`Artifacts::renderings_of`), and is
tested anchor by anchor. The lexeme profile's `forms` and `renderings` use the
same fold and the same function, so a form is one search (`lexeme_normalized`
+ `surface`) and a rendering row is one search (`aligned.edition` +
`aligned.rendering`), token for token.

**Rendering groups.** Renderings that are one word -- "said", "and said",
"he said", "says", "saying" -- are one group in the profile, and
`aligned.rendering_group=<form>` finds every occurrence in it, named by any
member (`sent` or `send`, `falling` or `fall`). Three sources decide
(`artifacts/renderings.rs`):

- *A dictionary, where the language has one.* `lemmas.tsv`, written by
  `pb3-compile` (`compile/src/lemmas.rs`) from WordNet 3.0 for English
  (exception lists for the irregulars, detachment rules checked against the
  index for the rest, plus the possessive) and from UniMorph tables for the
  other languages that have one, one line per (language, folded form, part
  of speech). The part of speech that picks the lemma is the
  original word's: for a Hebrew noun "ground" is *ground*, for a Hebrew verb
  *grind*. Where the dictionary is silent, the alignment decides: forms that
  share a lemma which is a main rendering target of both (among the three
  lemmas each renders most, two percent or more of each one's uses), are not
  function words (render at most 150 distinct lemmas), and share a stem (a
  common beginning of four letters or more, or all of the shorter form from
  three, with at most three letters over; the shared ending in a prefixing
  language) are one word -- Hausa's *bishara*, *bisharar*, *bisharata*.
- *A phrase folds into its core word when the core is a word in its own
  right, and stays whole when it is not.* Each rendering's meaning-bearing
  words are brought to their bases (dictionary lemma as the original word's
  part of speech, else the stem class's base form) with the word most
  specific to the lemma as core; then, over the lemma's whole set of
  renderings in the edition (built once and cached per edition and lemma),
  a core that stands alone at least a fifth of the time takes its
  companions as additions ("firstborn son" and "bring the firstborn" are
  *firstborn*, "sent messengers" is *send*), and a core that hardly ever
  stands alone makes a unit with them ("went up" and "came up" are *go up*
  and *come up*, "chief priests" is *chief priest*). Function words drop out
  first; a rendering of nothing but function words keeps its core word.
- *The translation's own text* decides what is one unit. Two content words
  that stand together in a third or more of one of them's occurrences
  ("good news", "burnt offering") are a unit, learnt per language over every
  edition in it; a rendering the aligner cut short ("news" alone) is
  completed from the word beside it in the verse when the two are a unit.

Groups partition the occurrences, so their counts are shares of `aligned`.
`Artifacts::rendering_key` is the one function both sides use; the tests in
`search_service::alignment_tests` hold a group's count to its search's.
A lemma's renderings are the renderings of the keys it stands for
(`Artifacts::pooled_keys`): a bare Hebrew key's homographs together, as its
profile measures them. `Artifacts::grouping` decides that for the profile and
the search alike, so a grouping is a function of the lemma and not of which
asked first (`api/determinism_tests.rs`).

### 4.5 Search Scope vs. Display Editions

`/v1/search` separates where a search runs from what it shows:

| Parameter | Role |
|-----------|------|
| `editions` | Display editions. Hydrate the result rows; the first one orders and versifies them. |
| `searchEditions` | Editions to match in. Defaults to `editions`. `all` means every edition with word-level data; a comma-separated list means exactly those. |
| `range` | Corpora (`ot`, `nt`, `dc`, `af`, `bible`), books, or passages, comma-separated. Resolved over the search editions and unioned, so edition order never changes totals. |

A row whose matches come only from editions that are searched but not displayed
has no displayed highlights, with the sources named in `hidden_match_editions`.
A row with both displayed and undisplayed contributors highlights the displayed
matches and names the undisplayed sources. If no display edition covers the
verse at all (Tobit
with the NET as primary), the row's `display_ref` falls back to the matched
edition's reference and `editions` is empty; the client explains the gap and
offers to show the matching edition or to search only displayed editions.

Search scope determines where the complete query must hold; result rows group
qualifying scopes by their exact, range-filtered canonical text-unit set. A verse
with several matching phrases has one row highlighting all of those phrases.
Spanning clauses and sentences retain their own text-unit set rather than being
merged by their displayed reference. `total_results` and pagination count grouped
rows, not matching scopes. `search_edition` is the representative used to order
the row; every qualifying searched edition can contribute highlights.

Row selection and pagination retain the verified scope bitmap. After pagination,
each row recovers its contributors by projecting the smallest positive term's
tokens within the row, intersecting the verified scopes, and checking exact
text-unit equality. Mapped indexes walk only matching tokens within the unit's
compiled segments, without constructing a temporary unit-wide token bitmap.
Contributing scopes' token sets are unioned before highlighting and alignment
partner lookup. When recovery finds one scope, its tokens are read directly;
parallel searches need no recovery. Additional scope recovery and highlight
materialization are confined to the requested page; row selection needs no
additional per-row state, and no per-match token lists are built for the complete
result set.

### 4.6 One Edition Read Alone: Documents

`/v1/text` answers in rows of alignable units, and a unit is cut wherever any
edition divides the text, so a row holds only what can stand beside the others:
no paragraphs, no poetry levels, one rank of heading. That is right for a
parallel view and wrong for reading one edition, where the page is the
edition's own. `/v1/page?edition=&ref=` serves that page: the chapter the
reference falls in, as the edition has it.

| | `/v1/text` | `/v1/page` |
|---|---|---|
| Unit of the answer | rows of alignable units | a chapter |
| Editions | up to ten, aligned | exactly one |
| Numbering | the base edition's, in its order tradition | the edition's own |
| Layout | what a cell can carry (`<br/>`) | the source's: every paragraph and poetry marker, headings of every rank, character styles, notes in place |
| Navigation | within the book | across books, in the edition's reading order |

The reference is read in the edition's own numbering, or with `scheme` in
another edition's, as `/v1/text` reads one: a reader's chapters may follow
another text's count (`edition=bible.rahlfs_lxx&ref=PSA 23&scheme=bible.bsb`
is the Septuagint's Psalm 22). The reference is then resolved in the scheme
edition and the chapter is the document's that holds the same units
(`TextService::own_references`). Where it named a verse or a range, `verse`
and `through` in the answer give them as the document numbers them (English
Psalm 51:1 is the Hebrew's 51:3), which is what a client scrolls to.

The document is **USJ**, the JSON form of USFM, kept by `data3` as the source
its units are cut from (data3 ARCHITECTURE.md 3.4.1) and stored by chapter
(`documents.tsv`, `documents.bin`). The server resolves the reference on the
edition's own spine, as it does for a base edition, takes the book and chapter
of its first verse, and hands the chapter's bytes through inside the response;
nothing parses or rebuilds the JSON. A book's first chapter comes with the
book's front matter (its titles) before it.

Three additions to plain USJ, each made the way USFM provides for, tie the two
views together:

- a word is a `w` character span with `x-w`, its token id, and `x-h`, the
  coordinates it is aligned to: the `data-w` and `data-h` of the same word in
  `/v1/text`, so token lookup, alignment highlighting and a search's hits mean
  the same thing in both;
- `zunit-s` / `zunit-e` milestones bracket each alignable unit with its slug,
  so a row of the parallel view can be found in the document and back;
- a note carries `x-id`, the id `/v1/notes/{slug}/{id}` serves it under.

An original-language edition has no source to read as a page: its document is
built from its own token lists (data3 ARCHITECTURE.md 3.4.1), set out by what
is known of its page, with marks between its words where the manuscript or
the edition has them: `zpetucha` and `zsetuma` for the Leningrad Codex's open
and closed sections, `zcolon` where a line of verse divides. Its apparatus
sigla are notes called by the siglum. `layout` in `/v1/editions` says, a
feature at a time, where an edition's layout comes from and whether it is the
witness's own or derived (the Hebrew Bible's sections are the codex's; its
lines of verse in Job, Proverbs and Psalms are worked out from the accents),
so a client can tell a reader which is which. An edition with no evidence of
its page (Rahlfs, the Samaritan Pentateuch) is a chapter to a paragraph.

The build fails unless every document word is its unit's word, in order, and
`api/page_tests.rs` holds the served artifacts to the same thing: every
edition's chapters chain from first to last without a break or a loop, each
served under its own reference; no chapter the edition has text for is
missing from its document; and each chapter's words equal its units' words,
id for id and in order. An edition says whether it can be read this way with
`has_page` in `/v1/editions`; one that cannot answers 404.

Which view a client asks for is a question of the place, not of how many
texts are open: with the Hebrew Bible and the Greek New Testament both shown,
Genesis is one text and so is Matthew. `books` in `/v1/editions` lists the
books each edition has text for, by their tokens (read off the spine,
`RangeIndex::edition_books`), and a client reads a book as a page
when exactly one of its texts lists it. `corpora` cannot decide this: a scroll
of Isaiah is `ot`. `api/catalogue_tests.rs` holds every edition's list to the
books `/v1/structure` gives it chapters for.

## 5. Query Patterns

### 5.1 Skeleton/Driver Pattern (Parallel Text)

The base (first requested) edition is the driver. Its reference is resolved on
its own spine in its order tradition, giving the passage's first and last slots;
every displayed edition is then sliced from its spine for that tradition between
those slots, and the rows' text units are read from the hydrated content
(`TextService::get_text_response`).

#### What makes a row (current behaviour)

The base (first requested) edition decides the ordering tradition, the labels,
the navigation and the `range`; it does not decide which rows exist.

* **The passage is what the ordering tradition says it is.** It is read off the
  tradition's *reference edition* (`fixtures/traditions.json` in data3, carried
  in `meta.json`: `bhs` -> bible.bhsa, `lxx` -> bible.rahlfs_lxx, `default` ->
  bible.bsb). A fragmentary base -- 11QpaleoLevᵃ preserves three verses of
  Leviticus 4 -- still yields every row of the chapter, filling only the rows
  it has. When the tradition has no reference edition, or it lacks the
  reference, the base's own extent stands.
* **A unit the base lacks is a row of its own**, with the base's cell empty:
  BHSA Lev 4:27-35 beside the scroll, LXX Est 10:3a-l beside the MT. Nothing is
  ever folded into a neighbouring row (`extend_groups_with_unmatched_verses`).
* **Past the passage's last unit** only material sharing its chapter is kept
  (`trim_beyond_passage_tail`): Est 10:3a-l stay, LXX Psalm 151 after Ps 150
  and the Sirach prologue after Wis 19 do not.

### 5.2 Multi-Term Search Pattern

Each term is the intersection of its features' token postings, cut to the
searched editions and the range (and to its `TokenMask`, when the service has
resolved a surface or alignment predicate into one). A scope matches when it
holds a token of every positive term and none of any inverted term:

1. Candidate scopes come from the scope-level postings, or from projecting a
   term's tokens onto the scope when that is cheaper.
2. Inverted terms subtract the scopes their tokens project to.
3. Candidates are verified by token, as below.
4. Matching scopes are grouped into rows by their exact, range-filtered set of
   text units, ordered by the primary edition's tradition, and paged.

### 5.3 Distinct Tokens per Term

Two terms asking for a noun need two different nouns. Terms with the same
features and mask are one group with a multiplicity, and a scope qualifies only
if its tokens can be assigned to every slot without reuse. With two or three
distinct groups that is Hall's condition, checked by counting; otherwise each
candidate goes to a bipartite matching (`has_distinct_assignment`):

```
[1,2], [1,2]        -- True:  pick 1 for the first slot, 2 for the second
[1], [1]            -- False: only token 1, cannot fill 2 slots
[1,2], [2,3], [3,1] -- True:  pick 1, 2, 3 (one from each)
```

## 6. Architecture Decisions

### 6.1 The Search Engine as a Crate

`crates/search-index` knows tokens, scopes and postings and nothing else: it takes
a `SearchQuery` over a `MappedIndex` and returns hits. What it cannot know --
surfaces, alignments, ranges by reference -- the server resolves first, into a
`TokenMask` on a term or a `TextUnitMask` on the query (§4.4). The crate's tests
build small artifact directories in the compiled layout (`src/fixture.rs`), so
they exercise the same mapped index the server reads.

### 6.2 Service Layer Pattern

Each endpoint has a corresponding service that encapsulates business logic:

```
Handler (HTTP concerns) -> Service (business logic) -> Artifacts (mapped data)
```

Benefits:
- Handlers remain thin and focused on HTTP concerns
- Services are testable without HTTP infrastructure
- Artifact readers are isolated and reusable

### 6.3 Shared State via Arc<AppState>

All services are instantiated once and shared across handlers:

```rust
pub struct AppState {
    pub artifacts: Arc<Artifacts>,
    pub text_service: TextService,
    pub search_service: SearchService,
    // ...
}
```

Axum extracts `State<Arc<AppState>>` in handlers, providing thread-safe access.

### 6.4 Error Handling Strategy

Unified `AppError` enum with automatic HTTP status mapping:

```rust
#[derive(Error, Debug)]
pub enum AppError {
    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Invalid reference: {0}")]
    InvalidReference(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match &self {
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::BadRequest(_) | AppError::InvalidReference(_) => StatusCode::BAD_REQUEST,
        };
        (status, Json(ErrorBody { ... })).into_response()
    }
}
```

### 6.5 Configuration Management

Environment-based configuration with sensible defaults:

| Variable | Default | Description |
|----------|---------|-------------|
| `ARTIFACT_DIR` | `/artifacts` | Serving artifacts built by data3 (`pb3-compile`); the server will not start without them |
| `HOST` | `0.0.0.0` | Bind address |
| `PORT` | `3000` | Server port |
| `PREVIEW_FONT` | `assets/fonts/SBL_BLit.ttf` | The preview cards' Hebrew and Greek font, read at startup rather than compiled in because its licence is not the code's; without it every card is the fixed one |
| `COMPUTE_PERMITS` | the cores available | Request jobs that may run at once (§7.4); half of them, at least one, may be heavy |
| `REQUEST_TIMEOUT_SECS` | `8` (`300` in a debug build) | The longest a request may take (§7.4); a job waits at most 3/8 of it for a permit |
| `ANALYTICS_DB` | unset | The SQLite file analytics events go to; unset, they are dropped |
| `ANALYTICS_MAX_MB` | `1024` | The most that file may grow to; events past it are dropped (§7.4) |

### 6.6 Input Validation Strategy

Two-layer validation:

1. **API Layer**: Validate format and bounds
   - Edition slugs: alphanumeric + dots/hyphens
   - References: controlled vocabulary format
   - Pagination: page_size <= 100

2. **Lookup Layer**: Values are looked up, never interpolated
   - Edition slugs must name an edition in `meta.json`
   - Feature values resolve through the artifacts' dictionaries

### 6.7 Search Result Highlighting

Search results include highlighting markers in the token stream:

| Marker | Meaning |
|--------|---------|
| `"temp": "hot"` | Token directly matches a search term |
| `"temp": "warm"` | Token is in the same scope (clause/sentence) as matches |

This enables the frontend to visually distinguish matched terms from context.

An edition served as markup rather than a token list (a translation aligned
word by word, whose words are `<span data-w="…" data-h="…">`) gets the same
markers as a class on the word: `<span class="hot" data-w="…">`, added to any
class the span already has (`mark_html_words` in `text_service.rs`). The
client's `.hot` rule and its `.hot[data-h]` alignment banding then treat the
word exactly as a token-list word, which is what lets a search for a surface
form in such an edition light its hits.

## 7. Performance Considerations

### 7.1 Caching Strategy

- **Edition metadata**: Cached in-memory on first access (OnceCell)
- **Corpus/book hierarchy**: Static data, loaded once at startup
- **Query results**: Not cached in the server (the artifacts are mmap'd and
  read directly), but cacheable downstream. A response is a function of its
  URL, the artifacts and the server build (the lexeme profile's rankings
  break every tie explicitly and its maps use a fixed hasher,
  `src/collections.rs`; `api/determinism_tests.rs` holds it to that, with
  random seeds), so `api/caching.rs` marks every 200
  under `/v1/` `public, max-age=600, s-maxage=86400` with an ETag naming the
  build, and answers a request already holding that ETag with a 304 without
  running its handler. Cloudflare keeps responses for a day and is purged on
  release; after that it revalidates. `MANIFEST.json` cannot name a build (two
  builds with different texts can write it identically), so the tag hashes
  every artifact file's path, size and modification time and the
  executable's. Anything but a 200 is `no-store`; preview images keep their
  own lifetimes.

### 7.2 Concurrent Query Execution

Use `tokio::join!` or `futures::join_all` for parallel queries:

```rust
let (skeleton, editions_meta) = tokio::join!(
    self.get_skeleton(&driver, &reference),
    self.get_edition_metadata(&editions)
);
```

### 7.3 Pagination

All list endpoints support pagination to avoid large result sets:
- `/v1/search`: page, pageSize parameters
- Results include total count for UI pagination

### 7.4 Request Isolation

Searches, passages, profiles and preview cards read the mapped artifacts
without awaiting anything, so on the async workers they held a worker for
their whole length: with 32 wide searches in flight on 16 cores, `/health`
took 1.9 s to answer. They now run as jobs on the blocking pool
(`api/compute.rs`), each holding a permit: `COMPUTE_PERMITS` in all, at most
half of them heavy (a lexeme profile, a search with `searchEditions=all` or
an `aligned`/`unaligned` predicate, a preview card), so the async workers
stay free and heavy work cannot crowd out light. Production's container has
two CPUs, so two permits, one of them heavy. A job that cannot get its
permits within 3/8 of the request timeout (3 s) is refused with 503, code
`BUSY` and `Retry-After`, while there is still time to do the work. The
permits travel with the job: a request that times out or whose client leaves
does not free them until its work is done, so retries cannot stack work up.
The services are `async fn`s whose bodies never wait on I/O, and a job drives
one with `Handle::block_on` and serializes its response on the same thread.

Measured on 16 cores against the previous build: `/health` and a light
`/v1/text` stay at 1-5 ms under 32 and 96 concurrent wide searches (were 1.2
and 4.2 s); at 96 the excess is refused rather than queued for 8.7 s; the
search benchmark's payloads are identical and its timings unchanged.

Every request is limited to `REQUEST_TIMEOUT_SECS` (8 s; 503 after that) and
a panic is a 500 (`api/routes.rs`). At two CPUs the slowest request measured
is the first profile of καί, about 1.6 s; the rest of a first profile is
0.2-0.4 s, a wide search 0.45 s, the largest passage 0.1 s. A first profile
used to be far slower: a lemma's rendering grouping was worked out one
edition at a time, each a walk over every occurrence and its partners in all
editions (over 15 s for καί), and is now worked out for every edition in one
walk and cached (`Artifacts::grouping`). The profile tables are built at
startup rather than by the first profile. The server stops on SIGTERM or Ctrl-C by draining the
requests in flight, then committing queued analytics events: a request only
queues its events, and one writer thread commits them every 5 s or 500
events, dropping them when its 1,000-submission queue is full. The file stops
at `ANALYTICS_MAX_MB` (SQLite's `max_page_count`; an event is about 150 bytes,
so the default gigabyte is some seven million): writes past it fail and are
logged, and nothing is deleted, so a flood cannot push out the history.

## 8. Security Considerations

### 8.1 No Query Language

User input is never interpolated into a query: there is none. References are
parsed into typed selectors, edition slugs are checked against the editions in
`meta.json`, and feature values are looked up in the artifacts' dictionaries,
where an unknown value is simply an empty term.

### 8.2 Input Bounds

- Reference strings limited to reasonable length
- Pagination bounds enforced (max page_size: 100)
- Edition list limited to keep per-request work bounded: 10 displayed, 200
  searched or counted
- A passage draws at most 4,000 verses from all its editions together
  (`MAX_PASSAGE_VERSES`), refused before any content is read. Any three
  adjacent chapters fit with every edition that has them -- the largest are
  Ps 117-119 in ten editions (about 1,800), Josephus' JW 1 in three (about
  2,000) and Philo's Spec 1-3 in two (1,632) -- and `api/hardening_tests.rs`
  walks every edition's largest three-chapter window against the cap. The
  Psalter in ten editions (25 MB) is refused.
- A search has at most 16 terms, and a term at most 32 features counting its
  partners'

### 8.3 CORS Configuration

Any origin may call the API (Tower-http's `CorsLayer`): it is public, and there
are no cookies or sign-in for another site to borrow.

## 9. Future Considerations

### 9.1 Potential Enhancements

- **WebSocket support**: Real-time search results
- **GraphQL endpoint**: Flexible querying for complex UIs
- **Rate limiting**: per address at Cloudflare, in front of the tunnel;
  per key in the server once there are keys

### 9.2 Schema Evolution

- New morphological features are added upstream in `data3`; `pb3-compile`
  discovers feature columns from the token schema, so the server needs no change
- A change to an artifact's layout bumps `schema_version` on both sides; the
  server refuses artifacts it does not understand
- API versioning (/v1/) allows breaking changes in /v2/
