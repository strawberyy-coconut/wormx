# Postgres example

```bash
cargo run -p wormx-example-postgres
```

The build script creates `public.app_users` and `public.app_todos` in the
development Postgres database (`POSTGRES_URL`, `DATABASE_URL`, or the
`DATABASE_URL` in `.dev.env`). By default it also prepares a fresh schema cache
under `OUT_DIR` with `WORMX_PREPARE=1`, because the example owns its throwaway
schema. Set `WORMX_REPO_CACHE=1` to reuse the committed `.wormx` cache instead.

The application in `src/app.rs` demonstrates nested eager loading, writes,
transactions, and SQL extenders (`lower` and `ILIKE`). `main.rs` only creates the
pool and dialect.
