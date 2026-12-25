# Install saispace (for coding agents)

Run these steps in order, yourself: do not hand them to the user. Each one is
safe to repeat. At the end, tell the user in one or two lines what you connected.

## 1. Install

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# or, with Homebrew
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace

sai --version
```

This installs `sai` (CLI) and `saispace-mcp` (MCP server). From a clone: `cargo install --path crates/cli` and `cargo install --path crates/mcp`.

On Linux they need glibc 2.31 or newer, so they run on Debian 11 and Ubuntu
20.04.

## 2. Connect your agent

```sh
sai setup --dry-run   # what would change
sai setup             # MCP server and memory hooks, in every agent found here
```

To connect only one, name it: `sai setup <agent>`, with `claude`, `opencode`, `cursor`, `vscode`, `codex`, `gemini-cli`, `antigravity`, `claude-desktop`, `zed`, `qwen-code`, `kiro` or `hermes`. For any other MCP client run `sai setup manual` and paste the printed config.

It keeps a `.bak` of each file it changes, does nothing the second time and leaves with `--uninstall`. If it prints a `note:`, tell the user: it is something only they can do. Codex, for example, runs new hooks only after they trust them in `/hooks`.

`sai setup` leaves Claude Code's own memory on and prints a note about it. Do not turn it off yourself: tell the user what they gain and lose, and run `sai setup claude --own-memory off` only if they say yes.

Restart the agent afterwards so it loads the MCP server and the hooks.

## 3. Verify

```sh
sai doctor --json
```

Every entry in `checks` should have `"ok": true`. Fix any check with `"ok": false` before continuing.

## 4. Optional

```sh
sai audit                   # errors that came back in another session, from the transcripts on this machine (read-only)
sai demo                    # one mistake in two sessions, on a throwaway database
sai import claude-code      # seed memory from your past Claude Code sessions (read-only)
sai init                    # pin this repo to a project name
```

The agent then has the memory through the MCP tools (`memory_context`, `search_memory`, `save_memory`) and the project's rules through `sai check`. Full documentation: [README.md](README.md).
