# MCP server

`saispace-mcp` speaks MCP over stdio and exposes the same database as the CLI.
It has no network listener and needs no account or API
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

`save_memory`, `search_memory`, `memory_context`, `get_memory`, `delete_memory`.

Every listed tool costs each session tokens, so the ones that agents did not
call are no longer listed. They still answer a program that calls them by name;
most agents only call what they see. For the same job:

| Unlisted tool | Instead |
| --- | --- |
| `consolidate_memories`, `resolve_conflict` | `save_memory` with `supersedes`, or `sai memory merge` |
| `link_memories` | Name the id or `topic_key` of the other memory in the text, or `sai memory connect` |
| `tidy_memories` | `sai memory tidy` |
| `register_project` | Saving the first memory registers it, or `sai init` |
| `memory_timeline` | `sai tui` |
| `doctor`, `mem_anchor_status` (deprecated) | `sai doctor`, `sai anchor status` |
| `list_projects` (deprecated), `get_project_context` | `sai tui` |
| `upsert_tech_rule` | A `preference`, or `sai rule add` for what a check can hold. `search_memory` still finds the saved ones |

`save_memory` asks in every call what the memory forbids in every situation:
`never_run`, shell commands as typed (`git add -A`, or `git commit on main` for
one branch, or `./fetch.sh with no arguments`), `never_edit`, globs of
files (`migrations/*.sql`), and `never_write`, code in some files
(`src/**/*.ts: any`, or a `/regex/` after the glob). Without a `kind`, such a memory is a
`preference`. A `preference` blocks
the first two and a `bugfix` warns; forbidden code is told right after the
change. The `guard` field of the answer says so. They are `[]` when it forbids
nothing, or when it depends.

It also takes `triggers`: the exact error line or `env:<host>` that brings the
lesson back, or a guard with its own pattern: `cmd:<regex>`, `file:<glob>`
(`cmd-warn:` and `file-warn:` only warn) or `forbid:<glob>:<regex>`.

`save_memory` also takes `supersedes` (the id of the memory this one replaces:
it stays for audit but leaves search, and its triggers move here when the new
memory has none), `files` (the files it is about, so a later read reports when
they change), `pinned`, `triggers`, `expires_at` and `personal`.

Example `save_memory` payload:

```json
{
  "title": "SQLite as single store",
  "content": "CLI and MCP share one SQLite DB.",
  "kind": "decision",
  "topic_key": "architecture/storage"
}
```

The memory is scoped to the project of the server's working directory, or to
`path` / `project_id` if given; `"global": true` makes it cross-project.

The tool surface is measured: `sai bench` reports its token size and fails CI
when it grows more than 3%.
