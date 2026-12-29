#!/usr/bin/env bash
# The checks of pages.qnt, the pages a node keeps of what apps drew. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=pages.qnt
# A scenario leaves nothing to chance but what is drawn from one-element
# sets, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$spec"

  mutants=(
    "a change that tells no tag|s/numbers' = numbers.set\(t, changes \+ 1\)/numbers' = numbers/"
    "a change that adds one to the number|s/numbers' = numbers.set\(t, changes \+ 1\)/numbers' = numbers.setBy(t, n => n + 1)/"
    "a page that carries the numbers at the end of its drawing|s/kept' = Holds\(page\)/kept' = Holds({ ...page, carries: page.carries.keys().mapBy(t => numbers.get(t)) })/"
    "a page of whatever version is installed at the end of its drawing|s/kept' = Holds\(page\)/kept' = Holds({ ...page, version: digest(installs) })/"
    "the version not checked|s/      c.versions == Set\(c.page.version\),\n//"
    "a check joined after it began|s/moved\(c.group,/moved(c.group.union(come),/"
    "a drawing joined after it began|s/if \(d.present.contains\(v\)\) Answered/if (true) Answered/"
    "a first drawing without who asked for it|s/drawing' = Set\({ present: present, drawn: Set\(\) }\),\n    dataSame,\n  }\n\n  \/\/\/ A page held/drawing' = Set({ present: present.exclude(Set(v)), drawn: Set() }),\n    dataSame,\n  }\n\n  \/\/\/ A page held/"
    "one visitor's page kept|s/    kept' = kept,\n    disk' = disk,\n    drawing' = if \(may and/    kept' = if (may) Holds(draws(version, tags, Only(v))) else kept,\n    disk' = disk,\n    drawing' = if (may and/"
    "those who waited in vain given nothing|s/if \(stage.get\(v\) == Waits\) Come else/if (false) Come else/"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  # Witnesses: each state worth checking is reached at random.
  for witness in neverServedAgain neverShared neverRestored neverForSome neverBehind; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples 20000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
