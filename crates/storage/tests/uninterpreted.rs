//! Calls in a process that gave no interpreter: every test of this
//! binary runs without one, as the unit tests give theirs to every test
//! of theirs.

use criterion as _;
use oleaph_storage::{
    Abort, Body, Call, Calling, Command, Digest, Interpret, Interpreted, KvState, Language,
    Library, Outcome, Version,
};

fn apply(call: Call) -> Outcome {
    KvState::default()
        .apply(Version::new(1), Command::Call(call))
        .unwrap_or_else(|never| match never {})
}

#[test]
fn a_process_without_an_interpreter_has_nothing_to_make_ready() {
    let ready = Some(oleaph_storage::Readiness::Ready);
    assert_eq!(oleaph_storage::readiness(Digest::new([4; 20])), ready);
}

/// A language that says nothing of what it has to prepare.
struct Mute;

impl Interpret for Mute {
    fn interpret(&self, _: Body<'_>, _: &Call, _: &mut Calling<'_, '_>) -> Interpreted {
        Interpreted::Replied(Vec::new())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

#[test]
fn a_language_that_does_not_say_is_ready() {
    let ready = oleaph_storage::Readiness::Ready;
    assert_eq!(Mute.readiness(Digest::new([4; 20])), Some(ready));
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
