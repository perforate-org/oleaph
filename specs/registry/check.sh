#!/usr/bin/env bash
# The checks of registry.qnt, the registry of the global meta shard s0.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=registry.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="mutants simulate verify"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a chartered shard, a changed committee, a
  # mix, a feed, a region's word, a node's address, a pledge, a split, and followers
  # of each version.
  step "scenarios of n4f1"
  quint test "${backend[@]}" --main n4f1 "$spec"

  mutants=(
    "a change without today's committee|s/(c.members, c.anew\).forall\(n => r.pledge.get\(n\) > 0\))\n        and quorumOf\(r.committees.get\(c.shard\), signers\)/\${1}/"
    "an id handed out twice|s/Shards.contains\(c.shard\) and not\(r.committees.keys\(\).contains\(c.shard\)\)/Shards.contains(c.shard)/"
    "a name handed out twice|s/\n        and not\(r.names.contains\(c.name\)\)//"
    "a charter without s0|s/and quorumOf\(r.committees.get\(0\), signers\) and c.members.subseteq\(signers\)/and c.members.subseteq(signers)/"
    "a charter on a quorum of its members' word|s/and c.members.subseteq\(signers\)/and quorumOf(c.members, signers)/"
    "a newcomer that pledged no key|s/\n        and pledging\(r, c.shard, c.members, c.anew\).forall\(n => r.pledge.get\(n\) > 0\)//"
    "a pledge that seats a member anew twice|s/val came = pledging\(r, c.shard, c.members, c.anew\)/val came = arrivals(r, c.shard, c.members)/"
    "the same members refused|s/\(c.members == r.committees.get\(c.shard\) or (meets\(r.requirements, c.members\))\)/\${1}/"
    "a pledge that seats its node twice|s/if \(came.contains\(n\)\) 0 else r.pledge.get\(n\)/r.pledge.get(n)/"
    "a pledge played again|s/not\(r.pledged.get\(p.node\).contains\(p.key\)\)\n        and signers/signers/"
    "a pledge without its node|s/\n        and signers.contains\(p.node\)//"
    "a feed without its committee|s/\n        and quorumOf\(r.committees.get\(f.shard\), signers\)//"
    "a feed of another operator's space|s/\n        and Spaces.get\(f.space\) == f.operator//"
    "a feed for s0|s/r.committees.keys\(\).contains\(f.shard\) and f.shard != 0/r.committees.keys().contains(f.shard)/"
    "a feed beside the one before|s/fs.filter\(e => not\(e.space == f.space and e.operator == f.operator\)\)/fs/"
    "an unfeed without its committee|s/(\| Unfeed\(f\) =>\n      r.committees.keys\(\).contains\(f.shard\) and f.shard != 0)\n        and quorumOf\(r.committees.get\(f.shard\), signers\)/\${1}/"
    "an unfeed that keeps the feed|s/fs.filter\(e => not\(e.space == f.space and e.operator == f.operator\)\)\),/fs),/"
    "a split that drops the feeds|s/feeds: r.feeds.put\(right, r.feeds.get\(d.shard\)\)/feeds: r.feeds.put(right, Set())/"
    "a mix without its operator|s/\n        and signers.contains\(Spaces.get\(x.space\)\)//"
    "two seats of one operator|s/members != Set\(\) and members.map\(n => Owner.get\(n\)\).size\(\) == members.size\(\)/members != Set()/"
    "an epoch skipped|s/c.epoch == r.epochs.get\(c.shard\) \+ 1/c.epoch > r.epochs.get(c.shard)/"
    "a region without its operator|s/\n        and signers.contains\(l.operator\)//"
    "a region played again|s/l.serial > r.regions.get\(l.operator\)/l.serial >= r.regions.get(l.operator)/"
    "an address without its operator|s/\n        and signers.contains\(Owner.get\(l.node\)\)//"
    "an address played again|s/l.serial > r.listens.get\(l.node\)/l.serial >= r.listens.get(l.node)/"
    "a charter short of the requirements|s/and fit\(c.members\) and meets\(r.requirements, c.members\)\n        and quorumOf\(r.committees.get\(0\)/and fit(c.members)\n        and quorumOf(r.committees.get(0)/"
    "a change short of the requirements|s/\n        and \(c.members == r.committees.get\(c.shard\) or meets\(r.requirements, c.members\)\)//"
    "requirements without s0|s/q.serial > r.requirements.serial\n        and quorumOf\(r.committees.get\(0\), signers\)/q.serial > r.requirements.serial/"
    "requirements played again|s/q.serial > r.requirements.serial/q.serial >= r.requirements.serial/"
    "a shared data center allowed|s/Faults => count <= faults\(n\) or count == 1/Faults => true/"
    "a certificate of any committee|s/\n    certifies\(trusted.get\(s\), v\),//"
    "a committee s0 was not handed to|s/trusted.get\(s\) < now.epochs.get\(0\),/trusted.get(s) <= now.epochs.get(0),/"
    "a follower that goes back to the committee before|s/if \(moved.contains\(t\)\) trusted.get\(s\) else trusted.get\(t\)/if (moved.contains(t)) r.epochs.get(0) else trusted.get(t)/"
    "a version s0 did not reach|s/v <= version,/v <= version + 1,/"
    "a split without its committee|s/\n        and quorumOf\(r.committees.get\(d.shard\), signers\)//"
    "a stale split|s/ and d.gen == r.gens.get\(d.shard\)//"
    "a split past its span|s/ and d.at < endOf\(r, d.shard\)//"
    "a split at its span's start|s/r.starts.get\(d.shard\) < d.at/r.starts.get(d.shard) <= d.at/"
    "a split id handed out twice|s/if \(t > most\) t else most\) \+ 1/if (t > most) t else most)/"
    "an anchor without its committee|s/a.height > anchorOf\(r, a.shard\)\n        and quorumOf\(r.committees.get\(a.shard\), signers\)/a.height > anchorOf(r, a.shard)/"
    "an anchor that goes back|s/a.height > anchorOf\(r, a.shard\)\n/a.height != anchorOf(r, a.shard)\n/"
    "an anchor anchored again|s/a.height > anchorOf\(r, a.shard\)\n/a.height >= anchorOf(r, a.shard)\n/"
    "a follower that makes only the latest split|s/if \(mine.gen == g and /if (r.gens.get(s) == g + 1 and /"
    "a new replica that takes every key on|s/end: mine.end, gen: g \+ 1/end: End, gen: g + 1/"
  )
  check_mutants "$spec" n4f1
fi

if runs simulate; then
  simulate "$spec" n4f1
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against
  # s0's registry and the ledgers of the shards that follow it
  # (crates/meta/tests/trace.rs), which must do what the model did.
  record_traces "$spec" n4f1
  # Random runs seldom split shard 1 twice before it follows: a run that
  # does hands two new shards on in one step, the second split off the
  # span the first left. It breaks the invariant below; steps that only
  # charter and split find one in seconds.
  quint run "${backend[@]}" --main n4f1 --step parting --mbt --max-samples 100000 --max-steps "$trace_steps" \
    --invariant 'held.keys().size() < 3' \
    --out-itf "$replayed/n4f1-parted.itf.json" "$spec" > /dev/null 2>&1 || true
  if [ ! -f "$replayed/n4f1-parted.itf.json" ]; then
    echo "no run hands two new shards on: the model no longer reaches it"
    exit 1
  fi
  step "trace validation: $traces runs of $trace_steps steps of n4f1, and one that parts a shard in three, replayed against crates/meta"
  OLEAPH_REGISTRY_TRACES="$replayed" cargo test --locked -q -p oleaph-meta --features bft --test trace
fi

if runs verify; then
  step "model checking of n4f1: safety in every run of $depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
