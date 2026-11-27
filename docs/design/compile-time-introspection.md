# Compile-time introspection

`wormx::table!` generates Rust code at compile time from schema metadata. The
schema is read in an explicit preparation step, not during ordinary builds.

```bash
cargo wormx prepare
cargo build
```

`prepare` runs a capture build that describes the migrated tables and writes a
cache under `.wormx/`. Normal builds read that cache and never connect to a
database.

## Two phases

```text
prepare
  cargo wormx prepare
        │
        ▼
  cargo check with WORMX_PREPARE=1 and a capture directory
        │
        ▼
  table!("schema.table")
        │
        ▼
  load wormx.toml / sqlx.toml and environment
        │
        ▼
  select driver from URL scheme (or wormx.dialect)
        │
        ▼
  driver.describe("SELECT * FROM ...")
  driver.constraints(primary key, defaults, identity, generated, foreign keys)
        │
        ▼
  write table-<hash>.json to the capture directory
        │
        ▼
  install capture into .wormx

build
  cargo build
        │
        ▼
  table!("schema.table")
        │
        ▼
  load wormx.toml / sqlx.toml
        │
        ▼
  read .wormx/table-<hash>.json
        │
        ▼
  shared code generator
```

The cache key covers the database name, schema, and table name. Cache entries
contain the serialized `Describe` metadata plus constraints. They never contain
credentials or row data.

## Build behavior

1. Ordinary builds are cache-only. `table!` never connects to a database.
2. If no cache entry exists, the build fails with:
   `no cached schema for table <table>; run cargo wormx prepare to refresh .wormx`.
3. Generated code emits an `include_bytes!` guard for the cache file it used, so
   editing `.wormx` triggers a Cargo rebuild.
4. `wormx.toml` and `sqlx.toml` are emitted as `include_str!` dependencies when
   they exist.
5. Editing only the database schema does not affect a build until the cache is
   refreshed.

## Prepare behavior

`cargo wormx prepare` is described in [the CLI design note](cli.md). In short:

- the macro receives `WORMX_PREPARE=1`;
- it ignores existing cache entries;
- it requires a database URL and a capture directory (`WORMX_OFFLINE_DIR`);
- it writes live introspection results to the capture directory;
- the CLI installs the capture after `cargo check` succeeds.

Preparation uses the same `TableDriver` functions as the old live build path.
Third-party macro crates that call `expand_table` inherit prepare support
without changes.

## Configuration

`wormx.toml` is read from the crate root. `sqlx.toml` is also read; its
`[common]`, `[macros.preferred-crates]`, `[macros.type-overrides]`, and
`[macros.table-overrides]` settings are defaults, and `wormx.toml` wins on
conflicts.

```toml
[wormx]
cache-dir = ".wormx"

# Force a built-in driver instead of inferring it from the URL scheme.
# dialect = "postgres"

[wormx.database]
url-var = "DATABASE_URL"

[wormx.codegen]
derives = ["Debug", "Clone"]
visibility = "pub"
from-row = true

[wormx.tables."public.users"]
struct = "User"
rust-path = "crate::models::User"
skip-columns = ["password_hash"]

[macros.preferred-crates]
date-time = "chrono"
numeric = "rust_decimal"

[macros.type-overrides]
"UUID" = "uuid::Uuid"
"public.mood" = "crate::Mood"

[macros.table-overrides."public.users"]
"name" = "crate::UserName"
```

Type overrides match the SQL type name exactly or uppercased, then with the
table schema prefix. Table overrides match the qualified table name first, then
the bare table name. `rust-path` is used for relation target types that live in
another module. `skip-columns` controls the generated row API; relation
selection (`relations`, `include-relations`, `skip-relations`) is documented in
[Relations](relations.md).

### Environment variables

| Variable | Used by | Meaning |
|---|---|---|
| `DATABASE_URL` | prepare | Database URL, unless renamed with `wormx.database.url-var` |
| `WORMX_PREPARE` | macro | Capture flag set by `cargo wormx prepare` |
| `WORMX_OFFLINE_DIR` | macro | Alternate/capture cache directory |

`WORMX_OFFLINE_DIR` is emitted as an `option_env!` dependency, so changing the
alternate cache directory causes a rebuild. `DATABASE_URL` is not emitted: it is
only relevant during preparation, and normal builds must not depend on it.

`WORMX_OFFLINE` and `WORMX_REDO_CACHE` are retired. Offline is the default, and
`prepare` always refreshes.

A `.env` file is read from the manifest directory and its ancestors by both the
macro and the CLI. Real environment variables take precedence. Cargo does not
track `.env` reads made by proc macros, so after changing only `.env`, run
`cargo wormx prepare` (which forces a fresh macro pass) or touch a source file.

## Per-table options

`table!` accepts an optional struct name and a block for table- and column-level
customizations:

```rust
wormx::table! {
    "dbo.source_file" as SourceFile {
        derives(Debug, Clone, serde::Serialize, utoipa::ToSchema),
        attrs(schema(as = SourceFileSchema)),
        relation_attrs(serde(skip), schema(ignore)),
        columns {
            publication_date {
                attrs(
                    serde(serialize_with = "crate::helpers::time::serde_dt_opt::serialize"),
                    schema(value_type = Option<String>, format = DateTime),
                ),
            },
            "type" as kind {
                attrs(serde(rename = "type"), schema(rename = "type")),
            },
            "archived" { skip },
        },
    }
}
```

- `as StructName` overrides `[wormx.tables."<table>".struct]` and the derived
  name.
- `derives(...)` replaces `[wormx.codegen] derives` for this table.
- `attrs(...)` adds attributes to the generated struct or field. The body is
  written without the surrounding `#[...]`.
- `relation_attrs(...)` adds attributes to every generated relation field.
- `columns { "db_column" as field_name { ... } }` renames a field and applies
  attributes. The column name may be written unquoted, and `as` is optional when
  only attributes are needed.
- `skip` on a column, or `skip-columns = [...]` in `[wormx.tables]`, omits the
  column from the generated row struct, `Fields` handles, `new(...)`, the
  `FromRow` initializer, and the hidden column accessors. Matching uses the
  database column name. `skip` cannot be combined with `as` or `attrs`.
- Skipping a primary-key column is an error: primary keys are required by
  `get(...)` and relation generation.
- Skipping a column is a codegen-shape control, not a security boundary.
  `SELECT *` still returns the column, and raw SQL can still read it.
- `Table::DEF.columns` and `Table::DEF.primary_key` still describe the complete
  database schema. A skipped column is absent from the generated API, not from
  the metadata.
- Relations that depend on a skipped key column are omitted. See
  [Relations](relations.md).

## The `TableDriver` seam

`wormx-macros-core` accepts a `TableDriver` — a describe function plus a
constraints function — so another backend can reuse the cache and code
generator:

```rust
const DRIVER: TableDriver = TableDriver::new_with_fns::<sqlx_mssql_rs::Mssql>(
    &["mssql"], // aliases, no core patch needed
    describe_mssql,
    constraints_mssql,
);

#[proc_macro]
pub fn table(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as TableMacroInput);
    match wormx_macros_core::expand_table(input, &[DRIVER]) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.into_compile_error().into(),
    }
}

fn describe_mssql(
    table: &wormx_core::TableRef,
    url: &str,
) -> Result<serde_json::Value, String> {
    // quote the table name for MSSQL, call describe_blocking, serialize Describe
}

fn constraints_mssql(
    url: &str,
    table: &wormx_core::TableRef,
    config: &wormx_core::Config,
) -> Result<wormx_macros_core::Constraints, Box<dyn std::error::Error + Send + Sync>> {
    // query sys.columns / sys.indexes
}
```

The built-in `wormx::table!` only wires up the bundled drivers. A third-party
backend can depend on `wormx-macros-core` directly and expose its own macro.
The CLI remains driver-agnostic: it runs Cargo, and the third-party macro handles
`WORMX_PREPARE` through `expand_table`.

## Constraints and decisions

- **Live schema access is limited to preparation.** Generated types still come
  from the migrated schema, but normal builds are reproducible and database-free.
- **Preparation is explicit.** A schema change is applied to types by running
  `cargo wormx prepare`, not by the next build.
- **The cache is schema metadata, not a query cache.** It does not contain rows,
  credentials, or rendered SQL.
- **Caches are committed.** CI builds should not need a database. Refresh the
  cache after migrations and verify it with `cargo wormx prepare --check`.
- **Column selection is a codegen policy, not schema truth.** The cache and
  `Table::DEF` describe the database; `skip-columns` decides which of those
  columns become part of the generated row type.
- **Introspection is driver-owned.** Core does not know how to query
  `information_schema`, `sys.columns`, or `PRAGMA table_xinfo`.

## Future

- Add a machine-readable cache manifest or source-lock format with database
  identity and a stable public schema.
- Revisit whether cache lookup should honor `wormx.dialect` before checking
  caches from other enabled drivers.
- Add database-wide or explicit-table preparation for callers outside Cargo.
