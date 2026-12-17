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

Restart the client. Check that the four tools are available. Ask for today's totals, then ask to log 150 g of Skyr Natur as a snack. Decline once and check that the total stays at 369 kcal. Confirm on the second attempt to bring the total to 463.5 kcal. Ask the assistant to undo that request and confirm once more.

Use `["serve", "--demo", "--read-only"]` to expose just the read tools. Copy [the optional skill](../skills/yazio-butler/SKILL.md) into `~/.hermes/skills/yazio-butler/SKILL.md` for tool-use guidance.

## Connect a real account

Live mode requires authorized OAuth client credentials as well as a username and password. A standard account login alone is insufficient. If you have no client credentials, use the demo. Never paste secrets into chat or put them in the repository.

Configure the four YAZIO values through your private environment or Hermes secret store. Use variable references in `~/.hermes/config.yaml`. Replace the demo entry with the following.

```yaml
mcp_servers:
  yazio:
    command: /absolute/path/to/yazio-butler
    args: ["serve", "--read-only"]
    env:
      YAZIO_USERNAME: "${YAZIO_USERNAME}"
      YAZIO_PASSWORD: "${YAZIO_PASSWORD}"
      YAZIO_CLIENT_ID: "${YAZIO_CLIENT_ID}"
      YAZIO_CLIENT_SECRET: "${YAZIO_CLIENT_SECRET}"
      BUTLER_TIMEZONE: Europe/Berlin
      BUTLER_COUNTRY: DE
      BUTLER_LOCALE: de_DE
```

The last three values show the defaults. Use an IANA timezone for the diary owner's location and a country and locale for product searches. Dates default to the local day when the request starts. Use an explicit date for past entries.

To test a live write, review [the checklist](live.md), then replace `--read-only` with `--allow-writes` and enable elicitation as above. Write access requires a trusted client that supports MCP form elicitation over the 2025-11-25 protocol. Butler gives the client 120 seconds to respond. Declines, missing answers and timeouts block that attempt. Never configure a client to automatically approve changes.

For scheduled reports, configure a separate read-only session. Review [Hermes MCP configuration](https://hermesagent.com/docs/reference/mcp-config-reference) and [elicitation support](https://hermesagent.com/docs/user-guide/features/mcp) for your version.
