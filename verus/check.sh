#!/usr/bin/env bash
# Every Verus proof, as CI runs it: verifies each crate below, then checks
# that the proofs are not vacuous by breaking the code in small ways
# (variants) and requiring each break to fail verification. Needs
# `cargo-verus` and `verus` from the release `verus/version` names on the
# PATH, and the Rust toolchain that release asks for (see README.md).
set -euo pipefail
cd "$(dirname "$0")/.."

# Each crate whose `verus!` blocks are verified; its `verify` feature
# brings in vstd. They are verified together: one that depends on another
# compiles it under Verus too, which needs that one's `verify` as well.
crates=(oleaph-codec oleaph-crypto oleaph-storage oleaph-consensus)
packages=()
features=()
for crate in "${crates[@]}"; do
  packages+=(-p "$crate")
  features+=("$crate/verify")
done

# The parts of a crate only a feature of its own builds.
features+=(oleaph-crypto/ic)

# The workspace lints judge the ordinary build, which erases the proofs;
# under Verus they would also judge what the proofs add (spec functions,
# the methods Verus gives an enum), so they only warn here.
verify() {
  RUSTFLAGS="--cap-lints=warn" cargo verus focus "${packages[@]}" \
    --features "$(IFS=,; echo "${features[*]}")" 2>&1
}

printf '\n### verify %s\n' "${crates[*]}"
verify

# A variant: the file, what the change breaks, and a Perl
# substitution that makes it. The substitution must change the file.
variants=(
  "crates/replication/consensus/src/tolerance.rs|a third rounds to a half|s{Self::new\(members, \(members - 1\) / 3\)}{Self::new(members, (members - 1) / 2)}"
  "crates/replication/consensus/src/tolerance.rs|a committee set to tolerate a third|s{faults > \(members - 1\) / 3}{faults > members / 3}"
  "crates/replication/consensus/src/tolerance.rs|p of the largest committee without faults|s{if f == 0 \{\n\s*return 0;\n\s*\}\n}{}"
  "crates/replication/consensus/src/tolerance.rs|a quorum one short|s{self\.members - self\.faults\(\)}{self.members - self.faults() - 1}"
  "crates/replication/consensus/src/tolerance.rs|f + 1 without the one|s{self\.faults\(\) \+ 1\n}{self.faults()\n}"
  "crates/replication/consensus/src/tolerance.rs|2f + 1 one too many|s{2 \* self\.faults\(\) \+ 1}{2 * self.faults() + 2}"
  "crates/replication/consensus/src/tolerance.rs|an empty committee|s{if members == 0 \{}{if members == usize::MAX \{}"
  "crates/replication/consensus/src/tolerance.rs|p past 3f + 2p <= n + 1|s{let most = \(self\.members - 3 \* f \+ 1\) / 2;}{let most = (self.members - 3 * f + 2) / 2;}"
  "crates/replication/consensus/src/tolerance.rs|p past f|s{else \{ f \}}{else { f + 1 }}"
  "crates/replication/consensus/src/tolerance.rs|the fast quorum one short|s{self\.members - self\.spare\(\)}{self.members - self.spare() - 1}"
  "crates/replication/consensus/src/tolerance.rs|unlocking one short|s{self\.faults\(\) \+ self\.spare\(\) \+ 1}{self.faults() + self.spare()}"
  "crates/storage/src/version.rs|the horizon one too far|s{newest\.0\.saturating_sub\(self\.0\.get\(\)\)}{newest.0.saturating_sub(self.0.get() - 1)}"
  "crates/storage/src/version.rs|the horizon itself forgotten|s{if at\.0 < horizon\.0}{if at.0 <= horizon.0}"
  "crates/storage/src/version.rs|the newest version ahead|s{if at\.0 > newest\.0}{if at.0 >= newest.0}"
  "crates/storage/src/state/medium/versions.rs|a read misses its own version|s{self\.0\.version\(middle\)\.get\(\) <= at\.get\(\)}{self.0.version(middle).get() < at.get()}"
  "crates/storage/src/state/medium/versions.rs|forgetting the version the horizon reads|s{if kept == 0 \{ 0 \} else \{ kept - 1 \}}{if kept == 0 { 0 } else { kept }}"
  "crates/storage/src/state/medium/versions.rs|a removal after the horizon counts as gone|s{self\.0\.removed\(0\) && self\.0\.version\(0\)\.get\(\) <= horizon\.get\(\)}{self.0.removed(0)}"
  "crates/storage/src/state/medium/versions.rs|a batch's second write of a key kept twice|s{self\.0\.pop\(\);}{}"
  "crates/storage/src/state/medium/versions.rs|a write that loses the version before it|s{if len > 0 && self\.0\.version\(len - 1\)\.get\(\) == version\.get\(\)}{if len > 0}"
  "crates/storage/src/state/medium/versions.rs|versions no read sees kept|s{if kept == 0 \{ 0 \} else \{ kept - 1 \}}{0}"
  "crates/storage/src/state/medium/versions.rs|a horizon said to forget nothing|s#if dropped == 0 \{\n(\s*)Forgot#if true {\n\1Forgot#"
  "crates/storage/src/state/medium/versions.rs|a removal at the horizon kept|s{self\.0\.version\(0\)\.get\(\) <= horizon}{self.0.version(0).get() < horizon}"
  "crates/storage/src/span.rs|a span without its start|s{!before\(key, self\.start\.as_slice\(\)\) && self\.end\.is_after\(key\)}{before(self.start.as_slice(), key) && self.end.is_after(key)}"
  "crates/storage/src/span.rs|a split at the start|s{if self\.contains\(at\) && before\(self\.start\.as_slice\(\), at\)}{if self.contains(at)}"
  "crates/storage/src/span.rs|a right half without an end|s{end: self\.end\.copied\(\),}{end: End::Unbounded,}"
  "crates/storage/src/span.rs|an unbounded range held from a one-byte start|s{Bound::Unbounded => from\.len\(\) == 0,}{Bound::Unbounded => from.len() <= 1,}"
  "crates/storage/src/span.rs|the successor the wrong way round|s{\|\| is_successor\(from, key\)}{|| is_successor(key, from)}"
  "crates/storage/src/span.rs|a range held past the end|s{=> !before\(limit\.as_slice\(\), key\),}{=> !before(key, limit.as_slice()),}"
  "crates/crypto/src/merkle/bits.rs|the wrong bit of a byte|s{\(byte >> shift\) & 1 == 1}{(byte >> shift) & 2 == 2}"
  "crates/crypto/src/merkle/bits.rs|a byte that does not lead with a one|s#if bit == 0 \{\n(\s*)true(\s*\} else \{\s*let byte)#if bit == 0 {\n\1false\2#"
  "crates/crypto/src/merkle/bits.rs|a split one bit early|s{Position::new\(byte, leading \+ 1\)}{Position::new(byte, leading)}"
  "crates/crypto/src/merkle/bits.rs|a prefix split inside the byte|s{Position::new\(byte, 0\)}{Position::new(byte, 1)}"
  "crates/crypto/src/merkle/bits.rs|a key that leaves the others at the branch taken as before it|s{self\.bit < at\.bit\)}{self.bit <= at.bit)}"
  "crates/crypto/src/merkle/bits.rs|a key ordered the wrong way round|s{Side::Left if differ\.is_before\(at\) => Ordering::Less}{Side::Left if differ.is_before(at) => Ordering::Greater}"
  "crates/crypto/src/merkle/bits.rs|a key that goes with a subtree taken as before it|s{Side::Left if matches!\(hung, Side::Right\)}{Side::Left if matches!(hung, Side::Left)}"
  "crates/crypto/src/merkle/hash.rs|a branch's bit not hashed|s{\+ u64::from\(at\.bit\(\)\)}{+ 0}"
  "crates/crypto/src/merkle/witness.rs|a witness of another root|s#if !top\.hash\.is\(root\) \{#if false {#"
  "crates/crypto/src/merkle/witness.rs|an empty witness of any root|s#if !empty\(\)\.is\(root\) \{#if false {#"
  "crates/crypto/src/merkle/witness.rs|a witness cut off whole|s#if top\.known\.is_none\(\) \{#if false {#"
  "crates/crypto/src/merkle/witness.rs|a range hidden on the left|s{\(None, Some\(known\)\) => \(known, .*?\),\n}{(None, Some(known)) => (known, false),\n}"
  "crates/crypto/src/merkle/witness.rs|a range hidden on the right|s{\(Some\(known\), None\) => \(known, .*?\),\n}{(Some(known), None) => (known, false),\n}"
  "crates/crypto/src/merkle/witness.rs|two subtrees left over|s#if !stack\.is_empty\(\) \{#if false {#"
  "crates/crypto/src/merkle/witness.rs|an empty tree inside another|s{Item::Empty => return Err\(Invalid::Shape\),}{Item::Empty => Checked { hash: empty(), known: None },}"
  "crates/crypto/src/merkle/witness.rs|a branch's subtrees swapped|s{fork\(at, left\.hash, right\.hash\)}{fork(at, right.hash, left.hash)}"
  "crates/crypto/src/merkle/witness.rs|an excluded start shown|s{Bound::Excluded\(start\) => !before\(start, key\)}{Bound::Excluded(start) => before(key, start)}"
  "crates/crypto/src/merkle/witness.rs|one key taken for no range|s{\(Bound::Included\(start\), Bound::Included\(end\)\) => before\(end, start\)}{(Bound::Included(start), Bound::Included(end)) => !before(start, end)}"
  "crates/crypto/src/merkle/bits.rs|a common prefix of different bytes|s{ && a\[same\] == b\[same\]}{}"
  "crates/crypto/src/delegation.rs|an ended delegation|s#if self\.expiration < now \{#if false {#"
  "crates/crypto/src/delegation.rs|a delegation that ends now refused|s{if self\.expiration < now}{if self.expiration <= now}"
  "crates/crypto/src/delegation.rs|a delegation signed by the key it names|s#if !checked\(speaking, #if !checked(\&link.delegation.key, #"
  "crates/crypto/src/delegation.rs|every delegation signed by the root|s{checked\(speaking, }{checked(first, }"
  "crates/crypto/src/delegation.rs|the last delegation unchecked|s{while next < self\.delegations\.len\(\)}{while next + 1 < self.delegations.len()}"
  "crates/crypto/src/delegation.rs|the first key taken for the last|s{self\.delegations\[self\.delegations\.len\(\) - 1\]}{self.delegations[0]}"
  "crates/crypto/src/delegation.rs|the passkey's own key taken for the last|s{&self\.first\.key\n}{&self.passkey\n}"
  "crates/crypto/src/delegation.rs|a delegation to a distrusted key|s{trust\.admits\(&link\.delegation\.key\)\?;}{}"
  "crates/crypto/src/delegation.rs|a distrusted root|s{trust\.admits\(key\)\?;}{}"
  "crates/crypto/src/delegation.rs|classical keys always trusted|s{\(Callers::PostQuantum, Resistance::Classical\)}{(Callers::PostQuantum, Resistance::PostQuantum)}"
  "crates/crypto/src/delegation.rs|the root's own delegation not counted|s{Self::MAX_DELEGATIONS - before}{Self::MAX_DELEGATIONS}"
  "crates/crypto/src/delegation.rs|a canister among post-quantum callers|s{let \(Callers::AnyAlgorithm, Some\(ic\)\)}{let (_, Some(ic))}"
  "crates/crypto/src/delegation.rs|a canister's signature unchecked|s{Err\(rejection\) => Err\(Broken::Canister\(rejection\)\)}{Err(_) => self.delegation.live(now, 0)}"
  "crates/crypto/src/delegation.rs|a passkey's signature unchecked|s{&& key\.verify\(self\.signed\(\)\.as_slice\(\), &self\.signature\)}{}"
  "crates/crypto/src/delegation.rs|a passkey asked for something else|s{&& self\.asks_for\(delegation\)\n}{\n}"
  "crates/crypto/src/delegation.rs|a passkey used with nobody there|s{USER_PRESENT != 0\n}{USER_PRESENT == 0\n}"
  "crates/crypto/src/delegation/word.rs|a word that nobody heard|s{if !trust\.heard_of\(self\.hashed\(\)\)}{if false}"
  "crates/crypto/src/delegation/word.rs|a word on a distrusted key|s{trust\.admits\(&self\.said\.delegation\.key\)\?;}{}"
  "crates/crypto/src/delegation.rs|a distrusted passkey|s{trust\.admits\(&self\.passkey\)\?;}{}"
  "crates/crypto/src/key/scheme/lattice.rs|a composite of its ML-DSA half alone|s{\n\s*&& self\.classic_verifies\(represented\.as_slice\(\), classic\)}{}"
  "crates/crypto/src/key/scheme/lattice.rs|a composite of either half|s{lattice\)\n\s*&& self\.classic_verifies}{lattice) || self.classic_verifies}"
  "crates/crypto/src/key/scheme/lattice.rs|a composite over the bare message|s{classic_verifies\(represented\.as_slice\(\), classic\)\n}{classic_verifies(message, classic)\n}"
  "crates/crypto/src/resistant.rs|a pair of its ML-DSA half alone|s{\n\s*&& self\.hashed\.verify\(message, &signature\.hashed\)}{}"
  "crates/crypto/src/resistant.rs|a pair of either half|s{&& self\.hashed\.verify\(}{|| self.hashed.verify(}"
  "crates/crypto/src/merkle/dense/climb.rs|a climb to another root|s#if !rooted\(count, top\)\.is\(root\) \{#if false {#"
  "crates/crypto/src/merkle/dense/climb.rs|a leaf past the count|s{known\[place\]\.0 >= length}{known[place].0 > length}"
  "crates/crypto/src/merkle/dense/climb.rs|the root of another count|s{rooted\(count, top\)\.is}{rooted(0, top).is}"
  "crates/crypto/src/merkle/dense/climb.rs|a right leaf climbing on the left|s{\(other, hash\)}{(hash, other)}"
  "crates/crypto/src/merkle/dense/climb.rs|a hash beside a leaf known already|s{known\[place\]\.0 == at \+ 1}{known[place].0 > at}"
  "crates/crypto/src/merkle/dense/climb.rs|a void in place of a hash|s{\(hash, other\)}{(hash, void(level))}"
  "crates/crypto/src/merkle/dense/climb.rs|a void of another level|s{\(hash, void\(level\)\)}{(hash, void(0))}"
  "crates/crypto/src/merkle/dense/climb.rs|two tops|s{known\.len\(\) == 1 \{}{known.len() > 0 \{}"
  "crates/crypto/src/ic/tree.rs|a value of an empty subtree|s{Self::Empty => Lookup::Absent,}{Self::Empty => Lookup::Found(b\"\"),}"
  "crates/crypto/src/ic/tree.rs|a value above the end of the path|s#return self\.missing\(label\);#return self.lookup(rest);#"
  "crates/crypto/src/ic/tree.rs|a value under another label|s{Self::Labeled\(own, subtree\) if same\(own, label\)}{Self::Labeled(own, subtree) if !same(own, label)}"
  "crates/crypto/src/ic/tree.rs|a subtree one label short|s{let found = subtree\.subtree\(rest\);}{let found = Some(subtree);}"
  "crates/crypto/src/ic/tree.rs|a label left out of a hash|s{hash_of_labeled\(label, }{hash_of_labeled(b\"\", }"
  "crates/crypto/src/ic/tree.rs|a fork hashed the wrong way round|s{hash_of_fork\(&left\.digest\(\), &right\.digest\(\)\)}{hash_of_fork(&right.digest(), &left.digest())}"
)

backup="$(mktemp)"
restore() { [[ -n "${file:-}" && -s "$backup" ]] && cp "$backup" "$file"; rm -f "$backup"; }
trap restore EXIT

failed=0
for variant in "${variants[@]}"; do
  IFS='|' read -r file name change <<<"$variant"
  cp "$file" "$backup"
  perl -0pi -e "$change" "$file"
  if cmp -s "$file" "$backup"; then
    printf 'variant "%s" changes nothing: fix its substitution\n' "$name"
    failed=1
  elif output="$(verify)"; then
    printf 'variant "%s" still verifies: the proofs miss it\n' "$name"
    failed=1
  elif grep -Eq 'verification results:: [0-9]+ verified, [1-9][0-9]* errors' <<<"$output"; then
    printf 'variant "%s" fails verification, as it should\n' "$name"
  else
    # A variant that does not compile proves nothing about the proofs.
    printf 'variant "%s" fails before verification:\n%s\n' "$name" "$output"
    failed=1
  fi
  cp "$backup" "$file"
done
exit "$failed"
