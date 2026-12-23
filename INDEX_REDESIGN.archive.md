# Index Redesign — Findings and Recommended Changes

Status: **implemented.** The server now serves only from the compiled artifacts
and contains no ClickHouse code (October 2026); see [MIGRATION_PLAN.archive.md](MIGRATION_PLAN.archive.md)
§9c and [DESIGN.md](DESIGN.md) §3. This document is kept as the record of the
measurements and designs behind that change, which were taken against the
ClickHouse deployment of the time.

All timings were measured on this machine against the live `parabible` ClickHouse
database (1,252,957 tokens). Every prototype figure was taken on **ext4/NVMe**, not
tmpfs — an early round of measurements was invalidated because the scratch directory
was tmpfs, where `posix_fadvise(DONTNEED)` is a no-op and mapped pages account as
`Pss_Shmem`, making cold and warm indistinguishable.

---

## 1. Executive summary

The database engine is not the bottleneck, and never was. Two things are:

1. **Round trips.** `/v1/text` issues ~10 sequential ClickHouse queries. Latency is
   flat in payload size (GEN 1, 46 KB → 44 ms; PSA 119, 152 KB → 56 ms), which is the
   signature of a fixed per-request overhead, not data volume.
2. **Encoding.** The current in-process search index costs **798 MB of heap for
   1.25M tokens** (638 bytes/token) and takes **9.6 s to build on first request**.
   ClickHouse stores the same data in 36 MB compressed.

Prototypes of an offline-built, `mmap`'d, pointer-free index reach **19 of 24
benchmark cases under 1 ms** (worst case 9.2 ms) in **~86 MB on disk**, and reduce
chapter fetch from 44–56 ms to **0.006–0.055 ms warm**.

The recommendation is to move both search and hydration to compiled artifacts built
offline, and demote ClickHouse to a build-time tool.

---

## 2. Measured baseline

| | value |
|---|---:|
| `tokens` | 1,252,957 rows / 36 MB compressed |
| `text_units` | 509,594 rows / 131 MB of content |
| distinct `text_unit_slug` | 39,538 |
| distinct `verse_reference` paths | 40,897 |
| editions / with word-level data | 23 / 8 |
| ordering traditions | 3 (`default`, `bhs`, `lxx`) |
| `ref_ordering` rows | 1,466,550 |
| clickhouse-server RSS | **1,006 MB** |
| dead projections on `tokens` | **~108 MiB** (3 of 4 unused; `token_id_lookup` is live) |
| current search index | **798 MB** heap, 9.6 s cold build |
| `/v1/text` | ~10 serial queries, 44–56 ms |
| search endpoint (incl. hydration) | 14–27 ms |

The reference universe is a **40K × 23 sparse matrix**. `ref_ordering`'s 1.47M rows
are that matrix denormalised 69 ways (23 editions × 3 traditions).

### Why the current index is large

It is not the bitmaps. It is the encoding:

- `feature_scopes` is keyed `ScopeFeatureKey { scope, edition, key, value }` with
  **heap `String` copies of key and value in every entry** — 4 scopes × 8 editions ×
  ~50K values.
- `range_partitions` holds 1.47M `RangeTextUnitRow`, each with `corpus: String` and
  `verse_reference: Vec<String>` — the same ~40K distinct paths re-allocated a
  million times.
- Everything is `RssAnon`: not shareable, not evictable, not demand-paged.

### Scaling

At the planned corpus (Samaritan Pentateuch, Peshitta, DSS, OT Pseudepigrapha,
Rabbinic literature ≈ **9M tokens, ~7×**), the current encoding projects to **~5.7 GB
RSS and a ~70 s cold build**. A prototype `mmap`'d index measured **13.6 MB → 17.4 MB
resident while the corpus grew 7×** — memory decoupled from corpus size, because the
kernel pages in only the working set.

---

## 3. Corrected search semantics

**Requested `editions` are for display only. Search runs over every edition, and for
`scope=parallel` a match may be assembled from tokens in different editions within the
same parallel unit.**

The current `SearchIndex::search` does not do this — it builds an `edition_mask` from
`query.editions` and applies it in `term_tokens`, and `candidate_scopes_for_term`
unions `feature_scopes` over those same editions. This must change.

Consequences, all verified against ClickHouse:

| case | edition-scoped | display-only |
|---|---:|---:|
| `baseline/greek_sentence_pos` | 7,004 | **47,729** |
| `baseline/number_sg_x11_parallel` | 7,749 | **22,706** |
| `baseline/number_sg_x11_verse` | 7,749 | **20,161** |
| `baseline/pathological_parallel` | 316 | **919** |
| `features/hebrew_gnp_parallel` | 17,296 | **18,834** |
| `range/union_ot_and_matt` | 43,418 | **44,475** |
| `range/af_expected_empty_word_data` | 0 | **1,862** |
| `expected_empty/greek_lexeme_in_hebrew_editions` | 0 | **890** |

> **Two fixtures in `scripts/benchmark_search.sh` encode the old assumption and will
> need regenerating.** Searching λόγος while displaying Hebrew editions now finds 890
> verses (the LXX has λόγος); an `af` range with `part_of_speech=noun` finds 1,862
> (af.grc has word-level data even though af.cafe does not). These are not
> regressions — they are the corrected semantics.

Design consequences:

- No edition dimension in scope postings (172,614 lists instead of 215,447).
- No edition mask on term bitmaps.
- **The "skip segments outside the requested editions" optimisation is invalid** and
  must not be implemented. It was the single largest win measured (17.6 → 4.8 ms on
  one case) before the semantics were corrected.

---

## 4. What works (measured)

### 4.1 mmap'd, offline-built, pointer-free index

| | current | prototype |
|---|---:|---:|
| resident | 798 MB anon | 13.6 MB (39–64 MB with prototype loaders) |
| cold start | 9,637 ms | 0.6–16 ms |
| on disk | — (rebuilt each boot) | 86.6 MB |
| build | 9.6 s **every boot** | 8–13 s **offline** |

Everything corpus-sized becomes a flat file: `u32`/`u16` columns, CSR arrays, and
CRoaring **frozen** bitmaps read through `BitmapView::deserialize::<Frozen>` (zero
copy, 32-byte aligned). Resident memory becomes `RssFile` — shared, evictable,
demand-paged.

### 4.2 Scope-level postings

`(scope_kind, feature, value) → bitmap of scope ids` removes the token→scope
projection from candidate finding entirely.

| case | projection | scope postings |
|---|---:|---:|
| pathological_parallel | 16.83 ms | **1.83 ms** |
| greek_case_mix_sentence | 4.98 ms | **3.13 ms** |
| hebrew_gnp_parallel | 23.19 ms | **18.48 ms** |
| candidate-finding cost | 1.95–15.03 ms | **0.02–0.08 ms** |

Cost: 19.7 MB. This vindicates the instinct behind the existing `feature_scopes`; what
made that expensive was heap `String` keys, not the idea.

**Exactness:** postings are exact for single-feature terms and a *superset* for
multi-feature terms (they find a scope with *a* noun and *something* nominative, not
necessarily a nominative noun). Verification resolves the difference. Containment is
tight — the only affected case widened 43,395 → 46,272 candidates (+6.6%).

### 4.3 Per-scope match counts

A `u8` per set scope, stored in ascending scope order so it merge-walks against the
postings bitmap with no `rank()` call. A term with multiplicity *k* reduces to
`count >= k` and never touches a token.

| case | before | after |
|---|---:|---:|
| number_sg_x11_parallel | 20.9 ms | **0.40–0.52 ms** |
| number_sg_x11_verse | 30.1 ms | **0.58–0.61 ms** |

Cost: 10.6 MB of counts (15.6 MB including the offset table).

### 4.4 Per-scope contiguous segments

A CSR of contiguous token runs per scope. Measured 1.00–1.05 segments/scope for
phrase/clause/sentence/verse and **1.62 for parallel**.

A single bounding range per scope is **catastrophic** for parallel scope — 6,031 ms on
one case — because a parallel scope is keyed by `text_unit_slug` and therefore spans
editions, so `[min, max]` covers most of the token space. Segments are required.

Because a segment is a maximal run of one scope id, every token in `[lo, hi]` is a
member: the per-token `tok2scope[x] == sc` check inside the verification loop can never
fire, and member counts are computable in O(segments).

### 4.5 Greedy accept in verification

Finding *k* distinct tokens **is** a valid certificate; only greedy *failure* needs the
full matcher. Diagnostics showed greedy completing after 14.0 of 43.1 members scanned
on average.

Also: a `used` set is unnecessary — the `break` after a successful assignment already
guarantees each member is assigned at most once. Removing that linear scan was worth
20.9 → 15.6 ms on one case and 5.3 → 4.1 ms on another.

### 4.6 Set-cover: the matcher is not the bottleneck

Profiled phase split (ms):

| case | postings | project | materialise | **kuhn** |
|---|---:|---:|---:|---:|
| pathological_parallel (11 terms) | 0.33 | 13.69 | 19.43 | **0.55** |
| hebrew_gnp_parallel | 0.07 | 5.03 | 13.42 | **10.52** |
| greek_case_mix_sentence | 0.06 | 1.88 | 4.07 | **2.08** |

In the worst "pathological" case the matching is **1.6%** of the time. Hopcroft–Karp's
`O(E√V)` advantage does not materialise at V ≤ 11, E ≤ ~100; a bitmask +
most-constrained-first variant gained only 5–18% on that phase. **Keep Kuhn's
algorithm.** Optimise data access, not the matcher.

> Any 64-bit bitmask fast path needs a fallback: scopes reach 118 tokens, and silently
> truncating at 64 lost 2 hits out of 35,699. Only a differential assertion against the
> general matcher caught it.

### 4.7 Hydration

| operation | current | prototype |
|---|---:|---:|
| chapter fetch (GEN 1 × 3 editions) | 44 ms | **0.010 ms** warm / 0.98 ms cold |
| chapter fetch (PSA 119 × 3) | 56 ms | **0.055 ms** warm / 1.06 ms cold |
| hot/warm injection (500 hits) | 6.2 ms (parse + reserialise) | **0.18 ms** (byte splice) |

Row counts verified: GEN 1 = 31 verses × 3, PSA 119 = 176 × 3, MAT 5 = 48 × 3.

Key structures:

- **Spine** per `(edition, tradition)`: ordered slug run. 69 spines, ~5.8 MB.
- **Chapter index** `(edition, tradition, book, chapter) → contiguous [start,end)`
  slice of the spine. 57,837 chapters. A full chapter becomes one array range.
- **Token offset map** per `content_json` unit: `[token_id, byte_offset]` pairs, so
  highlight injection is a byte splice at precomputed offsets, never a JSON parse.

---

## 5. What was tested and rejected

Recorded so these are not re-litigated.

| idea | result |
|---|---|
| **DuckDB instead of ClickHouse** | Warm, same order: 2.5–3 ms vs 4–5 ms on reference resolution; 12 ms vs 22 ms on blob fetch. Wins on ops (no 1 GB server), not on speed. Ten serial DuckDB queries would still be ~30–50 ms. |
| **Tantivy** | Scope-as-document over-matches by 45% (6,029 vs ground truth 4,168) because a term is a conjunction of features *on one token*, which an inverted index cannot express. Two-stage fixes correctness but stage 2 costs 23–417 ms: the bytes fast-field is dictionary-encoded, ~9 µs/doc. You end up building your own columnar side file anyway. |
| **Columnar per-token feature arrays** | +21.5 MB on disk (index +45%) and worse page locality for **0–10%** gain. Also must reproduce every filter the bitmap path applies — my first version silently returned 17,332 vs 17,296 by omitting the edition filter. |
| **`range_cardinality` for early rejection** | Catastrophic on frozen views, ~2.2 µs/call: sentence_hebrew_gender_number 9.27 → **206.70 ms**; hebrew_gnp_parallel 6.25 → **124.28 ms**. Scanning ~30 tokens beats a range query on a corpus-wide bitmap. |
| **Count-based auto-accept for distinctness** | Sound (if every group has ≥ `total_slots` candidates a distinct assignment always exists) and helps one case 4.68 → 3.17 ms, but net negative: pathological_parallel 3.51 → 5.47 ms, greek_case_mix 0.76 → 1.17 ms, because building the "rich" set walks each group's full postings list per query. Would need **precomputed threshold bitmaps** (≥2, ≥3, ≥4) to pay off. |
| **Single bounding range per scope** | 6,031 ms on parallel scope. Use segments. |

---

## 6. Recommended data model

### 6.1 Keep `verse_reference: Vec<String>` — as a display artifact

Variable-depth string references are correct domain modelling. `["Job","2","9","b"]`
and `["Shepherd","1","1","1"]` need arbitrary depth and non-numeric segments; a fixed
`(book, chapter, verse)` triple would be worse.

The change is that it stops being the **storage and query key**:

- **Intern** each distinct path to a `ref_id: u32` (40,897 today). Store the strings
  once in a blob + offset table. Arbitrary depth and arbitrary segments survive intact.
- **Order and range** on integers — spine position, `corpus_rank`, `order_in_tradition`
  — never on parsed strings. The current
  `verse_reference[1] IN (...) AND toUInt32OrZero(verse_reference[2]) = N` predicate is
  not on the sort key, which is why point lookups read 8,192–49,152 rows to return 13.

### 6.2 Display refs come from the spine row, not from `(edition, slug)`

`(edition, slug) → ref` **is not a function**: 1,006 pairs map to more than one ref,
because a slug can be claimed by both a superscription row and a verse row. A reverse
index `(edition, tradition, slug) → spine row positions` is required.

Verified end to end for Psalm 51:

```
primary=bible.bhsa (tradition=bhs), asking PSA 51
  row ref=PSA:51:1   slugs=["org.psa.51.1"]
      bible.bhsa -> ["PSA:51:1"]   bible.rahlfs_lxx -> ["PSA:50:1"]
      bible.net  -> ["PSA:51"]     bible.jps        -> ["PSA:51"]

primary=bible.rahlfs_lxx (tradition=lxx), asking PSA 50
  row ref=PSA:50:1   slugs=["org.psa.51.1"]
      bible.bhsa -> ["PSA:51:1"]

primary=bible.net (tradition=default), asking PSA 51
  row ref=PSA:51     slugs=["org.psa.51.1","org.psa.51.2"]   <- one row spans two slugs
      bible.bhsa -> ["PSA:51:1","PSA:51:2"]
      bible.rahlfs_lxx -> ["PSA:50:1","PSA:50:2"]
```

Each edition names the same content in its own numbering, and the many-to-one
superscription alignment resolves in both directions.

> **API decision required.** With LXX as primary you must ask for `PSA 50` to get this
> psalm, because the chapter index is per `(edition, tradition)` and reflects that
> edition's own numbering. A bare `PSA 51` is ambiguous until you know whose numbering
> it is in. Either the reference carries the tradition explicitly, or the primary
> edition defines it and the API documents that.

### 6.3 A slug carries a *list* of units, ordered by `offset`

**21,228 `(edition, slug)` pairs carry more than one unit, up to 8** — 20,561 headings
and 1,653 superscriptions. Negative `offset` precedes the verse and orders multiple
headings among themselves.

Subranges must surface headings present in parallel editions even when the primary has
none:

```
org.1chr.1.1 — primary bible.bhsa has only offset=0 (verse, no heading)
   bible.bsb       offset=-10  HEADING  From Adam to Abraham
   bible.chichewa  offset=-20  HEADING  Mbiri ya Makolo Kuchokera pa Adamu...
   bible.chichewa  offset=-10  HEADING  Mpaka pa Ana a Nowa
   bible.hausa     offset=-20  HEADING  Rubutaccen tarihi daga Adamu zuwa Ibrahim
   bible.net       offset=-10  HEADING  Adam's Descendants
```

Any `(edition, slug) → one unit` map is wrong and silently drops all of this.

### 6.4 Range resolution: positional spine slices, with per-corpus fallback

**Resolved and benchmarked.** Two problems, one deeper than first assumed.

#### Chapter-keyed masks are not enough

Measuring which levels are edition-dependent:

| level | slugs whose label disagrees across editions | edition-dependent? |
|---|---:|---|
| corpus (`ot`/`nt`/`dc`/`af`) | **0** of 39,538 | no |
| book | **0** of 39,538 | no |
| chapter | **3,331** of 39,538 (8.4%) | yes |
| **verse** | — | **yes, even within a chapter** |

Exodus 20 is the decisive case. The commandments are permuted in the LXX, so the
*same chapter* maps labels to slugs differently:

| position | bhsa/bhs label → slug | rahlfs_lxx/lxx label → slug |
|---:|---|---|
| 2065 | `EXO 20:13` → `org.exod.20.13` | `EXO 20:13` → `org.exod.20.14` |
| 2066 | `EXO 20:14` → `org.exod.20.14` | `EXO 20:14` → `org.exod.20.15` |
| 2067 | `EXO 20:15` → `org.exod.20.15` | `EXO 20:15` → `org.exod.20.13` |

So `EXO 20:13-14` resolves to **`{20.13, 20.14}`** in BHS but **`{20.14, 20.15}`** in
the LXX — a different set, inside one chapter. `EXO 20:13-15` happens to agree because
the permutation is closed over the full range, which is exactly why chapter-level
testing would have missed this.

**A range must therefore be a positional slice of the resolving edition's spine under
its tradition**, at reference granularity — not a chapter mask. Sub-verse references
fall out for free (`JOB 2` in the LXX resolves 18 slugs including `lxx.job.2.9.a`
through `.d`).

#### Structures

| file | content | binary estimate |
|---|---|---:|
| `spine.csr` | per `(edition, tradition)`: position → slug ids | 5.6 MB |
| `spine.off` | CSR offsets | 5.6 MB |
| `refpos` | `(edition, tradition, ref_id) → position` | 11.2 MB |
| `prefix` | `(edition, tradition, book[, chapter]) → [first, last]` | 0.7 MB |
| `bookcorpus`, `corpusdef` | book → corpus; corpus → default edition | negligible |
| **total** | | **~23 MB** |

Corpus and book ranges keep their cheap precomputed masks — provably identical to the
slug-resolved answer at those levels.

#### Per-corpus fallback

When the primary edition does not cover the corpus a range part belongs to, resolve
that part against the **corpus default**. Book → corpus is edition-independent, so the
corpus of a range part is unambiguous.

**Default to the ENG (modern) versification.** ORG and LXX orderings are used only when
such an edition is itself the primary. Preference order `ENG` > `LXX` > `ORG`:

| corpus | default edition | tradition | note |
|---|---|---|---|
| `ot` | ENG (e.g. `bible.bsb`) | `default` | 13 ENG editions available |
| `nt` | ENG (e.g. `bible.bsb`) | `default` | 12 ENG editions available |
| `dc` | `bible.rahlfs_lxx` | `lxx` | **no ENG edition covers `dc`** |
| `af` | `af.grc` | `default` | no spine label on either AF edition |

**The choice among ENG editions does not matter.** Under the `default` tradition, all
13 ENG-spine editions map every one of **31,229** labels to an identical slug set — 0
disagreements. Any of them yields the same resolution, so the tie-break is a
deployment detail, not a semantic one. It should still be explicit configuration rather
than derived from `spine_edition`, which is what the prototype does.

#### Verified

All resolutions checked against ClickHouse:

| range | primary | resolved via | slugs |
|---|---|---|---:|
| `EXO 20:13-14` | bible.bhsa | bible.bhsa | `20.13, 20.14` |
| `EXO 20:13-14` | bible.rahlfs_lxx | bible.rahlfs_lxx | **`20.14, 20.15`** |
| `EXO 20:13-15` | either | self | `20.13, 20.14, 20.15` (permutation closed) |
| `PSA 51` | bible.bhsa | bible.bhsa | 21 (`org.psa.51.*`) |
| `PSA 51` | bible.rahlfs_lxx | bible.rahlfs_lxx | 11 (**`org.psa.52.*`**) |
| `PSA 51:1` | bible.bhsa | bible.bhsa | `org.psa.51.1` |
| `PSA 51:1` | bible.net | bible.net | **`org.psa.51.3`** |
| `PSA 51:1` | bible.sblgnt (no OT) | **ENG fallback** | **`org.psa.51.3`** |
| `MAT 5-7` | bible.bhsa (no NT) | **ENG fallback** | 111 |
| `MAT 5-7` | bible.sblgnt | bible.sblgnt | 111 |
| `MAT 5:1-3` | bible.bhsa (no NT) | **ENG fallback** | `matt.5.1–3` |
| `JOB 2` | bible.rahlfs_lxx | bible.rahlfs_lxx | 18 (incl. `lxx.job.2.9.a–d`) |

`PSA 51:1` is the case that shows the rule working: a Hebrew primary gets the Hebrew
verse (`51.1`, the superscription), an English primary gets the English verse
(`51.3`), and a Greek-NT primary — which has no Old Testament at all — gets the
**English** answer rather than the Hebrew one.

The fallback gives the *identical* 111 slugs for `MAT 5-7` whether reached directly or
via fallback, and those 111 are exactly the difference that made
`range/union_ot_and_matt` drop from 44,475 to 44,364 under strict primary-only
resolution. With the fallback it returns to **44,475**.

**Resolution cost: 0.0007–0.0009 ms** per range — effectively free.

> **Implementation notes** (both were bugs in the prototype):
> - A range end inherits the leading components it omits: `20:13-14` means 20:13–20:14,
>   not 20:13–chapter 14.
> - Book- and chapter-level keys have no exact row, so they need the prefix index.
>   Falling back to a scan over the 1.47M-row reference table cost **12–25 ms** per
>   range; the prefix index made it sub-microsecond.
> - When building the scope-level candidate mask, project **only** the range-derived
>   tokens. Projecting the whole mask, which may include an entire corpus, cost
>   0.008 → 10.3 ms on `union_ot_and_matt`.

#### A chapter is not always a contiguous positional block

The prefix index gives a chapter's first and last position, and it is tempting to
treat that span *as* the answer. It is not. A tradition orders slugs, not labels, so
a verse whose slug has no counterpart in that tradition gets parked wherever the
order fixture puts it — which can be nowhere near its siblings:

| slug | position in `lxx` order | note |
|---|---:|---|
| `org.jer.46.2` … `org.jer.46.28` | 19,889–19,915 | LXX Jer 26, the Egypt oracle |
| `org.jer.46.1` | **20,610** | MT-only superscription; parked after MT Jer 45:5 |

So under `lxx`, the label prefix `JER 46` spans 722 positions but contains 28 verses.
Slicing the span returned **678 rows for `JER 26` instead of 27** — the whole
intervening block, at 25× the correct payload.

This is a property of the ordering data, not a defect in any one edition: **14
editions** carry this exact discontiguity under `lxx`, and `rahlfs_lxx`/`brenton`
carry the analogous one for `JER 25` under `default`/`bhs`. A sweep of every
(edition, tradition, book, chapter) group found **65** whose positional span far
exceeds its verse count. It only ever surfaced with an LXX-tradition primary, because
that is the only case where the requested labels and the active ordering disagree.

The span must therefore **bound the scan, not define the result**: filter the sliced
rows against the accepted book/chapter prefixes. That is what the SQL branch already
did (`verse_reference[1] IN (…) AND verse_reference[2] = …`), so this restores
parity rather than inventing a rule. Exact references skip the filter — a single
resolved position is already the answer.

---

## 7. Recommended changes, scoped

### Phase 0 — Non-breaking wins on the current stack (~1–2 days)

Independent of everything else, low risk, reversible.

1. **Drop the 3 dead projections on `tokens`** (~108 MiB): `lexeme_lookup`,
   `lexeme_normalized_lookup`, `pos_lookup`. They existed to serve SQL search.
   **Keep `token_id_lookup`** — `/v1/editions/{slug}/tokens/{id}` still selects by
   `(edition, token_id)`. (An earlier draft said "4 projections, 145 MB"; that was
   wrong, and dropping `token_id_lookup` would have regressed the token endpoint.)
2. **Pass `content_json` through as `serde_json::value::RawValue`** in the `/v1/text`
   path. It is currently parsed into a full `Value` DOM and re-serialised; markers are
   only injected on the search path.
3. **Collapse the `/v1/text` round trips.** The per-edition resolve loop is serial and
   can be one `IN` query; delimiters, navigation and ordering are independent and can
   be `tokio::join!`ed. Expect 44–56 ms → 10–15 ms.
4. **Validate edition slugs against `textual_editions`.** `validate_editions` currently
   checks syntax only, so invalid slugs produce misleadingly empty responses.

### Phase 1 — Search index as an offline artifact (~1–2 weeks)

The highest-priority item: the current index is a liability at 1.25M tokens and fatal
at 9M.

**Build** (offline, in CI; ClickHouse is the source):

| file | content | size @1.25M |
|---|---|---:|
| `bitmaps.bin` | token-level postings `(feature, value)`, Frozen roaring | 12.4 MB |
| `scopepost.bin` | scope-level postings `(kind, feature, value)` | 19.7 MB |
| `scopecnt.bin` | per-scope match counts, `u8`, postings order | 10.6 MB |
| `tok2scope.{k}` | token → dense scope id, `u32` | 24 MB |
| `segoff/segdata.{k}` | CSR of contiguous token runs per scope | ~10 MB |
| `spine.csr/off`, `refpos`, `prefix` | positional range resolution (§6.4) | ~23 MB |
| offset tables | key → (offset, len), **binary, not TSV** | ~2 MB |

Total ≈ **103 MB**. Do **not** build the columnar feature arrays or the edition column.

**Query pipeline:**

1. Group identical positive terms into `(term, multiplicity)` — already done today via
   `positive_groups`/`term_signature`.
2. Candidates from scope-level postings (AND per feature, AND across groups).
3. Prune by per-scope match count where the group is single-feature.
4. Intersect a range mask: precomputed scope masks for corpus/book; for explicit
   references, resolve positionally against the primary edition's spine (falling back
   to the corpus default where the primary lacks that corpus) → slug ids → tokens, and
   project **only those** tokens to scopes (§6.4).
5. Subtract inverted terms via **token-level projection** — scope postings are a
   superset and would over-subtract, losing valid hits.
6. Verify surviving candidates: walk segments, greedy accept, Kuhn fallback with
   multiplicity expansion.
7. Short-circuit to `cand.cardinality()` only when provably exact — all groups
   single-feature, multiplicity 1, pairwise disjoint, no inverted terms, and a range
   mask that cannot straddle the scope kind.

**Acceptance:** every case in `scripts/benchmark_search.sh` must match a ClickHouse
ground-truth query, and every fast path must be differentially asserted against the
general matcher. Both of the serious bugs found in this exploration were caught that
way and by nothing else.

### Phase 2 — Hydration as an offline artifact (~1–2 weeks)

| file | content | size |
|---|---|---:|
| `blob.bin` | concatenated content bytes | 131 MB |
| `unit.idx` | `(edition, slug) → [units ordered by offset]` | 509,594 units |
| `spine.rows` | per `(edition, tradition)`: order key, `ref_id`, slug list | 1.47M rows |
| `slug2row.idx` | `(edition, tradition, slug) → spine positions` | reverse index |
| `chapter.idx` | `(edition, tradition, book, chapter) → [start,end)` | 57,837 |
| `refs.bin` | interned reference paths | 40,897 |
| `tokmap.bin` | `[token_id, byte_offset]` per `content_json` unit | 9.6 MB |

At the planned corpus the content blob reaches 1.5–2.5 GB, which is only viable
`mmap`'d. Consider per-unit zstd if disk matters more than latency.

### Phase 3 — ClickHouse becomes build-time only

Once Phases 1 and 2 land, no request path touches ClickHouse. It stays as the
authoring/QA store and the input to the artifact builder. This removes ~1 GB RSS, a
service from the deployment, the concurrency semaphore, and the SQL string-building
that is currently the main injection surface.

---

## 7b. What is the database still for?

Every ClickHouse table referenced from `src/`, and what replaces it:

| endpoint | tables today | after Phases 1–2 |
|---|---|---|
| `/health`, `/v1/corpora` | none (static) | unchanged |
| `/v1/editions` | `textual_editions` (**23 rows**) | static JSON or a tiny artifact |
| `/v1/text` | `ref_ordering`, `ref_lookup`, `ref_text_unit_lookup`, `text_units`, `tradition_ordering_index`, `textual_editions` | hydration + range artifacts |
| `/v1/search` | same, plus `tokens` | search + hydration artifacts |
| `/v1/editions/{slug}/tokens/{id}` | `tokens` | token-detail artifact |
| `/v1/editions/{slug}/notes/{id}` | `footnotes` (23,795 rows, 0.7 MB) | blob + offset table |
| `/v1/lexicons` | `lexicon_entries` DISTINCT | static list (a handful of slugs) |
| `/v1/lexicons/{slug}/entries/{id}` | `lexicon_entries` (57,071 rows, **89 MB HTML**) | blob + offset table |
| token `?include=lexicon` | `lexicon_token_lookup` (1,056,167 rows) | CSR, ~8 MB |
| `/v1/resources` | `reference_resources` (**5 rows**), `resource_*` | static JSON |

**Nothing left in the request path is a query.** Every remaining use is a key → blob or
key → small-list lookup. There is no join, no aggregation, no filter — the two things
that were genuinely analytical (multi-term search and reference ordering) are exactly
what Phases 1–2 compile away.

### Where the bytes actually live

The content is not thrown away — it is **copied out of ClickHouse once, at build time,
into flat files that the server mmaps**. ClickHouse stops being the store at request
time and becomes the compiler input. Every one of these was built and measured:

| data | artifact | size | measured access |
|---|---|---:|---:|
| `content_html` / `content_json` | `blob.bin` + `unit.idx` | 131.4 MB | 0.006–0.055 ms per chapter × 3 editions |
| lexicon entry HTML | `blob.bin` + offset table | 88.9 MB | **0.024 µs** per entry |
| token detail (30 morphology fields + surface) | `tokrow.bin` + dictionaries | 86.0 MB | **0.180 µs** per token |
| token search features | postings, scope postings, counts, segments | ~80 MB | see §4 |
| reference ordering | spine CSR, refpos, prefix | ~23 MB | 0.0007 ms per range |
| footnotes | blob + offset table | ~2 MB | not built; identical shape |

**≈ 410 MB of artifacts**, all `mmap`'d and demand-paged.

The response bytes a client receives are literal slices of `blob.bin`. Nothing is
reconstructed, re-serialised, or queried — for `/v1/text` the JSON is copied out
verbatim, and for search the hot/warm markers are spliced in at precomputed byte
offsets (§4.7).

#### Token detail is row-oriented

`/v1/editions/{slug}/tokens/{id}` does `SELECT *` and returns the whole row, so the
artifact is **row-oriented**: one contiguous 72-byte record per token (30 × `u16`
interned field ids + `u32` surface, slug, verse). Fetching one token touches one or two
cache lines instead of 30 separate columns.

`token_id` is dense `0..n-1` within each edition and `token_uuid` is dense globally, so
`(edition, token_id) → row` is arithmetic — `base[edition] + token_id` — with no hash
and no search.

| | |
|---|---:|
| artifact | 86.0 MB (1,252,957 × 72 B) |
| lookup, incl. materialising 7.7 field name→value pairs | **0.180 µs** |
| resident | 33.3 MB (16.0 anon dictionaries + 16.9 file) |
| live server today, same endpoint | **~12.7 ms** |

The record is fixed-width and mostly zero — Greek tokens carry no Hebrew fields and
vice versa — so 86 MB is generous. Per-edition field subsets or bit-packing would
shrink it, but it is `mmap`'d and only touched pages are resident, so this was not
worth optimising.

> This is the same columnar-vs-row tension noted in §5: per-token **columnar** arrays
> were rejected for search (0–10% gain) and per-token **row** records are right here.
> The access patterns are opposite — search reads one field across millions of tokens,
> token detail reads every field of one token.

### Measured: key → blob lookup

500 random lexicon entries fetched by `(lexicon_slug, entry_id)`, ext4, page cache
evicted:

| approach | per lookup | resident | notes |
|---|---:|---:|---|
| **mmap blob + offset table** | **0.024 µs** | **6.7 MB** | 88.9 MB blob, 14 ms to load the offset table |
| DuckDB, indexed table | ~542 µs | — | marginal cost, startup excluded (13 ms) |
| DuckDB over Parquet directly | ~44,700 µs | — | rescans row groups per query |

The DuckDB figures come from the CLI, which parses and plans every statement; an
in-process client with prepared statements would be substantially faster, so treat
542 µs as an upper bound. The conclusion does not depend on the exact number — even an
optimistic 10 µs is ~400× an array index, for a workload with no query in it.

Parquet is the wrong *serving* format for this: it is columnar and row-group oriented,
so a point lookup decodes far more than it returns. It remains a good **interchange**
format for feeding the artifact builder.

### Recommendation

- **Serving: no database.** The same artifact pattern already covers the remaining
  endpoints, and they are simpler than search or hydration — a blob, an offset table,
  and for `lexicon_token_lookup` a CSR. Estimated additional artifacts: ~90 MB for the
  lexicon blob, ~8 MB for token→entry, ~2 MB for footnotes, ~50 MB for token detail
  (columnar interned morphology plus surface/gloss blobs).
- **Build and QA: keep a database, and DuckDB is the simpler choice.** Corpus ingestion,
  consistency checks and ad-hoc exploration are genuinely analytical and benefit from
  SQL. DuckDB reads Parquet directly, needs no server, and removes ~1 GB of resident
  memory and one deployment component. ClickHouse's advantages — distribution,
  concurrency, streaming ingest — are not being used here.

So the honest answer to "is DuckDB enough?" is that it is *more* than enough, because
after the redesign the serving path has no queries at all. The simplification worth
having is not a smaller database but **no database at request time**, with DuckDB as
the build-time tool.

> One caveat: token *detail* (`/v1/editions/{slug}/tokens/{id}`) wants per-token
> columnar morphology — the same structure I measured and **rejected** for search
> (§5), where it bought 0–10%. For O(1) single-token field access it is the right
> shape. The two conclusions are consistent because the access patterns differ.

---

## 8. Open questions

1. **Reference numbering ambiguity** (§6.2) — does a reference carry its tradition, or
   does the primary edition define it?
2. **Corpus defaults** (§6.4) — the fallback table is derived from `spine_edition`
   rather than stored. Confirm it, or add an explicit corpus → default-edition table.
3. **`expected_empty` fixtures** (§3) — regenerate; the current values encode the old
   edition-scoping assumption.
4. **`hebrew_gnp_parallel`, 4.3 ms** — the slowest case that counts cannot help (three
   single-feature groups, all multiplicity 1). Precomputed threshold bitmaps are the
   candidate fix (§5).
5. **`sentence_hebrew_gender_number`, 9.2 ms** — slowest overall. Its first term is a
   feature *conjunction* `(gender=masc, number=sg)`, so it gets neither counts nor an
   exact candidate set. Postings on common feature *pairs* would fix it, at a storage
   cost not yet measured.
6. **Non-versified corpora.** Rabbinic literature and the DSS fit book/chapter/verse
   poorly. The `text_unit_slug` + spine-position design is agnostic to this, but the
   reference *model* should be settled before an artifact format is frozen.

---

## 9. Provenance

Prototype sources live in the session scratchpad, not in this repo:

| file | purpose |
|---|---|
| `build2.rs` | search index builder (postings, scope postings, counts, segments) |
| `bench4.rs` | full sweep, corrected edition semantics |
| `bench5.rs` | full sweep, + slug-resolved chapter ranges |
| `profile_sc.rs` | set-cover phase profile, variants A–E with cross-assertions |
| `diag.rs`, `diag2.rs` | parallel-scope and multiplicity bottleneck diagnostics |
| `build_hyd2.rs` | hydration index builder (units-by-offset, spine rows, reverse index) |
| `verify_hyd.rs` | Psalm 51 multi-primary and heading-passthrough verification |
| `build_range.rs` / `bench_range.rs` | positional range index + per-corpus fallback |
| `bench_kv.rs` | lexicon key→blob lookup vs DuckDB/Parquet |
| `tokdetail.rs` | row-oriented token-detail artifact |

**Range resolution is now implemented and verified** (`bench5.rs`, `build2.rs`): the
affected cases match ClickHouse ground truth, including the three-primary Psalm 51
demonstration.

**Not verified:** hydration latency was measured against the v1 structure, before the
headings and display-ref corrections; v2 adds one indirection per row and has not been
re-benchmarked. Prototype `RssAnon` figures (23–46 MB) are TSV-parsed `HashMap`s in the
benchmark loaders, not the design's cost — binary mmap'd tables take those to near zero.
