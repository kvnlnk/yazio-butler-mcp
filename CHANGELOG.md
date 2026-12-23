# Changelog

## Unreleased

- Added local stdio tools for daily totals, food search, meal logging and undo.
- Added a read-only `period` tool that reviews up to 31 days in one call. On one account, a live week matched the individual days. The demo diary now includes a few earlier days.
- Added `include_weight` to `period`. It lists the last weight of each measured day and the change between the first and last of them. Results without the flag are unchanged. It has only been tested with synthetic data.
- Added `include_entries` to `day`. It lists products, recipes and quick entries so that they can be repeated with `log_meal`. All three kinds have been read live on one account.
- Added `include_exercises` to `day`. It lists regular and custom trainings plus steps and activity calories when available. They never change `consumed` or `remaining`. Results without the flag are unchanged. It has only been tested with synthetic data, and the unit of the duration is unverified.
- Added a read-only `recent_foods` tool for meal ideas. It ranks up to 15 products from the last 100 diary entries, optionally for one meal. Sampled live results matched the diary on one account.
- Added a read-only `saved_foods` tool. It lists up to 15 meals, own recipes or favorites saved in YAZIO, optionally filtered by name. The items of a saved meal can be passed to `log_meal`. It has only been tested with synthetic data.
- `log_meal` now also accepts recipes with 0.01 to 100 portions, alone or together with products. One form covers the whole meal, and the duplicate notice and undo include recipes. Product calls are unchanged. Logging recipes has only been tested with synthetic data.
- `log_meal` now also accepts quick entries with a name, calories and optional macros, for food without a matching product. They can be combined with products and recipes under one form. The form shows every given value and says when protein is missing. Missing macros are never sent as zero. Logging quick entries has only been tested with synthetic data.
- Added `track` for one weight or custom training. The form shows the timestamp, values and earlier measurements of that kind on the same date. Training calories are required. The tool shares retry protection and `undo` with meals. It has only been tested with synthetic data.
- `track` now accepts `water.add_ml` from 1 to 5000. Addition and undo each show both daily totals and recheck the current total after confirmation. Water writes have only been tested with synthetic data.
- The skill now also covers logging a recipe, and its repeated rules are merged. The guides describe Remote Control from a phone, where Butler's forms are still untested, and how water totals are written and undone.
- The local journal now stores meals and measurements in version 3. It upgrades versions 1 and 2 on the first start with writes enabled. Earlier operations can still be checked and undone. Stop all servers and [copy the journal](SECURITY.md#update-the-journal) before updating, because older versions refuse the new format.
- Recipes in `day` with `include_entries` now include their `recipe_id`.
- The `log_meal` form now notes products already logged for the same date and meal, with their amounts. The notice never blocks the addition. If the diary cannot be read, no form is shown and nothing is written.
- Added a [Claude Code guide](docs/claude-code.md) and an error reference. The optional skill now has short workflows for a weekly review, repeating a meal, adding a missed meal and dinner ideas. The weekly review reports today separately from the averages. The demo has been tested with Claude Code 2.1.355. Live use through it is still unverified.
- Added an [installation guide](INSTALL.md) for Linux that people and local assistants can follow. It covers a stable binary path, client registration, private credentials, verification, updates and removal. Live use in the named clients is still unverified.
- Added a synthetic diary and standalone preview for account-free testing.
- Added opt-in live writes with form confirmation and a local SQLite operation journal.
- Added live setup with only a YAZIO email and password for binaries built with `scripts/build-live.py`. A custom OAuth client remains optional. Login has worked on one account.
- Product searches send the fixed default `sex=male` for compatibility. Refused requests report their HTTP status.
- Added a YAZIO v15 adapter with synthetic HTTP contract tests. A single-account [smoke test](docs/live.md#smoke-test) and a broader [follow-up](docs/live.md#follow-up-test) over stdio passed with a test client. Hermes and broader live compatibility are still unverified.
