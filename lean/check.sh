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
  Dag.Shard.one_ledger Dag.Shard.ledger_stands Dag.Shard.one_end Dag.Examples.goes_on
  Dag.commits_never_end Dag.every_slot_is_decided Dag.turns_are_honest Dag.Alone.lively
  Dag.Shard.changes_complete Dag.Shard.changes_never_end Dag.Alone.goes Dag.Alone.attends)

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
  "Live|the timer does not outlast two deliveries|s{2 \* delivery \+ work < wait}{delivery + work < wait}"
  "Live|the network need not deliver what an honest member holds|s{ ∨\n      ∃ w, faulty w = false ∧ b ∈ \(\(S i\)\.members w\)\.dag}{}"
  "Live|a member comes to a halt once it holds a quorum's blocks|s{ ∧ r < C\.round b\n}{\n}"
  "Live|a member need not decide what its blocks decide|s{\(\(S i\)\.members v\)\.decided\.length < (\(\(S j\)\.members v\)\.decided\.length)}{0 ≤ \$1}"
  "Live|a stuck member does not wait|s{      Quorate C \(\(S j\)\.members v\)\.dag \(r \+ 1\) ∨\n}{      True ∨\n}"
  "Live|a stuck member does not catch up with a quorum|s{ ∧ r ≤ C\.round b}{}"
  "Live|an honest member does not vote for each leader|s{∃ t' ∈ C\.refs b, .*}{True}"
  "Live|an honest leader does not sweep up all it holds|s{∃ q' ∈ C\.refs b, .*}{True}"
  "Live|an honest member keeps a commit it sees to itself|s{C\.claim b s\.rank = some \(\.commit t\)}{True}"
  "Live|takes over what a liar says was decided|s{\(honest : faulty w = false\)}{(honest : True)}"
  "Live|honest members lead two rounds on end|s{i < 3 → faulty}{i < 2 → faulty}"
  "Live|a member is the first leader for two rounds on end|s{\(r - 1\) / 3}{(r - 1) / 2}"
  "Live|more votes to spare than FinWhale allows|s{≤ K\.n \+ 1}{≤ K.n + 2}"
  "Consent|a member keeps to itself what comes of nothing|s{∀ w, faulty w = false →\n      has}{∀ w, w = v →\n      has}"
  "Consent|an offer sinks under the floor before the next|s{ ∧ C\.round b \+ 1 < C\.round x \+ K\.depth}{}"
  "Consent|an offer sinks just before the next leader|s{ ∧ C\.round b \+ 1 < C\.round x \+ K\.depth}{ ∧ C.round b < C.round x + K.depth}"
  "Consent|a member offers nothing in a block after its last|s{\(∃ q ∈ C\.refs b, C\.author q = v ∧ C\.round q \+ 1 = C\.round b\)}{False}"
  "Consent|endorses only once the keys of all are there|s{enough : K\.quorum ≤ count fun w}{enough : K.n ≤ count fun w}"
  "Consent|offers the change only once all endorsed it|s{enough : K\.quorum ≤ count Q}{enough : K.n ≤ count Q}"
  "Consent|a member may post one key after another|s{named L v = some k → named L. v = some k}{named L v = some k → (named L' v).isSome = true}"
  "Consent|a change that commits need not end the epoch|s{ended \(L \+\+ \[sub\]\) = true}{ended (L ++ [sub]) = true ∨ True}"
  "Consent|a leader block reaches no further than what it refers to|s{deep : 1 < K\.depth}{deep : 0 < K.depth}"
  "Consent|a member for which the epoch ended helps nobody|s{∀ i b w, faulty w = false → b}{∀ i b w, faulty w = false → ¬ N.Over ((S i).members w).subdags → b}"
  "Onward|a node with two seats in a committee|s{H\.seat e v = H\.seat e w → v = w}{H.seat e v = H.seat e w → v = w ∨ True}"
  "Onward|a member does not say how the epoch ended|s{∃ j, \(R j\)\.said e [^\n]*}{True}"
  "Onward|some do not learn that all said so|s{\(R i\)\.said e \(H\.seat e v\) l\) → ∀ n, up n → ∃ j, Past R e j n}{(R i).said e (H.seat e v) l) → ∃ n, up n ∧ ∃ j, Past R e j n}"
  "Onward|one that goes on leaves the others behind|s{Past R e i \(H\.seat e v\) → ∀ n, up n → ∃ j, Past R e j n}{Past R e i (H.seat e v) → True}"
)

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

try() {
  local file what change
  dir="$scratch/$1"
  # A copy of the build is large, and there are many variants.
  trap 'rm -rf "$dir"' EXIT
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
  # Every file with rules is read, but not the proofs that some of them need.
  local reads=Dag.Epochs
  case "$file" in Live | Consent | Onward) reads=Dag.Onward ;; esac
  if ! lake build "$reads" > log 2>&1; then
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
