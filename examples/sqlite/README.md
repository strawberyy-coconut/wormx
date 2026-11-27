# SQLite example

```bash
cargo run -p wormx-example-sqlite
```

The build script creates a SQLite database under `OUT_DIR` and opts into
`WORMX_PREPARE=1` so the throwaway schema is introspected during the build. A
normal project would instead run `cargo wormx prepare` once and commit `.wormx`.
The application in `src/app.rs` demonstrates nested eager loading, writes,
transactions, and SQL extenders declared with `sql_function!` and `operator!`
(`UPPER` and `||`). `main.rs` only creates the pool and dialect.
