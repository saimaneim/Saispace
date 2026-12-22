# saispace workflow

- Before asking or acting, search the project memory: `sai memory search "<text>"` or the MCP tool `search_memory`. Never ask the user to repeat what is already saved.
- When an error repeats, search with its exact line: `sai memory search "<error line>"`.
- When you fix a mistake of your own, save the lesson with its cause and the exact line as trigger: `sai memory save --kind bugfix --title "<title>" --content "<cause and fix>" --trigger "<error line>"`.
- When that mistake can be recognised before it runs, add a guard so it is stopped next time: `--trigger 'cmd:<regex>'` for a shell command, `--trigger 'seen:<field>@<tool>'` for a tool argument that must come from an earlier result.
- When the user corrects you, save it as a preference: `sai memory save --kind preference --title "<title>" --content "<the rule>"`.
- Save decisions and pending work that were costly to find (what, why, where) with `sai memory save` or the MCP tool `save_memory`. Never save secrets or logs.
- Before calling a code change done, run `sai check` and fix what fails.
