//! Requests under the word of an app that signed someone in, on spaces of both
//! kinds.

use std::fmt::Write as _;

use oleaph_client::Time as _;
use oleaph_crypto::{Algorithm, Chain, Delegation, Principal, Root, Said, SigningKey};
use oleaph_http::Signer;
use oleaph_storage::{Deadline, Given, SignInApp, SpaceId, Whereabouts};

use super::{GUEST, ask_for, committee_of_one, http, http_until, on_ledger, respond, took};
use crate::Console;

/// Someone whom the app `id` of one space signed in to another.
struct SignedIn {
    signer: Signer,
    principal: Principal,
    /// What signs them out: the word, and the signature of its farewell.
    farewell: Vec<u8>,
    /// Where the app says what its word is.
    leaf: String,
    issuer: &'static str,
}

/// The name of the space that `number` is.
const fn named(number: u32) -> &'static str {
    if number == 0 { "default" } else { "ledger" }
}

impl SignedIn {
    /// Whom the app `id` of `issuer` signed in to `audience`, by the key of
    /// `seed`.
    fn new(issuer: u32, audience: u32, seed: u8) -> Self {
        let session = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]);
        let now = oleaph_net::Wall::default().now();
        let ends = now.after(std::time::Duration::from_secs(3_600));
        let speaks = Delegation::new(session.verifying_key(), ends.nanos());
        let place = |number| Whereabouts::new(SpaceId::new(number), None);
        let app = SignInApp::new(place(issuer), "id".parse().unwrap());
        let said = Said::new(place(audience).bytes().unwrap(), [seed; 32], speaks);
        let word = said.by(app.bytes().unwrap());
        let mut leaf = String::new();
        // The app writes among its own keys.
        let own = app.leaf(word.said());
        for byte in own.strip_prefix(b"app/id/").unwrap() {
            write!(leaf, "%{byte:02X}").unwrap();
        }
        let principal = word.principal();
        let mut farewell = Vec::new();
        word.encode(&mut farewell).unwrap();
        session
            .sign(&word.farewell())
            .encode(&mut farewell)
            .unwrap();
        let chain = Chain::from_root(Root::Word(Box::new(word)), Vec::new());
        Self {
            signer: Signer::new(chain, session),
            principal,
            farewell,
            leaf,
            issuer: named(issuer),
        }
    }

    /// Has the app say that its word is `given`.
    fn says(&self, addr: &str, given: Given) {
        let said = given.leaf().first().unwrap();
        let (space, leaf) = (self.issuer, &self.leaf);
        let target = format!("/{space}/id/set-get?key={leaf}&arg=%{said:02X}");
        let answer = http(addr, "POST", &target, "");
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    }

    /// Signs out of `space`.
    fn leaves(&self, addr: &str, space: &str) {
        let length = self.farewell.len();
        let head = format!(
            "POST /{space}/_signout HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n"
        );
        let answer = respond(addr, &[head.as_bytes(), &self.farewell].concat());
        let shown = String::from_utf8_lossy(&answer).into_owned();
        assert!(shown.starts_with("HTTP/1.1 204 "), "{space}: {shown}");
    }

    /// The response to them who ask the app `shop` of `space` who they are.
    fn asks(&self, addr: &str, (method, space): (&str, &str)) -> Vec<u8> {
        let target = format!("/{space}/shop/caller");
        let expiry = (oleaph_net::Wall::default().now()).after(std::time::Duration::from_secs(60));
        let expiry = Deadline::from_millis(expiry.millis());
        let line = (&method.parse().unwrap(), "oleaph", target.as_str());
        let headers = self.signer.headers(line, b"", expiry).unwrap();
        let mut request = format!(
            "{method} {target} HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\ncontent-length: 0\r\n"
        );
        for (name, value) in &headers {
            write!(request, "{name}: {}\r\n", value.to_str().unwrap()).unwrap();
        }
        request.push_str("\r\n");
        respond(addr, request.as_bytes())
    }

    /// Asserts that `shop` of `space` is told who they are.
    fn is_known(&self, addr: &str, asked: (&str, &str)) {
        let answer = self.asks(addr, asked);
        let told = [b"principal ".as_slice(), self.principal.as_bytes()].concat();
        let shown = String::from_utf8_lossy(&answer).into_owned();
        assert!(answer.ends_with(&told), "{asked:?}: {shown}");
    }

    /// Asserts that `space` refuses what they ask.
    fn is_refused(&self, addr: &str, asked: (&str, &str)) {
        let answer = self.asks(addr, asked);
        let shown = String::from_utf8_lossy(&answer).into_owned();
        assert!(shown.starts_with("HTTP/1.1 401 "), "{asked:?}: {shown}");
    }
}

/// Both spaces take the words of an app of the other kind where they can, and
/// of no app that they were not told to believe.
#[test]
fn a_space_takes_the_word_of_an_app_for_who_asks() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    for app in ["id", "shop"] {
        assert_eq!(on_ledger(ours, &["install", app, GUEST]), took(app, GUEST));
        let line = format!("install default {app} {GUEST}");
        drop(ask_for(&mut console, &line, 1, "ok: "));
        let echo = format!("/default/{app}/echo?arg=up");
        let _up = http_until(&mut console, (&addr, "GET", &echo), "HTTP/1.1 200 ");
    }

    // The issuer, the space they go to, and the key they hold.
    for (issuer, audience, seed) in [(7, 7, 1), (7, 0, 2), (0, 0, 3)] {
        let (ann, space) = (SignedIn::new(issuer, audience, seed), named(audience));
        ann.says(&addr, Given::Stands);
        believe(&mut console, ours, (space, "none"));
        ann.is_refused(&addr, ("POST", space));
        believe(&mut console, ours, (space, &format!("{issuer}/id")));
        for method in ["POST", "GET"] {
            ann.is_known(&addr, (method, space));
        }
        // It is of no use in another space, nor is one that the app never gave.
        ann.is_refused(&addr, ("POST", named(7 - audience)));
        let bob = SignedIn::new(issuer, audience, seed + 10);
        bob.is_refused(&addr, ("POST", space));

        ann.leaves(&addr, space);
        ann.is_refused(&addr, ("POST", space));
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has `space` take the words of `apps` alone.
fn believe(
    console: &mut Console,
    ours: (&str, &std::path::Path, &str),
    (space, apps): (&str, &str),
) {
    if space == "ledger" {
        let (done, said) = on_ledger(ours, &["sign-ins", apps]);
        assert!(done, "{apps}: {said}");
    } else {
        let line = format!("sign-ins default {apps}");
        drop(ask_for(console, &line, 1, "ok: "));
    }
}
