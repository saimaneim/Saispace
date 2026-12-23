#!/usr/bin/env bash
# Regenerates tests/fixtures/db/v<X>_<Y>_<Z>.sqlite from a release tag (0.2.0 or
# later), e.g. `scripts/make-db-fixture.sh 0.2.2`. A second argument names a
# published `sai` of that version, which saves building the tag.
#
# The fixture is committed so CI does not need an old toolchain. Run this only
# when the fixture itself must change; the matching upgrade_from_v<X>_<Y>_<Z>
# test asserts the row counts and the search results seeded here.
set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ] || ! [[ $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: $0 <version> [published-sai]   (for example 0.2.2)" >&2
  exit 2
fi
version=$1
sai=${2:+$(realpath "$2")}
name="v${version//./_}"
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY \
  GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE GIT_PREFIX

root=$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
work=$(mktemp -d)
work=$(CDPATH= cd -- "$work" && pwd)
trap 'rm -f "${tmp:-}"; git -C "$root" worktree remove --force "$work/repo" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

if [ -z "$sai" ]; then
  mkdir -p "$work/no-hooks"
  git -C "$root" -c core.hooksPath="$work/no-hooks" \
    worktree add --detach "$work/repo" "refs/tags/v$version" >/dev/null
  sai=$(cd "$work/repo" && CARGO_TARGET_DIR="$work/target" \
    cargo build --message-format=json -q -p saispace-cli --bin sai |
    python3 -c 'import json, sys
found = None
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target") or {}
    if message.get("executable") and target.get("name") == "sai":
        found = message["executable"]
if found:
    print(found)')
fi

repo="$work/project"
mkdir -p "$repo"
git -C "$repo" init -q
export SAISPACE_DB_PATH="$work/saispace.db"
unset SAISPACE_PROJECT
if ! SAISPACE_DB_PATH="$work/version.db" "$sai" --version | grep -qF "sai $version "; then
  echo "no sai $version to run: '$sai'" >&2
  exit 1
fi

(
  cd "$repo"
  "$sai" init fixture >/dev/null
  "$sai" memory save --global --kind decision --topic architecture/storage \
    --title "SQLite as single store" \
    --content "CLI, MCP and desktop share one SQLite database with FTS5 search." >/dev/null
  "$sai" memory save --global --kind bugfix --topic errors/wal \
    --title "Truncate the WAL on exit" \
    --content "A large WAL makes every short-lived command slow, so checkpoint it before exiting." >/dev/null
  "$sai" memory save --global --kind preference --topic style/output \
    --title "Plain text output" \
    --content "Use plain text when piped and color only in an interactive terminal." >/dev/null
  "$sai" memory save --global --kind discovery --topic agents/recall \
    --title "Recall lessons on repeated errors" \
    --content "An exact error line brings a remembered lesson back before retrying." >/dev/null
  "$sai" memory save --global --kind note --topic release/versions \
    --title "Schema versions are timestamps" \
    --content "Migration files use a timestamp prefix, not sequential numbers." >/dev/null
  if "$sai" plan --help >/dev/null 2>&1; then
    "$sai" plan goal "Ship $version" --criteria "fixture ready" \
      --task "Write migrations" "Seed memories" >/dev/null
  else
    # From 0.4.0 on: no plan, and a link, a trigger, a deadline and a personal
    # memory of the project instead.
    "$sai" memory save --kind bugfix --topic deploy/order \
      --title "Migrate before the deploy" --content "Learned: run the migration first." \
      --trigger "relation orders does not exist" >/dev/null
    "$sai" memory save --kind decision --topic deploy/pipeline \
      --title "Migrate in the pipeline" --content "The pipeline runs it now." >/dev/null
    "$sai" memory save --title "No quota left" --content "Until the end of the year." \
      --until 2099-12-31 >/dev/null
    "$sai" memory save --personal --title "My shortcut" --content "Only on this machine." >/dev/null
    # shellcheck disable=SC2046
    "$sai" memory connect $(sqlite3 "$SAISPACE_DB_PATH" \
      "SELECT lower(hex(id)) FROM memories WHERE topic_key LIKE 'deploy-%' ORDER BY topic_key") >/dev/null
  fi
)

# The fixture is committed: do not leak the temporary checkout path.
sqlite3 "$SAISPACE_DB_PATH" \
  "UPDATE projects SET path='/fixture/repo' WHERE name='fixture';
   PRAGMA wal_checkpoint(TRUNCATE);" >/dev/null
mkdir -p "$root/tests/fixtures/db"
tmp=$(mktemp "$root/tests/fixtures/db/.$name.XXXXXX")
cp "$SAISPACE_DB_PATH" "$tmp"
chmod 644 "$tmp"
mv "$tmp" "$root/tests/fixtures/db/$name.sqlite"

echo "wrote tests/fixtures/db/$name.sqlite"
