# MCP server

`saispace-mcp` speaks MCP over stdio and exposes the same database as the CLI
and the desktop app. It has no network listener and needs no account or API
key. The tool names, input schemas and compatibility guarantee are in
[mcp-contract.md](mcp-contract.md).

## Register

```sh
sai setup            # every agent found here, with its memory hooks
sai setup claude     # or only one
```

By hand, in Claude Code, `claude mcp add --scope user saispace -- saispace-mcp`;
in a JSON client config:

```json
{
  "mcpServers": {
    "saispace": {
      "command": "saispace-mcp",
      "env": { "SAISPACE_AGENT_NAME": "my-agent" }
    }
  }
}
```

`sai setup manual` prints the entry for a client that `sai setup --help` does not
list. Restart the agent afterwards.

## Claude Code plugin

The repository is also a Claude Code marketplace, so Claude can install the
hooks and the MCP server as one versioned unit:

```sh
claude plugin marketplace add saimaneim/saispace
claude plugin install saispace@saispace
```

`sai` and `saispace-mcp` must still be on the PATH. The plugin replaces what
`sai setup claude` adds: with both, each session would get the index twice.
`sai doctor` says when that happens, and `sai setup claude` takes out the plain
hooks and server while the plugin is on. To go back, uninstall the plugin and run
`sai setup claude` again.

## Tools

`save_memory`, `search_memory`, `memory_context`, `get_memory`,
`link_memories`, `consolidate_memories`, `resolve_conflict`, `delete_memory`,
`register_project`, `get_project_context` (re-detects the stack),
`upsert_tech_rule`, `memory_timeline`, `tidy_memories`.

`doctor`, `list_projects` and `mem_anchor_status` are deprecated: they still
answer a call but are no longer listed, because every listed tool costs each
session tokens and the CLI covers them (`sai doctor`, `sai project list`,
`sai anchor status`). They go in the next minor release.

`save_memory` takes `triggers`: the exact error line, `env:<host>`, or
`cmd:<regex>` to block a shell command (`cmd-warn:<regex>` only warns). When a
lesson names a command to avoid and has no guard, the answer has a `guard` field
that tells the agent how to put one on.

`save_memory` also takes `supersedes` (the id of the memory this one replaces:
it stays for audit but leaves search, and its triggers move here when the new
memory has none), `files` (the files it is about, so a later read reports when
they change), `pinned`, `triggers`, `expires_at` and `personal`.

Example `save_memory` payload:

```json
{
  "title": "SQLite as single store",
  "content": "CLI, MCP and desktop share one SQLite DB.",
  "kind": "decision",
  "topic_key": "architecture/storage"
}
```

The memory is scoped to the project of the server's working directory, or to
`path` / `project_id` if given; `"global": true` makes it cross-project.

The tool surface is measured: `sai bench` reports its token size and fails CI
when it grows more than 3%.
