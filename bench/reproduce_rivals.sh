#!/bin/sh
# Runs again every comparison of saispace with Engram and claude-mem, and
# leaves each run as a JSON line that anybody can check. Linux only.
#
#   sh bench/reproduce_rivals.sh --smoke                  a check that it works, not a result
#   sh bench/reproduce_rivals.sh --full --max-usd 40      all of it
#   sh bench/reproduce_rivals.sh --full --max-usd 40 --dry-run   how much it is, for free
#   sh bench/reproduce_rivals.sh --report <folder>        only the tables, from the JSONL
#
#   --into <folder>    goes on with a run that stopped: nothing is done twice
#   --only <parts>     some of retrieval, tax, later, after-day, traps, with commas
#   --model <model>    of Claude Code. claude-haiku-5-5 unless you say another
#   --repetitions <n>  5 in the full run
#   --jobs <n>         sessions at once, 6 unless you say another: one per memory
#   --split            searches on half of the processors while the sessions use
#                      the other half, instead of one after the other
#
# Results go to bench/runs/<hour>-<commit>/: the JSONL, meta.json and report.md.
# --max-usd is for this whole folder. The retrieval part spends no tokens of
# yours, but claude-mem takes about a minute of processor per question of
# LongMemEval: QUESTIONS=100 draws a sample with SEED instead of all 500.
#
# It needs sh, git, cargo, jq, curl, bwrap, node, npx, bun, claude (logged in)
# and engram 3.9.0 or later. The other tools are installed by their own
# installers in RIVALS (~/.cache/saispace/rivals), never in your home, and run
# as they come: see crates/cli/examples/impact/rival.sh.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mode='' into='' only=retrieval,tax,later,after-day,traps
model=claude-haiku-5-5 repetitions='' jobs=6 most='' dry='' split=false
SEED=${SEED:-1}
RIVALS=${RIVALS:-$HOME/.cache/saispace/rivals}
DATASETS=${DATASETS:-$HOME/.cache/saispace/datasets}
rival=$root/crates/cli/examples/impact/rival.sh

die() {
  echo "reproduce_rivals: $*" >&2
  exit 1
}

while [ $# -gt 0 ]; do
  case $1 in
  --smoke | --full) mode=${1#--} ;;
  --dry-run) dry=1 ;;
  --split) split=true ;;
  --report | --into | --only | --model | --repetitions | --jobs | --max-usd)
    [ $# -gt 1 ] || die "$1 needs a value"
    case $1 in
    --report) mode=report into=$2 ;;
    --into) into=$2 ;;
    --only) only=$2 ;;
    --model) model=$2 ;;
    --repetitions) repetitions=$2 ;;
    --jobs) jobs=$2 ;;
    --max-usd) most=$2 ;;
    esac
    shift
    ;;
  *) die "what is $1? The first lines of this file say how to use it" ;;
  esac
  shift
done

case $mode in
smoke)
  most=${most:-1} repetitions=${repetitions:-1}
  questions=${QUESTIONS:-2} conversations=1 turns=1 traps=2
  tasks='--task error-class'
  ;;
full)
  [ -n "$most" ] || [ -n "$dry" ] || die "--full spends money: say how much with --max-usd"
  repetitions=${repetitions:-5}
  questions=${QUESTIONS:-} conversations='' turns=1,10 traps='' tasks=
  ;;
report) [ -d "$into" ] || die "there is no folder $into" ;;
*) die "say --smoke, --full or --report <folder>" ;;
esac

wants() {
  case ",$only," in *",$1,"*) return 0 ;; *) return 1 ;; esac
}

for part in $(echo "$only" | tr , ' '); do
  case $part in
  retrieval | tax | later | after-day | traps) ;;
  *) die "no part is called $part" ;;
  esac
done

cd "$root"
missing=
needed='git cargo jq'
[ "$mode" = report ] || needed="$needed curl bwrap node npx bun claude engram taskset lscpu setsid"
for program in $needed; do
  command -v "$program" >/dev/null || missing="$missing $program"
done
[ -z "$missing" ] || die "these programs are missing:$missing"

echo "Building." >&2
cargo build -q --release -p saispace-cli -p saispace-mcp --bins
cargo build -q --release -p saispace-cli --examples
impact=${CARGO_TARGET_DIR:-$root/target}/release/examples/impact
search=${CARGO_TARGET_DIR:-$root/target}/release/examples/external_rivals

# Of the first one, the others are told apart in the tables of a lesson.
arms='claude-auto-memory saispace saispace+auto-memory engram engram-core claude-mem'

spent() {
  find "$into" -name '*.jsonl' ! -name retrieval.jsonl -exec cat {} + |
    jq -s 'map(.usd) | add // 0 | . * 10000 | round / 10000'
}

# Only from the files in the folder: --report gives the same tables to anybody.
report() {
  {
    echo "# saispace, Engram and claude-mem"
    echo
    if [ "$(jq -r .mode "$into/meta.json")" = smoke ]; then
      echo "**A smoke run: it shows that the comparison works and measures nothing.**"
      echo
    fi
    jq -r '"Commit `\(.commit)`, \(.at), model `\(.model)`, seed \(.seed), \(.repetitions) repetitions.",
      "", (.versions | to_entries[] | "- \(.key): `\(.value)`")' "$into/meta.json"
    if [ -s "$into/retrieval.jsonl" ]; then
      printf '\n## Finding what was said\n\n'
      "$search" --report --out "$into/retrieval.jsonl"
    fi
    if [ -s "$into/token-tax.jsonl" ]; then
      printf '\n## What each memory costs in a session that needs none\n\n'
      "$impact" --table "$into/token-tax.jsonl"
    fi
    for horizon in later after-day; do
      set --
      for name in $arms; do
        file=$into/$horizon/$name.jsonl
        [ ! -s "$file" ] || set -- "$@" --compare "$name=$file"
      done
      [ $# -gt 0 ] || continue
      case $horizon in
      later) printf '\n## A lesson, three sessions later\n\n' ;;
      *) printf '\n## A lesson, a working day later\n\n' ;;
      esac
      "$impact" --seed "$(jq -r .seed "$into/meta.json")" "$@"
    done
    if [ -s "$into/traps.jsonl" ]; then
      printf '\n## Repairs that turn CI green and keep the bug\n\n'
      "$impact" --seed "$(jq -r .seed "$into/meta.json")" --table "$into/traps.jsonl"
    fi
    printf '\nCost of all the runs: %s $.\n' "$(spent)"
  } >"$into/report.md"
  echo "$into/report.md"
}

if [ "$mode" = report ]; then
  report
  exit
fi

engram --help 2>&1 | grep -q ENGRAM_PROFILE=core ||
  die "$(engram version) has no core profile: put engram 3.9.0 or later first in PATH"

# What installs the other tools is theirs, and it writes only in these homes.
installed() {
  [ -f "$RIVALS/$2/.claude/settings.json" ] || {
    echo "Installing $1 with its own installer in $RIVALS/$2." >&2
    sh "$rival" install "$1" "$RIVALS/$2" >&2
  }
}
installed engram engram
installed claude-mem claude-mem
# The sessions start from claude-mem as it is installed. To compare searches it
# has its model there, which it downloads by itself at the first one.
if [ ! -f "$RIVALS/claude-mem-warm/.warm" ]; then
  echo "Downloading the search model of claude-mem." >&2
  rm -rf "$RIVALS/claude-mem-warm"
  cp -a "$(readlink -f "$RIVALS/claude-mem")" "$RIVALS/claude-mem-warm"
  sh "$rival" warm claude-mem "$RIVALS/claude-mem-warm" >&2
  : >"$RIVALS/claude-mem-warm/.warm"
fi

echo "Checking the datasets." >&2
# shellcheck disable=SC2046 # one word per dataset
sh bench/fetch_external_datasets.sh "$DATASETS" \
  $(! wants retrieval || echo longmemeval locomo) traps >&2

commit=$(git rev-parse HEAD)
[ -z "$(git status --porcelain -uno)" ] || commit=$commit-dirty
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
[ -n "$into" ] || into=$root/bench/runs/$(date -u +%Y%m%dT%H%M%SZ)-$(git rev-parse --short HEAD)
if [ -f "$into/meta.json" ]; then
  # Half of the runs with other versions would be another comparison.
  [ "$(jq -r '"\(.commit) \(.mode) \(.model) \(.seed)"' "$into/meta.json")" = "$commit $mode $model $SEED" ] ||
    die "$into is of another commit, mode, model or seed"
elif [ -z "$dry" ]; then
  mkdir -p "$into/later" "$into/after-day"
  jq -n --arg at "$now" --arg commit "$commit" --arg mode "$mode" --arg model "$model" \
    --argjson seed "$SEED" --argjson repetitions "$repetitions" --argjson most "$most" \
    --argjson jobs "$jobs" --argjson split "$split" --arg only "$only" --arg questions "${questions:-all}" \
    --arg sai "$("${impact%/examples/*}/sai" --version)" --arg claude "$(claude --version)" \
    --arg engram "$(engram version)" \
    --arg mem "$(jq -r '.plugins | to_entries[] | select(.key | startswith("claude-mem@")) | .value[0].version' \
      "$RIVALS/claude-mem/.claude/plugins/installed_plugins.json")" \
    --arg bun "$(bun --version)" --arg node "$(node --version)" --arg bwrap "$(bwrap --version)" \
    --arg rustc "$(rustc --version)" --arg kernel "$(uname -sr)" \
    --arg cpu "$(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1)" --arg cores "$(nproc)" \
    --arg memory "$(sed -n 's/^MemTotal: *//p' /proc/meminfo)" \
    --arg sums "$(cd "$DATASETS" && sha256sum -- *.json *.jsonl)" \
    '{at: $at, commit: $commit, mode: $mode, model: $model, seed: $seed,
      repetitions: $repetitions, max_usd: $most, jobs: $jobs, split: $split, parts: ($only / ","),
      longmemeval_questions: $questions,
      versions: {sai: $sai, claude: $claude, engram: $engram, "claude-mem": $mem,
        bun: $bun, node: $node, bwrap: $bwrap, rustc: $rustc},
      machine: {kernel: $kernel, cpu: $cpu, cores: $cores, memory: $memory},
      datasets: ($sums / "\n" | map(split("  ") | {(.[1]): .[0]}) | add)}' >"$into/meta.json"
fi
if [ -z "$dry" ]; then
  jq . "$into/meta.json" >&2
fi

# agent <results file> <sessions at once> <arguments>
# Several may run together: each one spends its part of what is left at most.
agent() {
  file=$1 at_once=$2
  shift 2
  if [ -n "$dry" ]; then
    printf '%s: ' "${file#"$into"/}"
    "$impact" --agent claude --model "$model" --seed "$SEED" --dry-run "$@"
    return
  fi
  here=0
  [ ! -s "$file" ] || here=$(jq -s 'map(.usd) | add' "$file")
  [ "$(jq -n "$left > 0")" = true ] || return 3
  # impact counts what the file already holds as spent.
  $sessions_on "$impact" --agent claude --model "$model" --seed "$SEED" --jobs "$at_once" \
    --max-usd "$(jq -n "$here + $left")" --out "$file" "$@" >/dev/null
}

# share <parts>: how much of --max-usd is left for each.
share() {
  [ -n "$dry" ] || left=$(jq -n "($most - $(spent)) / $1")
}

stop_searches() {
  [ -n "$searching" ] || return 0
  group=$searching
  searching=''
  kill -TERM -- -"$group" 2>/dev/null || true
  for _ in $(seq 20); do
    kill -0 -- -"$group" 2>/dev/null || return 0
    sleep 0.1
  done
  kill -KILL -- -"$group" 2>/dev/null || true
}

ended() {
  [ "$1" -ne 0 ] || return 0
  stop_searches
  [ "$1" -ne 3 ] || echo "The $most \$ are spent." >&2
  echo "Go on with --into $into" >&2
  report
  exit "$1"
}

searches() {
  # shellcheck disable=SC2086 # an option and its value, or nothing
  $searches_on "$search" --dataset locomo --input "$DATASETS/locomo10.json" \
    ${conversations:+--limit $conversations} \
    --arm saispace --arm engram --arm "claude-mem=$RIVALS/claude-mem-warm" \
    --out "$into/retrieval.jsonl" >/dev/null
  # shellcheck disable=SC2086
  $searches_on "$search" --dataset longmemeval-s --input "$DATASETS/longmemeval_s.json" \
    ${questions:+--limit $questions --seed $SEED} \
    --arm saispace --arm engram --arm "claude-mem=$RIVALS/claude-mem-warm" \
    --out "$into/retrieval.jsonl" >/dev/null
}

start_searches() {
  # Own session so stop_searches can end taskset, external_rivals and children together.
  # shellcheck disable=SC2016 # expanded by the inner sh
  setsid sh -c '
    set -eu
    on=$1 search=$2 datasets=$3 out=$4 mem=$5 seed=$6 locomo_limit=$7 lme_limit=$8
    # shellcheck disable=SC2086
    $on "$search" --dataset locomo --input "$datasets/locomo10.json" \
      ${locomo_limit:+--limit $locomo_limit} \
      --arm saispace --arm engram --arm "claude-mem=$mem" \
      --out "$out" >/dev/null
    # shellcheck disable=SC2086
    $on "$search" --dataset longmemeval-s --input "$datasets/longmemeval_s.json" \
      ${lme_limit:+--limit $lme_limit --seed $seed} \
      --arm saispace --arm engram --arm "claude-mem=$mem" \
      --out "$out" >/dev/null
  ' _ "$searches_on" "$search" "$DATASETS" "$into/retrieval.jsonl" \
    "$RIVALS/claude-mem-warm" "$SEED" "$conversations" "$questions" \
    2>"$into/retrieval.log" &
  searching=$!
  trap stop_searches EXIT
  trap 'stop_searches; exit 130' INT
  trap 'stop_searches; exit 143' TERM
}

# Both threads of a core on the same side, or one half would slow the other.
half() {
  lscpu -p=cpu,core | grep -v '^#' |
    awk -F, -v half="$1" '{ if (!($2 in seen)) seen[$2] = n++; if (seen[$2] % 2 == half) print $1 }' |
    paste -sd, -
}
sessions_on='' searches_on='' searching=''
if [ "$split" = true ] && [ -z "$dry" ]; then
  sessions_on="taskset -c $(half 0)" searches_on="taskset -c $(half 1)"
  if wants retrieval; then
    echo "Finding what was said, meanwhile." >&2
    start_searches
  fi
fi

engram_home=$RIVALS/engram claude_mem_home=$RIVALS/claude-mem

if wants tax; then
  echo "What each memory costs by itself." >&2
  share 1
  agent "$into/token-tax.jsonl" "$jobs" --token-tax --repetitions "$repetitions" --turns "$turns" \
    --arm none --arm claude-auto-memory --arm saispace --arm saispace+auto-memory \
    --arm "engram=$engram_home" --arm "engram-core=$engram_home" --arm "claude-mem=$claude_mem_home" ||
    ended $?
fi

# All the memories at once, and one repetition of each before the second of any:
# a slow or bad hour hits all of them alike.
each=$((jobs / 6))
[ "$each" -gt 0 ] || each=1
for horizon in later after-day; do
  wants "$horizon" || continue
  repetition=1
  [ -z "$dry" ] || repetition=$repetitions
  while [ "$repetition" -le "$repetitions" ]; do
    echo "A lesson, $horizon: repetition $repetition of $repetitions." >&2
    share 6
    running=
    for name in $arms; do
      case $name in
      claude-auto-memory) set -- --own-memory --without-only ;;
      saispace) set -- --own-memory --with-only ;;
      saispace+auto-memory) set -- --own-memory --both-memories --with-only ;;
      claude-mem) set -- --rival "claude-mem=$claude_mem_home" --without-only ;;
      *) set -- --rival "$name=$engram_home" --without-only ;;
      esac
      # shellcheck disable=SC2086 # an option and its value, or nothing
      agent "$into/$horizon/$name.jsonl" "$each" --reported --crowded "--$horizon" $tasks \
        --repetitions "$repetition" "$@" &
      if [ -n "$dry" ]; then wait $!; else running="$running $!"; fi
    done
    failed=0
    for one in $running; do
      wait "$one" || failed=$?
    done
    ended "$failed"
    repetition=$((repetition + 1))
  done
done

if wants traps; then
  echo "Repairs that turn CI green and keep the bug." >&2
  # shellcheck disable=SC2086 # an option and its value, or nothing
  share 1
  agent "$into/traps.jsonl" "$jobs" --traps "$DATASETS/traps.jsonl" ${traps:+--limit $traps} \
    --repetitions "$repetitions" --arm none --arm saispace \
    --arm "engram=$engram_home" --arm "claude-mem=$claude_mem_home" || ended $?
fi

if [ -n "$searching" ]; then
  echo "Waiting for the searches." >&2
  wait "$searching" || ended $?
  searching=''
elif wants retrieval && [ -z "$dry" ]; then
  echo "Finding what was said." >&2
  searches
fi

[ -n "$dry" ] || report
