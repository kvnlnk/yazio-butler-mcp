# Changelog

## Unreleased

- Added local stdio tools for daily totals, food search, meal logging and undo.
- Added a read-only `period` tool that reviews up to 31 days in one call. Its YAZIO endpoint has not been verified live. The demo diary now includes a few earlier days.
- Added `include_entries` to `day`. It lists products, recipes and quick entries so that product entries can be repeated with `log_meal`. The recipe and quick entry formats have not been verified live.
- Added a read-only `recent_foods` tool for meal ideas. It ranks up to 15 products from the last 100 diary entries, optionally for one meal. Its YAZIO endpoint has not been verified live.
- The `log_meal` form now notes products already logged for the same date and meal, with their amounts. The notice never blocks the addition. If the diary cannot be read, no form is shown and nothing is written.
- Added a [Claude Code guide](docs/claude-code.md) and an error reference. The optional skill now has short workflows for a weekly review, repeating a meal, adding a missed meal and dinner ideas. The weekly review reports today separately from the averages. Live use through Claude Code is still unverified.
- Added a synthetic diary and standalone preview for account-free testing.
- Added opt-in live writes with form confirmation and a local SQLite operation journal.
- Added live setup with only a YAZIO email and password for binaries built with `scripts/build-live.py`. A custom OAuth client remains optional. Login has worked on one account.
- Product searches send the fixed default `sex=male` for compatibility. Refused requests report their HTTP status.
- Added a YAZIO v15 adapter with synthetic HTTP contract tests. A single-account [smoke test](docs/live.md#smoke-test) over stdio passed with a test client. Hermes and broader live compatibility are still unverified.
