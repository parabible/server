Use `cargo add/remove` to change packages in `Cargo.toml` (do not edit directly)
Current design details are in @DESIGN.md. Files named *.archive.md describe earlier implementations.
The server reads only the artifacts data3 compiles (`ARTIFACT_DIR`); optional analytics use SQLite. ClickHouse appears in older docs as history.
