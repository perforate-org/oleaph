#!/usr/bin/env bash
# The checks of live.qnt, answers that follow the data, of committee.qnt, the
# same where a member may lie, of once.qnt, whether what was read once is still
# so, and of mind.qnt, copies that are dropped once they may be wrong. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=live.qnt
instance=live
# The scenarios draw nothing that changes how they end.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$instance" "$spec"

  mutants=(
    "a watch that does not look at what applied before it|s/if \(past != Never\)/if (false)/"
    "a watch since a moment whose versions are forgotten|s/else if \(w.since < sh.floor\)/else if (false)/"
    "a quiet past what may still commit|s/Quiet\(closed\(sh\)\)/Quiet(sh.clock - 1)/"
    "a quiet of the clock's own moment|s/fold\(sh.clock - 1, \(least, t\)/fold(sh.clock, (least, t)/"
    "a next leader's quiet taken for watches of the one before|s/watched: held.get\(q\).watched.exclude\(Set\(s\)\) \}/watched: held.get(q).watched }/"
    "a node that asks the next leader for nothing|s/asked' = asked.union\(again/asked' = asked.union(Set().union(again).filter(_ => false)/"
    "a word on an earlier turn taken for this one|s/w.query == q and w.turn == h.turn/w.query == q/"
    "answers shown past what is known to stand|s/ and at <= standsUntil\(h\)//"
    "grants that are not among what was read|s/read: Set\(\"g\", \"y\"\)/read: Set(\"y\")/"
    "a change told as of the clock's moment before|s/turn: w.turn, at: at \}/turn: w.turn, at: at - 1 }/"
  )
  check_mutants "$spec" "$instance"

  step "typecheck, scenarios: committee"
  quint typecheck committee.qnt
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main committee committee.qnt

  mutants=(
    "one member's word that nothing changed|s/>= at\)\.size\(\) >= F \+ 1/>= at).size() >= 1/"
    "a change that one member alone tells of passed over|s/(\.mapBy\(o => h\.watched\.get\(o\)\),\n\s*)stale: true/\$1stale: h.stale/"
    "the word of one that started again|s/if \(q\.reign == h\.watched\.get\(m\)\)/if (true)/"
    "a quiet of the last block's own moment|s/\.at - 1$/.at/m"
  )
  check_mutants committee.qnt committee

  step "typecheck, scenarios: once"
  quint typecheck once.qnt
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main once once.qnt

  mutants=(
    "a transaction passed over that may have been answered|s/if \(open\) Open\(by\) else Same/Same/"
    "one that only read here waited for|s/ <= by and changes\(t, s\)\)/ <= by)/"
    "one that writes elsewhere passed over where it writes too|s/ <= by and changes\(t, s\)\)/ <= by and readBy(t) == Set())/"
    "what another leader says of what it does not watch|s/ and sh\.reign == page\.reigns\.get\(s\)//"
    "a page shown before each leader was asked|s/Shards\.forall\(s => looks\.get\(s\) == Same\)/true/"
    "a watch that does not look at what applied before it|s/if \(past\) Tells else Watches/Watches/"
  )
  check_mutants once.qnt once

  step "typecheck, scenarios: mind"
  quint typecheck mind.qnt
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main mind mind.qnt

  mutants=(
    "a read before the key is watched|s/settled\.contains\(was\.waits\),/true,/"
    "a read older than what was watched|s/floor' = later\(floor, answer\.at\)/floor' = floor/"
    "a client that joins a watch and is not told|s/spot\.readers\.union\(Set\(c\)\)/(if (isNew) Set(c) else spot.readers)/"
    "a push before the reply|s/      was\.waits == Nobody,\n//"
    "another leader that is taken to watch|s/clients' = told,/clients' = clients,/"
    "nobody told that nobody watches|s/(settled' = settled\.union\(Set\(id\)\),\n    clients' = )if \(spot\.id == id\) told else clients/\$1clients/"
  )
  check_mutants mind.qnt mind
fi

if runs simulate; then
  step "simulation: safety"
  quint run "${backend[@]}" --main "$instance" --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached at random.
  for witness in showedAChange stoodOn hidAll watchedAgain; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main "$instance" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done

  step "simulation: safety of committee"
  quint run "${backend[@]}" --main committee --invariant safety \
    --max-samples "$samples" --max-steps "$steps" committee.qnt
  for witness in stoodOn stoodOnALie readAgain; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main committee --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" committee.qnt > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done

  step "simulation: safety of once"
  quint run "${backend[@]}" --main once --invariant safety \
    --max-samples "$samples" --max-steps "$steps" once.qnt
  for witness in neverChanged neverBefore neverMeanwhile; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main once --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" once.qnt > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done

  step "simulation: safety of mind"
  quint run "${backend[@]}" --main mind --invariant safety \
    --max-samples "$samples" --max-steps "$steps" mind.qnt
  for witness in neverWrong neverOld neverShared; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main mind --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" mind.qnt > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main "$instance" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  step "model checking: safety of committee in every run of $depth steps"
  quint verify --main committee --invariant safety --max-steps "$depth" --verbosity 1 committee.qnt
  step "model checking: safety of once in every run of $depth steps"
  quint verify --main once --invariant safety --max-steps "$depth" --verbosity 1 once.qnt
  step "model checking: safety of mind in every run of $depth steps"
  quint verify --main mind --invariant safety --max-steps "$depth" --verbosity 1 mind.qnt
fi
