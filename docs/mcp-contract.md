# MCP contract

The MCP server follows the same rule as the CLI: **additive only** within a
release line. A tool may gain an optional parameter or a new field in its
response; a required parameter never appears in an existing tool. Before 1.0 a
minor release may still remove a tool, as listed in `CHANGELOG.md` (see
[COMPATIBILITY.md](../COMPATIBILITY.md#deprecation)).

The normative, machine-readable surface is
[`tests/snapshots/mcp_tools.json`](../tests/snapshots/mcp_tools.json). It is
serialized from the live `ToolRouter`, sorted by name, and checked by
`crates/mcp/tests/mcp_schema_snapshot.rs`. Any schema edit fails that test
until the snapshot is regenerated on purpose:

```sh
SAISPACE_UPDATE_MCP_SNAPSHOT=1 cargo test -p saispace-mcp --test mcp_schema_snapshot
```

`inputSchema` is the JSON Schema sent to clients. This page explains each
tool's purpose, required inputs, response shape and errors; the snapshot
remains the source of truth for property types and defaults.

## Compatibility guarantee

- Adding a tool, an optional input property or a response field is compatible.
- Renaming or removing a tool, making an input required, changing a type, or
  removing a response field is a breaking change and needs a deprecation cycle
  of at least one minor release. A deprecated tool leaves the tool list (and
  the snapshot) but still answers calls during that release.
- An unlisted tool is not in the tool list nor in the snapshot, to save each
  session its tokens. It still answers calls and keeps what this page says.
- The server does not declare `outputSchema`: the MCP SDK version in use
  exposes input schemas only. Response shapes below are the contract until an
  output schema is added (an additive change).
- Errors are returned as MCP tool errors (`isError: true`) with a plain-text
  message; they are never silent successes.

## Tools

| Tool | Purpose | Required input | Response | Errors |
| --- | --- | --- | --- | --- |
| `consolidate_memories` (unlisted) | Merge two or more memories of one project; the survivor keeps links and triggers, the rest are archived. | `ids`, `title`, `content` | `{id, topic_key, archived: [<short id>...]}`. | Fewer than two ids, mixed projects, unknown id, invalid kind. |
| `delete_memory` | Permanently delete a memory. | `id` | `{deleted: "<short id>"}`. | Unknown/ambiguous id, database error. |
| `doctor` (deprecated, unlisted) | Read-only health check of the database, index and agents. | none | `DoctorReport` JSON (paths, sizes, checks, agent status). | Database open error. |
| `get_memory` | Full memory with links and triggers. | `id` | `MemoryView`: id, kind, title, content, optional topic/project/archive/`expires_at`, links, triggers. | Unknown/ambiguous id. |
| `get_project_context` (unlisted) | Project details, re-detected stack and tech rules. | none | `ProjectContextResponse`: `project`, `stack`, `tech_rules`. | Missing project resolution. |
| `link_memories` (unlisted) | Link two memories as `related` (default) or `depends_on`. | `from`, `to` | `{from, to, relation, added}` (short ids). | Unknown id, self-link, invalid relation, database constraint. |
| `list_projects` (deprecated, unlisted) | List every registered project. | none | Array of `Project`. | Database error. |
| `mem_anchor_status` (deprecated, unlisted) | Read-only symbol-anchor verdicts for a memory. | `memory_id` | `{memory_id, anchors: [{symbol_id, repo_root, file_path, qualified_name, kind, anchor_kind, anchor_hash, observed_hash, verdict, reason, commit}]}`. `repo_root` identifies the checkout when one memory has anchors for the same symbol in several. | Unknown/ambiguous memory id. |
| `memory_context` | Session-start index: preferences, host lessons, recurring mistakes, pinned, latest session, recent titles, duplicate hints. | none | Context sections with `id`, `kind`, `title`, `updated`, optional `preview`. | Project resolution error. |
| `memory_timeline` (unlisted) | Project history by day. | none | Array of day views with decisions, releases and merges. | Project resolution error. |
| `register_project` (unlisted) | Register a directory and detect its stack. | `name`, `path` | `RegisterProjectResponse`: project fields plus `stack` and optional `stack_error`. | Invalid path, duplicate path, stack detection error (non-fatal). |
| `resolve_conflict` (unlisted) | Settle two contradicting memories; the dropped one is archived into the kept one. | `keep`, `drop` | `{kept, archived}` (short ids). | Unknown id, same id, database error. |
| `save_memory` | Save durable knowledge; same `topic_key` in the same scope updates. | `title`, `content`; `never_run`, `never_edit` and `never_write` are marked as required so that the agent decides them, and a call without them works | `{id, action, topic_key?, pinned, triggers, linked?, similar?, hint?, guard?}`. | Invalid kind, unknown project, unknown `supersedes`, invalid expiry, a `never_run`, `never_edit` or `never_write` that cannot be a guard. |
| `search_memory` | FTS5 search over memories, project names and rules; current project plus global by default. | `query` | Array of hits `{kind, id, title, snippet}`. | Empty query, database/FTS error. |
| `tidy_memories` (unlisted) | Plan (or apply) duplicate merges, stale memories, surplus sessions and orphans. | none | `TidyView`: planned/applied summaries and item lists. | Project resolution error, apply failure. |
| `upsert_tech_rule` (unlisted) | Create or replace a rule for a technology and optional version prefix. | `technology`, `rule` | `TechRule`. | Empty fields, database error. |

## Errors at a glance

- `Validation error: ...` — bad id, missing project, invalid enum, empty field.
- `... not found with id ...` — the row does not exist.
- `id <hex> matches several ...` — a short id is ambiguous; use more digits.
- `Database error: ...` — SQLite failure (locked, constraint, corrupt).
- `Schema error: ...` — the database was migrated by a newer binary or a
  migration checksum changed; the tool refuses to write.

## Adding a tool

1. Add the handler and its `JsonSchema` params.
2. Regenerate the snapshot with the command above and review the diff.
3. Add a row to this table.
4. Run `cargo test -p saispace-mcp` and `sai link check`.
