#!/usr/bin/env bash
# The checks of signin.qnt, sign-ins that an app vouches for, as Oleaph ID
# does. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=signin.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of s2"
  quint test "${backend[@]}" --main s2 "$spec"

  mutants=(
    "taking a pass of whoever shows it|s/    holder\(pass.key\) == by,\n//"
    "taking a pass no issuer attests|s/    passes.contains\(pass\),\n//"
    "taking a pass for another space|s/    pass.space == Here,\n    trusted/    trusted/"
    "taking a pass of an issuer not trusted|s/    trusted.contains\(pass.issuer\),\n//"
    "taking a pass that ended|s/    clock <= pass.until,\n//"
    "taking a pass that was taken back|s/    not\(takenBack\(ended.get\(home\), pass.issuer, pass.key\)\),\n//"
    "making a pass for a key its holder did not sign with|s/    holder\(key\) == person,\n//"
    "making one key passes for two spaces|s/pass.person == person and pass.space == space\)/pass.person == person)/"
    "making a pass for a key signed out|s/    not\(out.contains\(key\)\),\n    passes.forall/    passes.forall/"
    "letting a key speak past its pass|s/      clock <= session.until,\n//"
    "letting people of an issuer stay that is not trusted|s/      trusted.contains\(session.issuer\),\n//"
    "keeping the session of a key signed out|s/sessions' = sessions.setBy\(home, kept => without\(kept, Set\(farewell\)\)\)/sessions' = sessions/"
    "signing out keys of another issuer|s/farewell.issuer == issuer and farewell.key == key/farewell.key == key/"
    "giving keys away without the farewells|s/lasting\(kept.union\(ended.get\(home\)\), moment\)/lasting(kept, moment)/"
    "giving keys to a shard that keeps sessions signed out since|s/sessions.setBy\(other, kept => without\(kept, ended.get\(home\)\)\)/sessions/"
    "forgetting a farewell at once|s/lasting\(kept, moment\)\)/Set())/"
  )
  check_mutants "$spec" s2
fi

if runs simulate; then
  simulate "$spec" s2

  # Witnesses: each state worth checking is reached at random.
  for witness in spoken othersSpoken heardOut spokenElsewhere; do
    step "simulation of s2 reaches: not $witness"
    if quint run "${backend[@]}" --main s2 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of s2: safety in every run of $depth steps"
  quint verify --main s2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
