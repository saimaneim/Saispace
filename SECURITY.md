# Security policy

saispace stores memory and rules on your machine and feeds them to
coding agents, so a bug here can leak data that was never meant to leave the
project.

## Supported versions

Only the latest release gets fixes. The release line moves fast; upgrade with
`sai update` (or your package manager) before reporting.

| Version | Supported |
|---|---|
| Latest release | Yes |
| Anything older | No |

## Reporting a vulnerability

Do **not** open a public issue.

- Preferred: [report it privately](https://github.com/saimaneim/saispace/security/advisories/new)
  through GitHub Security Advisories. It stays between us until there is a fix
  and a CVE can be requested if it is worth one.
- Fallback if advisories fail: email samiLiebre@proton.me.

Please include the version (`sai --version`), the interface you used (`sai`,
`saispace-mcp`, `sai tui`, desktop app), the steps to reproduce and what an
attacker gets. A redacted database or a failing test is more useful than a
description.

I answer within a few days, best effort, and I will tell you when it is fixed
and released. Credit in the advisory unless you prefer otherwise.

## In scope

Anything that breaks one of these promises:

- **Credentials never reach disk in clear.** Credentials matched by the
  redaction rules must not be written to SQLite, logs, session context or MCP
  responses.
- **Memory is project-scoped.** A repository's memory, rules or checks must not
  be injected into another project, and `sai sync` must not publish
  personal-scoped memory.
- **Agents cannot escalate.** Hooks and MCP tools do what they claim and
  nothing more: no arbitrary command execution from database content, no path
  traversal outside the paths they accept, no write outside the configured
  database.
- **The desktop app** does not expose the database to another
  origin, and its Tauri commands are limited to what the UI needs.
- **Installer and releases** (`install.sh`, archives, Homebrew formula and
  cask, checksums) are what the workflow built, not a substituted binary.

## Out of scope

- Data already readable by the user running saispace: the database is local and
  unencrypted on purpose, so local reads are not a vulnerability.
- A coding agent doing something harmful with memory it was given: that is the
  agent's policy, not this repository. Report prompt-injection tricks that
  bypass the redaction or scoping rules above, though.
- Dependencies with a published advisory and no saispace-side issue: report
  them upstream. Dependabot watches our lockfiles.
- Missing hardening without a concrete attack (for example, an unset HTTP
  header on a service this project does not run).

## What I do

Security fixes are released as a patch version with a note in
[CHANGELOG.md](CHANGELOG.md). If a fix needs a migration, the release notes say
so before you upgrade.
