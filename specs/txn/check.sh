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

  # Transactions on one shard that write as one command, and scripts
  # that read as they apply, among those across shards: a stale read or a
  # lock makes the first write nothing, a lock the second.
  step "scenarios of one"
  quint test "${backend[@]}" --main one "$spec"

  # A BFT shard whose namespace is let mix with a CFT one takes the
  # coordinator's word for a transaction whose primary is there.
  step "scenarios of mixed"
  quint test "${backend[@]}" --main mixed "$spec"

  mutants=(
    "read-only commits unconfirmed|s/val confirmed = not\(conflict\(s, t\)\)/val confirmed = true/"
    "a one-shard command ignores conflicts|s/val commits = not\(conflict\(s, t\)\)/val commits = true/"
    "prepare ignores changed reads|s/val changed = reads\.exists/val changed = false and reads.exists/"
    "prepare ignores locks|s/val locked = lockedOn/val locked = false and lockedOn/"
    "a script ignores locks|s/val runs = not\(lockedOn\(s, t\)\)/val runs = true/"
    "a script reads what it read before|s/valueAt\(k, shards\.get\(s\)\.version\)/coords.get(t).seen.get(k)/"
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
  check_mutants "$spec" two byzantine mixed one

  simulate "$spec" two byzantine one
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against
  # the shards' state (crates/storage/tests/trace.rs), which must do what
  # the model did.
  record_traces "$spec" two byzantine one
  # Random runs seldom split a transaction by its outline: a lying
  # coordinator prepares one part with an outline that leaves the other
  # out, the primary commits, and the other part aborts as the primary's
  # standing says. A run that does is a run that breaks the invariant
  # below; finding one takes seconds.
  quint run "${backend[@]}" --main byzantine --mbt --max-samples 100000 --max-steps "$trace_steps" \
    --invariant 'not(shards.get("A").decided.get("T1") == Commit and shards.get("B").decided.get("T1") == Abort)' \
    --out-itf "$replayed/byzantine-split.itf.json" "$spec" > /dev/null 2>&1 || true
  if [ ! -f "$replayed/byzantine-split.itf.json" ]; then
    echo "no run splits T1 by its outline: the model no longer reaches it"
    exit 1
  fi
  step "trace validation: $traces runs of $trace_steps steps of two, of byzantine and of one, and one that splits a transaction by its outline, replayed against crates/storage"
  OLEAPH_TXN_TRACES="$replayed" cargo test --locked -q -p oleaph-storage --test trace
fi

if runs verify; then
  for main in two byzantine one; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
