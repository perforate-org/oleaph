# Oleaph: rules for contributors and agents

日本語でやりとりする。コードとドキュメントのコメントは英語。

## Design principles

- DRY: one definition per rule or format (e.g. `oleaph_wal::LsnFiles` names every
  LSN-numbered file).
- Behaviour lives in types: enums, newtypes and typestates, not `bool` or strings
  (`Health`, `Place`, `TailDamage`, `Encoded`). `max-struct-bools = 0` and
  `max-fn-params-bools = 0` enforce part of this.
- Encapsulation: private fields, `#[non_exhaustive]` public types, narrow
  interfaces. No `pub(crate)` fields.
- RAII for resources: `DirLock`, `GroupCommit` (joins its thread on drop),
  temporary snapshot files.
- No `mod.rs`; use `foo.rs` + `foo/`.
- Library code never panics: no `unwrap`, `expect`, indexing or unchecked
  arithmetic.
- Decide performance questions with benchmarks (`cargo bench`).

## Gate (all must pass; CI runs them)

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps          # RUSTDOCFLAGS=-D warnings
deslop-please --allow .deslop-please.allow   # needs rust-analyzer + rust-src
qlty check --all && qlty smells --all
cargo kani --workspace                   # formal proofs (#[cfg(kani)] modules)
cargo mutants --workspace                # mutation testing
specs/check.sh                           # Quint specs (quint, Java 17+)
verus/check.sh                           # Verus proofs (verus/README.md)
lean/check.sh                            # Lean proofs of the consensus (lean/README.md)
docs/check.sh                            # what backs the promises of docs/ (docs/promises.md)
```

- Before every push, commit and run `.github/before-push.sh` in the
  background: formatting, `ael`, `deslop-please`, unused dependencies,
  clippy, `cargo doc`, and the changed packages' tests and mutants. Fix what
  it finds, then push; a mutant it leaves may go only where another package's
  test catches it. CI tests the mutants only after the merge: those that no test
  catches become an issue labelled `missed mutants`, told on a pull
  request of its author, who settles it in another (`Fixes #…`). It takes some twenty
  minutes the first time on a machine and less after, as it tests only the
  mutants that are new or were left: run it from the first commit on, not once
  at the end. CI still decides. It needs
  `cargo install --locked cargo-mutants cargo-nextest deslop-please@0.4.0
  cargo-machete@0.9.1` (a later `cargo-machete` does not build with the pinned
  toolchain), and `ael` as below.
- Errors flagged by `deslop-please` must be fixed from first principles, not by
  mechanical moves that hide them. `module-cycle` and `tangle`: which module
  belongs at which layer? `field-leak` and `shallow-module`: why do these fields
  or functions exist, and can they hide behind a narrow interface?
  `repeated-logic`: what does it mean, and which module should know that?
  `.deslop-please.allow` lists what 0.4.0 found in older code: whoever works
  there mends it and takes its line out. No line is ever added.
- Lints are not silenced with `allow`. Where an exception is justified, use
  `#[expect(lint, reason = "...")]`.
- Property tests (proptest) for codecs and for the database against a model;
  Kani proofs for parsing totality and round trips. Use Verus when a proof
  needs more than bounded model checking: small pure functions that call
  nothing else (`verus/README.md`).
- Protocols (consensus, cross-shard commit) get a Quint spec in `specs/`
  that names the code it models; a change to the protocol changes the spec
  in the same pull request. A change to the rules of `specs/dag` changes
  `lean/Dag/Protocol.lean` too, and one to those of `specs/raft` or
  `specs/curp` `lean/Raft/Protocol.lean` or `Fast.lean`, and the proofs.

## Documentation

`README.md` says what Oleaph is and how to try it, and stays short. How to use
and operate each part is in `docs/`, a page for each task, in plain English.
A change that users see changes its page in the same pull request.

Oleaph is the name of the whole, and Oleaph DB that of the database alone. Where a sentence is about
the database and its services together, write "the Oleaph platform": a description, not another name.

`docs/support/` lists what works and what does not, each with an example that a test runs, and
`docs/commands.md` every command and option. When something starts to work, its `no` becomes a `yes`:
the test fails until it does.

`docs/promises.md` lists what the pages promise, and the proof, model or test
that backs each promise, for the pages that it lists. `.duvet/requirements/`
holds the promises in the words of the page, and what backs one quotes it in a
comment right above itself (`//=` and `//#`, in Lean `--=` and `--#`).

- A new promise on a listed page goes into `.duvet/requirements/`. If nothing
  backs it, it goes under `todo` too, with a reason.
- `docs/check.sh` fails when a quoted sentence changes, and when a theorem,
  invariant or test that quotes one does. Read the two side by side. If the
  promise still holds, run `docs/check.sh --update`, and say so in the pull
  request. If it does not, change the page.

## Design decisions in `.ael/` (trial)

`.ael/` binds some design decisions to the code they govern, with AEL
(`npm install -g @0xff-ai/ael@0.2.0`). CI runs `ael check --yes --strict`.

- Before editing a file, `ael contract <file>` prints the decisions,
  invariants and tests bound to it.
- Changing the signature of an anchored symbol, the code of a function
  marked `// @ael-label <tag>`, or a bound test (any edit to a file whose
  inline `mod tests` holds one), fails `ael check` until `ael lock`
  records it. Run `ael lock` only when the change is meant, and say so in
  the pull request.
- A decision that no longer holds is changed in `.ael/` in the same pull
  request, never worked around in code.
