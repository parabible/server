Use `cargo add/remove` to change packages in `Cargo.toml` (do not edit directly)
Implementation and Design details can be found in the project root in @IMPLEMENTATION.md and @DESIGN.md
The server reads only the artifacts data3 compiles (`ARTIFACT_DIR`); there is no database. ClickHouse appears in older docs as history.