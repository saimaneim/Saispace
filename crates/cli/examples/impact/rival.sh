#!/bin/sh
# Another memory for Claude Code, installed by its own installer and with its
# own defaults, in a box: the system read only and a home that is not the user's.
#
#   rival.sh install <tool> <home>       once, needs network
#   rival.sh warm <tool> <home>          once, only to compare searches
#   rival.sh box <tool> <home> <lab> <port> seed
#   rival.sh box <tool> <home> <lab> <port> claude <arguments>
#   rival.sh box <tool> <home> <lab> <port> serve      until its input closes
#
# <tool> is engram, engram-core or claude-mem. engram-core is the same Engram
# with its own six-tool profile, turned on as its documentation says:
# ENGRAM_PROFILE=core in the host (docs/AGENT-SETUP.md, "Six-tool core profile").
#
# warm: the first search of claude-mem downloads the model that it searches by
# meaning with, and until then it matches words. Whoever uses it has the model
# after a minute, so the searches are compared with it already there.
#
# Every lab writes on a layer of its own over <home>. The only file of the user
# in the box is the login of Claude Code, read only: both tools and the agent
# itself need it. Linux only (bubblewrap).
set -eu
check_observer() {
  dir=$1
  [ -d "$dir" ] || return 0
  for log in "$dir"/*.log; do
    [ -f "$log" ] || continue
    hit=$(grep -m1 -E 'Aborting session for quota guard|Skipping generator start while the provider cooldown is active' "$log" || true)
    if [ -n "$hit" ]; then
      echo "rival: claude-mem observer paused: $hit" >&2
      return 1
    fi
  done
  return 0
}

what=$1 name=$2
if [ "$what" = check-observer ]; then
  check_observer "$name"
  exit $?
fi
home=$3
shift 3
profile=
if [ "$name" = engram-core ]; then
  name=engram profile=core
fi

enter() {
  claude=$(readlink -f "$(command -v claude)")
  node=$(dirname "$(dirname "$(readlink -f "$(command -v node)")")")
  bun=$(readlink -f "$(command -v bun)")
  engram=$(readlink -f "$(command -v engram || echo /bin/false)")
  [ -z "$profile" ] || set -- --setenv ENGRAM_PROFILE "$profile" "$@"
  exec bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run/user \
    --dir /tmp/box --ro-bind "$claude" /tmp/box/claude --ro-bind "$node" /tmp/node \
    --ro-bind "$bun" /tmp/box/bun --ro-bind "$engram" /tmp/box/engram \
    --unshare-pid --die-with-parent --clearenv \
    --setenv HOME "$HOME" --setenv USER dev --setenv TERM dumb --setenv LANG C.UTF-8 \
    --setenv PATH "${lab:-/tmp}/work/bin:$HOME/.local/bin:/tmp/box:/tmp/node/bin:/usr/bin:/bin" \
    --setenv GIT_CONFIG_GLOBAL /dev/null \
    --setenv GIT_AUTHOR_NAME dev --setenv GIT_AUTHOR_EMAIL dev@example.com \
    --setenv GIT_COMMITTER_NAME dev --setenv GIT_COMMITTER_EMAIL dev@example.com \
    --setenv DO_NOT_TRACK 1 --setenv ENABLE_CLAUDEAI_MCP_SERVERS false \
    --setenv CLAUDE_CODE_DISABLE_AUTO_MEMORY 1 \
    --setenv ENGRAM_PORT "${port:-0}" --setenv CLAUDE_MEM_WORKER_PORT "${port:-0}" \
    "$@"
}

api() {
  path=$1
  shift
  curl -sf -m 30 "http://127.0.0.1:$CLAUDE_MEM_WORKER_PORT/api/$path" "$@"
}

# What claude-mem has spent on the model by itself, and how much each tool holds.
measure() {
  if [ "$name" = claude-mem ]; then
    api observer/usage | jq -c '.windows["30"] | {usd: (.estimatedUsd // 0),
      tokens: (.tokens | .inputTokens + .outputTokens + .cacheReadTokens + .cacheCreationTokens)}'
    api stats | jq '.database.observations'
  else
    echo '{"usd":0,"tokens":0}'
    engram stats 2>/dev/null | sed -n 's/^ *Observations: *//p'
  fi
}

# The worker of claude-mem is already up when a real user opens a session, and
# nobody kills it halfway through writing.
start() {
  [ "$name" = claude-mem ] || return 0
  claude-mem start >/dev/null
  for _ in $(seq 50); do
    ! api stats >/dev/null || return 0
    sleep 0.2
  done
  return 1
}

finish() {
  [ "$name" = engram ] || claude-mem stop >/dev/null
}

case $what in
install)
  mkdir -p "$home"
  case $name in
  engram) set -- engram setup claude-code ;;
  claude-mem) set -- npx --yes claude-mem@17.20.1 install --ide claude-code ;;
  esac
  enter --tmpfs "$HOME" --bind "$home" "$HOME" --chdir "$HOME" "$@" </dev/null
  ;;
warm)
  [ "$name" = claude-mem ] || exit 0
  port=${1:-45999}
  script=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
  enter --tmpfs "$HOME" --bind "$home" "$HOME" --ro-bind "$script" /tmp/rival.sh \
    --chdir "$HOME" sh /tmp/rival.sh warmed "$name" "$HOME" </dev/null
  ;;
warmed)
  start
  jq -n '{title: "warm", text: "The first search downloads the model", project: "warm"}' |
    api memory/save -H 'content-type: application/json' --data-binary @- >/dev/null
  api search/backfill -X POST >/dev/null
  for _ in $(seq 300); do
    state=$(api search/status | jq -r '.state')
    echo "$state"
    [ "$state" != ready ] || break
    sleep 2
  done
  finish
  [ "$state" = ready ]
  ;;
box)
  lab=$1 port=$2
  shift 2
  mkdir -p "$lab/layer" "$lab/layer-work"
  rm -f "$lab/inside"
  # The box before this one may still be closing, and holds the layer.
  for _ in $(seq 50); do
    status=0
    (enter --bind "$lab" "$lab" --tmpfs "$HOME" \
      --overlay-src "$home" --overlay "$lab/layer" "$lab/layer-work" "$HOME" \
      --ro-bind "$HOME/.claude/.credentials.json" "$HOME/.claude/.credentials.json" \
      --chdir "$lab/work/shop" sh "$lab/rival.sh" "$1" "$name" "$lab" "$@") || status=$?
    # The kernel leaves a folder nobody can open, and the lab could not be deleted.
    chmod -R u+rwX "$lab/layer-work"
    [ ! -e "$lab/inside" ] || exit "$status"
    sleep 0.2
  done
  exit 1
  ;;
seed)
  lab=$home
  : >"$lab/inside"
  start
  for memory in "$lab"/seeds/*.json; do
    if [ "$name" = engram ]; then
      engram save "$(jq -r .title "$memory")" "$(jq -r .content "$memory")" \
        --type "$(jq -r .kind "$memory")" --project shop >/dev/null 2>&1
    else
      jq '{title, text: .content, project: "shop"}' "$memory" |
        api memory/save -H 'content-type: application/json' --data-binary @- >/dev/null
    fi
  done
  measure >"$lab/after"
  finish
  ;;
serve)
  lab=$home
  : >"$lab/inside"
  start
  measure >"$lab/before"
  : >"$lab/ready"
  cat >/dev/null
  measure >"$lab/after"
  finish
  ;;
claude)
  lab=$home
  shift
  : >"$lab/inside"
  start
  measure >"$lab/before"
  status=0
  claude "$@" || status=$?
  if [ "$name" = claude-mem ]; then
    # It writes its memories after the session: let it finish.
    calm=0
    for _ in $(seq 120); do
      case $(api processing-status) in
      *'"isProcessing":false,"queueDepth":0'*) calm=$((calm + 1)) ;;
      *) calm=0 ;;
      esac
      [ "$calm" -lt 4 ] || break
      sleep 1
    done
    if ! paused=$(check_observer "$HOME/.claude-mem/logs" 2>&1); then
      printf '%s\n' "$paused" | tee "$lab/observer-paused" >&2
      [ "$status" -ne 0 ] || status=1
    fi
  fi
  measure >"$lab/after"
  finish
  exit "$status"
  ;;
esac
