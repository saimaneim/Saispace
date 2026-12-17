# Install saispace (for coding agents)

Run these steps in order. Each one is safe to repeat.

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
sai setup <agent>
```

`<agent>` is one of: `claude`, `opencode`, `cursor`, `vscode`, `codex`, `gemini-cli`, `antigravity`, `claude-desktop`, `zed`, `qwen-code`, `kiro`, `hermes`. For any other MCP client run `sai setup manual` and paste the printed config.

`sai setup` backs up an existing config to `.bak` before changing it. `sai setup claude` installs memory hooks, and `sai setup cursor-hooks`, `sai setup gemini-cli-hooks`, `sai setup qwen-code-hooks`, `sai setup antigravity-hooks` and `sai setup codex-hooks` do the same for their agents; `sai setup opencode` installs the plugin. None of them registers the MCP server. Cursor keeps its hooks in a separate file, so also run `sai setup cursor`; Codex, Gemini and Antigravity use their usual MCP setup; `sai setup hermes` installs both the MCP server and a memory plugin. For Claude Code and OpenCode, run:

```sh
# Claude Code: keep one user-scope entry, safe to repeat
if claude mcp get saispace 2>/dev/null | grep -q 'Scope: User config'; then
  claude mcp get saispace | grep -q 'Command:.*saispace-mcp' ||
    echo "saispace is registered at user scope with another command; run: claude mcp remove saispace -s user" >&2
else
  claude mcp add --scope user saispace -- saispace-mcp
fi
sai setup manual                             # OpenCode: prints the MCP entry to paste into its config
```

Restart the agent afterwards so it loads the MCP server.

## 3. Verify

```sh
sai doctor --json
```

Every entry in `checks` should have `"ok": true`. Fix any check with `"ok": false` before continuing.

## 4. Optional

```sh
sai demo                    # 30-second tour on a throwaway database
sai import claude-code      # seed memory from your past Claude Code sessions (read-only)
sai init                    # pin this repo to a project name
```

Memory, plans and rules are then available to the agent through the MCP tools (`memory_context`, `search_memory`, `save_memory`) and `sai check`. Full documentation: [README.md](README.md).
