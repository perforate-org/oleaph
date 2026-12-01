# Verus proofs

[Verus](https://github.com/verus-lang/verus) proves that a function meets
its specification for every input, by deductive verification with an SMT
solver. OleaphDB uses it for a small core of pure functions that call nothing
else, where a fact must hold for every size and a bounded check cannot
reach them all. Each sits in a module of the crate whose layer it belongs
to, in a `verus!` block; the rest of the crate is not verified.

| Module | What is proved |
| --- | --- |
| `oleaph_consensus::tolerance` | A committee of `n` tolerates `f`, the most with `3f + 1 <= n`. Two quorums of `n - f` share `f + 1` members, so an honest one; the honest members alone make a quorum, and are at least `f + 1` and `2f + 1`; none of it overflows. For every `n`, up to `usize::MAX`. |

The specifications and proofs sit beside the code in `verus! { ... }`
blocks. An ordinary build erases them with the `verus!` macro alone
(`verus_builtin_macros`), so the workspace builds with the usual toolchain
and never needs Verus or `vstd`; the crate's `verify` feature brings in
`vstd` for Verus.

## Verus, Kani, Quint and tests

- **Verus**: arithmetic and logical facts about small pure functions, for
  every input. Unbounded, but the code must be written in the subset Verus
  understands, so it is kept to small functions that call nothing outside
  their `verus!` block.
- **Kani** (`#[cfg(kani)]` modules): bounded model checking of the real
  code as it is, chiefly that parsers never panic and that codecs round
  trip, for every input up to a size. It needs no annotations, so it suits
  code Verus cannot take, such as decoders over byte slices.
- **Quint** (`specs/`): protocols, such as consensus and cross-shard
  commit, as state machines.
- **Tests and proptest**: the same facts again on the running code, and
  what `cargo mutants` checks. Verus does not run under `cargo test`, so
  every proved function keeps tests that kill its mutants.

A fact moves from Kani to Verus when it should hold for every size: the
quorum arithmetic was a Kani proof for `n` up to 2^20 before.

## Running it

`verus/version` names the [release](https://github.com/verus-lang/verus/releases)
CI uses. Put its `verus`, `cargo-verus` and `z3` on the `PATH`, install
the Rust toolchain it asks for (`verus --version --output-json` names it;
`rustup toolchain install --profile minimal <toolchain>`), then:

```sh
verus/check.sh
```

It verifies each crate with `cargo verus focus --features verify`, then makes small breaks
in the code (variants, listed in the script) and requires each to fail
verification, not merely to fail to compile: a proof that a break does not
upset proves less than it seems to. The `verus proofs` workflow runs it when
a crate with proofs, `verus/` or `Cargo.lock` changes.

Where GitHub's release downloads are blocked, Verus builds from source at
the same tag (`release/<version>`): `source/tools/get-z3.sh` fetches the
solver, which the `z3-solver` wheel on PyPI also carries, then
`source ../tools/activate && vargo build --release` in `source/`.

## Adding a proof

1. Put the function in a module of its own, in a `verus!` block, in the
   crate whose layer it belongs to. It calls nothing outside the block.
2. In a crate without proofs yet: depend on `verus_builtin_macros`, add
   `verify = ["dep:vstd"]` with an optional `vstd`, put
   `[package.metadata.verus] verify = true` in its manifest, and add it to
   `crates` in `check.sh` and its path to `.github/workflows/verus.yml`.
   Import `verus` as `tolerance.rs` does.
3. The workspace lints still apply to the erased code: arithmetic that
   Verus proves cannot overflow carries
   `#[expect(clippy::arithmetic_side_effects, reason = ...)]`.
4. Add at least one variant per function to `check.sh`, and keep tests
   that kill its mutants.
