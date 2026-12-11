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

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a block finalized past a silent top rank, a
  # round that notarizes two blocks and a later one that finalizes one of
  # them, a disqualified rank, and in n4f2, with more faults than
  # tolerated, a round that finalizes one block and notarizes another.
  for main in n4f1 n4f2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  # A second share for a rank is no mutant here: the journal keeps the
  # blocks, so a replica that holds two of a rank holds a disqualified one.
  mutants=(
    "quorum of 2f|s/Quorum: int = Replicas\.size\(\) - F/Quorum: int = Replicas.size() - F - 1/"
    "no disqualification|s/      not\(disqualified\(bs, s, block\.rank\)\),\n//"
    "shares above a lower rank|s/      not\(outranked\(bs, s, block\.rank\)\),\n//"
    "finalizes after two shares|s/notedIn\(s, s\.round\)\.subseteq\(Set\(b\)\)/notedIn(s, s.round).contains(b)/"
    "crash forgets the shares|s/        turn: 0,\n        entered: if/        turn: 0,\n        noted: Set(),\n        entered: if/"
    "crash forgets the proposal|s/        turn: 0,\n        entered: if/        turn: 0,\n        proposed: Set(),\n        entered: if/"
    "shares in a round it left|s/      block\.round == s\.round,\n      s\.seen\.contains\(b\)/      block.round <= s.round,\n      s.seen.contains(b)/"
    "extends an unnotarized block|s/      block\.justified,\n//"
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
  step "model checking of n4f1: safety in every run of $depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
