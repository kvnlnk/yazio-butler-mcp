# Repository instructions

Read CONTRIBUTING.md and SECURITY.md before editing. Work from a focused branch, with a failing test first. Preserve existing changes. Use English Conventional Commits and PR titles. Omit task IDs from branches and titles. Do not add AI signatures, attribution or co-author trailers. Squash is optional.

Keep domain logic in butler-core. Keep HTTP DTOs, credential handling and YAZIO quirks inside butler-yazio. The binary owns stdio, configuration and SQLite. Use explicit error types, avoid panics in production and keep stdout reserved for MCP during serve.

Every mutation needs an explicit client form response tied to the exact preview. Never accept model-provided confirmation. Never automatically resubmit an uncertain add. Test both successful and failing paths with synthetic data. Never use live credentials in CI or contact a live account without explicit permission.
