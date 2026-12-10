#!/usr/bin/env bash
# The checks of bft.qnt, the consensus of crates/replication/bft. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=bft.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: decisions, decisions after timeouts, certified
  # forks, in n4f2, with more faults than tolerated, a decided fork, and in
  # n4f1lag, two correct leaders of a view, whose schedules differ, and in
  # n4f1first, a faulty first leader that strips a timeout certificate.
  for main in n4f0 n4f1 n4f2 n4f1lag n4f1first; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  # No mutant drops `b.justify >= tc.high.view` from `justified`: a replica
  # observes the certificate a timeout certificate carries before it votes,
  # so its lock rule refuses the same blocks, and no scenario can tell. Nor
  # does one drop `not(ended(s))` from what `observe` decides: a block after
  # the end is decided only by a certificate of its child's child, which
  # needs votes cast after the end, and within MaxView no replica still in
  # the epoch is left to cast them.
  mutants=(
    "no lock rule|s/    b\.justify >= s\.lock\.view,/    true,/"
    "votes twice in a view|s/    s\.voted < b\.view,/    true,/"
    "votes for a block from the future|s/    b\.time <= s\.clock \+ Drift,/    true,/"
    "quorum of 2f|s/Quorum: int = Replicas\.size\(\) - F/Quorum: int = Replicas.size() - F - 1/"
    "one-chain commit|s/\.union\(Set\(child\.parent\)\)/.union(Set(child.parent, q.block))/"
    "crash forgets the vote|s/      entered: NoTC,\n    \}\n    \/\/ It may/      entered: NoTC,\n      voted: 0,\n    }\n    \/\/ It may/"
    "crash forgets the proposal|s/      entered: NoTC,\n    \}\n    \/\/ It may/      entered: NoTC,\n      proposed: 0,\n    }\n    \/\/ It may/"
    "skip carries no certificate|s/leadIn\(r, observe\(replicas\.get\(r\), tc\.high\), now\)/(replicas.get(r), now)/"
    "decides past the change|s/chain\.filter\(b => Changes\.forall\(c => not\(blocks\.get\(b\)\.ancestors\.contains\(c\)\)\)\)/chain/"
    "votes after the end|s/    not\(ended\(s\)\),\n    b\.view == s\.view,/    b.view == s.view,/"
    "proposes after the end|s/    not\(ended\(s\)\),\n    LeaderOf/    LeaderOf/"
    "votes for any proposer|s/      leaderOf\(r, b\.view\) == b\.proposer,/      true,/"
    "hands on before the end|s/      ended\(theirs\),\n//"
    "justified without the timeout certificate|s/      \| NoTC => false/      | NoTC => true/"
  )
  check_mutants "$spec" n4f0 n4f1 n4f2 n4f1lag n4f1first
fi

if runs simulate; then
  simulate "$spec" n4f0 n4f1 n4f1lag n4f1first
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/replication/bft/src/core/trace.rs), which must do what the model did.
  record_traces "$spec" n4f0 n4f1
  # Random runs seldom end the epoch: since replicas' clocks tick, not one
  # in some hundred thousand does, and a search for one took past CI's
  # limit. So the run that ends it is the fixed one in traces/, a run that
  # breaks `not(endedEverywhere)`: every correct replica ends the epoch,
  # some of them steps before the others. A change to the model that it no
  # longer follows needs a new one, which specs/README.md says how to make.
  cp traces/n4f1-ended.itf.json "$replayed/"
  step "trace validation: $traces runs of $trace_steps steps of n4f0 and of n4f1, and the fixed one that ends the epoch, replayed against crates/replication/bft"
  OLEAPH_BFT_TRACES="$replayed" cargo test --locked -q -p oleaph-bft --lib core::trace
fi

if runs verify; then
  # n4f1c0 is n4f1 without the change, which no run this short reaches.
  step "model checking of n4f1c0: safety in every run of $depth steps"
  quint verify --main n4f1c0 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi

# The checks of the inductive invariant of n4f1v3 (see the module): `init`
# implies it, each kind of step keeps it, and it implies `safety`. Each is
# a CI job of its own; the second argument picks one, by its name here,
# or is `list`, which lists them.
if runs inductive; then
  # The kinds of step, and the actions of the protocol each one takes. A
  # step of the protocol is one of these, so each action that
  # `correctStep` and `faultyStep` call must be one some kind calls.
  # `proposalStep` takes a correct replica and a view: one check for each
  # pair, the replicas of n4f1v3 but its faulty ones and its views.
  instance="$(sed -n '/^module n4f1v3 {/,/^  ).\*/p' "$spec")"
  members() { echo "$instance" | sed -n "s/^    $1 = Set(\(.*\)),\$/\1/p" | tr -d ' "' | tr ',' '\n' | sort; }
  correct="$(comm -23 <(members Replicas) <(members Faulty))"
  views="$(echo "$instance" | sed -n 's/^    MaxView = \([0-9]*\),$/\1/p')"
  if [ -z "$correct" ] || [ -z "$views" ]; then
    echo "found no correct replicas or no MaxView in n4f1v3" >&2
    exit 1
  fi
  kinds=()
  while IFS= read -r r; do
    for v in $(seq 1 "$views"); do
      kinds+=("proposalStep(\"$r\", $v)")
    done
  done <<< "$correct"
  kinds+=(
    certificateStep timeoutStep collectStep skipStep tickStep crashStep handOffStep
    faultyVoteStep faultyTimeoutStep faultyProposeStep relayStep
  )
  # The actions a region of the spec calls, but on the lines that define
  # them: names followed by `(` that name an action of the spec.
  called() {
    sed -n "/$1/,/$2/p" "$spec" | grep -v '^  action ' | grep -oE '[a-zA-Z]+\(' | tr -d '(' \
      | grep -xFf <(grep -oE '^  action [a-zA-Z]+' "$spec" | awk '{print $2}') | sort -u
  }
  taken="$(called '^  action correctStep' '^  action step:')"
  checked="$(called '^  action proposalStep' '^}')"
  if [ "$taken" != "$checked" ]; then
    echo "the kinds of step of n4f1v3 call other actions than correctStep and faultyStep:" >&2
    diff <(echo "$taken") <(echo "$checked") >&2 || true
    exit 1
  fi

  inductive() {
    case "$1" in
      init)
        step "inductive invariant of n4f1v3: init implies it"
        quint verify --main n4f1v3 --invariant inductive --max-steps 0 --verbosity 1 "$spec"
        ;;
      safety)
        step "inductive invariant of n4f1v3: it implies safety"
        quint verify --main n4f1v3 --init assumed --invariant safety --max-steps 0 --verbosity 1 "$spec"
        ;;
      *)
        # A kind that no state in `inductive` enables keeps it too:
        # `handOffStep` takes a replica that ended the epoch, and no block
        # of n4f1v3 ends it. Apalache would call that a deadlock.
        echo '{"checker": {"no-deadlock": true}}' > "$scratch/no-deadlock.json"
        step "inductive invariant of n4f1v3: $1 keeps it"
        quint verify --main n4f1v3 --init assumed --step "$1" --invariant inductive --max-steps 1 \
          --apalache-config "$scratch/no-deadlock.json" --verbosity 1 "$spec"
        ;;
    esac
  }
  # The checks that take Apalache about ten minutes or less in CI, which
  # a pull request runs; the rest run after the merge and each night
  # (.github/workflows/quint-verify.yml).
  quick=(init safety handOffStep faultyVoteStep faultyTimeoutStep faultyProposeStep relayStep)
  if [ "${2:-}" = list ]; then
    # The checks, as a JSON array, for CI to run one to a job: all of
    # them, or with `quick`, the quick ones.
    if [ "${3:-}" = quick ]; then
      printf '%s\n' "${quick[@]}"
    else
      printf '%s\n' init safety "${kinds[@]}"
    fi | jq -R . | jq -sc .
  elif [ $# -gt 1 ]; then
    inductive "$2"
  else
    for check in init safety "${kinds[@]}"; do
      inductive "$check"
    done
  fi
fi
