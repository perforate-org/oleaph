//! Keys and signatures others made, judged as this crate judges them: the
//! Wycheproof project's, made to break verifiers, and the examples of the
//! standards themselves. Where this crate is stricter than Wycheproof asks,
//! the tests say why.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use oleaph_crypto::{Algorithm, Signature, SigningKey, VerifyingKey};
use wycheproof::{ByteString, TestResult, ecdsa, eddsa, mldsa_sign, mldsa_verify};

/// Half the order of secp256k1, rounded down: the largest `s` this crate
/// takes, since `n - s` would sign the same message as well.
const HALF_ORDER: [u8; 32] = [
    0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x5d, 0x57, 0x6e, 0x73, 0x57, 0xa4, 0x50, 0x1d, 0xdf, 0xe9, 0x2f, 0x46, 0x68, 0x1b, 0x20, 0xa0,
];

/// Whether the `algorithm` key `spki` encodes takes `signature` over
/// `message`: not when this crate refuses the form of either.
fn takes(algorithm: Algorithm, spki: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let key = VerifyingKey::from_spki(spki).filter(|key| key.algorithm() == algorithm);
    key.zip(Signature::from_parts(algorithm, signature))
        .is_some_and(|(key, signature)| key.verify(message, &signature))
}

/// Ed25519 takes every valid signature, and none that Wycheproof leaves to
/// the verifier: those of keys with a part of small order, which
/// verifiers judge differently.
#[test]
fn ed25519_judges_as_wycheproof_does() {
    let set = eddsa::TestSet::load(eddsa::TestName::Ed25519).unwrap();
    for group in &set.test_groups {
        for test in &group.tests {
            assert_eq!(
                takes(Algorithm::Ed25519, &group.der, &test.msg, &test.sig),
                test.result == TestResult::Valid,
                "{}: {}",
                test.tc_id,
                test.comment
            );
        }
    }
}

/// Checks `algorithm` on the ECDSA vectors `set`, of which the valid ones
/// that are not `canonical` are refused.
fn judges_ecdsa(algorithm: Algorithm, set: &ecdsa::TestSet, canonical: impl Fn(&[u8]) -> bool) {
    for group in &set.test_groups {
        for test in &group.tests {
            assert_eq!(
                takes(algorithm, &group.der, &test.msg, &test.sig),
                test.result == TestResult::Valid && canonical(&test.sig),
                "{}: {}",
                test.tc_id,
                test.comment
            );
        }
    }
}

#[test]
fn ecdsa_p256_judges_as_wycheproof_does() {
    judges_ecdsa(
        Algorithm::EcdsaP256,
        &ecdsa::TestSet::load(ecdsa::TestName::EcdsaSecp256r1Sha256P1363).unwrap(),
        |_| true,
    );
}

/// All but the signatures with the higher `s`: see [`HALF_ORDER`].
#[test]
fn ecdsa_secp256k1_judges_as_wycheproof_does() {
    judges_ecdsa(
        Algorithm::EcdsaSecp256k1,
        &ecdsa::TestSet::load(ecdsa::TestName::EcdsaSecp256k1Sha256P1363).unwrap(),
        |signature| signature.get(32..).is_some_and(|s| s <= &HALF_ORDER[..]),
    );
}

/// The ML-DSA vectors of each parameter set this crate knows.
const LATTICES: [(Algorithm, mldsa_verify::TestName, mldsa_sign::TestName); 2] = [
    (
        Algorithm::MlDsa65,
        mldsa_verify::TestName::MlDsa65Verify,
        mldsa_sign::TestName::MlDsa65SignSeed,
    ),
    (
        Algorithm::MlDsa87,
        mldsa_verify::TestName::MlDsa87Verify,
        mldsa_sign::TestName::MlDsa87SignSeed,
    ),
];

/// All but the signatures over a context, which this crate's never are.
#[test]
fn ml_dsa_judges_as_wycheproof_does() {
    for (algorithm, name, _) in LATTICES {
        let set = mldsa_verify::TestSet::load(name).unwrap();
        for group in &set.test_groups {
            for test in &group.tests {
                let bare = test.ctx.as_ref().is_none_or(ByteString::is_empty);
                assert_eq!(
                    takes(algorithm, &group.der, &test.msg, &test.sig),
                    test.result == TestResult::Valid && bare,
                    "{algorithm} {}: {}",
                    test.tc_id,
                    test.comment
                );
            }
        }
    }
}

/// Checks that the key of `group`'s seed is its public key, and signs its
/// messages as it says, and counts them.
fn signs(algorithm: Algorithm, group: &mldsa_sign::TestGroup) -> usize {
    let seed = group.privseed.as_ref().map(|seed| seed.to_vec());
    // Seeds of other lengths have no form here.
    let Some(Ok(seed)) = seed.map(<[u8; 32]>::try_from) else {
        return 0;
    };
    let key = SigningKey::from_seed(algorithm, seed).repeatable();
    if let Some(public) = &group.pubkey {
        assert_eq!(key.verifying_key().as_bytes(), &public[..], "{algorithm}");
    }
    // This crate signs whole messages, over no context, and its repeatable
    // keys take no randomness.
    let bare = group
        .tests
        .iter()
        .filter(|test| test.ctx.is_none() && test.rnd.is_none())
        .filter_map(|test| test.msg.as_ref().map(|message| (message, test)));
    bare.map(|(message, test)| {
        assert_eq!(
            key.sign(message).as_bytes(),
            &test.sig[..],
            "{algorithm} {}: {}",
            test.tc_id,
            test.comment
        );
    })
    .count()
}

/// Keys come from their seeds, and repeatable ones sign, as Wycheproof's.
#[test]
fn ml_dsa_signs_as_wycheproof_says() {
    for (algorithm, _, name) in LATTICES {
        let set = mldsa_sign::TestSet::load(name).unwrap();
        let signed: usize = set
            .test_groups
            .iter()
            .map(|group| signs(algorithm, group))
            .sum();
        assert!(signed > 50, "{algorithm} signed {signed}");
    }
}

/// The signature in each standard's own example checks out, and no other
/// message has it.
#[test]
fn the_standards_own_examples_check_out() {
    let examples: serde_json::Value = serde_json::from_str(include_str!("examples.json")).unwrap();
    let examples = examples.as_array().unwrap();
    for example in examples {
        let field = |name: &str| example.get(name).and_then(|value| value.as_str()).unwrap();
        let bytes = |name: &str| STANDARD.decode(field(name)).unwrap();
        let algorithm = Algorithm::ALL
            .into_iter()
            .find(|algorithm| algorithm.name() == field("algorithm"))
            .unwrap();
        let key = VerifyingKey::from_parts(algorithm, &bytes("key")).unwrap();
        let signature = Signature::from_parts(algorithm, &bytes("signature")).unwrap();
        let mut message = bytes("message");
        assert!(key.verify(&message, &signature), "{algorithm}");
        message.push(0);
        assert!(!key.verify(&message, &signature), "{algorithm}, longer");
    }
    assert_eq!(examples.len(), 2, "a composite and a hash-based one");
}
