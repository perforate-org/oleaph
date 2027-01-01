//! What a client signs, against `signed.json`: the JS signer
//! (`crates/access/http/js`) reads the same file, so both sign alike. It
//! holds the SHA-256 of what is long.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use oleaph_codec::Reader;
use oleaph_crypto::{Algorithm, Assertion, Chain, Delegation, Principal, Root, SigningKey};
use oleaph_http::{Signer, Speaking};
use oleaph_objects::Secret;
use oleaph_storage::{Deadline, Said, SignInApp, Whereabouts, connection_of};
use serde_json::{Value as Json, json};
use sha2::{Digest as _, Sha256};

fn signed() -> Json {
    serde_json::from_str(include_str!("signed.json")).unwrap()
}

fn text(value: &Json) -> &str {
    value.as_str().unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        let _written = write!(text, "{byte:02x}");
        text
    })
}

fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The key of the file, which signs as the file has it, and when what it
/// signs expires.
fn key(signed: &Json) -> (SigningKey, Deadline) {
    let seed = u8::try_from(signed["seed"].as_u64().unwrap()).unwrap();
    (
        SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]).repeatable(),
        Deadline::from_millis(signed["expiry"].as_u64().unwrap()),
    )
}

fn signer(key: &SigningKey) -> Signer {
    Signer::new(Chain::direct(key.verifying_key()), key.clone())
}

#[test]
fn a_key_names_its_caller_and_a_passkey_lets_it_speak() {
    let signed = signed();
    let public = key(&signed).0.verifying_key();
    assert_eq!(Principal::of(&public).to_string(), signed["principal"]);
    let delegated = &signed["delegation"];
    let until = text(&delegated["expiration"]).parse().unwrap();
    let challenge = Assertion::challenge(&Delegation::new(public, until));
    assert_eq!(hex(&challenge), delegated["challenge"]);
}

#[test]
fn the_word_of_an_app_lets_a_key_speak_until_it_signs_out() {
    let signed = signed();
    let (key, _) = key(&signed);
    let given = &signed["word"];
    let issuer: SignInApp = text(&given["issuer"]).parse().unwrap();
    let audience: Whereabouts = text(&given["audience"]).parse().unwrap();
    let person = [u8::try_from(given["person"].as_u64().unwrap()).unwrap(); 32];
    let until = Deadline::from_millis(given["until"].as_u64().unwrap());
    let speaks = Delegation::new(key.verifying_key(), until.nanos());
    let said = oleaph_crypto::Said::new(audience.bytes().unwrap(), person, speaks);
    let word = said.by(issuer.bytes().unwrap());
    let mut left = Vec::new();
    word.encode(&mut left).unwrap();
    key.sign(&word.farewell()).encode(&mut left).unwrap();
    let mut chain = Vec::new();
    Chain::from_root(Root::Word(Box::new(word)), Vec::new())
        .encode(&mut chain)
        .unwrap();
    let chain_of = Chain::decode(&mut Reader::new(&chain)).unwrap();
    let told = json!([chain_of.sender().to_string(), digest(&chain), digest(&left)]);
    assert_eq!(
        told,
        json!([given["principal"], given["chain"], given["left"]])
    );
}

#[test]
fn a_vouchers_id_is_the_hash_of_its_secret() {
    let signed = signed();
    let voucher = &signed["voucher"];
    let secret: Secret = text(&voucher["secret"]).parse().unwrap();
    assert_eq!(secret.id().to_string(), voucher["id"]);
}

#[test]
fn a_request_is_signed() {
    let signed = signed();
    let (key, expiry) = key(&signed);
    let request = &signed["request"];
    let mut covered = HeaderMap::new();
    for header in request["headers"].as_array().unwrap() {
        // A browser sends a header's characters as bytes.
        let value: Vec<u8> = text(&header[1])
            .chars()
            .map(|each| u8::try_from(each).unwrap())
            .collect();
        let name: HeaderName = text(&header[0]).parse().unwrap();
        let _none = covered.insert(name, HeaderValue::from_bytes(&value).unwrap());
    }
    let method = text(&request["method"]).parse().unwrap();
    let line = (&method, text(&request["host"]), text(&request["target"]));
    let body = text(&request["body"]).as_bytes();
    let headers = signer(&key).covering(&covered, line, body, expiry).unwrap();
    let sent = json!({
        "oleaph-chain": digest(headers["oleaph-chain"].as_bytes()),
        "oleaph-signature": digest(headers["oleaph-signature"].as_bytes()),
        "oleaph-headers": headers["oleaph-headers"].to_str().unwrap(),
    });
    assert_eq!(sent, signed["sent"]);
}

#[test]
fn the_frames_of_a_websocket_are_signed() {
    let signed = signed();
    let (key, expiry) = key(&signed);
    let socket = &signed["socket"];
    let nonce = u128::from_str_radix(text(&socket["nonce"]), 16).unwrap();
    // The file lists the nonce's bytes, the lowest first.
    let nonce = nonce.swap_bytes();
    let id = connection_of(Principal::of(&key.verifying_key()), nonce);
    let line = (text(&signed["request"]["host"]), text(&socket["target"]));
    let (mut speaking, opening) = Speaking::opening(signer(&key), line, nonce, expiry).unwrap();
    let mut frames = vec![opening];
    for said in socket["said"].as_array().unwrap() {
        frames.push(
            speaking
                .say(&Said::Text(text(said).into()), expiry)
                .unwrap(),
        );
    }
    let code = u16::try_from(socket["close"][0].as_u64().unwrap()).unwrap();
    frames.push(
        speaking
            .close(code, text(&socket["close"][1]), expiry)
            .unwrap(),
    );
    let frames: Vec<String> = frames.iter().map(|frame| digest(frame)).collect();
    assert_eq!(json!([id, frames]), json!([socket["id"], socket["frames"]]));
}
