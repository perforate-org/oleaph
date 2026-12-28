#!/usr/bin/env bash
# The checks of dag.qnt, the BFT consensus on an uncertified DAG, and of
# pace.qnt, that its members decide every slot in the end. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=dag.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="mutants simulate"
# A round takes a step of each correct member to propose and one to take
# the others' blocks in, between the faulty ones' and the commits: forty
# steps seldom reach the fourth round, where the first anchor is.
steps="${QUINT_STEPS:-100}"
trace_steps="${QUINT_TRACE_STEPS:-$steps}"
# The scenarios name each step and leave nothing to chance.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"
# The instances whose scenarios hold of the protocol.
instances=(n4f1 n4f1v n4f1p0 n4f1k2 n4f1d n4f1w n4f0 n4f0g n4f0p n4f1g n6f1 n7f2 n9f2)
# Those of pace.qnt.
paced=(four three seven)

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a block committed on the fast path, on a
  # quorum's claims, on one claim in an anchor's history and as the one
  # block an anchor's history leaves; a slot skipped on a quorum's
  # claims, on one claim and for the blocks that do not vote for its
  # block; an equivocating leader's slot that an anchor leaves to the
  # next. In n4f2, with more faults than tolerated, and in n4f1p2, with a
  # fast path that does without more votes than four members allow, two
  # blocks of a slot are committed.
  for main in "${instances[@]}" n4f2 n4f1p2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spec"
  done

  mutants=(
    "quorums of 2f + 1|s/Quorum: int = N - F/Quorum: int = 2 * F + 1/"
    "the fast path on one vote fewer|s/FastQuorum: int = N - P/FastQuorum: int = N - P - 1/"
    "a vote for another block of the slot is a vote|s/x\.round == t\.round \+ 1 and refs\(x\)\.contains\(t\)/x.round == t.round + 1 and refs(x).exists(p => p.author == t.author and p.round == t.round)/"
    "a claim to commit on less than a quorum|s/supporters\(dag, t\)\.size\(\) >= Quorum/supporters(dag, t).size() >= Quorum - 1/"
    "a claim to skip on less than a quorum|s/skippers\(dag, slot\)\.size\(\) >= Quorum/skippers(dag, slot).size() >= Quorum - 1/"
    "a claim to skip on the votes that eliminate|s/skippers\(dag, slot\)\.size\(\) >= Quorum/skippers(dag, slot).size() > Opposing/"
    "takes a block in before its claims are checked|s/forall\(k => holds\(dag, \{ round: b\.round - 2, rank: k \}, claimOf\(b, k\)\)\)/forall(k => true)/"
    "takes a block in before what it refers to|s/    refs\(b\)\.filter\(p => needed\(last, b, p\)\)\.subseteq\(dag\),\n//"
    "a leader sweeps less than a quorum|s/      or authors\(content\.refs\.filter\(p => p\.round == b\.round - 1\)\)\.size\(\) >= Quorum,/      or authors(content.refs.filter(p => p.round == b.round - 1)).size() >= 1,/"
    "votes for both blocks of an equivocating leader|s/earlier\.filter\(b => b\.version == pick or not\(earlier\.contains\(\{ \.\.\.b, version: pick \}\)\)\)/earlier/"
    "a member that passed over the round is not counted|s/      passes\(x, blocks\.get\(x\), slot\.round \+ 1\),\n//"
    "eliminated by f + p blocks|s/against\.size\(\) > Opposing,/against.size() >= Opposing,/"
    "an equivocating leader's own block eliminates|s/against\.exclude\(Set\(leaderOf\(slot\)\)\)\.size\(\) >= Opposing/against.size() >= Opposing/"
    "equivocation eliminates nothing sooner|s/reached\.filter\(d => inSlot\(d, slot\)\)\.size\(\) >= 2,/reached.filter(d => inSlot(d, slot)).size() >= 3,/"
    "commits the first of the blocks left|s/else if \(survivors\.size\(\) == 1\)/else if (survivors.size() >= 1)/"
    "a claim in the history counts for nothing|s/if \(claimed != Set\(\)\)\n/if (false)\n/"
    "a claim to skip in the history counts for nothing|s/else if \(claimers\(reached, slot, CertSkip\) != Set\(\)\)/else if (false)/"
    "an anchor of the round after|s/slotOf\(j\)\.round < slot\.round \+ 3/slotOf(j).round < slot.round + 1/"
    "passes over an undecided anchor|s/\| Undecided => \{ \.\.\.search, settled: true \}/| Undecided => search/"
    "gives the decisions past an undecided slot|s/if \(out\.length\(\) == i and each\.get\(i\) != Undecided\)/if (each.get(i) != Undecided)/"
    "stops holding a command|s/      not\(s\.pending\),\n//"
    "stops holding a command no ledger has|s/      s\.seen\.forall\(b => not\(blocks\.get\(b\)\.load\) or s\.done\.contains\(b\) or b\.round <= s\.committed - Depth\),\n//"
    "stops before its own block attests the ledger|s/    blocks\.get\(block\(v, replicas\.get\(v\)\.round\)\)\.ledger == replicas\.get\(v\)\.applied,\n//"
    "stops a round behind the others|s/    replicas\.get\(v\)\.seen\.forall\(b => b\.round <= replicas\.get\(v\)\.round\),\n//"
    "stops without a certificate|s/      certified\(s\.seen, s\.applied\),\n    \}\n  \}/    }\n  }/"
    "a certificate of the faulty members' blocks|s/attesters\(dag, ledger\)\.size\(\) >= Quorum/attesters(dag, ledger).size() >= F/"
    "a sub-DAG without commands is a height|s/if \(fresh\.exists\(x => blocks\.get\(x\)\.load\)\) acc\.out\.append\(b\) else acc\.out/acc.out.append(b)/"
    "takes in a block with commands while too many wait|s/    not\(blocks\.get\(b\)\.load\) or refs\(b\)\n      \.filter\(p => p\.author == b\.author and p\.round == b\.round - 1\)\n      \.forall\(own => affords\(dag, last, own, blocks\.get\(b\)\.claims\)\),\n//"
    "proposes commands while too many wait|s/load: s\.pending and affords\(s\.seen, s\.committed, block\(v, s\.round\), claimsIn\(s\.seen, r\)\),/load: s.pending,/"
    "forgets the command its block does not carry|s/pending: replicas\.get\(v\)\.pending and not\(proposal\(v, pick\)\.content\.load\),/pending: false,/"
    "a leader block that commits sweeps up nothing|s/val free = swept\.fold\(0, \(most, p\) => if \(p\.round > most\) p\.round else most\)/val free = 0/"
    "a block swept up frees those beside it|s/      \.intersect\(before\)\n//"
    "one more block with commands waits than may|s/waiting\(dag, last, own, claims\)\.size\(\) < Window/waiting(dag, last, own, claims).size() <= Window/"
    "only the claims of the block itself sweep up|s/\.fold\(sweptBy\(dag, own\.author, claims\), \(found, c\) => found\.union\(sweptBy\(dag, c\.author, blocks\.get\(c\)\.claims\)\)\)/.fold(sweptBy(dag, own.author, claims), (found, c) => found)/"
    "a block that starts again carries commands|s/    rooted\(b, content\) or not\(content\.load\),\n//"
    "refers to another's block under its floor|s/    content\.refs\.forall\(p => p\.author == b\.author or above\(b, p\)\),\n//"
    "waits for its author's block under its floor|s/refs\(b\)\.filter\(p => needed\(last, b, p\)\)\.subseteq\(dag\),/refs(b).subseteq(dag),/"
    "takes a block in without its author's last, which no leader block it committed is past|s/\(above\(b, p\) or p\.round >= last\)/above(b, p)/"
    "a leader sweeps up the blocks under its floor|s/ and b\.round > round - Depth\)/)/"
    "a sub-DAG takes the blocks under the floor|s/history\(dag, b\)\.filter\(x => above\(b, x\)\)\.exclude\(done\)/history(dag, b).exclude(done)/"
    "counts the commands under the floor still|s/if \(floor > gone\(last\)\) floor else gone\(last\)/gone(last)/"
    "takes a block in of a round it keeps none of|s/    b\.round > gone\(last\),\n//"
    "needs what a block refers to in the rounds it keeps none of|s/p\.round > gone\(last\) and \(above\(b, p\) or p\.round >= last\)/(above(b, p) or p.round >= last)/"
    "keeps the blocks of one floor under what it committed|s/gone\(last: int\): int = last - 2 \* Depth/gone(last: int): int = last - Depth/"
    "loses the command of a block under the floor|s/pending: replicas\.get\(v\)\.pending or sunk\(v, replicas\.get\(v\)\.committed, committed, done\),/pending: replicas.get(v).pending,/"
    "a floor one round deeper|s/p\.round > b\.round - Depth/p.round >= b.round - Depth/"
  )
  check_mutants "$spec" n4f1 n4f1v n4f1p0 n6f1 n7f2 n4f1d n4f1w n4f0g n4f0p n4f1g

  step "typecheck of pace.qnt"
  quint typecheck pace.qnt
  for main in four three; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" pace.qnt
  done
  # A mutant of pace.qnt reads dag.qnt beside it.
  cp "$spec" "$scratch/"
  mutants=(
    "a new first leader each round|s/Turn: int = 3/Turn: int = 1/"
    "goes on without the slowest member|s/every\.union\(held\.get\(v\)\)\),/every.union(held.get(v)).filter(b => b.author != \"n4\" or b.round + 3 < round)),/"
  )
  check_mutants pace.qnt four three
fi

# A run of the simulations takes most of an hour on a CI runner's four
# cores: CI splits them into this many jobs (specs/parts.sh).
simulate_shards=4
if runs simulate; then
  # A run of a hundred steps takes a second, ten times those of the other
  # specs, and there are a dozen instances: a tenth as many runs of each.
  samples=$((samples / 10))
  simulate "$spec" "${instances[@]}"

  # A run of pace.qnt ends once its rounds are made, in some sixty steps
  # for four members and more for seven. It takes seconds, most of which
  # go to deciding the slots.
  paces() {
    step "simulation of $1: soon"
    quint run "${backend[@]}" --main "$1" --init start --step advance --invariant soon \
      --max-samples "$(((samples + 3) / 4))" --max-steps 200 pace.qnt
  }
  kept=()
  for position in "${!paced[@]}"; do
    if mine "$position"; then
      kept+=("${paced[position]}")
    fi
  done
  if [ "${#kept[@]}" -gt 0 ]; then
    side_by_side paces "${kept[@]}"
  fi

  # Witnesses: random runs reach the ways of deciding a slot that a few
  # hundred of them seldom miss. The scenarios reach the others: a slot
  # skipped by an anchor, and one an anchor leaves to the next. They
  # share the shards with the instances, after them. The first run that
  # reaches one ends its simulation, so ten times as many runs are let
  # try as of an instance: a run reaches `noClaimedCommit` about once in
  # sixty, and three hundred runs miss it now and then.
  position="${#instances[@]}"
  reaches() {
    local told
    step "simulation of $1 reaches: not $2"
    if told="$(quint run "${backend[@]}" --main "$1" --invariant "$2" \
      --max-samples "$((samples * 10))" --max-steps "$steps" "$spec" 2>&1)"; then
      echo "no run reached it"
      return 1
    fi
    # Quint fails for other reasons too, which show nothing reached.
    if ! grep -q "Invariant violated" <<< "$told"; then
      echo "$told"
      return 1
    fi
  }
  for witness in n4f1:noFastCommit n4f1:noDirectSkip n4f1:noSurvivorCommit \
    n4f1p0:noSlowCommit n4f1p0:noClaimedCommit; do
    if mine "$position"; then
      reaches "${witness%%:*}" "${witness#*:}"
    fi
    position=$((position + 1))
  done
fi

if runs replay; then
  # Trace validation: runs of the model, replayed state by state against
  # the code (crates/replication/bft/src/dag/trace.rs), which must take in
  # and refuse the blocks the model's members do, claim what they claim
  # and decide what they decide. The instances are those whose faults are
  # the most their members allow, as the code reads them of a trace, and
  # n4f1w, whose members' commands wait for the leaders: the code reads
  # how many may off the name of a trace. The
  # fixed run in traces/ breaks the witness `noSurvivorCommit`: a faulty
  # leader makes two blocks of a slot, and an anchor commits the one its
  # history leaves. A change to the model that it no longer follows needs
  # a new one, made the same way:
  #   quint run --main n4f1 --invariant noSurvivorCommit --mbt \
  #     --max-samples 2000 --max-steps 100 --seed 2 \
  #     --out-itf traces/n4f1-survivor-commit.itf.json dag.qnt
  # A run takes ten times those of the other specs to record and a state
  # holds a whole DAG: half as many runs of each instance.
  traces=$((traces / 2))
  record_traces "$spec" n4f0 n4f0g n4f0p n4f1 n7f2 n4f1w
  cp traces/*.itf.json "$replayed/"
  step "trace validation: $traces runs of $trace_steps steps of n4f0, of n4f0g, of n4f0p, of n4f1, of n7f2 and of n4f1w, and the fixed one, replayed against crates/replication/bft"
  OLEAPH_DAG_TRACES="$replayed" cargo test --locked -q -p oleaph-bft --lib dag::trace
fi

if runs verify; then
  # One step: the model's steps work whole DAGs out (what a member takes
  # in, every slot's decision), and at two the runner went down after
  # eighteen minutes, as it does when Apalache outgrows its memory. This
  # shows little more than that Apalache reads the spec; the scenarios
  # and the simulations are what check the rules. `sound` is `safety`
  # without `rationed`, which walks back from every block a member holds:
  # with it Apalache outgrew its memory at one step.
  verify_depth=$((depth < 1 ? depth : 1))
  step "model checking of n4f1: sound in every run of $verify_depth steps"
  quint verify --main n4f1 --invariant sound --max-steps "$verify_depth" --verbosity 1 "$spec"
fi
