# Connect Claude Code

Run Butler on the same host as Claude Code. Follow the [quick start](../README.md#quick-start) to build the executable and keep it at a stable absolute path. The demo has been tested with Claude Code 2.1.355, both interactively and with `claude -p`. Live use through Claude Code has not been verified yet.

You need one registration named `yazio`. Start with the demo, then replace it with a read-only live server. Enable writes last, and only if you want them.

## Start with a synthetic diary

```sh
claude mcp add yazio -- /absolute/path/to/yazio-butler serve --demo
```

Everything after `--` is the command that Claude Code starts. By default the registration applies only to you and the current project directory. Add `--scope user` before `yazio` to use it in every directory.

Start a new `claude` session and enter `/mcp`. Check that `yazio` is connected with eight tools. Then try the following.

1. Ask for today's totals. The sample diary starts at 369 kcal.
2. Ask to log 150 g of Skyr Natur as a snack. Decline Butler's form and check that the total is still 369 kcal.
3. Ask again and confirm the form. The total rises to 463.5 kcal.
4. Ask to undo that snack and confirm the new form. The total returns to 369 kcal.

To confirm a form, select `confirm`, press Space to set it and then choose **Accept**. The field is required, so Claude Code shows a validation message if you leave it unset. To refuse the change, decline the form.

Claude Code may first ask for permission to use a tool. That is not the confirmation. Only Butler's form authorizes a change. Check the date, meal and each item for food, or the timestamp and values for a measurement.

Declining, adding and undoing were tested this way. The declined addition returned `NOT_CONFIRMED`. The three sample entries and 369 kcal stayed unchanged, and Claude Code did not retry.

For tool-use guidance, copy [the optional skill](../skills/yazio-butler/SKILL.md) to `~/.claude/skills/yazio-butler/SKILL.md`. It covers weekly reviews with weight on request, training and steps, saved meals, recipes, eating out, repeated and missed meals, meal ideas, and recording weight, training or water.

## Connect a real account

Create a [live build](hermes.md#connect-a-real-account) first. An ordinary build has no bundled OAuth client.

Provide `YAZIO_USERNAME` (your email) and `YAZIO_PASSWORD` only through the private environment of the shell that starts `claude`, for example from a secret manager. Butler inherits them. Never paste the values into chat, the repository or the `claude mcp add` command. Its `--env` option would store them in Claude Code's configuration.

The optional settings `BUTLER_TIMEZONE`, `BUTLER_COUNTRY` and `BUTLER_LOCALE` come from the same environment. The [Hermes guide](hermes.md#connect-a-real-account) lists their defaults and explains how to use your own OAuth client.

Replace the demo with a read-only server.

```sh
claude mcp remove yazio
claude mcp add yazio -- /absolute/path/to/yazio-butler serve --read-only
```

Start a new session from the shell with the credentials. `/mcp` should now show five tools: `day`, `period`, `find_food`, `recent_foods` and `saved_foods`. Compare a few days with the app before going further.

## Enable writes

Review the [live checklist](live.md) first. Then replace the registration again.

```sh
claude mcp remove yazio
claude mcp add yazio -- /absolute/path/to/yazio-butler serve --allow-writes
```

All eight tools are now available, including `log_meal`, `track` and `undo`. For [water](tools.md#add-water), check both daily totals in the form. Each new addition, removal or restored water total needs your answer to its own form within 120 seconds. Never set up a hook or another tool that answers these forms for you.

## Switch modes

The mode is part of the registered command, so switching always means removing `yazio` and adding it again under the same name. Run both commands in the same directory and with the same `--scope`. Two names would start two servers and offer each tool twice. Start a new session afterwards.

| Arguments | Diary | Tools |
| --- | --- | --- |
| `serve --demo` | Synthetic, reset on every start | All eight |
| `serve --demo --read-only` | Synthetic, reset on every start | Five read tools |
| `serve --read-only` | YAZIO | Five read tools |
| `serve --allow-writes` | YAZIO | All eight |

`--allow-writes` cannot be combined with `--demo` or `--read-only`. Without any of these options, `serve` is live and read-only. Switching keeps the [local journal](../SECURITY.md) of live writes, so you can still undo them once writes are enabled again. Before replacing the binary with a newer one, [stop all servers and copy the journal](../SECURITY.md#update-the-journal).

## Use it from your phone

[Remote Control](https://code.claude.com/docs/en/remote-control) lets you continue a session on your computer from the Claude app or claude.ai/code. Start it in the directory of the registration, and in live mode from the shell with the credentials.

```sh
claude --remote-control
```

This opens a normal interactive session. Butler still runs locally over stdio, and nothing about its registration changes. Your computer has to stay on and the `claude` process has to keep running. You need a claude.ai login on a plan that includes Remote Control, not an API key. The linked page lists the requirements.

**Butler's forms are untested there.** The page does not mention MCP forms, so it is undocumented whether one appears on the phone. Reading needs no form. For a change, stay near the computer until you know that the form shows up. If it is not answered within 120 seconds, Butler returns `NOT_CONFIRMED` and nothing is written. Saying yes in the chat does not replace the form.

Try it with the demo first and decline or ignore the first form. The [live checklist](live.md#clients) has the open checks.

## Run unattended

`claude -p` has nobody to answer a form. Use it for reads only and keep the server registered with `--read-only`. Run it in the directory of the registration, with the credentials in its environment.

```sh
claude -p "Review my last seven full days in YAZIO." \
  --allowedTools "mcp__yazio__day,mcp__yazio__period"
```

With the demo, `claude -p` has returned correct results from `day` with entries, `period` and `recent_foods` for dinner.

If writes are enabled, an unattended `log_meal`, `track` or `undo` still changes nothing without a confirmed form. Use an interactive session for changes.

## Troubleshooting

| Problem | What to do |
| --- | --- |
| `yazio` does not connect | Run the registered command in the same shell. Butler names a missing setting on stderr. Stop it with Ctrl+C if it starts. |
| `yazio` already exists | Remove it first, using the scope in which it was added. |
| `log_meal`, `track` and `undo` are missing | The server is read-only. See [Switch modes](#switch-modes). |
| `FORM_REQUIRED` | The client does not support forms. Update Claude Code and use an interactive session. |
| `NOT_CONFIRMED` | The form was declined, expired or could not be answered. Nothing was changed. |
| A new entry has no row in the YAZIO app | The app may show an [old list of the day](tools.md#receipts). Do not log it again. |
| `DIARY_ERROR` with `authentication failed` | Check the credentials in the environment, then start a new session. |
| Goals or `remaining` are null | YAZIO returned no goal. Butler does not estimate one. |

See [Errors](tools.md#errors) and [Receipts](tools.md#receipts) for the remaining codes and uncertain writes.
