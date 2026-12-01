#!/usr/bin/env bash
# Every Verus proof, as CI runs it: verifies each crate below, then checks
# that the proofs are not vacuous by breaking the code in small ways
# (variants) and requiring each break to fail verification. Needs
# `cargo-verus` and `verus` from the release `verus/version` names on the
# PATH, and the Rust toolchain that release asks for (see README.md).
set -euo pipefail
cd "$(dirname "$0")/.."

# Each crate whose `verus!` blocks are verified; its `verify` feature
# brings in vstd.
crates=(oleaph-consensus)

verify() {
  cargo verus focus -p "$1" --features verify 2>&1
}

for crate in "${crates[@]}"; do
  printf '\n### verify %s\n' "$crate"
  verify "$crate"
done

# A variant: the crate, its file, what the change breaks, and a Perl
# substitution that makes it. The substitution must change the file.
variants=(
  "oleaph-consensus|crates/consensus/src/tolerance.rs|a third rounds to a half|s{\(self\.members - 1\) / 3}{(self.members - 1) / 2}"
  "oleaph-consensus|crates/consensus/src/tolerance.rs|a quorum one short|s{self\.members - self\.faults\(\)}{self.members - self.faults() - 1}"
  "oleaph-consensus|crates/consensus/src/tolerance.rs|f + 1 without the one|s{self\.faults\(\) \+ 1\n}{self.faults()\n}"
  "oleaph-consensus|crates/consensus/src/tolerance.rs|2f + 1 one too many|s{2 \* self\.faults\(\) \+ 1}{2 * self.faults() + 2}"
  "oleaph-consensus|crates/consensus/src/tolerance.rs|an empty committee|s{if members == 0 \{}{if members == usize::MAX \{}"
)

backup="$(mktemp)"
restore() { [[ -n "${file:-}" && -s "$backup" ]] && cp "$backup" "$file"; rm -f "$backup"; }
trap restore EXIT

failed=0
for variant in "${variants[@]}"; do
  IFS='|' read -r crate file name change <<<"$variant"
  cp "$file" "$backup"
  perl -0pi -e "$change" "$file"
  if cmp -s "$file" "$backup"; then
    printf 'variant "%s" changes nothing: fix its substitution\n' "$name"
    failed=1
  elif output="$(verify "$crate")"; then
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
