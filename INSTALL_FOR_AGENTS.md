# Install saispace (for coding agents)

Run these steps in order, yourself: do not hand them to the user. Each one is
safe to repeat. At the end, tell the user in one or two lines what you connected.

## 1. Install

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# or, with Homebrew: the formula brings the CLI and MCP, the cask the macOS app
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
brew install --cask saimaneim/saispace/saispace-app   # macOS app bundle

sai --version
```

This installs `sai` (CLI) and `saispace-mcp` (MCP server); `install.sh` also
installs `saispace.app` into `~/Applications` on macOS (`SAISPACE_APP_DIR` to
change it). From a clone: `cargo install --path crates/cli` and `cargo install --path crates/mcp`.

The CLI and MCP need glibc 2.31 or newer, so they run on Debian 11 and Ubuntu
20.04. The Linux desktop app needs glibc 2.35 and `libwebkit2gtk-4.1`
(Ubuntu 22.04+, Debian 12+); on older distributions use the CLI. On macOS the
app is ad-hoc signed, not notarized: the first launch needs right-click > Open
or `xattr -dr com.apple.quarantine "$HOME/Applications/saispace.app"`.

## 2. Connect your agent

```sh
sai setup --dry-run   # what would change
sai setup             # MCP server and memory hooks, in every agent found here
```

To connect only one, name it: `sai setup <agent>`, with `claude`, `opencode`, `cursor`, `vscode`, `codex`, `gemini-cli`, `antigravity`, `claude-desktop`, `zed`, `qwen-code`, `kiro` or `hermes`. For any other MCP client run `sai setup manual` and paste the printed config.

It keeps a `.bak` of each file it changes, does nothing the second time and leaves with `--uninstall`. If it prints a `note:`, tell the user: it is something only they can do. Codex, for example, runs new hooks only after they trust them in `/hooks`.

Restart the agent afterwards so it loads the MCP server and the hooks.

## 3. Verify

```sh
sai doctor --json
```

Every entry in `checks` should have `"ok": true`. Fix any check with `"ok": false` before continuing.

## 4. Optional

```sh
sai demo                    # one mistake in two sessions, on a throwaway database
sai import claude-code      # seed memory from your past Claude Code sessions (read-only)
sai init                    # pin this repo to a project name
```

Memory, plans and rules are then available to the agent through the MCP tools (`memory_context`, `search_memory`, `save_memory`) and `sai check`. Full documentation: [README.md](README.md).
