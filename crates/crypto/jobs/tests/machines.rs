//! Tokens that machines sign with keys of their own.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_crypto::{Algorithm, Classical, Principal, ResistantKey, SigningKey};
use oleaph_jobs::{
    Ask, Contents, Issuer, Keyring, Machine, Malformed, Origin, Publisher, PublisherId, Reach,
    Refused, Right, ServiceKey, Token, Trigger, Untrusted, Unvouched, Vouched, Work,
};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000;

fn secret(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [seed; 32])
}

fn shown(key: &SigningKey) -> ResistantKey {
    ResistantKey::new(key.verifying_key()).unwrap()
}

fn whose(key: &SigningKey) -> Principal {
    Principal::of(&key.verifying_key())
}

fn main() -> Trigger {
    Trigger::Branch("main".to_owned())
}

fn work(code: Trigger) -> Work {
    Work::new("rad:z3gqc of ours".to_owned(), code, "72e129e4".to_owned()).unwrap()
}

const fn ask() -> Ask {
    let contents = Contents::new([3; 32], [4; 32]);
    Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 7)
}

/// The token of the machine with the key of `seed`, that built `code`.
fn token(seed: u8, code: Trigger) -> String {
    let machine = Machine::new(secret(seed), work(code)).unwrap();
    machine.token(&ask(), [9; 16], NOW)
}

/// A token of the machine with the key of `seed` that says `claims`, with
/// `changes` in the header.
fn signed(key: &SigningKey, changes: &Value, claims: &str) -> String {
    let mut header = json!({"alg": key.algorithm().name(), "kid": whose(key).to_string()});
    let told = header.as_object_mut().unwrap();
    told.extend(changes.as_object().unwrap().clone());
    let [header, claims] =
        [header.to_string().as_str(), claims].map(|part| URL_SAFE_NO_PAD.encode(part));
    let message = format!("{header}.{claims}");
    let signature = URL_SAFE_NO_PAD.encode(key.sign(message.as_bytes()).as_bytes());
    format!("{message}.{signature}")
}

fn claims(key: &SigningKey, changes: &Value) -> String {
    let mut claims = json!({
        "iss": whose(key).to_string(), "aud": "this", "jti": "a", "iat": NOW, "nbf": NOW,
        "exp": NOW + 3600, "repository": "shop", "code": "branch:main", "commit": "72e129e4",
    });
    let told = claims.as_object_mut().unwrap();
    told.extend(changes.as_object().unwrap().clone());
    claims.to_string()
}

/// What the machine with the key of `seed` says by `text`.
fn vouched(text: &str, seed: u8) -> Result<Vouched, Untrusted> {
    let key = secret(seed);
    Token::read(text)
        .unwrap()
        .check_own(&whose(&key), &shown(&key))
}

//= docs/apps.md#publish-from-a-machine-of-your-own
//# it signs a token for one version and its files, good for 10 minutes.
#[test]
fn a_machine_says_what_it_built_and_what_for() {
    let vouched = vouched(&token(1, main()), 1).unwrap();
    assert_eq!(vouched.audience(), ask().audience());
    assert_eq!(vouched.id(), "09".repeat(16));
    let held = (vouched.from(), vouched.issued(), vouched.until());
    assert_eq!(held, (NOW - 60, NOW, NOW + 600));
    assert_eq!(vouched.job(), None);
    let origin = Origin::of(&vouched);
    assert_eq!(origin.work(), &work(main()));
    let whose = whose(&secret(1));
    assert_eq!(
        origin.to_string(),
        format!("key {whose} rad:z3gqc%20of%20ours branch:main 72e129e4")
    );
}

#[test]
fn only_the_key_that_was_registered_vouches() {
    let text = token(1, main());
    assert_eq!(vouched(&text, 2), Err(Untrusted::OtherKey), "another one's");
    let read = Token::read(&text).unwrap();
    let (one, two) = (secret(1), secret(2));
    let borrowed = read.check_own(&whose(&one), &shown(&two));
    assert_eq!(
        borrowed,
        Err(Untrusted::OtherKey),
        "one that is not its own"
    );

    // Of the same name, and signed by another.
    let name = json!({"kid": whose(&one).to_string()});
    let forged = signed(&two, &name, &claims(&one, &json!({})));
    assert_eq!(vouched(&forged, 1), Err(Untrusted::Forged));
    let (message, _) = text.rsplit_once('.').unwrap();
    assert_eq!(
        vouched(&format!("{message}.AAAA"), 1),
        Err(Untrusted::Forged)
    );

    // The key of a service is not asked for its word, nor the other way.
    let key = ServiceKey::new(whose(&one).to_string(), vec![0xff; 256]).unwrap();
    let service = read.check(&Issuer::github(), &key);
    assert_eq!(service, Err(Untrusted::OtherKey));
    let as_service = signed(&one, &json!({"alg": "RS256"}), &claims(&one, &json!({})));
    assert_eq!(vouched(&as_service, 1), Err(Untrusted::OtherKey));
    let as_other = signed(
        &one,
        &json!({"alg": "ml-dsa-65"}),
        &claims(&one, &json!({})),
    );
    assert_eq!(vouched(&as_other, 1), Err(Untrusted::OtherKey));
}

#[test]
fn a_key_that_a_quantum_computer_breaks_is_none() {
    let key = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]);
    let refused = Machine::new(key, work(main())).map(|_| ());
    let of = |classical: Classical| classical.algorithm();
    assert_eq!(refused.map_err(of), Err(Algorithm::Ed25519));
}

#[test]
fn a_machine_s_token_says_all_of_it_for_an_hour_at_most() {
    let key = secret(1);
    let said = |changes: Value| vouched(&signed(&key, &json!({}), &claims(&key, &changes)), 1);
    assert!(said(json!({})).is_ok());
    for changes in [
        json!({"exp": NOW + 3601}),
        json!({"repository": ""}),
        json!({"commit": ""}),
        json!({"commit": null}),
        json!({"code": "branch:"}),
        json!({"code": "twig:main"}),
        json!({"jti": ""}),
    ] {
        assert_eq!(said(changes.clone()), Err(Untrusted::Claims), "{changes}");
    }
    let other = json!({"iss": whose(&secret(2)).to_string()});
    assert_eq!(said(other), Err(Untrusted::OtherIssuer));
    let heeded = signed(&key, &json!({"crit": ["exp"]}), &claims(&key, &json!({})));
    assert_eq!(Token::read(&heeded), Err(Malformed::Scheme));
}

#[test]
fn what_was_built_has_names() {
    let named = |repository: &str, code, commit: &str| {
        Work::new(repository.to_owned(), code, commit.to_owned()).is_ok()
    };
    assert!(named("shop", Trigger::PullRequest(None), "a"));
    for (repository, code, commit) in [
        ("", main(), "a"),
        ("shop", main(), ""),
        ("shop", Trigger::Branch(String::new()), "a"),
        ("shop", Trigger::Tag(String::new()), "a"),
        ("shop", Trigger::Merged(String::new()), "a"),
    ] {
        assert!(!named(repository, code, commit));
    }
}

//= docs/apps.md#publish-from-a-machine-of-your-own
//# The right is `pr`, `candidate` or `live`, as for a job but with no source
#[test]
fn a_machine_has_the_rights_it_was_given() {
    let of = |code| vouched(&token(1, code), 1).unwrap();
    let (branch, pull) = (of(main()), of(Trigger::PullRequest(Some(12))));
    let tag = of(Trigger::Tag("v1".to_owned()));
    let merged = of(Trigger::Merged("main".to_owned()));
    let may = |reach, vouched: &Vouched| {
        let publisher = Publisher::machine(whose(&secret(1)), reach);
        [
            Right::PullRequest(12),
            Right::Closing(12),
            Right::Candidate,
            Right::Live,
        ]
        .map(|right| publisher.admits(vouched, right).err())
    };
    let (no, other) = (Some(Refused::Right), Some(Refused::Source));
    for built in [&branch, &tag] {
        assert_eq!(may(Reach::Live, built), [no, no, None, None]);
        assert_eq!(may(Reach::Candidates, built), [no, no, None, no]);
        assert_eq!(may(Reach::PullRequests, built), [other; 4]);
    }
    assert_eq!(may(Reach::PullRequests, &pull), [None, None, no, no]);
    assert_eq!(may(Reach::Live, &pull), [other; 4]);
    let done = Some(Refused::PullRequest);
    assert_eq!(may(Reach::PullRequests, &merged), [done, None, no, no]);
    let pulls = Publisher::machine(whose(&secret(1)), Reach::PullRequests);
    let another = pulls.admits(&pull, Right::PullRequest(13));
    assert_eq!(another, Err(Refused::PullRequest));

    let not_it = Publisher::machine(whose(&secret(2)), Reach::Live);
    assert_eq!(
        not_it.admits(&branch, Right::Live),
        Err(Refused::Issuer),
        "another machine"
    );
    let github = "github https://token.actions.githubusercontent.com 1 2 a.yml live branch:main";
    let jobs: Publisher = github.parse().unwrap();
    assert_eq!(jobs.admits(&branch, Right::Live), Err(Refused::Issuer));
}

/// No service is asked for a machine.
struct Nowhere;

impl Keyring for Nowhere {
    type Error = &'static str;

    async fn key(&self, _: &Issuer, _: &str) -> Result<Option<ServiceKey>, &'static str> {
        Err("a service was asked")
    }
}

#[test]
fn a_machine_shows_its_key() {
    let publisher = Publisher::machine(whose(&secret(1)), Reach::Live);
    let read = Token::read(&token(1, main())).unwrap();
    let asked = |key: Option<&ResistantKey>| {
        let asked = pin!(publisher.vouched(&read, &Nowhere, key));
        match asked.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(vouched) => vouched,
            Poll::Pending => panic!("it waits"),
        }
    };
    assert!(asked(Some(&shown(&secret(1)))).is_ok());
    let other = asked(Some(&shown(&secret(2))));
    assert_eq!(other, Err(Untrusted::OtherKey.into()));
    assert_eq!(asked(None), Err(Unvouched::Keyless));
}

#[test]
fn a_machine_s_tokens_have_fingerprints_of_their_own() {
    let of = |seed| vouched(&token(seed, main()), seed).unwrap().fingerprint();
    assert_eq!(of(1), of(1));
    assert_ne!(of(1), of(2));
}
