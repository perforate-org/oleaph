//! Calls in a process that gave no interpreter: every test of this
//! binary runs without one, as the unit tests give theirs to every test
//! of theirs.

use criterion as _;
use oleaph_storage::{Abort, Call, Command, Digest, KvState, Language, Outcome, Version};

fn apply(call: Call) -> Outcome {
    KvState::default()
        .apply(Version::new(1), Command::Call(call))
        .unwrap_or_else(|never| match never {})
}

#[test]
fn a_call_without_its_interpreter_aborts() {
    let script = Call::new(Digest::new([7; 20]), vec![b"k".to_vec()], Vec::new())
        .with_body(b"script".to_vec());
    let procedure = Call::procedure(
        Digest::new([4; 20]),
        b"p".to_vec(),
        vec![b"k".to_vec()],
        Vec::new(),
    )
    .with_body(b"component".to_vec());
    assert_eq!(
        procedure.callee().language(),
        Language::Wasm,
        "a component is Wasm"
    );
    for call in [script, procedure] {
        assert_eq!(apply(call), Outcome::Aborted(Abort::Uninterpreted));
    }
}
