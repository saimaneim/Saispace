# Static checks

Project rules are TOML files in `.agents/checks/`, executed by `sai check` in
Rust. They cost zero prompt tokens: the same rule catches the same mistake on
every run.

- Match kinds: `forbid`, `require`, `max_lines`, `refs_exist`, `block`,
  `unused_symbols`, `set_covered`, `element`, `contrast`, and CSS token checks
  (see [crates/rules/README.md](../crates/rules/README.md)).
- Glob scoping, file guards (`only_if`, `unless`), line/match exceptions and
  `within` span filtering.
- `--json` output for agents, `--strict` to fail on warnings; enforced by
  `.githooks/pre-push` and CI.

```sh
sai check                 # all rules
sai check src/ --rule ui-no-raw-colors --json
```

## While the agent works

With the hooks of `sai setup`, the agent hears about a broken rule right after the
change that broke it, by its edit tool or by the shell. Only rules that one file
can break: those that compare files wait for `sai check`. What the last commit
already had is left out, and each finding is said once per session.

## Authoring a rule

```sh
sai rule add --id no-unwrap --files 'crates/**/*.rs' --forbid '\.unwrap\(\)'
sai rule list
sai rule show no-unwrap
sai rule rm no-unwrap
```

`sai rule add` writes the TOML and reports how many current files it covers
and how many violations it would raise today.

## Context for a file

```sh
sai context src/app.ts
```

Prints the rules that apply to those paths, their guides and the project
memory attached to them, so an agent gets the rule before writing code.

## Installed checks

Every rule in `.agents/checks`, kept in step by `.agents/links/checks-docs.toml`.

- `anchor-bounded-reads`
- `anchor-checkout-key`
- `component-size`
- `desktop-launcher-never-removed`
- `mcp-client-paths-single-source`
- `mcp-no-stdout`
- `rust-no-dbg`
- `rust-no-print-in-libs`
- `rust-no-unwrap`
- `ui-design-guide`
- `ui-no-any`
- `ui-no-console`
- `ui-no-raw-colors`
- `ui-pre-wraps`
