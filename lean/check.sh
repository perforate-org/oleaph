#!/usr/bin/env bash
# Every Lean proof, as CI runs it: checks the proofs, twice; that they rest on
# what they say and are not vacuous, by breaking the rules in small ways
# (variants) and requiring each break to fail the proofs; and that the rules
# are the model's, along recorded runs of it. Needs the `lean` that
# `lean-toolchain` names on the PATH, and `quint` to record more runs than the
# one in `specs/dag/traces`.
set -euo pipefail
cd "$(dirname "$0")"

step() { printf '\n### %s\n' "$*"; }

theorems=(Dag.agreement Dag.ordered Dag.votes_bind Dag.stands Dag.Examples.commits
  Dag.Shard.one_ledger Dag.Shard.ledger_stands Dag.Shard.one_end Dag.Examples.goes_on)

step "the proofs"
lake build --wfail Dag replay

# Lean's own axioms and no other: `sorry` would show as one, and so would
# `native_decide`, which trusts the compiler. The proofs are read out and
# checked again by another checker, written apart from Lean's.
step "the proofs again, by nanoda, with Lean's three axioms alone"
lake env leanexport Dag -- "${theorems[@]}" | nanoda_bin nanoda.json

# A variant: the file, what the change breaks, and a Perl substitution that
# makes it. The substitution must change the file, and Lean must still read
# the rules: it is the proofs that must fail.
variants=(
  "Protocol|a third of the members lie|s{third : 3 \* f \+ 1 ≤ n}{third : 3 * f ≤ n}"
  "Protocol|the fast path does without more votes than may lie|s{spare : p ≤ f}{spare : p ≤ f + 1}"
  "Protocol|a quorum one short|s{Nat := K\.n - K\.f}{Nat := K.n - K.f - 1}"
  "Protocol|the fast path one vote short|s{Nat := K\.n - K\.p}{Nat := K.n - K.p - 1}"
  "Protocol|a block refers to two blocks of an author and round|s{    !\(C\.author q == C\.author q' && C\.round q == C\.round q'\) \|\| q == q'\) &&}{    true || q == q') &&}"
  "Protocol|a leader sweeps up fewer than a quorum|s{K\.quorum ≤ tally C \(C\.refs b\)}{K.f ≤ tally C (C.refs b)}"
  "Protocol|a claim that is not checked|s{      \| some c => shows C D ⟨C\.round b - 2, k⟩ c\)}{      | some _ => true)}"
  "Protocol|a claim of fewer votes than a quorum|s{inSlot C s t && decide \(K\.quorum ≤ tally C D \(votes C t\)\)\n}{inSlot C s t && decide (K.f ≤ tally C D (votes C t))\n}"
  "Protocol|takes a block in without what it refers to|s{\(\(C\.refs b\)\.all fun q => !needs C last b q \|\| D\.contains q\) &&}{}"
  "Protocol|takes a block in without its author's last, which no leader block it committed is past|s{\(above C b q \|\| decide \(last ≤ C\.round q\)\)}{above C b q}"
  "Protocol|commits on the claims of fewer than a quorum|s{K\.quorum ≤ tally C D \(claims C s \(\.commit t\)\)}{K.f ≤ tally C D (claims C s (.commit t))}"
  "Protocol|skips on the claims of fewer than a quorum|s{if K\.quorum ≤ tally C D \(claims C s \.skip\)}{if K.f ≤ tally C D (claims C s .skip)}"
  "Protocol|an anchor before the claims|s{s\.round \+ 3}{s.round + 2}"
  "Protocol|goes past an undecided anchor|s{\| \.undecided => \.undecided}{| .undecided => indirect D s (j + 1) later}"
  "Protocol|eliminates a block on one member fewer|s{decide \(K\.f \+ K\.p < count against\)}{decide (K.f + K.p ≤ count against)}"
  "Protocol|eliminates one of two blocks on one member fewer|s{decide \(K\.f \+ K\.p ≤ count fun v}{decide (K.f + K.p ≤ 1 + count fun v}"
  "Protocol|counts the leader that made two blocks|s{against v && v != K\.leader s\.round s\.rank}{against v}"
  "Protocol|picks the first of two blocks left|s{if more\.all \(· == t\) then some \(\.commit t\) else none}{some (.commit t)}"
  "Protocol|a member that voted seems to pass over the round|s{decide \(C\.round q < r\)}{decide (C.round q ≤ r)}"
  "Protocol|a sub-DAG takes the blocks under the floor|s{ && above C b x && !done x}{ && !done x}"
  "Protocol|keeps no blocks under what it committed|s{last < r \+ 2 \* K\.depth}{last ≤ r}"
  "Run|an honest member makes two blocks a round|s{C\.round c < C\.round b\) ∧}{C.round c ≤ C.round b) ∧}"
  "Run|an honest member's block does not come after its last|s{C\.author c = C\.author b → C\.round c ≤ C\.round q\n}{C.author c = C.author b → True\n}"
  "Run|more lie than the committee tolerates|s{count faulty ≤ K\.f}{count faulty ≤ K.f + 1}"
  "Epochs|takes blocks in without asking whether its committee went on|s{  w\.checked ∧ \(S\.made}{  (S.made}"
  "Epochs|goes on in an epoch that ended|s{lasts : H\.ended [^\n]*= false}{lasts : True}"
  "Epochs|goes on to the next epoch from where the last did not end|s{over : H\.ended [^\n]*= true}{over : True}"
  "Epochs|believes fewer than a quorum about a state|s{(def Vouched.*?)quorum ≤}{\$1f ≤}s"
  "Epochs|believes fewer than a quorum that nobody went on|s{(def Stays.*?)quorum ≤}{\$1f ≤}s"
  "Epochs|takes over a state it is past|s{behind : [^\n]*length\)}{behind : True)}"
  "Epochs|a thief has the keys once f members went on|s{f < count Q}{f ≤ count Q}"
  "Epochs|a thief has the keys before the checks lapsed|s{→ ¬ \(S\.nodes n\)\.checked}{→ True}"
  "Epochs|a committee hands over to one with more loose seats than it tolerates|s{\(committee \(e \+\+ \[L\]\)\)\.f}{(committee (e ++ [L])).f + 1}"
)

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

try() {
  local file what change dir="$scratch/$1"
  IFS='|' read -r file what change <<< "${variants[$1]//||/@@}"
  change="${change//@@/||}"
  mkdir "$dir"
  cp -R Dag Dag.lean lakefile.toml lean-toolchain lake-manifest.json "$dir/"
  mkdir "$dir/.lake" && cp -R .lake/build "$dir/.lake/"
  cd "$dir"
  perl -0pi -e "$change" "Dag/$file.lean"
  if cmp -s "Dag/$file.lean" "$OLDPWD/Dag/$file.lean"; then
    echo "variant changes nothing: $what"
    return 1
  fi
  if ! lake build Dag.Epochs > log 2>&1; then
    cat log
    echo "variant does not read: $what"
    return 1
  fi
  if lake build Dag.Theorems > log 2>&1; then
    echo "variant proved: $what"
    return 1
  fi
  echo "fails, as it must: $what"
}

step "variants"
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

step "the rules along recorded runs of specs/dag/dag.qnt"
traces=(../specs/dag/traces/*.itf.json)
if command -v quint > /dev/null; then
  recording=()
  for instance in n4f0 n4f0g n4f0p n4f1 n4f1p0 n4f1k2 n4f1w n7f2 n9f2; do
    if [ "${#recording[@]}" -ge "$(nproc)" ]; then
      wait "${recording[0]}"
      recording=("${recording[@]:1}")
    fi
    quint run --backend typescript --main "$instance" --invariant safety --mbt \
      --max-samples "${QUINT_TRACES:-10}" --n-traces "${QUINT_TRACES:-10}" \
      --max-steps "${QUINT_TRACE_STEPS:-60}" \
      --out-itf "$scratch/$instance-{seq}.itf.json" ../specs/dag/dag.qnt > /dev/null &
    recording+=("$!")
  done
  for job in "${recording[@]}"; do
    wait "$job"
  done
  traces+=("$scratch"/*.itf.json)
fi
.lake/build/bin/replay "${traces[@]}"
