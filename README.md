# Parabible API server

The server behind [Parabible](https://parabible.com): biblical texts in their
original languages and in translation, side by side, with the parsing of every
word, lexicon entries, and searches over morphology, syntax and word
alignment. It answers the `/v1` REST API the Parabible apps are built on.

The server uses Rust and axum. Reading and searching need only a directory
of compiled, memory-mapped files, the *artifacts*. A passage is a slice of
a file and a search term is a bitmap. An optional SQLite database holds
usage events. [DESIGN.md](DESIGN.md) explains how it works and why.

## Running it

The server needs a set of artifacts. The compiler is still private. The
sample includes the Hebrew Bible (BHSA), SBL Greek New Testament, Berean
Standard Bible and three lexicons, about 550 MB unpacked.

### Get the sample

Check the [sample licences](https://github.com/parabible/artifacts/blob/sample-v1/NOTICE.md)
before use. Some texts and lexicons have non-commercial terms.

From the server checkout, download and unpack
[sample-v1](https://github.com/parabible/artifacts/releases/tag/sample-v1).
The installer uses Bash, curl, sha256sum, GNU tar and zstd.

```sh
./scripts/unpack_sample.sh
```

If you already have the archive, pass its path instead.

```sh
./scripts/unpack_sample.sh /path/to/parabible-sample-artifacts.tar.zst
```

The script verifies the pinned SHA-256 before extracting into
`artifacts-sample/` and checks the expected editions and lexicons. Use
only trusted artifacts. Stop the server before replacing mapped files.

### Run with Rust

Install Rust 1.100 or later and a C/C++ build toolchain. Swagger UI is
included in the locked Cargo dependencies.

```sh
HOST=127.0.0.1 ARTIFACT_DIR="$PWD/artifacts-sample" cargo run --release --locked
```

### Run with Docker

The [Dockerfile](Dockerfile) uses the production profile with link-time
optimization. From the checkout with the sample unpacked, run

```sh
docker build -t parabible-server:local .
docker run --rm -p 127.0.0.1:3000:3000 \
  --mount "type=bind,src=$PWD/artifacts-sample,dst=/artifacts,readonly" \
  parabible-server:local
```

The container runs as a nonroot user. Its artifact directory and files
must be readable by that user. It does not need a writable data mount
unless you enable analytics.

### Try the API

Once the startup log says the server is listening, open
[Swagger UI](http://localhost:3000/swagger-ui) on port 3000. It documents
the public reading, search and reference endpoints. Preview
images and the apps’ usage-event endpoint are intentionally omitted.
Try this request in a second terminal.

```sh
curl 'http://localhost:3000/v1/text?ref=JHN%201&editions=bible.sblgnt,bible.bsb'
```

Requests for texts outside the sample, such as the Septuagint or the NET
in some Swagger examples, return HTTP 400.

### Settings

Process settings take precedence over a local `.env` file. See [.env.example](.env.example).

| Variable | Default | |
|---|---|---|
| `ARTIFACT_DIR` | `/artifacts` | The artifacts to serve. The server will not start without them. |
| `HOST`, `PORT` | `0.0.0.0`, `3000` | Where to listen. |
| `PREVIEW_FONT` | `assets/fonts/SBL_BLit.ttf` | The Hebrew and Greek font of link-preview cards. Without it the server runs and every card is the fixed one. |
| `COMPUTE_PERMITS` | the cores available | Requests' work that may run at once; half of it may be heavy work. |
| `REQUEST_TIMEOUT_SECS` | `8` in release, `300` in debug and tests | The longest a request may take. |
| `ANALYTICS_DB` | unset | A SQLite file for the apps' usage events; unset, they are discarded. See [PRIVACY.md](PRIVACY.md). |
| `ANALYTICS_MAX_MB` | `1024` | Main SQLite database growth limit in MiB (1 GiB by default). Batches that would exceed it are dropped. Lowering it does not shrink the file. |
| `RUST_LOG` | `info` | Log filter. At `info` the log includes what people search for and look up; `warn` leaves that out. Debug logging may also record full URLs. See [PRIVACY.md](PRIVACY.md). |

## Tests and quality checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --release --locked -- --test-threads=2
```

The search engine builds its own fixtures. Many server tests need real
artifacts and **return successfully without checking data if the manifest
is missing**. Run them against the verified sample with

```sh
test -s artifacts-sample/MANIFEST.json && \
  PB3_ARTIFACT_DIR="$PWD/artifacts-sample" PB3_PARTIAL_ARTIFACTS=1 \
  cargo test --workspace --release --locked -- --test-threads=2 --nocapture
```

Partial mode skips checks for missing editions and prints the skipped
requests. For the full library, set `PB3_ARTIFACT_DIR` to its directory
and leave `PB3_PARTIAL_ARTIFACTS` unset.

[CI](.github/workflows/ci.yml) runs on pull requests, pushes to main and
manual dispatches. It checks formatting, Clippy and dependency notices on
stable Rust and tests the workspace with the verified sample on Rust 1.100.

## Where things are

| | |
|---|---|
| `src/api/` | Routes, handlers, the OpenAPI document, request isolation and caching |
| `src/services/` | What each endpoint does |
| `src/artifacts/` | Readers of the mapped files |
| `crates/search-index/` | The search engine: tokens, scopes and postings, nothing else |
| `src/preview/` | Link-preview cards |
| [DESIGN.md](DESIGN.md) | The design as it stands |
| [IMPLEMENTATION.archive.md](IMPLEMENTATION.archive.md), [INDEX_REDESIGN.archive.md](INDEX_REDESIGN.archive.md), [MIGRATION_PLAN.archive.md](MIGRATION_PLAN.archive.md) | History: how the server was first built on ClickHouse, and the move away from it |

## Contributing

Bug reports and questions are welcome as issues. For security concerns,
please follow [SECURITY.md](SECURITY.md) and report privately.

Open an issue to discuss substantial changes. Include tests with fixes and
run the checks above. Before your first merge, follow the acceptance steps
in the [contributor licence agreement](CLA.md). You retain your copyright
and grant the maintainer permission to relicense your contribution,
including under proprietary terms.

## Privacy

[PRIVACY.md](PRIVACY.md) says what the server records about the people who
use it.

## Licence

The server's code is free software under the GNU Affero General Public
License, version 3 only (`AGPL-3.0-only`, [LICENSE](LICENSE)). If you run a
modified version as a service, offer its corresponding source to users
interacting with it over the network.

That licence covers the code only:

- The texts and lexicons the server reads belong to their publishers and keep
  their own terms. Each edition's are in the `license` field of
  `/v1/editions`.
- The fonts drawn on preview cards keep theirs. Ubuntu, in
  `src/preview/assets/`, is under the Ubuntu Font Licence (`UFL.txt`). SBL
  BibLit, in `assets/fonts/`, is under its own licence
  (`SBL_BLit.LICENSE.txt`), and commercial use of it requires a separate one.
  It is not compiled into the server, which reads it at startup and runs
  without it.

See [NOTICE.md](NOTICE.md) for credits and distribution instructions.
The image includes application, font and dependency notices in
`/usr/share/doc/parabible-server`.
