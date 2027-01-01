#!/usr/bin/env bash
# The checks of mailbox.qnt, what apps ask of a daemon, each asked once, in order.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=mailbox.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of b4"
  quint test "${backend[@]}" --main b4 "$spec"

  mutants=(
    "no record of what arrived|s/if \(isKnown\(known, mail.number\)\) box/if (false) box/"
    "only the highest number of a line|s/number <= known.floor or known.beyond.contains\(number\)/number <= known.beyond.union(Set(known.floor)).fold(0, (most, n) => if (n > most) n else most)/"
    "bringing a mail before the last arrived|s/unheard.forall\(other => mail.id <= other.id\)/true/"
    "one line for both halves|s/lines.set\(1, lineCount\)/lines.set(1, lines.get(0))/"
    "handing back what the app was told|s/if \(outbox.get\(shard\).contains\(mail\)\) all/if (true) all/"
    "forgetting before the app was told|s/not\(keptSides.outbox.get\(holder.get\(mail.key\)\).contains\(mail\)\)/true/"
    "a runner that takes an outbox for the last word|s/not\(keptSides.outbox.get\(holder.get\(mail.key\)\).contains\(mail\)\)/shown.exists(those => not(those.contains(mail)))/"
    "a split that leaves the mails behind|s/filter\(mail => Upper.contains\(mail.key\)\)/filter(_ => false)/"
    "bringing a mail that no disk holds|s/keptSides.outbox.get\(shard\).contains\(mail\)/true/"
    "hearing of an arrival that no disk holds|s/isKnown\(keptDesk.arrived/isKnown(arrived/"
    "telling an end that no disk holds|s/keptDesk.over.contains\(mail\)/true/"
    "forgetting while no disk holds that the app was told|s/not\(keptSides.outbox/not(outbox/"
  )
  check_mutants "$spec" b4
fi

if runs simulate; then
  simulate "$spec" b4

  # Witnesses: each state worth checking is reached at random.
  for witness in handedBack outOfOrder newLine fetched; do
    step "simulation of b4 reaches: not $witness"
    if quint run "${backend[@]}" --main b4 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of b4: safety in every run of $depth steps"
  quint verify --main b4 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
