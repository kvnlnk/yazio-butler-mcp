# Security and privacy

Report vulnerabilities through [private vulnerability reporting](https://github.com/kvnlnk/yazio-butler-mcp/security/advisories/new). Include a minimal synthetic example, affected commit and expected behavior. Keep credentials, account IDs, diary data and unsanitized logs private.

Run the server locally under your account. Only connect a trusted client that shows the complete preview and forwards the human answer unchanged. A malicious client can impersonate a human. Treat product and brand strings as untrusted text.

Live mode sends queries and account credentials to YAZIO over HTTPS. OAuth tokens remain in memory. Treat your email and password as secrets, since they give access to the whole account. The server has no telemetry. Your MCP client, message gateway and model provider may still receive and retain meal data, water totals and, if requested, your weight, training and steps. They also see whatever you record with `track`. Review their settings before connecting.

Live builds embed shared OAuth client values that are already public in [fliptheweb/yazio-mcp](https://github.com/fliptheweb/yazio-mcp). They identify the app, not your account, and can be extracted from the binary. The build script downloads them from a pinned revision and checks the file's SHA-256 hash. The running server never contacts GitHub. If you override them with `YAZIO_CLIENT_ID` and `YAZIO_CLIENT_SECRET`, keep your own secret private.

The live write journal contains dates, amounts, portions, product and recipe IDs, names and nutrition values of quick entries, operation IDs and entry IDs. For confirmed measurements it also stores the local timestamp, weight in kilograms, training name, duration and calories, or the previous and proposed daily water totals in millilitres. Water writes also create an empty lock file beside the journal, ending in `.water-lock`. Keep it in place while any server is running. The journal is an unencrypted SQLite database in `$XDG_STATE_HOME/yazio-butler/` (default `~/.local/state/yazio-butler/`). Use a private, local filesystem. New files are created with Unix mode 0600. A hash of the normalized username separates accounts. Use one installation and one stable login per account.

Keep the journal for as long as you need retry protection or undo. To erase local state, stop all server processes and remove that account's database and companion files. This loses the history needed for deduplication and undo. It does not delete remote entries or change water totals. Remove credentials separately from the environment and client configuration.

## Update the journal

The first start with `--allow-writes` after an update may upgrade the journal to a new format. Version 2 added recipes and quick entries. Version 3 adds weight, training and water. It upgrades both version 1 and version 2 directly.

1. Stop every Butler server process, including those started by other MCP clients.
2. Copy the account's `.sqlite3` file and any companion files with the same name to a private place.
3. Start the new version. Earlier operations can still be checked and undone.

The upgrade is a single transaction. If it fails, the file keeps its old format and Butler does not start with writes enabled. An older Butler refuses a newer journal, so going back requires the copy. Stop all servers before restoring the complete backup, including companion files, in place of the upgraded database. The copy knows nothing about later writes. Those can then no longer be undone or recognized as repeated, so check them in the app.
