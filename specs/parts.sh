#!/usr/bin/env bash
# The parts of the specs' checks that quint-specs.yml runs on every change, as a
# JSON array of {"name": ..., "replay": ..., "checks": [{"spec": ...,
# "part": ..., "shard": "I/N"}, ...]}: one CI job each, which runs its checks
# one after the other. The parts are `mutants`, `simulate` and `replay` (see
# common.sh), and only those a spec's check.sh has. A check.sh that sets
# `simulate_shards=N` has its simulations run as N shards (QUINT_SHARD in
# common.sh); every other part is one shard, 0/1.
#
# Most parts take under a minute, and one job each of them held a runner
# for as long to set it up, some fifty for a change to every spec: they run
# eight to a job. A shard of several, a replay, which builds Rust, and the
# parts a check.sh names in `own_jobs="PART..."` have a job of their own.
#
# Usage: specs/parts.sh [BASE [PATH...]]
#
# With BASE, a git revision, only the parts a change since BASE concerns.
# `mutants` and `simulate` read the spec alone: they run when it changes,
# as specs/list.sh decides, PATHs included. `replay` replays the spec's
# runs against the crate its check.sh tests (`cargo test -p CRATE`), so it
# runs as well when that crate changes, or a crate of the workspace it
# depends on, or what every build reads (Cargo.lock, Cargo.toml,
# rust-toolchain.toml, .cargo/). Needs cargo and jq.
set -euo pipefail
cd "$(dirname "$0")/.."

specs="$(specs/list.sh "$@")"
changed=()
if [ $# -gt 0 ]; then
  while IFS= read -r path; do
    changed+=("$path")
  done < <(git diff --name-only "$1...HEAD")
fi

# The directories, relative to the root, of CRATE and of every crate of
# the repository it depends on, one to a line. What a crate outside the
# workspace (vendor/) depends on, cargo does not say here.
crate_dirs() {
  # Any toolchain reads the metadata: the pinned one need not be installed.
  RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}" cargo metadata --no-deps --format-version 1 \
    | jq -r --arg crate "$1" --arg root "$PWD/" '
        [.packages[] | {
          key: (.manifest_path | rtrimstr("/Cargo.toml")),
          value: {name: .name, deps: [.dependencies[] | .path | values]}
        }] | from_entries as $crates
        | def closure: . as $seen
            | ([$seen[] | $crates[.] // {deps: []} | .deps[]] + $seen | unique) as $more
            | if $more == $seen then $seen else $more | closure end;
          [$crates | to_entries[] | select(.value.name == $crate) | .key]
          | if . == [] then error("no crate is named \($crate)") else . end
          | closure | .[] | ltrimstr($root)'
}

# Whether a change since BASE touches the Rust code CRATE builds from.
touches() {
  local path dir dirs
  # In a condition, where `set -e` lets a failure pass.
  dirs="$(crate_dirs "$1")" || exit
  for path in ${changed[@]+"${changed[@]}"}; do
    case "$path" in
      Cargo.lock | Cargo.toml | rust-toolchain.toml | .cargo/*) return 0 ;;
    esac
    while IFS= read -r dir; do
      case "$path" in "$dir"/*) return 0 ;; esac
    done <<< "$dirs"
  done
  return 1
}

batch=8

for check in specs/*/check.sh; do
  spec="${check#specs/}"
  spec="${spec%/check.sh}"
  for part in mutants simulate replay; do
    grep -q "^if runs $part; then" "$check" || continue
    if [ $# -eq 0 ] || jq -e --arg spec "$spec" 'index($spec)' <<< "$specs" > /dev/null; then
      :
    elif [ "$part" = replay ]; then
      crate="$(grep -oE -- '-p [a-z0-9-]+' "$check" | head -n 1 | cut -d' ' -f2)"
      [ -n "$crate" ] && touches "$crate" || continue
    else
      continue
    fi
    shards=1
    if [ "$part" = simulate ]; then
      shards="$(sed -n 's/^simulate_shards=\([0-9][0-9]*\)$/\1/p' "$check")"
      shards="${shards:-1}"
    fi
    own=false
    case " $(sed -n 's/^own_jobs="\(.*\)"$/\1/p' "$check") replay " in
      *" $part "*) own=true ;;
    esac
    for ((shard = 0; shard < shards; shard++)); do
      printf '{"own":%s,"spec":"%s","part":"%s","shard":"%s/%s"}\n' "$own" "$spec" "$part" "$shard" "$shards"
    done
  done
done | jq -sc --argjson batch "$batch" '
  def job(name): {name: name, replay: any(.[]; .part == "replay"), checks: map(del(.own))};
  map(select(.own)) as $own
  | map(select(.own | not)) as $rest
  | ($own | map([.] | job("\(.[0].spec), \(.[0].part) \(.[0].shard)")))
    + [range(0; $rest | length; $batch) as $i
       | $rest[$i:$i + $batch]
       | job("\(.[0].spec), \(.[0].part) to \(.[-1].spec), \(.[-1].part)")]'
