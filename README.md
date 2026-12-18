# YAZIO Butler

[![CI](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/ci.yml)
[![CodeQL](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/codeql.yml/badge.svg)](https://github.com/kvnlnk/yazio-butler-mcp/actions/workflows/codeql.yml)
[![MIT](https://img.shields.io/badge/license-MIT-256b55)](LICENSE)

Ask Hermes how many calories you have logged today, log a meal in one batch and undo it if you change your mind. YAZIO Butler is a self-hosted **Model Context Protocol (MCP) server** written in Rust. It runs alongside your assistant over stdio, with one account per installation.

**Try it offline.** The demo needs no account. Live support uses the unofficial YAZIO v15 API and is still experimental. The HTTP adapter has been tested with synthetic responses. [Live verification](https://github.com/kvnlnk/yazio-butler-mcp/issues/1) and [Hermes verification](https://github.com/kvnlnk/yazio-butler-mcp/issues/2) are open.

[Quick start](#quick-start) · [Hermes setup](docs/hermes.md) · [Tool reference](docs/tools.md) · [Privacy](SECURITY.md) · [Roadmap](https://github.com/kvnlnk/yazio-butler-mcp/milestones)

## A snack, from message to diary

> **You** · How much protein have I logged today?  
> **Hermes** · So far you have logged 14.7 g of protein and 369 kcal.
>
> **You** · Add 150 g of plain skyr as a snack.

Butler looks up the product and asks the client to show a confirmation form. This example uses the built-in diary.

```text
Add these items (offline demo)?
2026-12-17 · Snack
• 150 g — Skyr Natur
94 kcal · 16.5 g protein

Confirm this exact change?   [Yes]  [No]
```

> **You** · Yes. How much protein do I have left today?  
> **Hermes** · You have 93.85 g left toward your 125 g target.
>
> **You** · I shared that snack. Undo the whole entry.

Undo asks again and checks the recorded entries against the diary before removing them. The conversation above illustrates the flow. Your client controls the wording and layout. The demo rounds displayed calories and keeps unrounded amounts for totals.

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

Restart Hermes and ask *“What are my totals today?”* For an ambiguous search, try *“Which milk products can you find?”* The demo resets whenever the server restarts.

## Four tools

| Tool | What it does |
| --- | --- |
| `day` | Returns daily totals, goals, remaining calories and macros, plus water when available. |
| `find_food` | Finds up to five products with brand, ID and nutrients per 100 g or 100 ml. |
| `log_meal` | Resolves up to twelve items and asks for one confirmation before submitting the meal. |
| `undo` | Targets a previous operation by request ID and requires a fresh confirmation. |

**Live mode starts read-only.** Build with `python3 scripts/build-live.py`, then set `YAZIO_USERNAME` (your email) and `YAZIO_PASSWORD`. Future release binaries will use the same build. It bundles the shared client values published by yazio-mcp, which are not official API access and may stop working. Login, search, one snack and its undo have worked in a [smoke test](docs/live.md#smoke-test) on a single account, using a test client instead of Hermes. Broader compatibility is unverified. Follow the [setup guide](docs/hermes.md#connect-a-real-account) before enabling writes.

A local SQLite journal reserves each request ID before sending a write. Repeating the same request checks the original outcome. If a batch is incomplete, Butler reports uncertainty and leaves missing entries alone. A new ID counts as a new request.

## Where the data goes

There is no listening network port or telemetry. Demo mode is local. In live mode the server talks to YAZIO and your assistant can pass results to its model provider. The local write journal contains personal diary data. See [storage and deletion](SECURITY.md).

## Development

Start with the [architecture](docs/architecture.md), [contribution guide](CONTRIBUTING.md) and [changelog](CHANGELOG.md). The test suite uses a local HTTP mock and launches the real binary for stdio tests. No account is needed.

This is an independent project with no affiliation with or endorsement by YAZIO. The unofficial API can change at any time. Thanks to [fliptheweb/yazio-mcp](https://github.com/fliptheweb/yazio-mcp) for documenting existing API behavior.

[MIT license](LICENSE)
