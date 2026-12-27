# Others' crates, with patches of ours

Each directory here is a crate as published on crates.io, changed by the patch
of the same name beside it and by nothing else: `check.sh` fails otherwise, and
CI runs it. To see what is ours, read the patch.

| Crate | Published version | Ours | What the patch adds |
| --- | --- | --- | --- |
| `libcrux-ml-dsa` | 0.0.13 | 0.0.13+oleaph.2 | verification with an expanded key |

## `libcrux-ml-dsa`

`oleaph-crypto` signs and verifies ML-DSA with it. Verifying first derives a
matrix, a hash and a vector from the public key, which takes several times as
long as the rest. A member of a committee checks many signatures of the same few keys,
so the patch adds `ExpandedVerificationKey`, which keeps what was derived.

The patch moves code and adds no arithmetic: `verify_internal` becomes
`expand_verification_key` followed by `verify_expanded_internal`, so the
published `verify` runs through both. What the key alone determines, the matrix,
the hash and `t1` shifted and transformed, is computed in the first, and
`compute_w_approx` multiplies and adds in the same order as before, but a SIMD
unit at a time, which copies no ring element. The authors verify the arithmetic below
them formally; nobody but us has reviewed the patch. The crate is under the
Apache License 2.0 (`LICENSE-APACHE`), and so is the patch.

Members that judged a signature differently would fork, so
`crates/crypto/tests/lattices` holds the copy against the published crate,
`ml-dsa` and AWS-LC, on valid, damaged and forged signatures. CI runs it with
AVX2, without, and on ARM.

## A new version

`vendor.yml` runs `check.sh --newest` every day. It fails once a crate has a
newer version, or the version here is yanked. Then:

1. Read the crate's changelog, for security fixes first.
2. Replace the directory with the new version, and apply the patch to it:
   `patch -p1 -d vendor/<crate> < vendor/<crate>.patch`.
3. Set the version in the crate's `Cargo.toml` to the new one with
   `+oleaph.1`, or count up where only the patch changed.
4. Set the new version of the published crate in the workspace's `Cargo.toml`
   and in the table above, and run `cargo update -p <crate>`.
5. Run `vendor/check.sh --write`, which writes the patch again.
6. Run `LATTICE_ROUNDS=10000 cargo test --release -p oleaph-crypto --test
   lattices`.
