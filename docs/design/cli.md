# Command-line interface

`wormx` ships a small CLI whose first job is schema preparation. It mirrors
`sqlx prepare`: the compiler, not the CLI, discovers which tables and queries the
crate uses.

```text
cargo wormx prepare
cargo wormx prepare --check
```

## Scoping

The CLI does **not** own migrations, database creation, or query execution. Use
SQLx for those:

```bash
sqlx database create
sqlx migrate run
cargo wormx prepare
```

Keeping preparation separate means normal `cargo build` and `cargo check`
never open a database connection.

## Command surface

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

Both binaries are installed: `wormx` for direct use and `cargo-wormx` so
`cargo wormx ...` works.

## Capture pipeline

```text
cargo wormx prepare
        │
        ▼
read Cargo metadata, wormx.toml, .env, DATABASE_URL
        │
        ▼
choose the capture directory under `target/`
        │
        ▼
force macro re-expansion
        │
        ▼
cargo check
  WORMX_PREPARE=1
  WORMX_OFFLINE_DIR=<capture>
  <configured database URL variable>=<URL>
        │
        ▼
every `table!` describes the live table and writes
`table-<hash>.json` to the capture directory
        │
        ├── --check ──► compare capture with .wormx
        └── prepare ──► install capture into .wormx
```

The capture directory is `target/wormx-prepare`; `--check` uses
`target/wormx-prepare-check` so it never disturbs the real cache.

## Why not introspect tables directly?

The CLI does not maintain a second list of tables. It runs the compiler so the
macros decide exactly what is needed, including per-table `table!` options and
crate-specific configuration. The CLI itself is driver-agnostic; it only needs
Cargo and the application's own database driver.

A direct-introspection command is still possible as an extension: a backend can
call `TableDriver` directly, but it must then keep its table list in sync with
the source.

## Forcing a fresh macro pass

Cargo does not re-run procedural macros for a fresh crate. `prepare` refreshes
the compiler's view before running `cargo check`:

1. Read workspace packages from `cargo metadata`.
2. Touch the source file of every non-build-script target in the selected
   packages. Recompiling a crate re-runs its `table!` invocations.
3. If touching fails, fall back to `cargo clean`.
4. `--all` always runs `cargo clean` for a full rebuild.

With `--workspace`, all workspace packages are touched. Without it, only the
package containing the selected `Cargo.toml` is touched. Running `prepare` from
a virtual workspace root without `--workspace` is an error. Use `--all` when
`table!` also appears in path dependencies outside the workspace; it falls back
to a full `cargo clean` so those crates are re-expanded too.

## Cache installation

Preparation is staged:

1. Clean old `table-*.json` files from the capture directory.
2. Run `cargo check`. If it fails, `.wormx` is untouched.
3. If no tables were captured, warn and leave the existing cache unchanged.
4. Copy captured files into the cache directory with a temporary file and
   rename.
5. Remove `table-*.json` files that no longer have a counterpart in the
   capture.

Only `table-*.json` files are managed. Other files in the cache directory are
left alone.

`--dry-run` performs the capture and prints added, updated, unchanged, and
removed counts without writing.

## `--check`

`--check` compares the freshly captured JSON with the committed cache:

- a table is missing from `.wormx` → error;
- a table's JSON differs → error;
- a table exists only in `.wormx` → warning.

Comparison is semantic JSON, not byte-for-byte, so formatting changes do not
fail CI. A nonzero exit status means the committed cache is stale:

```bash
sqlx migrate run
cargo wormx prepare --check
```

`--check` needs a database, like `sqlx prepare --check`. It is a CI guard, not an
offline build mode.

## Cache directory resolution

The CLI writes to the first of:

1. `--cache-dir`;
2. `WORMX_OFFLINE_DIR`;
3. the workspace root's `.wormx/` when `--workspace` is used;
4. `[wormx] cache-dir` from `wormx.toml`, defaulting to the manifest directory's
   `.wormx/`.

The macro uses the same lookup. `--cache-dir` is therefore only useful when the
build also reads the same directory, normally through `[wormx] cache-dir` or
`WORMX_OFFLINE_DIR`. A relative `WORMX_OFFLINE_DIR` is resolved from the manifest
directory; a relative `--cache-dir` is resolved from the current directory.

## Environment variables

| Variable | Used by | Meaning |
|---|---|---|
| `DATABASE_URL` | prepare | Database URL, unless renamed with `wormx.database.url-var` |
| `WORMX_PREPARE` | macro | Internal capture flag set by the CLI |
| `WORMX_OFFLINE_DIR` | macro | Alternate/capture cache directory |
| `WORMX_REPO_CACHE` | examples | Reuse the committed example cache instead of a build-script cache |

`WORMX_OFFLINE` and `WORMX_REDO_CACHE` are no longer part of the public
contract. Normal builds are always offline, and `prepare` always refreshes.

## Constraints

- **A database is required to prepare.** That is the point: the cache is a
  snapshot of the migrated schema.
- **Preparation needs the crate to compile.** Unrelated compile errors stop the
  capture, as they do for `sqlx prepare`.
- **The CLI does not read the database directly.** Drivers own introspection;
  the CLI only orchestrates Cargo.
- **Cache files contain metadata only.** No rows, credentials, or rendered SQL
  are written.
- **Committed caches are expected.** `prepare --check` is the drift guard.

## Future

- A manifest describing cache format, database identity, and preparation time.
- A database-wide or explicit-table preparation mode for non-Cargo callers.
- `wormx database` / `wormx migrate` wrappers if SQLx integration becomes more
  coupled than it is today.
