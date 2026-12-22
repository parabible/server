# Parabible API server

The server behind [Parabible](https://parabible.com): biblical texts in their
original languages and in translation, side by side, with the parsing of every
word, lexicon entries, and searches over morphology, syntax and word
alignment. It answers the `/v1` REST API the Parabible apps are built on.

It is written in Rust (axum) and has no database. Everything it serves is read
from a directory of compiled, memory-mapped files, the *artifacts*: a passage
is a slice of a file, a search term is a bitmap. [DESIGN.md](DESIGN.md)
explains how it works and why.

## Running it

You need Rust 1.84 or later and a set of artifacts.

The pipeline that compiles the artifacts from their sources is not public yet.
In its place there is a **sample**: the Hebrew Bible (BHSA), the SBL Greek New
Testament and the Berean Standard Bible, with three lexicons, about 550 MB
unpacked. Download `parabible-sample-artifacts.tar.zst` from this repository's
releases, then:

```sh
tar --zstd -xf parabible-sample-artifacts.tar.zst
ARTIFACT_DIR=$PWD/artifacts-sample cargo run --release
```

The server listens on port 3000. Interactive documentation of every endpoint
is at <http://localhost:3000/swagger-ui>, and a first request might be:

```sh
curl 'http://localhost:3000/v1/text?ref=JHN%201&editions=bible.sblgnt,bible.bsb'
```

The sample's texts and lexicons each have their own licence, some of them
non-commercial; `NOTICE.md` inside the archive lists them. A few of the
documentation's sample requests name texts the sample does not have (the
Septuagint, the NET) and answer 400 there.

### Settings

Read from the environment, or from a `.env` file ([.env.example](.env.example)):

| Variable | Default | |
|---|---|---|
| `ARTIFACT_DIR` | `/artifacts` | The artifacts to serve. The server will not start without them. |
| `HOST`, `PORT` | `0.0.0.0`, `3000` | Where to listen. |
| `COMPUTE_PERMITS` | the cores available | Requests' work that may run at once; half of it may be heavy work. |
| `REQUEST_TIMEOUT_SECS` | `8` | The longest a request may take. |
| `ANALYTICS_DB` | unset | A SQLite file for the apps' usage events; unset, they are discarded. See [PRIVACY.md](PRIVACY.md). |
| `RUST_LOG` | `info,tower_http=debug` | Log filter. |

### Docker

The [Dockerfile](Dockerfile) builds the image production runs, with the
`production` profile (link-time optimization: a slower build, a faster
server). Mount the artifacts at `/artifacts`.

## Tests

```sh
cargo test                                  # the server
cargo test -p parabible-search-index        # the search engine on its own
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

Many of the server's tests check it against real artifacts. They look for
them in `PB3_ARTIFACT_DIR`, and **without artifacts those tests pass without
checking anything**, so point it at a set before trusting a green run:

```sh
PB3_ARTIFACT_DIR=$PWD/artifacts-sample PB3_PARTIAL_ARTIFACTS=1 \
  cargo test --release -- --test-threads=2
```

`PB3_PARTIAL_ARTIFACTS` says the artifacts are only a part of the library,
as the sample is: a check that names a text they lack is then skipped (run
with `--nocapture` to see which). Without it nothing is skipped, which is
how to test a full build, where a missing text is a fault. CI runs the
tests this way against the sample. The search engine's own tests
(`crates/search-index`) build small artifact directories for themselves and
need nothing.

## Where things are

| | |
|---|---|
| `src/api/` | Routes, handlers, the OpenAPI document, request isolation and caching |
| `src/services/` | What each endpoint does |
| `src/artifacts/` | Readers of the mapped files |
| `crates/search-index/` | The search engine: tokens, scopes and postings, nothing else |
| `src/preview/` | Link-preview cards |
| [DESIGN.md](DESIGN.md) | The design as it stands |
| [IMPLEMENTATION.md](IMPLEMENTATION.md), [INDEX_REDESIGN.md](INDEX_REDESIGN.md), [MIGRATION_PLAN.md](MIGRATION_PLAN.md) | History: how the server was first built on ClickHouse, and the move away from it |

## Contributing

Bug reports and questions are welcome as issues. Before a pull request can be
merged its author will be asked to sign a contributor licence agreement, so
that the project's licensing stays in one pair of hands. That agreement is not
written yet, so please open an issue before starting anything substantial.

## Privacy

[PRIVACY.md](PRIVACY.md) says what the server records about the people who
use it.

## Licence

The server's code is free software under the GNU Affero General Public
License, version 3 ([LICENSE](LICENSE)). In particular, if you run a modified
version as a service, the people who use that service are entitled to its
source.

That licence covers the code only:

- The texts and lexicons the server reads belong to their publishers and keep
  their own terms. Each edition's are in the `license` field of
  `/v1/editions`.
- The fonts drawn on preview cards, in `src/preview/assets/`, keep theirs:
  Ubuntu under the Ubuntu Font Licence (`UFL.txt`), and SBL BibLit under its
  own licence (`SBL_BLit.LICENSE.txt`), which allows non-commercial use only.
