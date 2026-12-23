# saispace in Hermes

```sh
sai setup hermes   # MCP server, memory plugin and its hooks
sai setup rules    # your rules and the saispace workflow in ~/.hermes/SOUL.md
```

`sai setup hermes` does three things:

- adds `saispace` under `mcp_servers:` in `~/.hermes/config.yaml` (or
  `$HERMES_HOME`), so Hermes can search and save memory;
- installs this plugin in `~/.hermes/plugins/saispace` and enables it with
  `hermes plugins enable saispace`;
- the plugin injects the project's memory index on the first turn, reminds the
  agent to save a lesson when you correct it, stops a shell command that a
  lesson's `cmd:` guard matches, and appends the saved fix when a tool fails
  with an error a lesson names.

The plugin only calls the local `sai` CLI, with a 5-second limit per call, so
a missing `sai` never blocks Hermes.

To remove it: `sai setup hermes --uninstall`.
