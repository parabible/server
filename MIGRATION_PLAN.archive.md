# Migration Plan — from ClickHouse image to compiled artifacts

> **Archived migration plan.** The server migration is complete.
> See [DESIGN.md](DESIGN.md) for the current architecture.

Companion to [INDEX_REDESIGN.archive.md](INDEX_REDESIGN.archive.md), which holds the measurements and
the artifact designs. This document covers **how to get there** across four places:

| target | what changes |
|---|---|
| `server/` (this repo) | serve from mmap'd artifacts; ClickHouse client removed from the request path |
| `data3/` | new compile step producing artifacts; ClickHouse becomes optional |
| `../docker-compose*.yml` | drop the `clickhouse` service; mount an artifact volume |
| `../deploy.sh` | ship a small image + a versioned data artifact instead of two large images |

Status: **server side complete (2026-10-21).** Every endpoint serves from the
artifacts, and the server no longer contains any ClickHouse code: the client,
the SQL fallbacks, the `CLICKHOUSE_*` settings and the in-memory search index
built from database exports are gone, and `ARTIFACT_DIR` (default `/artifacts`)
is required. `data3` still loads ClickHouse in `master_ingest.py` unless
`PB3_SKIP_CLICKHOUSE=1`, and `../docker-compose.yml` / `../deploy.sh` still
describe the ClickHouse stack; `../docker-compose.artifacts*.yml` and
`../deploy.artifacts.sh` do not. See §9c. The rest of this document is the plan
as written, and its "current state" figures describe the ClickHouse deployment.

---

## 1. Current state (measured)

```
builders/*/build.py ──► builders/*/output/data.db ──► master_ingest.py ──► ClickHouse ──► pb3-full.tar.zst
                        (SQLite, 593.7 MB, 26 files)                                      (736 MB)
```

| artifact | size |
|---|---:|
| `data3/pb3-full.tar.zst` (ClickHouse + baked data) | **736 MB** |
| `builders/*/output/data.db` (SQLite artefacts) | **593.7 MB** across 26 files |
| `server/parabible-server.tar.zst` | 13 MB |
| clickhouse-server RSS at runtime | **1,006 MB** (compose limit 2 G, reservation 1 G) |

Deployment today streams **both** images over SSH on every release and force-updates
two Swarm services.

### The seam already exists

`data3` is already a **two-step pipeline**: builders emit standardised SQLite
artefacts, and `master_ingest.py` loads them into ClickHouse. That intermediate
representation is the natural place to cut. Nothing about the 26 builders needs to
change.

```
builders/*/build.py ──► builders/*/output/data.db ──► compile ──► artifacts/  ──► shipped as data
                        (unchanged)                   (new)       (~410 MB)
```

---

## 2. Choosing the IR: keep SQLite

The question was whether CSV, Parquet or SQLite is the better intermediate. **SQLite
already is the IR, and it is the right one — do not change it.**

| candidate | verdict |
|---|---|
| **SQLite** (today) | **Keep.** Single file per edition, zero-dependency, random access, already produced by all 26 builders, already the QA surface. The compiler needs point lookups and joins (master-ref alignment, spine ordering, slug resolution) — exactly what SQLite is good at. Mature Rust bindings (`rusqlite`). |
| Parquet | Wrong shape for the compiler. Columnar and scan-oriented; the compile step does joins and point lookups. Measured elsewhere: point lookups over Parquet cost ~44 ms each. Worth adding as an **optional export** for analytics/QA, not as the pipeline IR. |
| CSV | Loses types and nesting, needs escaping rules for HTML/JSON payloads, no random access. A regression from where the pipeline already is. |

So the IR stays. What gets replaced is everything **downstream** of it: `master_ingest.py`
→ ClickHouse → Docker image becomes `compile` → artifact directory.

> DuckDB is worth adopting for **QA and exploration**, not as the IR. It reads SQLite
> directly (`sqlite_scanner`) and Parquet natively, so it can query the artefacts
> in place without an ingest step or a server.

---

## 3. Target architecture

```
data3 (build host / CI)                          production
─────────────────────────                        ─────────────
builders/*/build.py
        │
        ▼
builders/*/output/data.db  ──► pb3-compile ──►  artifacts/          ──► bind-mounted read-only
   (SQLite IR, unchanged)                        ├── MANIFEST.json        │
                                                 ├── search/*.bin        │
                                                 ├── hydration/*.bin     ▼
                                                 ├── range/*.bin      parabible-server
                                                 ├── lexicon/*.bin    (mmaps them; no DB)
                                                 └── tokens/*.bin
```

Artifact inventory and measured access costs are in
[INDEX_REDESIGN.archive.md §7b](INDEX_REDESIGN.archive.md); the totals are ~410 MB uncompressed, and
every endpoint is a key→blob or array lookup.

---

## 4. `data3/` — the compile step

### 4.1 New: `pb3-compile`

A single binary (Rust, in `data3/compile/`) that reads the SQLite artefacts and writes
the artifact directory. It replaces the ClickHouse leg of `master_ingest.py` — but
**not** the normalisation logic in it, which is substantial and should be preserved.

`master_ingest.py` currently does two jobs that must be separated:

1. **Normalisation / derivation** — legacy row conversion, slug construction, ref-path
   handling, superscription rules, `ref_ordering` and `ref_text_unit_lookup`
   derivation, corpus ranking, tradition ordering. This is domain logic and is the
   valuable part.
2. **Loading into ClickHouse** — the part to delete.

**Recommendation:** keep (1) in Python and have it write its derived tables back into a
single consolidated SQLite file (`build/parabible.db`), then let `pb3-compile` read
only that. This keeps the Python domain logic where it is, gives the compiler one
well-defined input, and makes the derived tables inspectable — which they are not
today, since they only ever existed inside ClickHouse.

```
builders/*/output/data.db  ──► master_ingest.py (normalise only)  ──► build/parabible.db
                                                                            │
                                                                            ▼
                                                                      pb3-compile
                                                                            │
                                                                            ▼
                                                                       artifacts/
```

### 4.2 Compiler stages

Each stage is independently testable and corresponds to a prototype already built
and benchmarked (see [INDEX_REDESIGN.archive.md §9](INDEX_REDESIGN.archive.md)):

| stage | output | prototype |
|---|---|---|
| dictionaries | slug, ref-path, feature-value, surface interning | all builders |
| search | postings, scope postings, match counts, segments, tok2scope | `build2.rs` |
| range | spine CSR, refpos, prefix, book→corpus, corpus defaults | `build_range.rs` |
| hydration | content blob, unit index (offset-ordered), spine rows, reverse index, token offsets | `build_hyd2.rs` |
| lexicon | entry blob + offsets, token→entry CSR, lexeme lookup | `bench_kv.rs` |
| tokens | row-oriented detail records + dictionaries | `tokdetail.rs` |
| notes | footnote blob + offsets | not built (same shape) |

**Critical:** every stage must use **one shared dictionary set**. The prototypes each
built their own slug ids, which is fine in isolation but wrong in production — parallel
scope ids must equal slug ids for the range→token conversion to work.

### 4.3 Export chunking

Pulling all 1.25 M token rows in a single query **OOM'd ClickHouse at its 1.5 GB
limit** during prototyping; it needed per-edition chunking with `max_threads 1`. The
compiler reads SQLite rather than ClickHouse so this specific failure goes away, but
the lesson stands: stream per edition, do not materialise whole tables.

### 4.4 Build-time validation

The compile step is the right place for the checks that currently do not exist:

- Every `(edition, token_id)` dense in `0..n-1` (relied on for O(1) token lookup).
- Every `text_unit_slug` referenced by a spine row exists in the unit index.
- Corpus and book labels agree across editions for each slug (measured: 0 disagreements
  today — this is an invariant worth enforcing, since range masks depend on it).
- Feature-value dictionaries fit in `u16` (measured max 25,146 — enforce, do not assume).
- Fail the build on violation rather than shipping a subtly wrong artifact.

### 4.5 `MANIFEST.json`

```json
{
  "schema_version": 3,
  "built_at": "2026-08-14T10:00:00Z",
  "source_hash": "<hash of all builders/*/output/data.db>",
  "editions": ["bible.bhsa", "..."],
  "corpus_defaults": { "ot": ["bible.bsb", "default"], "...": [] },
  "files": { "search/postings.bin": {"bytes": 12400000, "sha256": "..."} }
}
```

The server validates `schema_version` at boot and refuses to start on mismatch. This
is what makes independent versioning of code and data safe.

---

## 5. `server/` — serving changes

1. **`AppState`**: replace `DbClient` with an `Artifacts` struct holding the mmaps.
   Drop the `tokio::sync::Semaphore` — there is no longer a backend to protect.
2. **Services**: `search_service`, `text_service`, `lexicon_service`, `resource_service`,
   `edition_service` lose their SQL and become index readers. `text_service.rs` (1,773
   lines, most of it SQL construction and ordering fix-ups) shrinks substantially.
3. **Delete** `db/client.rs`, the `clickhouse` dependency, and `validation::escape_sql_string`
   (the main injection surface disappears with it).
4. **Config**: `CLICKHOUSE_*` → `ARTIFACT_DIR` (default `/artifacts`).
5. **Startup**: mmap + verify manifest. Optionally `MADV_WILLNEED` to prefault — cheap
   insurance, and it matters more on network-backed storage than the local NVMe these
   benchmarks used.
6. **`/health`**: report `schema_version` and `source_hash` so a mismatched artifact
   mount is visible rather than mysterious.

### Semantics that change with this work

Both are behavioural changes, not refactors, and need fixture updates:

- **Requested editions are display-only** — search runs over all editions, and parallel
  scope may match across editions. Two `expected_empty` fixtures in
  `scripts/benchmark_search.sh` become non-empty (890 and 1,862).
- **Range resolution is positional**, with per-corpus fallback defaulting to the ENG
  versification. See [INDEX_REDESIGN.archive.md §6.4](INDEX_REDESIGN.archive.md).

`scripts/benchmark_search.sh` should be regenerated with `UPDATE_EXPECTED=1` **only
after** the new results are checked against ClickHouse ground truth — the fixture is a
semantic guard and blindly refreshing it would defeat its purpose.

---

## 6. `../docker-compose*.yml`

```yaml
  # DELETE the entire clickhouse service (2 G limit, 1 G reservation, ~1,006 MB RSS)

  api:
    image: parabible-server:latest
    environment:
      - ARTIFACT_DIR=/artifacts
    volumes:
      - parabible-artifacts:/artifacts:ro
    deploy:
      resources:
        limits:
          memory: 1G        # was 512M — see note
          cpus: '2'

volumes:
  parabible-artifacts:
    external: true          # populated by deploy.sh, not by the image
```

Also drop `depends_on: clickhouse` and its healthcheck gate; the api can start
immediately, since mmap has no warm-up (measured cold open: 0.6–16 ms, versus the
current 9.6 s index build on first request).

> **Memory limit note.** Under cgroup v2, page cache for mapped files counts toward
> `memory.current`, but it is reclaimable — the container will evict rather than OOM.
> Raising the limit from 512 M to ~1 G keeps the ~410 MB working set resident instead
> of thrashing. Net across the stack this is still a **~1.5 G reduction**, since the
> 2 G ClickHouse service disappears.

**Multi-replica bonus:** artifacts are read-only and mmap'd, so replicas on one host
share page cache. Scaling the api no longer multiplies data memory.

---

## 7. `../deploy.sh`

### Bug to fix first

```bash
"$SCRIPT_DIR/data/package_release.sh"          # builds from data/
DATA_IMAGE="$SCRIPT_DIR/data3/pb3-full.tar.zst" # ships from data3/
```

`data/` and `data3/` are **different directories with different scripts** (verified:
`diff` reports they differ). The deploy either rebuilds the wrong pipeline or ships a
stale tarball. Worth fixing regardless of this migration.

### New shape

Data and code decouple. Most releases will ship only one of them.

```bash
# 1. Build server image (small, changes often)
"$SCRIPT_DIR/server/package-release.sh"        # ~13 MB

# 2. Build artifacts (large, changes rarely) — skip if source hash unchanged
"$SCRIPT_DIR/data3/package_artifacts.sh"       # -> data3/artifacts.tar.zst

# 3. Ship
#    - always: docker load the server image (13 MB)
#    - only when the manifest hash changed: rsync artifacts to the host,
#      extract into a staging dir, atomically swap the volume path

# 4. Update the api service
```

**Ship artifacts as a tarball into a named volume, not baked into an image.** Baking
means a 400 MB image rebuild for a one-line server change, and vice versa. A volume
also lets you keep the previous artifact set on disk for instant rollback.

Use `rsync` rather than `docker load` for the data leg: artifact files are large and
mostly unchanged between builds, so delta transfer is a real saving.

### Rollout and rollback

Artifacts are immutable and versioned by `source_hash`:

```
/srv/parabible/artifacts/<source_hash>/...
/srv/parabible/artifacts/current -> <source_hash>     # symlink swap
```

Rollback is repointing the symlink and restarting the api — seconds, no rebuild. Keep
the last two or three sets.

---

## 8. Sequencing

Each phase is independently shippable and independently revertable.

| phase | scope | risk | outcome |
|---|---|---|---|
| **0** | Fix the `data/` vs `data3/` deploy bug. Drop the 3 dead `tokens` projections (~108 MiB). Pass `content_json` through as `RawValue`. Overlap `/v1/text` round trips. | low | **done** — `/v1/text` ~2× faster, no semantic change |
| **1** | `master_ingest.py` also writes `build/parabible.db`. ClickHouse still loaded from it. | low | **done** — derived tables inspectable; `PB3_SKIP_CLICKHOUSE=1` builds the mirror alone |
| **2a** | `pb3-compile` builds search + range artifacts from the mirror. | medium | **done** — 196.7 MB in 23.7 s, verified against ClickHouse |
| **2b** | Server reads those artifacts behind a feature flag; ClickHouse still serves hydration. | medium | search off ClickHouse; 798 MB heap → ~15 MB mmap; **both semantic changes land here** |
| **3** | Compile hydration, lexicon, tokens, notes. Server fully off ClickHouse. | medium | no DB in the request path |
| **4** | Remove `clickhouse` from compose; rework `deploy.sh` to ship artifacts; delete the ClickHouse client from the server. | low | 736 MB image → ~150 MB artifact tarball; ~1.5 G RAM freed |
| **5** | Optional: replace ClickHouse with DuckDB in `data3` for QA/exploration. | low | one fewer service to run locally |

Phase 2 is the one to be careful with — it carries both semantic changes. Run the old
and new paths side by side and diff results across the full benchmark suite before
switching.

---

## 9. Open decisions

1. **Corpus-default table.** Derived from `spine_edition` in the prototype
   (ENG > LXX > ORG). Should be explicit configuration. All 13 ENG editions resolve
   identically (0 disagreements across 31,229 labels), so the choice among them is a
   deployment detail — but it should still be written down rather than inferred.
2. **Reference ambiguity.** `PSA 51` means different content depending on whose
   numbering it is in. Either references carry a tradition, or the primary edition
   defines it and the API documents that.
3. **Artifact distribution.** Tarball + rsync is proposed. An OCI artifact or object
   storage would suit a multi-host swarm better; with one deployment host, rsync is
   simpler.
4. **Compression.** ~410 MB uncompressed. Per-unit zstd on the content and lexicon
   blobs would cut disk substantially at some latency cost — worth measuring, but not
   before the uncompressed version works.
5. **Does `data3` still need ClickHouse at all?** After phase 3 nothing reads it. Keep
   it only if it earns its place for QA; DuckDB over the SQLite artefacts likely covers
   that with far less weight.

---

## 9b. Phase 0 outcome (measured)

| request | before | after |
|---|---:|---:|
| `/v1/text?ref=GEN 1` × 3 editions | 79.7 ms | **40.2 ms** |
| `/v1/text?ref=PSA 119` × 3 editions | 96.1 ms | **59.5 ms** |
| `/v1/text?ref=MAT 5` × 3 editions | 78.4 ms | **47.5 ms** |

All nine probe responses are **semantically identical** to the previous build (verified
by parsed-JSON comparison across `/v1/text`, `/v1/search` and token endpoints); 31 unit
tests pass.

Two honest consequences:

1. **The query count is unchanged (10 per `/v1/text`).** The win comes from overlapping
   independent round trips, not removing them. Removing them is Phase 3.
2. **`/v1/text` payloads grew 6.5–10.3%.** Passing `content_json` through verbatim
   preserves the source formatting, and **all 63,762 stored fragments contain `", "`
   spacing**. The previous code hid this by rebuilding a `Value` (which also alphabetised
   keys — key order now follows the source). The fix belongs at build time: emit minified
   JSON from the builders. Until then this trades ~8% bytes for ~2× latency.

> Byte-for-byte response compatibility is therefore **not** preserved, though JSON
> semantics are. Any client depending on key order or exact bytes would notice.

## 9c. Implementation status

| phase | state | evidence |
|---|---|---|
| 0 | **done** | `/v1/text` ~2× faster; 9 probe responses semantically identical; 31 tests pass |
| 1 | **done** | mirror is 920.9 MB; `text_units` 509,594, `tokens` 1,252,957, `ref_ordering` 1,466,550 and `ref_text_unit_lookup` 1,466,706 all match ClickHouse exactly |
| 2a | **done** | 196.7 MB of artifacts in 23.7 s; five single-term scope counts and eight range resolutions match ClickHouse |
| 2b | **done** for `/v1/text` | reference resolution, next-slot, navigation and display verses all read the spine; 1,096-comparison rotation matrix clean across all three traditions |
| 2b (search) | **done** | index maps the artifacts: build 9,955 ms -> 190 ms, RSS 834 MB -> 195 MB (124 MB anon); 76-comparison search differential clean |
| 3 | **done** | hydration, lexicon, token and notes artifacts; every endpoint answers with no database reachable |
| 4 (server) | **done** 2026-10-21 | ClickHouse client, SQL fallbacks and the in-memory search index removed; 3,324-request differential against the previous build identical but for the OpenAPI error labels |
| 4 (deploy) | partly | `../deploy.artifacts.sh` and `../docker-compose.artifacts*.yml` ship artifacts; the ClickHouse compose and deploy files remain |

### Building the artifacts today

```bash
cd data3
PB3_SKIP_CLICKHOUSE=1 python3 master_ingest.py        # -> build/parabible.db (920.9 MB)
./compile/target/release/pb3-compile \
    --input build/parabible.db --output build/artifacts
./compile/target/release/verify --artifacts build/artifacts
```

`PB3_SKIP_CLICKHOUSE=1` writes nothing to ClickHouse, so the mirror and artifacts
can be produced without a running server and without disturbing an existing
database.

### Notes from implementing 2a

- The compiler discovers feature columns from the mirror's `tokens` schema — **30
  features**, not the 8 the prototypes indexed. That is why the artifacts are
  196.7 MB rather than the ~80 MB estimated in §7: the estimate was based on the
  prototype's feature subset, and every feature is now searchable.
- Scope counts match the prototypes exactly (phrase 327,993 / clause 122,559 /
  sentence 71,727 / verse 63,734 / parallel 39,376).
- `lexicon_entries` in the mirror (59,670) exceeds the running ClickHouse
  instance (57,071), as do `lexicon_lexeme_lookup` and `lexicon_anchors`. The
  mirror reflects the **current** builder outputs; the deployed image is from an
  older ingest. Worth confirming before treating the deployed lexicon as current.

## 9d. `/v1/text` after Phase 2b

| request (3 editions) | before all this work | now |
|---|---:|---:|
| `EXO 20:13-15` | ~120 ms | **12.4 ms cold** |
| `MAT 5:1-10` | 31.7 ms | **13.6 ms** |
| `GEN 1` | 27.4 ms | **15.8 ms** |
| `PSA 119` | 47.1 ms | **27.1 ms** |

ClickHouse queries per request: **16 → 2** (slug overlap and the text_units
fetch, both of which Phase 3 removes). Server RSS with artifacts loaded: 40 MB.

### Verification: rotate the primary edition

The primary selects the ordering tradition, so a fixed primary hides
cross-tradition bugs. The matrix runs 30 references x 7 edition pools, rotating
so every edition takes a turn as primary — **670 compared 200-responses, zero
content differences** (198 bhs, 332 default, 140 lxx).

It found two real bugs that single-primary testing had missed:

1. **Ranges bounded by position were wrong for `bible.brenton`**, which carries
   LXX labels while being read under the `default` tradition, so `EXO 20:13` sits
   at a later position than `EXO 20:15`. Ranges are now bounded by `verse_id`, as
   the SQL does.
2. **The display window ran off the end of the spine** when the driver had
   nothing after the requested range, sweeping in every later slot from the other
   display editions. `MAL 3:24` with bhsa+net returned **1.8 MB containing the
   entire New Testament**; `REV 22` with an LXX edition alongside returned 7 MB.
   This affected the ClickHouse path too, so it is a fix rather than a port.

### Matrix, second run: 43 references x 8 pools

Extended with Jeremiah (the region of the brenton repair) and the spanning-verse
books, and re-run against same-vintage data on both sides: **1,096 compared
200-responses, zero content differences** (289 bhs, 397 default, 410 lxx).

It found one further real bug, again only reachable with an LXX-tradition primary:

3. **A chapter resolved to its positional span, but a chapter is not always
   contiguous.** `org.jer.46.1` is an MT-only superscription with no LXX
   counterpart, so the `lxx` order parks it 722 positions from `org.jer.46.2`.
   Slicing the span returned **678 rows for `JER 26` instead of 27**. The span now
   bounds the scan and the rows are filtered by label prefix, matching the SQL.
   65 (edition, tradition, book, chapter) groups have this shape; it is a property
   of the ordering fixtures, not of any one edition. See INDEX_REDESIGN §6.4.

### Resolved

- **Spanning verses no longer emit one label per covered verse.** The three
  `dan_og` rows sharing `(edition, verse_id)` 449 were the visible symptom of an
  import that expanded `SUS 60-62` into three references against one text unit.
  A unit now carries exactly one label with the span in its verse component —
  `["SUS","1","60-62"]` — on its existing slug, so `(edition, verse_id)` is unique
  again (11 multi-label units → 0) and slug assignment, and therefore
  parallel-scope search, is unchanged. `SUS 1:61` no longer resolves standalone.

### Still worth following up

- **ClickHouse logs `MEMORY_LIMIT` errors under burst load** (its container is
  capped at 1.5 GB), surfacing as intermittent 500s during matrix runs — 2 of the
  1,096 comparisons, both passing on retry. The artifact-backed path is less
  exposed simply because it issues fewer queries.
- **`verify` drifts from the compiler.** It had silently reported zero slugs for
  every range probe since the refpos redesign, because it still read the removed
  `refpos.idx` and a 5-column `spine.meta`. It duplicates the server's range
  resolution rather than exercising it, so it will drift again; the rotation
  matrix is the load-bearing check.

## 10. What this buys

| | before | after |
|---|---:|---:|
| shipped data | 736 MB image | ~150 MB tarball (est., ~410 MB on disk) |
| services in the stack | 2 (+ observability) | 1 (+ observability) |
| runtime RAM (data tier) | ~1,006 MB ClickHouse + 798 MB index heap | ~410 MB file-backed, shared, evictable |
| cold start | 9.6 s index build on first search | 0.6–16 ms mmap |
| `/v1/text` | 44–56 ms | 0.006–0.055 ms warm |
| search (19 of 24 cases) | 14–98 ms | < 1 ms |
| token detail | ~12.7 ms | 0.180 µs |
| rollback | rebuild + reload two images | symlink swap |

The through-line: the pipeline already had the right seam. This plan keeps the 26
builders and the SQLite IR untouched, replaces the load-into-a-database step with a
compile-to-files step, and lets the server read the files directly.
