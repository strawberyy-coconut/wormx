# wormx-cli

Command-line tooling for [`wormx`](https://crates.io/crates/wormx).

```bash
cargo install wormx-cli
```

## Prepare

`wormx` builds are offline: `table!` reads a schema cache instead of connecting
to the database. Refresh the cache after migrations:

```bash
sqlx migrate run
cargo wormx prepare
```

`prepare` runs a capture build with `WORMX_PREPARE=1`, introspects every table
used by `table!`, and installs the result into `.wormx/`. Commit that directory.

## Check

Verify that the committed cache matches the current schema:

```bash
cargo wormx prepare --check
```

This exits nonzero when a table is missing or its metadata changed. Run it in CI
after applying migrations.

## Options

```text
cargo wormx prepare [OPTIONS] [-- <cargo args>...]

  --check                  Compare the committed cache with a fresh capture
  --workspace              Prepare the workspace-root cache
  --manifest-path <PATH>   Cargo.toml to prepare
  --database-url <URL>     Override the configured URL variable
  --cache-dir <PATH>       Override the cache directory
  --dry-run                Show changes without writing the cache
  --all                    Run `cargo clean` before preparing
  --                       Extra arguments forwarded to `cargo check`
```

## Environment

| Variable | Meaning |
|---|---|
| `DATABASE_URL` | Database URL, unless renamed with `wormx.database.url-var` |
| `WORMX_OFFLINE_DIR` | Alternate/capture cache directory |
| `WORMX_PREPARE` | Internal capture flag set by the CLI |

See the [CLI design note](https://github.com/strawberyy-coconut/wormx/blob/master/docs/design/cli.md)
for the capture pipeline, cache installation rules, and `--check` semantics.
