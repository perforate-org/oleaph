//! Requests under the word of an app that signed someone in.

use std::sync::Arc;

use hyper::{HeaderMap, Method, Request, StatusCode};
use oleaph_crypto::{Algorithm, Chain, Delegation, Principal, Root, SigningKey, Trust, Word};
use oleaph_shard::SpaceId;
use oleaph_storage::{Caller, Deadline};

use super::{Echo, GAMES, NOW, OPEN, exchanged, request_with, soon};
use crate::{Hosting, Signer, Witness};

/// How long a word of the tests lasts from [`NOW`], in milliseconds.
const LASTS: u64 = 3_600_000;

/// Someone whom an app signed in, by its `word` that `signer`'s key speaks for
/// them.
pub(crate) struct SignedIn {
    pub(crate) signer: Signer,
    pub(crate) word: Word,
}

impl SignedIn {
    pub(crate) fn new() -> Self {
        let session = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]);
        // Words end in nanoseconds since the Unix epoch.
        let ends = (NOW + LASTS) * 1_000_000;
        let speaks = Delegation::new(session.verifying_key(), ends);
        let word = Word::new((b"id".to_vec(), b"games".to_vec()), [7; 32], speaks);
        let chain = Chain::from_root(Root::Word(Box::new(word.clone())), Vec::new());
        Self {
            signer: Signer::new(chain, session),
            word,
        }
    }

    fn principal(&self) -> Principal {
        self.word.principal()
    }

    /// Has `space` of `apps` take the word.
    pub(crate) fn known_to(&self, apps: &Echo, space: SpaceId) {
        let _new = (apps.words.lock().unwrap()).insert((space, self.word.digest()));
    }

    /// Has the app take it back.
    pub(crate) fn leaves(&self, apps: &Echo) {
        let digest = self.word.digest();
        apps.words
            .lock()
            .unwrap()
            .retain(|(_, known)| *known != digest);
    }

    /// The headers of a request of theirs of `method` to `target` of `host`.
    fn headers(&self, (method, host, target): (&Method, &str, &str), body: &str) -> HeaderMap {
        let line = (method, host, target);
        self.signer.headers(line, body.as_bytes(), soon()).unwrap()
    }
}

/// The response to `request`, whose body may be no text.
async fn exchange(apps: &Arc<Echo>, request: &[u8]) -> String {
    String::from_utf8_lossy(&exchanged(apps, request).await).into_owned()
}

#[tokio::test]
async fn a_request_under_a_word_is_theirs_whom_the_app_signed_in_where_it_counts() {
    for witness in [Witness::Node, Witness::Caller] {
        let apps = Arc::new(Echo::default().believing(witness));
        let ann = SignedIn::new();
        for target in ["/games/shop/buy?arg=7", "/games/site/notes"] {
            apps.calls.lock().unwrap().clear();
            let headers = ann.headers((&Method::POST, "x", target), "");
            let asking = request_with("POST", target, "", &headers);
            // No space takes it, then another one does.
            for _ in 0..2 {
                let refused = exchange(&apps, &asking).await;
                assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
                ann.known_to(&apps, OPEN);
            }
            assert!(apps.calls.lock().unwrap().is_empty());

            ann.known_to(&apps, GAMES);
            let taken = exchange(&apps, &asking).await;
            assert!(taken.starts_with("HTTP/1.1 20"), "{taken}");
            let (_, call) = apps.calls.lock().unwrap().last().unwrap().clone();
            assert_eq!(call.caller(), Caller::Principal(ann.principal()));

            ann.leaves(&apps);
            let refused = exchange(&apps, &asking).await;
            assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
        }
    }
}

#[tokio::test]
async fn a_word_says_who_queries_and_counts_for_the_space_queried() {
    let apps = Arc::new(Echo::default());
    let ann = SignedIn::new();
    let (target, body) = ("/open/_gql", r#"{"query": "RETURN 1"}"#);
    let headers = ann.headers((&Method::POST, "x", target), body);
    let asking = request_with("POST", target, body, &headers);
    ann.known_to(&apps, GAMES);
    let refused = exchange(&apps, &asking).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    ann.known_to(&apps, OPEN);
    let told = exchange(&apps, &asking).await;
    assert!(told.contains(&ann.principal().to_string()), "{told}");
}

#[tokio::test]
async fn at_an_apps_own_host_a_word_counts_for_the_space_of_the_app() {
    let apps = Echo::default();
    let hosting: Hosting = "http://apps.test".parse().unwrap();
    apps.hosting.set(hosting).unwrap();
    let (apps, ann) = (Arc::new(apps), SignedIn::new());
    // The path names the other space, which is not asked.
    let (host, target) = ("site.games.apps.test", "/open/notes");
    let headers = ann.headers((&Method::POST, host, target), "");
    let asking = String::from_utf8(request_with("POST", target, "", &headers)).unwrap();
    let asking = asking.replace("host: x\r\n", &format!("host: {host}\r\n"));
    ann.known_to(&apps, OPEN);
    let refused = exchange(&apps, asking.as_bytes()).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    ann.known_to(&apps, GAMES);
    let taken = exchange(&apps, asking.as_bytes()).await;
    assert!(taken.starts_with("HTTP/1.1 201 "), "{taken}");
}

#[tokio::test]
async fn a_word_that_ended_or_that_another_key_shows_counts_for_nobody() {
    let apps = Arc::new(Echo::default());
    let ann = SignedIn::new();
    ann.known_to(&apps, GAMES);
    let target = "/games/shop/buy?arg=7";
    let thief = SigningKey::from_seed(Algorithm::MlDsa65, [8; 32]);
    let chain = Chain::from_root(Root::Word(Box::new(ann.word.clone())), Vec::new());
    let stolen = Signer::new(chain, thief);
    let line = (&Method::POST, "x", target);
    let headers = stolen.headers(line, b"", soon()).unwrap();
    let refused = exchange(&apps, &request_with("POST", target, "", &headers)).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");

    apps.pass(std::time::Duration::from_millis(LASTS + 1));
    let late = Deadline::from_millis(NOW + LASTS + 60_000);
    let headers = ann.signer.headers(line, b"", late).unwrap();
    let refused = exchange(&apps, &request_with("POST", target, "", &headers)).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
}

#[test]
fn what_is_no_app_takes_no_word() {
    let ann = SignedIn::new();
    let mut asked = Request::get("/seen").header("host", "x").body(()).unwrap();
    let headers = ann.headers((&Method::GET, "x", "/seen"), "");
    asked.headers_mut().extend(headers);
    let (parts, ()) = asked.into_parts();
    let now = Deadline::from_millis(NOW);
    let who = crate::caller(&parts, b"", (now, &Trust::keys_only()));
    let forged = who.unwrap_err();
    assert_eq!(
        crate::answer::Answer::forged(forged)
            .into_response()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}
