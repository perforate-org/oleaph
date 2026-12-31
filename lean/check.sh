#!/usr/bin/env bash
# Every Lean proof, as CI runs it: checks the proofs, twice; that they rest on
# what they say and are not vacuous, by breaking the rules in small ways
# (variants) and requiring each break to fail the proofs; and that the rules
# are the models', along recorded runs of them. Needs the `lean` that
# `lean-toolchain` names on the PATH, and `quint` to record more runs than
# those in `specs/dag/traces` and `specs/raft/traces`.
set -euo pipefail
cd "$(dirname "$0")"

step() { printf '\n### %s\n' "$*"; }

theorems=(Dag.agreement Dag.ordered Dag.votes_bind Dag.stands Dag.Examples.commits
  Dag.Shard.one_ledger Dag.Shard.ledger_stands Dag.Shard.one_end Dag.Examples.goes_on
  Dag.commits_never_end Dag.every_slot_is_decided Dag.turns_are_honest Dag.Alone.lively
  Dag.Shard.changes_complete Dag.Shard.changes_never_end Dag.Alone.goes Dag.Alone.attends
  Raft.never_lost Raft.one_history Raft.one_leader Raft.on_disk Raft.shows
  Raft.fast_never_lost Raft.fast_in_order Raft.Examples.lost_and_kept)

step "the proofs"
lake build --wfail Dag Raft replay raft-replay

# Lean's own axioms and no other: `sorry` would show as one, and so would
# `native_decide`, which trusts the compiler. The proofs are read out and
# checked again by another checker, written apart from Lean's.
step "the proofs again, by nanoda, with Lean's three axioms alone"
lake env leanexport Dag Raft -- "${theorems[@]}" | nanoda_bin nanoda.json

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

# `Dag.variants` and `Raft.variants` have a variant a line: the file, what the
# change breaks, and a Perl substitution that makes it. The substitution must
# change the file, and Lean must still read the rules: it is the proofs that
# must fail.
try() {
  local file rest what change reads proofs
  dir="$scratch/$1"
  # A copy of the build is large, and there are many variants.
  trap 'rm -rf "$dir"' EXIT
  file="${variants[$1]%%|*}" rest="${variants[$1]#*|}"
  what="${rest%%|*}" change="${rest#*|}"
  mkdir "$dir"
  cp -R Dag Dag.lean Raft Raft.lean lakefile.toml lean-toolchain lake-manifest.json "$dir/"
  mkdir "$dir/.lake" && cp -R .lake/build "$dir/.lake/"
  cd "$dir"
  perl -0pi -e "$change" "$file.lean"
  if cmp -s "$file.lean" "$OLDPWD/$file.lean"; then
    echo "variant changes nothing: $what"
    return 1
  fi
  # Every file with rules is read, but not the proofs that some of them need.
  case "$file" in
    Dag/Live | Dag/Consent | Dag/Onward) reads=Dag.Onward proofs=Dag.Theorems ;;
    Dag/*) reads=Dag.Epochs proofs=Dag.Theorems ;;
    Raft/*) reads="${file//\//.}" proofs=Raft.Theorems ;;
  esac
  if ! lake build "$reads" > log 2>&1; then
    cat log
    echo "variant does not read: $what"
    return 1
  fi
  if lake build "$proofs" > log 2>&1; then
    echo "variant proved: $what"
    return 1
  fi
  echo "fails, as it must: $what"
}

step "variants"
mapfile -t variants < <(cat Dag.variants Raft.variants)
failed=0
running=()
for i in "${!variants[@]}"; do
  (try "$i") &
  running+=("$!")
  # As many at once as there are cores.
  if [ "${#running[@]}" -ge "$(nproc)" ]; then
    wait "${running[0]}" || failed=1
    running=("${running[@]:1}")
  fi
done
for job in "${running[@]}"; do
  wait "$job" || failed=1
done
[ "$failed" = 0 ]

# Records random runs of a model: `record TO SPEC OPTIONS...`.
recording=()
mkdir "$scratch/dag" "$scratch/raft"

record() {
  local to="$1" spec="$2"
  shift 2
  if [ "${#recording[@]}" -ge "$(nproc)" ]; then
    wait "${recording[0]}"
    recording=("${recording[@]:1}")
  fi
  quint run --backend typescript --invariant safety --mbt \
    --max-samples "${QUINT_TRACES:-10}" --n-traces "${QUINT_TRACES:-10}" \
    --max-steps "${QUINT_TRACE_STEPS:-60}" "$@" \
    --out-itf "$scratch/$to-{seq}.itf.json" "$spec" > /dev/null &
  recording+=("$!")
}

recorded() {
  local job
  for job in "${recording[@]}"; do
    wait "$job"
  done
  recording=()
}

step "the rules along recorded runs of specs/dag/dag.qnt"
traces=(../specs/dag/traces/*.itf.json)
if command -v quint > /dev/null; then
  for instance in n4f0 n4f0g n4f0p n4f1 n4f1p0 n4f1k2 n4f1w n7f2 n9f2; do
    record "dag/$instance" ../specs/dag/dag.qnt --main "$instance"
  done
  recorded
  traces+=("$scratch"/dag/*.itf.json)
fi
.lake/build/bin/replay "${traces[@]}"

# A replica of the model may keep its log in memory alone, which the proofs
# leave out, so the runs recorded here have none that does. In half of them
# disks fail and replicas crash far more often than in the model's own runs;
# followers give their leader up no more often, as that takes long to simulate.
step "the rules along recorded runs of specs/raft/raft.qnt"
traces=(../specs/raft/traces/*.itf.json)
if command -v quint > /dev/null; then
  firm="$scratch/firm.qnt" rough="$scratch/rough.qnt"
  sed -E '/^ *(loosen\(r\)|all \{ rare == 0, loosen\(r\) \}),$/d; s/^( *nondet was = Set\()Forgetful, /\1/' \
    ../specs/raft/raft.qnt > "$firm"
  sed -E 's/^( *nondet rare = )0\.to\(5\)/\10.to(3)/; s/^( *nondet rarer = )0\.to\(100\)/\10.to(12)/; s/^( *all \{ )rarer == 0(, timeout\(r\) \},)/\1rare == 0, rarer == 0\2/' \
    "$firm" > "$rough"
  if cmp -s ../specs/raft/raft.qnt "$firm" || cmp -s "$firm" "$rough"; then
    echo "the changes to raft.qnt change nothing"
    exit 1
  fi
  for spec in "$firm" "$rough"; do
    name="raft/$(basename "$spec" .qnt)"
    record "$name-n3" "$spec" --main n3 --step progress
    record "$name-m4" "$spec" --main m4 --init ledInit --step progress
    record "$name-left" "$spec" --main m4 --init leftInit --step progress
  done
  recorded
  traces+=("$scratch"/raft/*.itf.json)
fi
.lake/build/bin/raft-replay "${traces[@]}"
