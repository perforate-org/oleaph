#!/usr/bin/env bash
# The checks of rounds.qnt, the BFT consensus in rounds of ranked
# proposers. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=rounds.qnt
# A round takes some ten steps of the correct replicas, between the faulty
# ones' and the crashes: forty steps seldom finalize past the first.
steps="${QUINT_STEPS:-100}"
# The scenarios name each step, and what they leave to chance, a rank to
# propose at, has a few values: a few hundred runs of each try them all,
# where quint's ten thousand take the mutants past CI's half hour.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-500}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a block finalized past a silent top rank, a
  # round that notarizes two blocks and a later one that finalizes one of
  # them, a disqualified rank, and in n4f2, with more faults than
  # tolerated, a round that finalizes one block and notarizes another; the
  # fast path finalizing a block, a notarized block beside it that stays
  # locked, and in n4f1p2, with a fast path that does without more votes
  # than four replicas allow, two blocks of a round final on it.
  for main in n4f1 n4f2 n4f1p2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spec"
  done

  # A second share for a rank is no mutant here: the journal keeps the
  # blocks, so a replica that holds two of a rank holds a disqualified one.
  mutants=(
    "quorum of 2f|s/Quorum: int = Replicas\.size\(\) - F/Quorum: int = Replicas.size() - F - 1/"
    "no disqualification|s/          not\(disqualified\(s, rank\)\),\n//"
    "one share for the top rank|s/        rank == 0,\n//"
    "shares above a lower rank|s/      not\(outranked\(s, rank\)\),\n//"
    "finalizes after two shares|s/notedIn\(s, s\.round\)\.subseteq\(Set\(b\)\)/notedIn(s, s.round).contains(b)/"
    "crash forgets the shares|s/        turn: 0,\n        entered: if/        turn: 0,\n        noted: Set(),\n        entered: if/"
    "crash forgets the proposal|s/        turn: 0,\n        entered: if/        turn: 0,\n        proposed: Set(),\n        entered: if/"
    "shares in a round it left|s/      roundOf\(b\) == s\.round,\n      s\.seen\.contains\(b\)/      roundOf(b) <= s.round,\n      s.seen.contains(b)/"
    "extends an unnotarized block|s/      block\.justified,\n//"
    "unlocks at F + P fast votes|s/Unlockers\.exists\(u => u\.subseteq\(backers\)\)/Unlockers.exists(u => u.exists(w => u.exclude(Set(w)).subseteq(backers)))/"
    "unlocks a round past any one top block|s/Slots\.forall\(slot => backed/Slots.exists(slot => backed/"
    "unlocks with the block's own votes alone|s/backed\(round, c => c == b or rankOf\(c\) > 0\)/backed(round, c => c == b)/"
    "leaves on a locked block|s/    notarized\(b\),\n    unlocked\(b\),\n/    notarized(b),\n/"
    "a fast vote after the first share|s/if \(notedIn\(s, s\.round\) == Set\(\) and fresh != Set\(\)\)/if (fresh != Set())/"
    "a top proposal after a share|s/        rank > 0 or notedIn\(s, s\.round\) == Set\(\),\n//"
    "a top proposal is no fast vote|s/          rank == 0 and proposerOf\(round, 0\) == v,\n//"
    "the fast path below the top|s/b != Genesis and rankOf\(b\) == 0 and FastQuorums/b != Genesis and FastQuorums/"
    "extends a locked block|s/justified: justifying\.contains\(parent\)/justified: notarized(parent)/"
    "extends an older round|s/      blocks\.get\(block\.parent\)\.round \+ 1 == block\.round,/      blocks.get(block.parent).round < block.round,/"
  )
  check_mutants "$spec" n4f1
fi

if runs simulate; then
  simulate "$spec" n4f0 n4f1
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/replication/bft/src/core/trace.rs), which must do what the
  # model did. The runs are of `recordStep`, whose replicas learn of
  # finalized blocks of earlier rounds only: the code fetches a block it
  # learns is finalized, which in its round or a later one the model's
  # replicas would not hold. The fixed run in traces/ breaks the witness
  # `noFinalizedFork`: a round notarizes two blocks, and a later one
  # finalizes a block. A change to the model that it no longer follows
  # needs a new one, made the same way:
  #   quint run --main n4f1 --step recordStep --invariant noFinalizedFork \
  #     --mbt --max-samples 2000 --max-steps 80 --seed 1 \
  #     --out-itf traces/n4f1-finalized-fork.itf.json rounds.qnt
  record_step=recordStep record_traces "$spec" n4f0 n4f1
  cp traces/*.itf.json "$replayed/"
  step "trace validation: $traces runs of $trace_steps steps of n4f0 and of n4f1, and the fixed one, replayed against crates/replication/bft"
  OLEAPH_BFT_TRACES="$replayed" cargo test --locked -q -p oleaph-bft --lib core::trace
fi

if runs verify; then
  # Two steps at most, after the merge too. A round takes some ten steps,
  # so a third explores little past the second within round one, which the
  # inductive invariant below already covers at every depth; since the
  # fast path's unlocking, three steps outgrew the runner's 16 GiB (the
  # job ran 73 minutes on main and the runner went down).
  verify_depth=$((depth < 2 ? depth : 2))
  step "model checking of n4f1: safety in every run of $verify_depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$verify_depth" --verbosity 1 "$spec"
fi

# The checks of the inductive invariant of n4f1r2 (see the module): `init`
# implies it, each kind of step keeps it, and it implies `safety`. Each is
# a CI job of its own; the second argument picks one, by its name here,
# or is `list`, which lists them.
if runs inductive; then
  kinds=(
    proposeStep receiveStep waitStep rouseStep advanceStep finalizeStep crashStep
    faultyProposeStep faultyNotarizeStep faultyFinalizeStep faultyFastStep
  )
  # The steps that take longest, two hours and more with every part of
  # `kept`, are checked a share of its parts at a time, so that each CI job
  # stays well within its limit: `proposeStep/1` of six checks the first,
  # the seventh, and so on.
  shares() {
    case "$1" in
      proposeStep | receiveStep | waitStep | faultyProposeStep) echo 6 ;;
      advanceStep) echo 3 ;;
      *) echo 1 ;;
    esac
  }
  # The actions a region of the spec calls, but on the lines that define
  # them: names followed by `(` that name an action of the spec.
  called() {
    sed -n "/$1/,/$2/p" "$spec" | grep -v '^  action ' | grep -oE '[a-zA-Z]+\(' | tr -d '(' \
      | grep -xFf <(grep -oE '^  action [a-zA-Z]+' "$spec" | awk '{print $2}') | sort -u
  }
  taken="$(called '^  action correctStepOf' '^  action recordStep:')"
  checked="$(called '^  action proposeStep' '^}')"
  if [ "$taken" != "$checked" ]; then
    echo "the kinds of step of n4f1r2 call other actions than correctStep and faultyStep:" >&2
    diff <(echo "$taken") <(echo "$checked") >&2 || true
    exit 1
  fi

  # `kept` is `inductive` a part at a time: it names `typed` and each of
  # `lemmas`, in their order.
  parts() { sed -n "/^  val $1: bool = and {/,/^  }/p" "$spec" | sed -n 's/^    \(stepped implies \)\?\([a-zA-Z]*\),$/\2/p'; }
  if [ "$(parts kept)" != "$(echo typed; parts lemmas)" ]; then
    echo "kept names other parts than typed and lemmas:" >&2
    diff <(parts kept) <(echo typed; parts lemmas) >&2 || true
    exit 1
  fi

  inductive() {
    case "$1" in
      init)
        step "inductive invariant of n4f1r2: init implies it"
        quint verify --main n4f1r2 --init started --step stepping --invariant inductive --max-steps 0 --verbosity 1 "$spec"
        ;;
      safety)
        step "inductive invariant of n4f1r2: it implies safety"
        quint verify --main n4f1r2 --init assumed --step stepping --invariant safety --max-steps 0 --verbosity 1 "$spec"
        ;;
      */*)
        local kind="${1%/*}" share="${1#*/}" dir
        step "inductive invariant of n4f1r2: $kind keeps the parts of it in share $share of $(shares "$kind")"
        dir="$(mktemp -d)"
        awk -v share="$share" -v shares="$(shares "$kind")" '
          /^  val kept: bool = and \{/ { inside = 1; print; next }
          inside && /^  \}/ { inside = 0 }
          inside { if (n++ % shares != share - 1) next }
          { print }
        ' "$spec" > "$dir/rounds.qnt"
        quint verify --main n4f1r2 --init assumed --step "$kind" --invariant kept --max-steps 1 \
          --verbosity 1 "$dir/rounds.qnt"
        ;;
      *)
        step "inductive invariant of n4f1r2: $1 keeps it"
        quint verify --main n4f1r2 --init assumed --step "$1" --invariant kept --max-steps 1 \
          --verbosity 1 "$spec"
        ;;
    esac
  }
  # Each check, the steps of more than one share a share at a time.
  checks() {
    printf '%s\n' init safety
    for kind in "${kinds[@]}"; do
      if [ "$(shares "$kind")" -gt 1 ]; then
        for share in $(seq 1 "$(shares "$kind")"); do echo "$kind/$share"; done
      else
        echo "$kind"
      fi
    done
  }
  if [ "${2:-}" = list ]; then
    # The checks, as a JSON array, for CI to run one to a job.
    checks | jq -R . | jq -sc .
  elif [ $# -gt 1 ]; then
    inductive "$2"
  else
    for check in $(checks); do
      inductive "$check"
    done
  fi
fi
