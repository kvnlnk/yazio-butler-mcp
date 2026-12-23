# Connect Hermes

Run Butler on the same host as Hermes. Follow the [quick start](../README.md#quick-start) to build the executable. Leave the binary at a stable path and set the absolute path in your MCP configuration.

## Start with a synthetic diary

```yaml
mcp_servers:
  yazio:
    command: /absolute/path/to/yazio-butler
    args: ["serve", "--demo"]
    timeout: 300
    elicitation:
      enabled: true
      timeout: 120
```

Restart the client. Check that the eight tools are available. Ask for today's totals, then ask to log 150 g of Skyr Natur as a snack. Decline once and check that the total stays at 369 kcal. Confirm on the second attempt to bring the total to 463.5 kcal. Ask the assistant to undo that request and confirm once more.

Use `["serve", "--demo", "--read-only"]` to expose just the five read tools. Copy [the optional skill](../skills/yazio-butler/SKILL.md) into `~/.hermes/skills/yazio-butler/SKILL.md` for tool-use guidance. It covers weekly reviews with weight on request, training and steps, saved meals, recipes, eating out, repeated and missed meals, meal ideas, and recording weight, training or water.

## Connect a real account

Build the live binary from the repository root. This needs Python 3 and network access to GitHub.

```sh
python3 scripts/build-live.py
realpath target/release/yazio-butler
```

The script reads the shared native client values from a pinned, hash-checked source file in [fliptheweb/yazio-mcp](https://github.com/fliptheweb/yazio-mcp) and compiles them in. It does not run that file, and the finished binary never contacts GitHub. Future release binaries will be built the same way.

An ordinary `cargo build --release --locked` has no bundled client. It writes to the same path and can replace your live build, so copy the live binary somewhere stable or run the script again.

You then need just your YAZIO email and password. Set `YAZIO_USERNAME` and `YAZIO_PASSWORD` through your private environment or Hermes secret store. Never paste secrets into chat or put them in the repository. Use variable references in `~/.hermes/config.yaml` and replace the demo entry with the following.

```yaml
mcp_servers:
  yazio:
    command: /absolute/path/to/yazio-butler
    args: ["serve", "--read-only"]
    env:
      YAZIO_USERNAME: "${YAZIO_USERNAME}"
      YAZIO_PASSWORD: "${YAZIO_PASSWORD}"
      BUTLER_TIMEZONE: Europe/Berlin
      BUTLER_COUNTRY: DE
      BUTLER_LOCALE: de_DE
```

The last three values show the defaults. Use an IANA timezone for the diary owner's location and a country and locale for product searches. Dates default to the local day when the request starts. Use an explicit date for past entries.

This is not an official API. The bundled client values may stop working at any time. Login with them has worked in a [smoke test](live.md#smoke-test) on one account. That test used a separate MCP test client, so live use through Hermes is still unverified.

To use your own OAuth client with any build, add both `YAZIO_CLIENT_ID` and `YAZIO_CLIENT_SECRET` to `env`. They must be set together and nonblank. Otherwise leave both out, because Butler refuses to start with a partial or blank pair.

To test a live write, review [the checklist](live.md), then replace `--read-only` with `--allow-writes` and enable elicitation as above. Write access requires a trusted client that supports MCP form elicitation over the 2025-11-25 protocol. Butler gives the client 120 seconds to respond. Declines, missing answers and timeouts block that attempt. Never configure a client to automatically approve changes.

For scheduled reports, configure a separate read-only session. Review [Hermes MCP configuration](https://hermesagent.com/docs/reference/mcp-config-reference) and [elicitation support](https://hermesagent.com/docs/user-guide/features/mcp) for your version.
