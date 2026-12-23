# YAZIO Butler

[![CI](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/ci.yml)
[![CodeQL](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/codeql.yml/badge.svg)](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/codeql.yml)
[![MIT](https://img.shields.io/badge/license-MIT-256b55)](LICENSE)

Ask Hermes to log a snack, check your daily totals or undo an entry. YAZIO Butler is a self-hosted **Model Context Protocol (MCP) server** written in Rust. It runs alongside your assistant over stdio. You stay in the chat and confirm each change before Butler sends it to your diary.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/showcase/chat-dark.gif">
  <img src="assets/showcase/chat-light.gif" alt="In a chat with Hermes, the user confirms adding 150 g of plain skyr. Hermes shows 463.5 kcal logged and compares calories, protein, carbs and fat with the daily goals. The user asks to undo the snack, confirms again and returns to 369 kcal.">
</picture>

<sub>Illustrated chat using the offline demo. The wording and confirmation controls depend on your MCP client.</sub>

**Try it offline.** The demo needs no account. Live support uses the unofficial YAZIO v15 API and is still experimental. The HTTP adapter has been tested with synthetic responses. [Live verification](https://github.com/kvnlnk/yazio-butler-mcp/issues/1) and [Hermes verification](https://github.com/kvnlnk/yazio-butler-mcp/issues/2) are open.

**[Install on Linux](INSTALL.md)** for your current assistant. A local agent can follow the same guide.

[Quick start](#quick-start) · [Hermes setup](docs/hermes.md) · [Claude Code setup](docs/claude-code.md) · [Tool reference](docs/tools.md) · [Privacy](SECURITY.md) · [Roadmap](https://github.com/kvnlnk/yazio-butler-mcp/milestones)

## Quick start

On Linux, install [rustup](https://rustup.rs/), a C compiler and CMake. The repository pins the Rust toolchain.

```sh
git clone https://github.com/kvnlnk/yazio-butler-mcp.git
cd yazio-butler-mcp
cargo run --locked -- demo
```

That prints the sample breakfast and a snack preview. To try the full conversation, build the executable and find its absolute path.

```sh
cargo build --release --locked
realpath target/release/yazio-butler
```

Add the following entry to the existing `mcp_servers` section in `~/.hermes/config.yaml`. Substitute the path printed above.

```yaml
mcp_servers:
  yazio:
    command: /absolute/path/to/yazio-butler
    args: ["serve", "--demo"]
    elicitation:
      enabled: true
```

Restart Hermes and try the conversation above.

1. Ask *“How much have I logged today?”* The sample diary starts at 369 kcal.
2. Say *“Add 150 g of plain skyr as a snack.”* Check the product and quantity, then confirm. The total rises to 463.5 kcal. The preview rounds calories for display.
3. Ask *“Show me today’s stats.”* Hermes compares calories, protein, carbs and fat with your daily goals. You have 1,536.5 kcal and 93.85 g of protein left.
4. Say *“Undo that snack.”* Confirm the removal to return to 369 kcal.

The demo resets whenever the server restarts.

## Eight tools

| Tool | What it does |
| --- | --- |
| `day` | Returns daily totals, goals, remaining calories and macros, plus water when available. Lists the logged foods, or training and steps, on request. |
| `period` | Reviews up to 31 days with a status per day and averages over the logged days. Adds weight measurements on request. |
| `find_food` | Finds up to five products with brand, ID and nutrients per 100 g or 100 ml. |
| `recent_foods` | Suggests up to 15 products from the last 100 diary entries, optionally for one meal. |
| `saved_foods` | Lists up to 15 meals, own recipes or favorites saved in YAZIO, optionally by name. |
| `log_meal` | Resolves up to twelve products, recipes and quick entries with a name and calories and asks for one confirmation before submitting the meal. |
| `track` | Records one weight, custom training or [water addition](docs/tools.md#add-water). For water, confirm the timestamp and the old and new daily totals. |
| `undo` | Removes the unchanged entries of a previous request, or restores its earlier water total, after a fresh confirmation. |

The optional [skill](skills/yazio-butler/SKILL.md) teaches an assistant complete workflows, from a weekly review to logging a recipe, a restaurant meal or a weight. With Claude Code you can also [use Butler from your phone](docs/claude-code.md#use-it-from-your-phone), but its forms have not been tested there.

**Live mode starts read-only.** Build with `python3 scripts/build-live.py`, then set `YAZIO_USERNAME` (your email) and `YAZIO_PASSWORD`. Future release binaries will use the same build. It bundles the shared client values published by yazio-mcp, which are not official API access and may stop working. Login, search, one snack and its undo have worked in a [smoke test](docs/live.md#smoke-test) on a single account, using a test client instead of Hermes. A [follow-up test](docs/live.md#follow-up-test) on one account also covered the period review, entries, recent foods and a two-item meal. Broader compatibility is unverified. Follow the [setup guide](docs/hermes.md#connect-a-real-account) before enabling writes.

A local SQLite journal reserves each request ID before sending a write. Repeating the same request checks the original outcome. If a batch is incomplete, Butler reports uncertainty and leaves missing entries alone. A new ID counts as a new request. Before an update, [copy the journal](SECURITY.md#update-the-journal).

## Where the data goes

There is no listening network port or telemetry. Demo mode is local. In live mode the server talks to YAZIO and your assistant can pass results to its model provider. The local write journal contains personal diary data. See [storage and deletion](SECURITY.md).

## Development

Start with the [architecture](docs/architecture.md), [contribution guide](CONTRIBUTING.md) and [changelog](CHANGELOG.md). The test suite uses a local HTTP mock and launches the real binary for stdio tests. No account is needed.

This is an independent project with no affiliation with or endorsement by YAZIO. The unofficial API can change at any time. Thanks to [fliptheweb/yazio-mcp](https://github.com/fliptheweb/yazio-mcp) for documenting existing API behavior.

[MIT license](LICENSE)
