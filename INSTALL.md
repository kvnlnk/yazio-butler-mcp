# Install YAZIO Butler on Linux

This guide is for people and for local assistants asked to "install this repository for my current assistant". It builds Butler, installs it for your user, registers it in one MCP client and checks the result. Start with the demo, which needs no account.

**Rules for assistants**

- Work as the normal user on the host where the client runs. Never use `sudo` or install a client. Report what is missing instead.
- Never ask for, read or print credentials. Do not show whole client configuration files, which may contain secrets.
- Keep existing files, servers and modes. If something under the same name differs, stop and ask.
- Ask before the first live request. Never answer Butler's forms, set up automatic approval or make a real test entry.

Run the blocks in Bash. Each one is self-contained and stops at the first error. If a block fails, do not continue with the next one. Blocks that use the source expect it in `~/.local/src/yazio-butler-mcp`. If your checkout is elsewhere, change their `cd` line.

## 1. Check the tools

```bash
(
  set -eu
  [ "$(uname -s)" = Linux ] || { echo "This guide only covers Linux" >&2; exit 1; }
  [ "$(id -u)" -ne 0 ] || { echo "Run this as your normal user" >&2; exit 1; }
  missing=
  for tool in git rustup rustc cargo cc cmake python3; do
    command -v "$tool" >/dev/null || missing="$missing $tool"
  done
  [ -z "$missing" ] || { echo "Missing:$missing" >&2; exit 1; }
  echo "All tools found"
)
```

Install missing tools yourself, then run the check again. Rust comes from [rustup](https://rustup.rs/). The C toolchain (`cc`), CMake, Python 3 and Git come from your distribution. If rustup is installed but not found, open a new shell or run `. "$HOME/.cargo/env"`.

The build needs network access for the Rust toolchain, the crates and one file on GitHub.

## 2. Get the source and build

Building runs code from the checkout, so only use one you trust. Keep an existing trusted checkout as it is, including local edits. Otherwise clone to a permanent place.

```bash
(
  set -eu
  src="$HOME/.local/src/yazio-butler-mcp"
  if [ -e "$src" ] || [ -L "$src" ]; then
    echo "$src already exists. Use it only if you trust it" >&2
    exit 1
  fi
  git clone https://github.com/kvnlnk/yazio-butler-mcp.git "$src"
)
```

Build the live-capable binary. It also contains the demo. The block stops in any directory that is not the root of a clone of this repository. For a fork you trust, add its URL to the list.

```bash
(
  set -eu
  cd "$HOME/.local/src/yazio-butler-mcp"
  [ -e .git ] || { echo "Not the root of a checkout" >&2; exit 1; }
  case "$(git remote get-url origin)" in
    https://github.com/kvnlnk/yazio-butler-mcp | \
    https://github.com/kvnlnk/yazio-butler-mcp.git | \
    git@github.com:kvnlnk/yazio-butler-mcp.git) ;;
    *) echo "Unexpected origin, nothing built" >&2; exit 1 ;;
  esac
  unset CARGO_BUILD_TARGET
  pinned=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
  case "$(rustc --version)" in
    "rustc $pinned "*) ;;
    *) echo "Need Rust $pinned. Run: rustup toolchain install $pinned" >&2; exit 1 ;;
  esac
  python3 scripts/build-live.py --target-dir target/live-install
  target/live-install/release/yazio-butler demo
)
```

The last command prints a breakfast of 369 kcal and a snack preview. It needs no account or network. The script embeds [pinned, hash-checked public client values](SECURITY.md). The separate target directory keeps an ordinary `cargo build` from replacing this binary.

If the build fails, stop here. This step does not install or replace anything. See [Troubleshooting](#troubleshooting).

## 3. Install the binary

This block installs the binary and later updates it. It keeps a copy of every version it installs in `~/.local/share/yazio-butler/installed`, named by checksum. An existing file is only replaced if it matches such a copy.

```bash
(
  set -eu
  cd "$HOME/.local/src/yazio-butler-mcp"
  new=target/live-install/release/yazio-butler
  dest="$HOME/.local/bin/yazio-butler"
  store="$HOME/.local/share/yazio-butler/installed"
  sum() { sha256sum <"$1" | cut -d ' ' -f 1; }

  "$new" demo >/dev/null
  if cmp -s -- "$new" "$dest"; then
    echo "Already installed: $dest"
    exit 0
  fi
  previous=
  if [ -e "$dest" ] || [ -L "$dest" ]; then
    if [ -f "$dest" ] && [ ! -L "$dest" ]; then previous="$store/yazio-butler-$(sum "$dest")"; fi
    if [ -z "$previous" ] || ! cmp -s -- "$dest" "$previous"; then
      echo "Kept $dest, which this guide did not install" >&2
      exit 1
    fi
  fi

  mkdir -p -- "$HOME/.local/bin" "$store"
  copy="$store/yazio-butler-$(sum "$new")"
  cmp -s -- "$new" "$copy" || install -m 755 -- "$new" "$copy"
  temp=$(mktemp "$dest.XXXXXX")
  trap 'rm -f -- "$temp"' EXIT
  cp -- "$new" "$temp"
  chmod 755 -- "$temp"
  mv -fT -- "$temp" "$dest"
  "$dest" demo
  echo "Installed: $dest"
  [ -z "$previous" ] || echo "Previous version: $previous"
)
```

If the block keeps a file it does not know, ask the owner what it is. Move it away only with their consent. Clients need the full installed path, so `~/.local/bin` does not have to be on your `PATH`.

## 4. Register the demo

Choose the client you are using right now. If that is unclear, ask. You need exactly one server named `yazio`.

### Check for an existing entry

Do not use `claude mcp get` or `claude mcp list` for this. They can start servers that are already registered, including unknown ones.

This check only reads the configuration of Claude Code or Hermes. It starts nothing and prints its own labels, never names, commands, arguments or other values from the file. Set `client` to `claude` or `hermes`. The project directory only matters for Claude Code. Use the project where you want Butler, not the checkout of this repository.

```bash
(
  client=claude
  project="/path/to/your/project"
  python3 -I - "$client" "$project" <<'PY'
import json, os, re, sys
from pathlib import Path

home = Path.home()
ours = [str(home / ".local/bin" / name) for name in ("yazio-butler", "yazio-butler-live")]
modes = {
    ("serve", "--demo"): "demo",
    ("serve", "--demo", "--read-only"): "demo read-only",
    ("serve",): "live read-only",
    ("serve", "--read-only"): "live read-only",
    ("serve", "--allow-writes"): "live with writes",
}
found = []


def check(scope, servers):
    named = 0
    for name, entry in (servers or {}).items():
        command = entry.get("command")
        if name != "yazio" and command not in ours:
            continue
        named += name == "yazio"
        title = "yazio" if name == "yazio" else "Butler under another name"
        origin = "this installation" if command in ours else "other command"
        args = entry.get("args")
        mode = modes.get(tuple(args)) if isinstance(args, list) else None
        found.append(f"{title}: {scope}, {origin}, {mode or 'unknown mode'}")
    return named


def claude(project):
    if "CLAUDE_CONFIG_DIR" in os.environ:
        raise ValueError
    project = Path(project).resolve(strict=True)
    state = home / ".claude.json"
    if os.path.lexists(state):
        data = json.loads(state.read_text())
        check("user scope", data.get("mcpServers"))
        for path, settings in (data.get("projects") or {}).items():
            here = Path(path).resolve() == project
            place = "this project" if here else "another directory"
            check(f"local scope in {place}", settings.get("mcpServers"))
    for folder in (project, *project.parents):
        shared = folder / ".mcp.json"
        if os.path.lexists(shared):
            check("project scope", json.loads(shared.read_text()).get("mcpServers"))


def hermes():
    config = home / ".hermes/config.yaml"
    if not os.path.lexists(config):
        sys.exit("No ~/.hermes/config.yaml. Find out where Hermes keeps its configuration")
    import yaml

    text = config.read_text()
    named = check("Hermes", (yaml.safe_load(text) or {}).get("mcp_servers"))
    # YAML hides repeated keys, so compare with the text.
    sections = re.findall(r"""\bmcp_servers["']?\s*:""", text)
    entries = re.findall(r"""\byazio["']?\s*:""", text)
    if len(sections) > 1 or len(entries) != named:
        raise ValueError


try:
    {"claude": lambda: claude(sys.argv[2]), "hermes": hermes}[sys.argv[1]]()
except Exception:
    sys.exit("Unclear. Stop and have the owner inspect the configuration privately")
print("\n".join(found) or "No Butler entry found")
PY
)
```

If the result is "Unclear", change nothing. For Hermes this also happens if Python has no `yaml` module or a comment mentions `yazio:`. The owner then opens the file privately and tells the assistant only which row below applies. Do the same for other clients, a custom configuration directory, and servers that come from plugins or an administrator, which this check does not see.

| Existing entry | What to do |
| --- | --- |
| None | Add the demo as shown below. |
| One `yazio` for this installation, demo or demo read-only | Keep it. |
| One `yazio`, live read-only or live with writes | Keep its command, mode and credentials. Never replace it with the demo. |
| Only `local scope in another directory` | Ask whether that directory belongs to the same repository, such as its root or a worktree. If not, leave it and treat this as "None". |
| Several entries, another name, other command or unknown mode | Ask before changing anything. |

### Claude Code

Choose the scope. `local` applies to you in one project directory, `user` to you in every directory. Add the demo only if the check found no entry. Replace `local` with `user` if you chose that scope.

```bash
(
  set -eu
  cd "/path/to/your/project"
  claude mcp add --scope local yazio -- "$HOME/.local/bin/yazio-butler" serve --demo
)
```

The [Claude Code guide](docs/claude-code.md) covers modes, forms and unattended reads.

### Hermes

Continue only if the check found no entry. If `~/.hermes/config.yaml` does not exist, first confirm that Hermes really uses that path. Then create it with mode 600 and only the block below.

Back up an existing file before editing it. The backup gets a new name and mode 600. It may contain secrets, so keep it private.

```bash
(
  set -eu
  config="$HOME/.hermes/config.yaml"
  [ -f "$config" ] || { echo "No $config" >&2; exit 1; }
  backup=$(mktemp "$config.bak.XXXXXX")
  cat -- "$config" >"$backup"
  echo "Backup: $backup"
)
```

Add only the `yazio` block to the existing `mcp_servers` section, matching its indentation. Add the `mcp_servers:` line only if the file has none, because a second one can hide your other servers. An assistant should insert the block without displaying the file, or leave the edit to you. Write the real absolute path. `~` and `$HOME` may not be expanded here. Afterwards, run the check again. It must report exactly one entry in demo mode.

```yaml
mcp_servers:
  yazio:
    command: "/home/you/.local/bin/yazio-butler"
    args: ["serve", "--demo"]
    timeout: 300
    elicitation:
      enabled: true
      timeout: 120
```

The [Hermes guide](docs/hermes.md) explains these settings.

### Other clients

The client must start local MCP servers over stdio. Many use a JSON entry like this one, but the file and key names vary, so follow your client's documentation. Merge the entry into the existing configuration.

```json
{
  "mcpServers": {
    "yazio": {
      "command": "/home/you/.local/bin/yazio-butler",
      "args": ["serve", "--demo"]
    }
  }
}
```

Changes to the diary also need a client that supports MCP form elicitation over protocol 2025-11-25. Without it, use Butler for reads only.

### Optional skill

The [skill](skills/yazio-butler/SKILL.md) gives the assistant tool-use guidance. For Hermes, set `skills="$HOME/.hermes/skills"`. For other clients, check whether they support skills and where they belong.

```bash
(
  set -eu
  cd "$HOME/.local/src/yazio-butler-mcp"
  skills="$HOME/.claude/skills"
  source=skills/yazio-butler/SKILL.md
  dest="$skills/yazio-butler/SKILL.md"
  if cmp -s -- "$source" "$dest"; then echo "Already installed: $dest"; exit 0; fi
  if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "Kept a different $dest. Compare the two files first" >&2
    exit 1
  fi
  mkdir -p -- "$skills/yazio-butler"
  install -m 644 -- "$source" "$dest"
  echo "Installed: $dest"
)
```

## 5. Verify the connection

A registration alone proves nothing. Restart the client or start a new session, because a running one may not see the new server. In Claude Code, start `claude` in the chosen directory and enter `/mcp`.

First check that `yazio` is connected and lists the right tools for its mode. Listing tools does not log in to YAZIO.

| Mode | Arguments | Tools | Next check |
| --- | --- | --- | --- |
| Demo | `serve --demo` | All eight | Demo question |
| Demo, read-only | `serve --demo --read-only` | Five read tools | Demo question |
| Live, read-only | `serve --read-only` or `serve` | Five read tools | Live read, only with permission |
| Live, writes | `serve --allow-writes` | All eight | Live read, only with permission |

The five read tools are `day`, `period`, `find_food`, `recent_foods` and `saved_foods`. The other three are `log_meal`, `track` and `undo`.

**Demo question.** Ask "How much have I logged today?" The assistant must call `day` and report 369 kcal. This value only applies to a freshly started demo.

**Live read.** Any tool call can contact YAZIO, so an assistant must stop here and ask first, also after an update. With permission, call `day` once and compare the totals with the YAZIO app. Never test a live write.

In the writable demo you can also try a snack and its undo, answering both forms yourself. The [Claude Code](docs/claude-code.md#start-with-a-synthetic-diary) and [Hermes](docs/hermes.md#start-with-a-synthetic-diary) guides describe this. The demo resets on every start.

You can stop here. The rest needs a YAZIO account.

## 6. Connect a real account

Live support is experimental and uses an unofficial API. Live use has not been verified in Claude Code or Hermes. See the [live checklist](docs/live.md) and [privacy notes](SECURITY.md).

Butler reads credentials from its environment and does not load `.env` files. The launcher below loads a private file for Butler alone, so the values stay out of the client's configuration and environment. The file is not encrypted. Programs running as your user, including your assistant, could read it. If that is not acceptable, use a [secret manager](#use-a-secret-manager).

### Store the credentials

**Do this yourself in a separate terminal, not through the assistant.** The values are read from the keyboard, so they never appear in your shell history or in process arguments. An existing file is kept.

```bash
bash <<'SETUP'
set -euC
umask 077
dir="$HOME/.config/yazio-butler"
file="$dir/.env"
if [ -e "$file" ] || [ -L "$file" ]; then
  echo "Kept the existing $file" >&2
  exit 1
fi
IFS= read -r -p 'YAZIO email: ' username </dev/tty
IFS= read -r -s -p 'YAZIO password: ' password </dev/tty
echo
if [ -z "$username" ] || [ -z "$password" ]; then
  echo "Both values are required. Nothing was saved" >&2
  exit 1
fi
mkdir -p -- "$dir"
chmod 700 -- "$dir"
printf 'YAZIO_USERNAME=%q\nYAZIO_PASSWORD=%q\n' "$username" "$password" >"$file"
echo "Saved $file"
SETUP
```

`%q` escapes the values for Bash. The launcher runs this file as Bash code, so only use one you created yourself and never one from a download or a repository. You can add `BUTLER_TIMEZONE`, `BUTLER_COUNTRY` and `BUTLER_LOCALE` in an editor. The [Hermes guide](docs/hermes.md#connect-a-real-account) lists the defaults.

### Install the launcher

This step contains no secrets, so the assistant can run it.

```bash
bash <<'SETUP'
set -eu
dest="$HOME/.local/bin/yazio-butler-live"
new=$(mktemp)
trap 'rm -f -- "$new"' EXIT
cat >"$new" <<'LAUNCHER'
#!/usr/bin/env bash
# Start YAZIO Butler with credentials from a private file.
set +x
set -euo pipefail
dir="$HOME/.config/yazio-butler"
file="$dir/.env"
if [[ -L $file || ! -f $file || ! -O $file || ! -O $dir ||
  $(stat -L -c %a -- "$dir") != 700 || $(stat -c %a -- "$file") != 600 ]]; then
  echo "Need your own $dir (mode 700) and $file (mode 600)" >&2
  exit 1
fi
set -a
source "$file"
set +a
exec "$HOME/.local/bin/yazio-butler" "$@"
LAUNCHER
if cmp -s -- "$new" "$dest"; then echo "Already installed: $dest"; exit 0; fi
if [ -e "$dest" ] || [ -L "$dest" ]; then
  echo "Kept a different $dest. Compare it first" >&2
  exit 1
fi
store="$HOME/.local/share/yazio-butler/installed"
mkdir -p -- "$HOME/.local/bin" "$store"
install -m 700 -- "$new" "$store/yazio-butler-live-$(sha256sum <"$new" | cut -d ' ' -f 1)"
install -m 700 -- "$new" "$dest"
echo "Installed: $dest"
SETUP
```

Test it without contacting YAZIO.

```bash
"$HOME/.local/bin/yazio-butler-live" serve --read-only </dev/null
```

`MCP initialization failed` is the expected result here, because no client is connected. It shows that the settings were loaded, not that the login works. For any other message, see [Troubleshooting](#troubleshooting).

### Switch to live, read-only

Run the [check from step 4](#check-for-an-existing-entry) again. Continue only if it reports a single `yazio` entry for this installation in a demo mode, apart from entries in unrelated directories. Replace that entry. Do not add a second one.

**Claude Code.** Use the directory and the scope that the check reported. Ask before changing an entry in project scope, because it is shared with others.

```bash
(
  set -eu
  cd "/path/to/your/project"
  [ -x "$HOME/.local/bin/yazio-butler-live" ] || { echo "Launcher missing" >&2; exit 1; }
  claude mcp remove --scope local yazio
  claude mcp add --scope local yazio -- "$HOME/.local/bin/yazio-butler-live" serve --read-only
)
```

**Hermes.** Change these two lines of the `yazio` entry. It needs no `env` block with this launcher.

```yaml
    command: "/home/you/.local/bin/yazio-butler-live"
    args: ["serve", "--read-only"]
```

**Other clients.** Set the same command and arguments. The client must pass `HOME` to the server.

Restart the client and follow [step 5](#5-verify-the-connection) for live, read-only mode.

### Enable writes only if you want them

Finish the read-only comparison and review the [live checklist](docs/live.md) first. Then replace `--read-only` with `--allow-writes` in the same entry and restart. In Claude Code, remove and add it again as above. In Hermes, keep `elicitation` enabled.

Every addition and every undo needs your own answer to Butler's form. A tool permission in the client is not that answer. Never automate it, and do not log a real meal just to test the installation. Keep unattended sessions on `--read-only`.

### Use a secret manager

Instead of storing a file, replace everything in your launcher from `dir=` to `set +a` with your secret manager's commands. They must work without a prompt on stdin or output on stdout, because MCP uses both.

```bash
YAZIO_USERNAME=$(your-secret-command yazio-username)
YAZIO_PASSWORD=$(your-secret-command yazio-password)
export YAZIO_USERNAME YAZIO_PASSWORD
```

`your-secret-command` is a placeholder. You can also use the [Hermes secret store](docs/hermes.md#connect-a-real-account) or start [Claude Code from a private environment](docs/claude-code.md#connect-a-real-account). In both cases, register `yazio-butler` directly instead of the launcher.

## Installation result

Report each line as **passed**, **not checked** or **failed**. Do not count a registered server as a connected one.

- [ ] Build finished and the standalone demo printed 369 kcal
- [ ] Binary installed at its absolute path
- [ ] Client, scope and mode of the single `yazio` entry
- [ ] Other servers and settings unchanged
- [ ] After a restart, the client lists the tools for its mode: five if read-only, otherwise eight
- [ ] Demo only: `day` returned 369 kcal through the client
- [ ] Skill installed, kept or skipped
- [ ] Live: launcher loaded its settings
- [ ] Live: a read matched the app, with your permission
- [ ] Live writes: off, or enabled at your request

An assistant usually cannot restart its own session. It should then report the client checks as not checked and tell you how to finish them.

## Update

Your registration, mode and credentials stay as they are. If you have used live writes, the first start of a newer version with `--allow-writes` may upgrade the local journal to a format that older versions refuse. Update the source first. This stops if you have local edits or are on another branch. In that case, decide yourself how to proceed.

```bash
(
  set -eu
  cd "$HOME/.local/src/yazio-butler-mcp"
  [ -e .git ] || { echo "Not the root of a checkout" >&2; exit 1; }
  [ -z "$(git status --porcelain)" ] || { echo "Local edits found, nothing updated" >&2; exit 1; }
  [ "$(git branch --show-current)" = main ] || { echo "Not on main, nothing updated" >&2; exit 1; }
  git pull --ff-only
)
```

Repeat the build block from [step 2](#2-get-the-source-and-build). If it succeeds, stop every Butler server before you install, including those of other clients and directories. If you have used live writes, also [copy the journal](SECURITY.md#update-the-journal) and its companion files to a private place now. Leave the clients closed until the installation is done.

Then run the [step 3](#3-install-the-binary) block again. It replaces only a binary that it installed itself and prints the path of the previous version.

Start the client again and repeat [step 5](#5-verify-the-connection) for your current mode. In a live mode, an assistant needs your permission again before it calls a tool.

To go back, run the step 3 block with `new=` set to the printed path of the previous version, then restart. All installed versions stay in `~/.local/share/yazio-butler/installed`, so this also works after several updates.

This restores only the program. If the journal was upgraded in between, the previous version does not start with `--allow-writes`. Stop all servers and restore your copy of the journal as described in [Update the journal](SECURITY.md#update-the-journal). The copy does not know later writes, so those can no longer be undone or recognized as repeated. Check them in the app.

The skill is not updated automatically. Compare your copy with the new version first.

## Remove

1. Run the [check from step 4](#check-for-an-existing-entry) and remove only a `yazio` entry for this installation. In Claude Code, run `claude mcp remove --scope local yazio` in the directory from step 4, or use `--scope user`. In Hermes, delete only the `yazio` block. If the result is unclear, stop.
2. Make sure that no other client or directory still uses Butler, then close all sessions that do.
3. Delete the installed programs. This removes only files that match a copy kept by this guide, then the copies themselves. Changed or unrelated files stay.

   ```bash
   (
     set -eu
     store="$HOME/.local/share/yazio-butler/installed"
     sum() { sha256sum <"$1" | cut -d ' ' -f 1; }
     for name in yazio-butler yazio-butler-live; do
       file="$HOME/.local/bin/$name"
       if [ -f "$file" ] && [ ! -L "$file" ] && cmp -s -- "$file" "$store/$name-$(sum "$file")"; then
         rm -- "$file"
         echo "Removed $file"
       elif [ -e "$file" ] || [ -L "$file" ]; then
         echo "Kept $file, which is changed or unrelated"
       fi
     done
     for copy in "$store"/yazio-butler-*; do
       if [ -f "$copy" ] && [ ! -L "$copy" ] && [ "${copy##*-}" = "$(sum "$copy")" ]; then
         rm -- "$copy"
       fi
     done
   )
   ```

4. Delete the skill's `SKILL.md` only if step 4 installed it and it still matches the version in the checkout.

This keeps your credentials, configuration backups, checkout and write journal. Delete `~/.config/yazio-butler/.env` yourself if you no longer need it. Without the journal you lose undo and duplicate protection for past entries, so read [storage and deletion](SECURITY.md) before removing it. None of this changes your YAZIO diary.

## Troubleshooting

| Problem | What to do |
| --- | --- |
| Wrong Rust version | Run the suggested `rustup toolchain install`. Check that `rustc` comes from rustup and that `RUSTUP_TOOLCHAIN` is not set. |
| A C or CMake error | Install your distribution's C build tools and CMake, then build again. |
| Download error or `Unexpected yazio-mcp source checksum` | Check your network access to GitHub. Never bypass the checksum. Report it if it persists. |
| Built binary not found | Your Cargo configuration may set a `build.target`. Look for the binary in `target/live-install/<target>/release/` and use that path in steps 2 and 3. |
| `Unexpected origin` | The directory is not a clone of this repository. Use the right `cd` line, or add the URL of a fork you trust. |
| `Kept ... which this guide did not install` | The file is unrelated, changed or was installed another way. Ask its owner before moving it. |
| `No bundled OAuth client` | An ordinary build is installed. Repeat step 2, then follow [Update](#update). |
| `Set YAZIO_USERNAME` or `Set YAZIO_PASSWORD` | The value is missing or blank, or the client starts `yazio-butler` instead of the launcher. |
| `Set both YAZIO_CLIENT_ID and YAZIO_CLIENT_SECRET` | Unset both, or set both for [your own OAuth client](docs/hermes.md#connect-a-real-account). |
| `Need your own ... (mode 700) and ... (mode 600)` | Check that the credentials exist and belong to you. Then set the modes with `chmod`. |
| Not connected, or an old tool list | Check the absolute path, scope and directory, then restart the client. |
| `log_meal`, `track` and `undo` are missing | The server is read-only, in the demo or live. This is the intended live default. |
| `DIARY_ERROR` with `authentication failed` | Check the credentials privately, then restart the client. |

For other codes and uncertain writes, see [Errors](docs/tools.md#errors) and [Receipts](docs/tools.md#receipts). Claude Code has its own [troubleshooting table](docs/claude-code.md#troubleshooting).
