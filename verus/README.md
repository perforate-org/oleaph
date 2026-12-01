# Verus proofs

[Verus](https://github.com/verus-lang/verus) proves that a function meets
its specification for every input, by deductive verification with an SMT
solver. OleaphDB uses it for a small core of pure functions with no
dependencies, where a fact must hold for every size and a bounded check
cannot reach them all.

| Crate | What is proved |
| --- | --- |
| `oleaph-quorum` | A committee of `n` tolerates `f`, the most with `3f + 1 <= n`. Two quorums of `n - f` share `f + 1` members, so an honest one; the honest members alone make a quorum, and are at least `f + 1` and `2f + 1`; none of it overflows. For every `n`, up to `usize::MAX`. |

The specifications and proofs sit beside the code in `verus! { ... }`
blocks. An ordinary build erases them through the `vstd` crate, so the
rest of the workspace builds with the usual toolchain and never needs
Verus.

## Verus, Kani, Quint and tests

- **Verus**: arithmetic and logical facts about small pure functions, for
  every input. Unbounded, but the code must be written in the subset Verus
  understands, so it is kept to crates with no dependencies.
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

It verifies each crate with `cargo verus focus`, then makes small breaks
in the code (variants, listed in the script) and requires each to fail
verification, not merely to fail to compile: a proof that a break does not
upset proves less than it seems to. The `verus proofs` workflow runs it when
a verified crate, `verus/` or `Cargo.lock` changes.

Where GitHub's release downloads are blocked, Verus builds from source at
the same tag (`release/<version>`): `source/tools/get-z3.sh` fetches the
solver, which the `z3-solver` wheel on PyPI also carries, then
`source ../tools/activate && vargo build --release` in `source/`.

## Adding a crate

1. Keep it free of dependencies other than `vstd`, and put
   `[package.metadata.verus] verify = true` in its manifest.
2. Write the specifications and proofs in `verus!`. The workspace lints
   still apply to the erased code: arithmetic that Verus proves cannot
   overflow carries `#[expect(clippy::arithmetic_side_effects, reason = ...)]`.
3. Add the crate to `crates` in `check.sh`, at least one variant per
   function, and its paths to `.github/workflows/verus.yml`.
