use std::time::Duration;

use oleaph_crypto::{
    Algorithm, Broken, Chain, Delegation, Principal, SignedDelegation, SigningKey, Trust,
};
use oleaph_storage::Deadline;
use proptest::prelude::*;

use super::{Invalid, Pass};

const NOW: Deadline = Deadline::from_millis(1_000_000);

fn key(algorithm: Algorithm, seed: u8) -> SigningKey {
    SigningKey::from_seed(algorithm, [seed; 32])
}

/// A pass to `db` until `expiry` by the key of `algorithm`, as it arrives.
fn made(algorithm: Algorithm, expiry: Deadline) -> Pass {
    let key = key(algorithm, 1);
    let chain = Chain::direct(key.verifying_key());
    let pass = Pass::sign((chain, &key), "db", expiry).unwrap();
    let read = Pass::read(&pass.text().unwrap()).unwrap();
    assert_eq!(read, pass);
    read
}

fn holder(pass: &Pass, database: &str) -> Result<Principal, Invalid> {
    let found = pass.holder([database], (NOW, &Trust::keys_only()));
    found.map(|(who, _)| who)
}

//= docs/postgresql.md#say-who-may-connect
//# a text that your key signed, for one database and for a time
#[test]
fn a_pass_lets_its_signer_into_its_database_for_its_time() {
    let algorithm = Algorithm::MlDsa65Ed25519;
    let who = Principal::of(&key(algorithm, 1).verifying_key());
    let last = NOW.after(Duration::from_secs(604_800));
    let milli = Duration::from_millis(1);
    for (expiry, comes) in [
        (NOW.ago(milli), Err(Invalid::Expired)),
        (NOW.after(milli), Ok(who)),
        (last, Ok(who)),
        (last.after(milli), Err(Invalid::Ahead)),
    ] {
        assert_eq!(holder(&made(algorithm, expiry), "db"), comes, "{expiry:?}");
    }
    let pass = made(algorithm, last);
    for elsewhere in ["", "d", "dB", "db2"] {
        assert_eq!(holder(&pass, elsewhere), Err(Invalid::Signature));
    }
}

//= docs/postgresql.md#say-who-may-connect
//# a text that your key signed, for one database and for a time
#[test]
fn a_pass_is_changed_by_nobody_on_the_way() {
    let mut pass = made(Algorithm::MlDsa65, NOW.after(Duration::from_secs(1)));
    pass.expiry = NOW.after(Duration::from_secs(2));
    assert_eq!(holder(&pass, "db"), Err(Invalid::Signature));
}

//= docs/postgresql.md#say-who-may-connect
//# Only post-quantum keys are taken.
#[test]
fn a_key_that_a_quantum_computer_breaks_lets_nobody_in() {
    let pass = made(Algorithm::Ed25519, NOW.after(Duration::from_secs(1)));
    assert!(matches!(holder(&pass, "db"), Err(Invalid::Broken(_))));
}

/// Else its holder would write as whoever they gave the pass to.
#[test]
fn a_pass_is_nobody_elses_who_lets_its_key_speak() {
    let (own, other) = (key(Algorithm::MlDsa65, 1), key(Algorithm::MlDsa65, 2));
    let (expiry, until) = (
        NOW.after(Duration::from_secs(1)),
        NOW.after(Duration::from_secs(9)),
    );
    let delegation = Delegation::new(own.verifying_key(), until.nanos());
    let signed = SignedDelegation::sign(&other, delegation);
    let mut pass = made(Algorithm::MlDsa65, expiry);
    pass.chain = Chain::new(other.verifying_key(), vec![signed]);
    assert_eq!(holder(&pass, "db"), Err(Invalid::Signature));
}

#[test]
fn a_session_signs_for_whom_it_speaks() {
    let (root, session) = (key(Algorithm::MlDsa65, 1), key(Algorithm::MlDsa65, 2));
    let expiry = NOW.after(Duration::from_secs(1));
    for (until, comes) in [
        (
            NOW.after(Duration::from_secs(9)),
            Ok(Principal::of(&root.verifying_key())),
        ),
        (
            NOW.ago(Duration::from_secs(9)),
            Err(Invalid::Broken(Broken::Expired(0))),
        ),
    ] {
        let delegation = Delegation::new(session.verifying_key(), until.nanos());
        let signed = SignedDelegation::sign(&root, delegation);
        let chain = Chain::new(root.verifying_key(), vec![signed]);
        let pass = Pass::sign((chain, &session), "db", expiry).unwrap();
        assert_eq!(holder(&pass, "db"), comes);
    }
}

proptest! {
    #[test]
    fn what_is_no_pass_is_told_apart(text in ".{0,200}", bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        prop_assert_eq!(Pass::read(&text), Err(Invalid::Malformed));
        let encoded = base64::Engine::encode(&super::URL_SAFE_NO_PAD, bytes);
        prop_assert_eq!(Pass::read(&encoded), Err(Invalid::Malformed));
    }
}
