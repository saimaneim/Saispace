# saispace workflow

- Before asking or acting, search the project memory: `sai memory search "<text>"` or the MCP tool `search_memory`. Never ask the user to repeat what is already saved.
- To read code, `sai code <name>` prints a symbol with its callers, tests and lessons in one call; `sai code <file>` prints an outline. Before finishing an edit, `sai code --changed` lists the callers left behind and the tests to run.
- When an error repeats, search with its exact line: `sai memory search "<error line>"`.
- When you fix a mistake of your own, save the lesson with its cause and the exact line as trigger: `sai memory save --kind bugfix --title "<title>" --content "<cause and fix>" --trigger "<error line>"`.
- When the user corrects you, save it as a preference: `sai memory save --kind preference --title "<title>" --content "<the rule>"`. If it forbids a shell command, editing a file or some code in every situation, add `--never-run "<command>"`, `--never-edit "<glob>"` or `--never-write "<glob>: <code>"`.
- Save decisions and pending work that were costly to find (what, why, where) with `sai memory save` or the MCP tool `save_memory`. Never save secrets or logs.
- Before calling a code change done, run `sai check` and fix what fails.
