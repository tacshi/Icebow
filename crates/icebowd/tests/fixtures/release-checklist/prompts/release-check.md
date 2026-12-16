Run a structured pre-release readiness audit for target `{{args}}`:

1. Verify `Cargo.toml` / `package.json` version consistency and lockfile cleanliness.
2. Confirm any SQLite schema changes in `schema.rs` are backward-compatible (`CREATE TABLE IF NOT EXISTS` / additive columns).
3. Verify Guardian `HardGate`, `OFFLINE_CSP`, and `expected_head_sha` invariants remain intact.
4. Run targeted lint, structure (`deslop-please`), and test checks for touched modules and summarize blockers vs. ready items.
