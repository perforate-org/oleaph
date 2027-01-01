//! What an app says of whom a session key speaks for lies where the space it is
//! for looks.

use std::time::Duration;

use oleaph_crypto::{Algorithm, Delegation, Said, SigningKey};
use oleaph_storage::{
    AppName, Call, Command, Deadline, Given, Install, KvState, SignInApp, Version,
};

use super::{GUEST, interpreting, replied};

/// The moment the calls run at, in milliseconds.
const NOW: u64 = 1_000;
/// How long a word lasts, in milliseconds.
const HOUR: u64 = 3_600_000;
const PERSON: [u8; 32] = [7; 32];

fn id() -> AppName {
    "id".parse().unwrap()
}

/// The app `id`, installed.
fn installed() -> KvState {
    interpreting();
    let mut state = KvState::default();
    let install = Install::App {
        app: id(),
        body: GUEST.to_vec(),
    };
    let _done = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    state
}

/// The session key, encoded.
fn key(algorithm: Algorithm) -> Vec<u8> {
    let mut key = Vec::new();
    let session = SigningKey::from_seed(algorithm, [3; 32]);
    session.verifying_key().encode(&mut key).unwrap();
    key
}

/// The call that gives a word of `app` to `audience` for `person` on `key` that
/// lasts as long as `lasts`.
fn give(audience: &str, person: &[u8], key: Vec<u8>, lasts: u64) -> Call {
    let args = vec![
        audience.as_bytes().to_vec(),
        person.to_vec(),
        key,
        lasts.to_string().into_bytes(),
    ];
    Call::app(id(), b"give".to_vec(), Vec::new(), args)
}

fn withdraw(name: &[u8]) -> Call {
    Call::app(id(), b"withdraw".to_vec(), Vec::new(), vec![name.to_vec()])
}

/// What the app says to `audience` of the session key of ML-DSA-65 until an hour
/// from now.
fn said(audience: &str) -> Said {
    let audience = audience.parse::<oleaph_storage::Whereabouts>().unwrap();
    let session = SigningKey::from_seed(Algorithm::MlDsa65, [3; 32]);
    let until = Deadline::from_millis(NOW + HOUR);
    let speaks = Delegation::new(session.verifying_key(), until.nanos());
    Said::new(audience.bytes().unwrap(), PERSON, speaks)
}

/// What the leaf of `said` holds.
fn held(state: &KvState, said: &Said) -> Option<Given> {
    let app: SignInApp = "7/id".parse().unwrap();
    Given::read(&state.get(&app.leaf(said)).unwrap()?)
}

#[test]
fn an_app_gives_a_word_where_the_space_it_is_for_looks() {
    let mut state = installed();
    for (version, audience) in [(2, "9"), (3, "1+000000000000002a01")] {
        let call = give(audience, &PERSON, key(Algorithm::MlDsa65), HOUR);
        let name = replied(&mut state, (version, NOW), call);
        let said = said(audience);
        assert_eq!(name, said.name());
        assert_eq!(held(&state, &said), Some(Given::Stands));
    }
}

#[test]
fn an_app_takes_a_word_back_for_good() {
    let mut state = installed();
    let gives = || give("9", &PERSON, key(Algorithm::MlDsa65), HOUR);
    let said = said("9");
    let back = || withdraw(&said.name());
    assert_eq!(replied(&mut state, (2, NOW), back()), b"Ok(false)");
    assert_eq!(held(&state, &said), None, "the app never said so");
    let _name = replied(&mut state, (3, NOW), gives());
    assert_eq!(replied(&mut state, (4, NOW), back()), b"Ok(true)");
    assert_eq!(held(&state, &said), Some(Given::Withdrawn));
    assert_eq!(replied(&mut state, (5, NOW), back()), b"Ok(false)");
    assert_eq!(replied(&mut state, (6, NOW), gives()), b"Withdrawn");
    assert_eq!(held(&state, &said), Some(Given::Withdrawn));
    // Once the word would have ended, no one need know that it was taken back.
    let _swept = replied(&mut state, (7, NOW + HOUR), withdraw(&[0; 32]));
    assert!(
        state
            .get(&"7/id".parse::<SignInApp>().unwrap().leaf(&said))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_word_that_no_space_would_take_is_refused() {
    let mut state = installed();
    let days = |days: u64| Duration::from_secs(days * 86_400).as_millis();
    let two_days = u64::try_from(days(2)).unwrap();
    let whole = || key(Algorithm::MlDsa65);
    let asks: [(Call, &[u8]); 6] = [
        (give("shop", &PERSON, whole(), HOUR), b"Malformed"),
        (give("9", &PERSON, b"no key".to_vec(), HOUR), b"Malformed"),
        (
            give("9", &PERSON, [whole(), vec![0]].concat(), HOUR),
            b"Malformed",
        ),
        (give("9", &PERSON, whole(), 0), b"Untimely"),
        (give("9", &PERSON, whole(), two_days + 1), b"Untimely"),
        (
            give("9", &PERSON, whole(), HOUR).with_shared(Vec::new()),
            &said("9").name(),
        ),
    ];
    for (version, (call, reply)) in (2..).zip(asks) {
        assert_eq!(replied(&mut state, (version, NOW), call), reply);
    }
    let longest = give("9", &PERSON, whole(), two_days);
    assert_eq!(replied(&mut state, (9, NOW), longest).len(), 32);
}

#[test]
fn a_call_gives_words_only_where_it_declares_them() {
    let mut state = installed();
    let args = || {
        let call = give("9", &PERSON, key(Algorithm::MlDsa65), HOUR);
        call.args().to_vec()
    };
    let declaring =
        |prefix: &[u8]| Call::app(id(), b"give".to_vec(), vec![prefix.to_vec()], args());
    assert_eq!(
        replied(&mut state, (2, NOW), declaring(b"people/")),
        b"Undeclared"
    );
    assert_eq!(held(&state, &said("9")), None);
    let name = replied(&mut state, (3, NOW), declaring(b"\xFEword/"));
    assert_eq!(name, said("9").name());
}
