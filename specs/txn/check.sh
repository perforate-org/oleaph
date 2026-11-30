#!/usr/bin/env bash
# The checks of txn.qnt, the two-phase commit of crates/storage and
# crates/client, with the grounds of crates/bft. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=txn.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: commits across shards, a coordinator that
  # stops before and after the commit point, conflicts that abort, and a
  # read-only transaction that meets a lock left after a commit point.
  step "scenarios of two"
  quint test "${backend[@]}" --main two "$spec"

  # An untrusted coordinator on BFT shards: grounds stop every lie.
  step "scenarios of byzantine"
  quint test "${backend[@]}" --main byzantine "$spec"

  # A BFT shard whose namespace is let mix with a CFT one takes the
  # coordinator's word for a transaction whose primary is there.
  step "scenarios of mixed"
  quint test "${backend[@]}" --main mixed "$spec"

  mutants=(
    "read-only commits unconfirmed|s/val confirmed = not\(conflict\(s, t\)\)/val confirmed = true/"
    "prepare ignores changed reads|s/val changed = reads\.exists/val changed = false and reads.exists/"
    "prepare ignores locks|s/val locked = shards/val locked = false and shards/"
    "resolve ignores the primary|s/val verdict = decides\(shownOf\(atPrimary\.shard, p, t\)/val verdict = Abort; val unused = decides(shownOf(atPrimary.shard, p, t)/"
    "commits before every prepare|s/c\.prepared == shardsOf\(t\)/c.prepared.size() > 0/"
    "the primary commits on no grounds|s/else if \(s == p\) d == Abort or o\.forall/else if (s == p) true or o.forall/"
    "another shard decides on no grounds|s/else proved\.exists\(h => h\.shard == p and h\.txn == t and decides\(h, o\) == d\)/else true/"
    "prepares a part its outline leaves out|s/else if \(not\(o\.contains\(s\)\) or conflict/else if (conflict/"
    "follows a commit of another outline|s/if \(h\.decided == Commit and h\.outline == o\) Commit/if (h.decided == Commit) Commit/"
    "counts a part prepared with another outline|s/h\.locked and h\.outline == o\)\)/h.locked))/"
    "asks a mixed primary for grounds|s/ or not\(Bft\.contains\(p\)\)//"
    "a late prepare locks after the decision|s/if \(held\.decided\.get\(t\) != Undecided\)/if (false)/"
    "a duplicate prepare is taken for a new one|s/else if \(held\.locks\.contains\(t\)\)/else if (false)/"
  )
  check_mutants "$spec" two byzantine mixed

  for main in two byzantine; do
    step "simulation of $main: safety"
    quint run "${backend[@]}" --main "$main" --invariant safety \
      --max-samples "$samples" --max-steps "$steps" "$spec"
  done
fi

if runs verify; then
  for main in two byzantine; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
