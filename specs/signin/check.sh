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
    "taking a word no issuer gave|s/    words.contains\(word\),\n    word.space/    word.space/"
    "taking a word for another space|s/    word.space == Here,\n    trusted/    trusted/"
    "taking a word of an issuer not trusted|s/    trusted.contains\(word.issuer\),\n    clock <= word.until,\n    not/    clock <= word.until,\n    not/"
    "taking a word that ended|s/    clock <= word.until,\n    not/    not/"
    "taking a word that was taken back|s/    not\(ended.get\(home\).contains\(word\)\),\n//"
    "giving a word for a key its holder did not sign with|s/    holder\(key\) == person,\n//"
    "giving a key words for two spaces|s/not\(word.issuer == Honest and word.key == key\)/not(word.issuer == Honest and word.key == key and word.space == space)/"
    "giving a key another word|s/not\(word.issuer == Honest and word.key == key\)/not(word.issuer == Honest and word.key == key and word.until == issuing + Life)/"
    "letting a key speak past its word|s/    clock <= word.until,\n    trusted.contains\(word.issuer\),\n    calls/    trusted.contains(word.issuer),\n    calls/; s/kept.setBy\(home, some => lasting\(some, moment\)\)/kept/"
    "letting people of an issuer stay that is not trusted|s/    trusted.contains\(word.issuer\),\n    calls/    calls/"
    "a request that does not say whose it is|s/    \(signed.issuer, signed.person\) == \(word.issuer, word.person\),\n//"
    "a request signed by another key|s/    signed.key == word.key,\n//"
    "a word that nobody brought|s/    kept.get\(home\).contains\(word\),\n    clock/    clock/"
    "keeping a word that was taken back|s/    kept' = kept.setBy\(home, some => some.exclude\(Set\(word\)\)\),\n    heard/    kept' = kept,\n    heard/"
    "signing out whom one sees|s/    holder\(word.key\) == by,\n//"
    "signing out of what was never heard|s/    kept.get\(home\).contains\(word\),\n    ends/    ends/"
    "giving keys away without what was taken back|s/lasting\(ended.get\(other\).union\(ended.get\(home\)\), moment\)/lasting(ended.get(other), moment)/"
    "giving keys to a shard that keeps words taken back since|s/, moment\).exclude\(gone\)\)/, moment))/"
    "forgetting at once what was taken back|s/ended' = ended.setBy\(home, some => lasting\(some, moment\)\)/ended' = ended.set(home, Set())/"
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
