# Verus proofs

[Verus](https://github.com/verus-lang/verus) proves that a function meets
its specification for every input, by deductive verification with an SMT
solver. Oleaph DB uses it for a small core of pure functions that call nothing
else, where a fact must hold for every size and a bounded check cannot
reach them all. Each sits in a module of the crate whose layer it belongs
to, in a `verus!` block; the rest of the crate is not verified.

| Module | What is proved |
| --- | --- |
| `oleaph_storage::version` | The horizon of a retention `r` is `r` behind the newest version, or the first; a read at `at` is readable exactly when the horizon `<= at <=` the newest; the horizon only moves forward. For every version and retention. |
| `oleaph_storage::state::medium::versions` (`Versions`) | Reads find the last version at or before them (by bisection); forgetting behind the horizon changes no read at or after it, nor the last write, leaves a history that was not empty so, keeps nothing else, and says whether it dropped any; a key counts as gone exactly when a removal at or before the horizon is all it has, so that every read at or after the horizon finds it removed; a write changes no read before it and keeps the versions ordered. For histories of every length (Kani covered two versions). Trusted: `Rows`, that it is the list of the entries put in it, though it keeps an older value as a patch of the next one; property tests hold it to such a list. |
| `oleaph_codec::order` | The order of keys is one: total, strict and transitive. Trusted: `before`, that byte slices compare (`<`) in the lexicographic order `precedes`. |
| `oleaph_storage::span` (`Span`, `End`) | A span is never empty; `contains` is `start <= key < end`; `split_at` splits exactly when `at` is inside and after the start, and then every key of the span is in exactly one half, the left one the keys before `at`; no key between the bounds `holds` accepts is outside the span (the successor of an excluded start included). For every key. Trusted: `to_vec` and `split_last`. `clip`, `encode` and `decode` are not verified. |
| `oleaph_crypto::merkle::bits` (`side`, `split`, `against`) | `side` reads the key's bit at a position: the bit that says a byte follows, or one of the byte's own bits, the most significant first, and `0` past the key's end. `split` returns the first position at which two keys' bits differ, every earlier bit the same, and `None` only for the same key (or keys that share more than `u32::MAX` bytes). Keys order as their bits do, so `against` tells on which side of a whole subtree a key lies. For every key and position. Trusted: `u8::leading_zeros` as vstd specifies it. |
| `oleaph_crypto::merkle::hash` (`leaf`, `fork`) | What is hashed for a leaf or a branch tells every key, digest and position apart. Trusted: the few lines that hand those bytes to BLAKE3, by its hasher or, for one or two blocks, by the calls the hasher makes itself (`derived`, which tests hold to the hasher), and that comparing digests compares their bytes. |
| `oleaph_crypto::merkle::witness` (`Witness::verify`) | A witness that checks out against a root shows exactly what the tree of that root holds in the range asked for, no key missing, added or changed, or else the witness and the tree hold two inputs that BLAKE3 gives one hash (below). For every witness, root, range and tree. `encode` and `decode` are not verified (Kani checks that `decode` never panics on short inputs), nor is the code that makes trees and witnesses. |
| `oleaph_crypto::delegation` (`Chain::session`) | A key speaks for a caller exactly when the chain leads to it: every delegation signed by the key before it, none ended, no key of an algorithm the node does not trust, at most twenty in all; a passkey's first delegation signed in to with the user present, a canister's vouched for by the Internet Computer the node trusts, an app's word one that whoever made the trust heard. A chain with one gap is refused, and a sound one is not. For every chain, time and trust. Trusted: that a signature verifies when the algorithm's library says so (`attests`), that the memory of delegations checked lately answers as that library did (`checked`), what is hashed and signed for a delegation (`Delegation::signed`) and a word (`Word::hashed`), the client data's JSON, and the canister signature (`CanisterKey::verify`). |
| `oleaph_crypto::lattice` (`HybridPublic::verify`), `oleaph_crypto::resistant` (`DualKey::verify`) | A composite signature verifies exactly when it is as long as its two halves and each half signs the one representative of the message; a pair of signatures, exactly when both keys signed the message. Trusted: the algorithms themselves, what the representative hashes, and the split of the signature. |
| `oleaph_crypto::merkle::dense` (`Branches::verify`) | Leaves that check out against a root and a count are, by number, those of the tree of that root, which has that count, or else the climb from them holds two inputs that BLAKE3 gives one hash. For every root, count, set of leaves and tree. Trusted: the hashes of a branch, of the root and of a place past the end, and that a map gives its entries in order; a test holds `Dense` to the tree the proof speaks of. |
| `oleaph_crypto::ic::tree` (`HashTree::lookup`, `subtree`, `leaves`, `digest`) | A value found at a path of a pruned tree is at that path in the whole tree of the same hash, or the two hold two inputs that SHA-256 gives one hash. For every tree and path. Trusted: the hash of each kind of node and the comparison of labels. That a value is absent is not proved: nothing accepts a signature on that. What a certificate's signatures cover (`Certificate::verify`) is held by tests. |
| `oleaph_consensus::tolerance` | A committee of `n` tolerates `f`, the most with `3f + 1 <= n` or fewer where it is set so (`with_faults`). Two quorums of `n - f` share `f + 1` members, so an honest one; the honest members alone make a quorum, and are at least `f + 1` and `2f + 1`; none of it overflows. For every `n`, up to `usize::MAX`. |

## What a Merkle witness shows

A client takes a read from one member of a Byzantine shard because the
member's witness checks out against a root the committee signed, so a hole in
`Witness::verify` would let that member lie. The proof
(`crates/crypto/src/merkle/model.rs`) has two steps:

1. A witness whose hash is a tree's is that tree with subtrees cut off, or
   somewhere the two hash different inputs to one hash
   (`one_hash_is_one_tree`).
2. A tree cut down that `verify` accepts for a range shows all of the range
   (`a_cut_shows_the_range`).

It does not assume that BLAKE3 has no collisions. That is false of every
32-byte hash, and a false axiom would prove anything. It treats BLAKE3 as an
unknown function, and says that a lying witness holds a collision with the
tree it lies about: whoever makes one has found it. HACL\*'s Merkle trees
state their security the same way.

What it takes for granted is that the root is of a tree grown as `Tree` grows
one (`Plant::grows`): the committee signs roots its honest members computed.
A property test holds `Tree` to that (`a_tree_grows_as_the_proof_supposes`).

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
quorum arithmetic was a Kani proof for `n` up to 2^20 before, and
forgetting old versions one for histories of two versions.

Functions outside `verus!` call the verified ones without Verus checking
their preconditions: `Versions::write` must get the newest version, as
the state machine gives it. `rustfmt` does not format inside `verus!`.

## Running it

`verus/version` names the [release](https://github.com/verus-lang/verus/releases)
CI uses. Put its `verus`, `cargo-verus` and `z3` on the `PATH`, install
the Rust toolchain it asks for (`verus --version --output-json` names it;
`rustup toolchain install --profile minimal <toolchain>`), then:

```sh
verus/check.sh
```

It verifies the crates together with `cargo verus focus` and their
`verify` features (a crate with proofs that another depends on is compiled
under Verus too), with lints only warning: they judge the ordinary build.
Then it makes small breaks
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
   `vstd`'s prelude brings a `View` trait; where the module has a type of
   that name, import the trait as `use vstd::view::View as _;`.
   Import `verus` as `tolerance.rs` does.
3. The workspace lints still apply to the erased code: arithmetic that
   Verus proves cannot overflow carries
   `#[expect(clippy::arithmetic_side_effects, reason = ...)]`.
4. Add at least one variant per function to `check.sh`, and keep tests
   that kill its mutants.
