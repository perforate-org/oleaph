//! The app's answers, over a database in memory.

use std::time::Duration;

use oleaph_crypto::{Algorithm, Principal, SigningKey};
use oleaph_procedure::WordId;
use oleaph_procedure::testing::TestDb;
use serde_json::{Value, json};

use crate::hex::Hex;
use crate::key::{digest, principal_of};
use crate::person::persons;
use crate::{Asked, answer};

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A key of somebody's, as their browser encodes it.
struct Key(Vec<u8>);

impl Key {
    fn of(seed: u8, algorithm: Algorithm) -> Self {
        let key = SigningKey::from_seed(algorithm, [seed; 32]).verifying_key();
        let mut encoded = Vec::new();
        key.encode(&mut encoded).unwrap();
        Self(encoded)
    }

    fn principal(&self) -> Vec<u8> {
        principal_of(&self.0).unwrap()
    }

    fn hex(&self) -> String {
        Hex::from(self.0.clone()).to_string()
    }

    /// What browsers call the passkey whose key it is.
    fn id(&self) -> String {
        self.name().chars().take(32).collect()
    }

    /// Its principal, as paths and bodies have it.
    fn name(&self) -> String {
        Hex::from(self.principal()).to_string()
    }
}

fn key(seed: u8) -> Key {
    Key::of(seed, Algorithm::MlDsa65)
}

/// The app, and the database under it.
#[derive(Default)]
struct App(TestDb);

impl App {
    /// The status of the answer to `line`, such as `GET account`, which the key
    /// `by` signed, and what it says.
    fn ask(&mut self, by: Option<&Key>, line: &str, body: &Value) -> (u16, Value) {
        let (method, path) = line.split_once(' ').unwrap();
        let caller = by.map(Key::principal);
        let body = body.to_string();
        let asked = Asked {
            method,
            path,
            caller: caller.as_deref(),
            body: body.as_bytes(),
        };
        let answered = self.0.update(|update| {
            let answered = answer(update, &asked);
            if answered.status() < 500 {
                Ok(answered)
            } else {
                Err(answered)
            }
        });
        let (Ok(answered) | Err(answered)) = answered;
        let said = answered.body().map_or(Value::Null, |said| {
            serde_json::from_slice(said).expect("JSON")
        });
        (answered.status(), said)
    }

    /// Has `by` do what `line` says, which the app is to do.
    fn does(&mut self, by: &Key, line: &str, body: &Value) {
        drop(self.tells(by, line, body));
    }

    /// What the app tells `by`, who asks what `line` says.
    fn tells(&mut self, by: &Key, line: &str, body: &Value) -> Value {
        let (status, said) = self.ask(Some(by), line, body);
        assert!(status < 300, "{line}: {status} {said}");
        said
    }

    /// Asserts that the app refuses `by` what `line` says, as `why`.
    fn refuses(&mut self, by: &Key, (line, body): (&str, &Value), why: (u16, &str)) {
        let (status, said) = self.ask(Some(by), line, body);
        assert_eq!((status, &said["refused"]), (why.0, &json!(why.1)), "{line}");
    }

    /// Opens an account with the passkey `key`.
    fn opened(key: &Key) -> Self {
        let mut app = Self::default();
        app.does(key, "POST account", &passkey(key));
        app
    }

    /// Lets `other` in as `kind`, as `by` asks.
    fn lets_in(&mut self, by: &Key, other: &Key, kind: &str) {
        self.does(by, "POST invitations", &inviting(kind, 9));
        self.does(other, "POST ways", &joining(other, kind, 9));
    }

    /// The names of the ways into the account of `by`, and how many places it is
    /// signed in at.
    fn seen(&mut self, by: &Key) -> (Vec<String>, usize) {
        let said = self.tells(by, "GET account", &Value::Null);
        let ways = said["ways"].as_array().unwrap();
        let mut names: Vec<String> = ways
            .iter()
            .map(|way| way["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        (names, said["signIns"].as_array().unwrap().len())
    }
}

/// What the passkey `key` says of itself.
fn passkey(key: &Key) -> Value {
    let id = key.id();
    json!({ "name": "passkey", "passkey": { "id": id, "key": key.hex() } })
}

/// An invitation of a way that is `kind`, by the secret made of `secret`.
fn inviting(kind: &str, secret: u8) -> Value {
    let name = digest("oleaph-id 2027-01 invitation", &[&[secret; 32]]);
    json!({ "kind": kind, "name": Hex::from(name) })
}

/// What `key` shows to become a way that is `kind`, by the same.
fn joining(key: &Key, kind: &str, secret: u8) -> Value {
    let mut joining = if kind == "passkey" {
        passkey(key)
    } else {
        json!({ "name": kind })
    };
    joining["secret"] = json!(Hex::from([secret; 32]));
    joining
}

/// A sign-in of the page's key `page` at `domain`, an app of the space 9, as `who`.
fn signing(page: u8, domain: &str, who: &Value) -> Value {
    json!({ "space": "9", "domain": domain, "key": key(page).hex(), "who": who })
}

fn new(drawn: u8) -> Value {
    json!({ "new": Hex::from([drawn; 32]) })
}

#[test]
fn a_key_authenticates_the_principal_that_nodes_know_it_by() {
    for algorithm in [Algorithm::EcdsaP256, Algorithm::MlDsa65, Algorithm::MlDsa87] {
        let signing = SigningKey::from_seed(algorithm, [5; 32]);
        let known = Principal::self_authenticating(&signing.verifying_key().to_spki());
        let ours = Key::of(5, algorithm).principal();
        assert_eq!(ours, known.as_bytes(), "{algorithm:?}");
    }
    assert_eq!(principal_of(b""), None);
    let Key(mut longer) = key(1);
    longer.push(0);
    assert_eq!(principal_of(&longer), None);
}

#[test]
fn a_passkey_opens_an_account_which_strangers_do_not_see() {
    let (ann, bob) = (key(1), key(2));
    let mut app = App::opened(&ann);
    assert_eq!(app.seen(&ann), (vec!["passkey".to_owned()], 0));
    app.refuses(&bob, ("GET account", &Value::Null), (403, "stranger"));
    let unsigned = app.ask(None, "GET account", &Value::Null);
    assert_eq!(unsigned, (401, json!({ "refused": "unsigned" })));

    let again = passkey(&ann);
    app.refuses(&ann, ("POST account", &again), (409, "conflict"));
    // A passkey's key is the one that signs.
    app.refuses(&bob, ("POST account", &passkey(&ann)), (400, "malformed"));
    let nameless = json!({ "name": "", "passkey": passkey(&bob)["passkey"] });
    app.refuses(&bob, ("POST account", &nameless), (400, "malformed"));
    let browser = json!({ "name": "a browser" });
    app.refuses(&bob, ("POST account", &browser), (400, "malformed"));
    app.refuses(&ann, ("GET nothing", &Value::Null), (404, "missing"));
    app.refuses(&ann, ("PUT nothing", &Value::Null), (404, "missing"));
}

#[test]
fn anyone_reads_the_public_key_of_a_passkey() {
    let ann = key(1);
    let mut app = App::opened(&ann);
    let id = ann.id();
    let read = app.ask(None, &format!("GET passkeys/{id}"), &Value::Null);
    assert_eq!(read, (200, json!({ "key": ann.hex() })));
    assert_eq!(app.ask(None, "GET passkeys/00", &Value::Null).0, 404);
    assert_eq!(app.ask(None, "GET passkeys/0", &Value::Null).0, 400);
}

#[test]
fn another_way_comes_by_a_secret_once_and_soon() {
    let (ann, other, third) = (key(1), key(2), key(3));
    let mut app = App::opened(&ann);
    let join = joining(&other, "passkey", 9);
    app.refuses(&other, ("POST ways", &join), (404, "missing"));
    app.does(&ann, "POST invitations", &inviting("passkey", 9));
    let short = json!({ "name": "short", "secret": "00" });
    app.refuses(&other, ("POST ways", &short), (400, "malformed"));
    // It is what it was invited as.
    let browser = joining(&other, "browser", 9);
    app.refuses(&other, ("POST ways", &browser), (400, "malformed"));
    app.does(&other, "POST ways", &join);
    assert_eq!(app.seen(&other).0.len(), 2);
    let next = joining(&third, "passkey", 9);
    app.refuses(&third, ("POST ways", &next), (404, "missing"));

    app.does(&ann, "POST invitations", &inviting("passkey", 9));
    app.0.advance(9 * MINUTE);
    app.does(&key(4), "POST ways", &joining(&key(4), "passkey", 9));
    app.does(&ann, "POST invitations", &inviting("passkey", 9));
    app.0.advance(10 * MINUTE);
    app.refuses(&third, ("POST ways", &next), (404, "missing"));
    // Who was put out since lets nobody in.
    app.does(&other, "POST invitations", &inviting("passkey", 9));
    app.does(&ann, &format!("DELETE ways/{}", other.name()), &Value::Null);
    app.refuses(&third, ("POST ways", &next), (404, "missing"));
}

#[test]
fn a_way_has_a_name_that_can_be_shown() {
    let named = |name: &str| {
        let mut opening = passkey(&key(1));
        opening["name"] = json!(name);
        opening
    };
    let mut app = App::default();
    for name in ["", "a\nb", &"a".repeat(101)] {
        let opening = named(name);
        app.refuses(&key(1), ("POST account", &opening), (400, "malformed"));
    }
    app.does(&key(1), "POST account", &named(&"a".repeat(100)));
}

#[test]
fn an_account_has_fifty_ways_in() {
    let ann = key(1);
    let mut app = App::opened(&ann);
    for other in 2..=50 {
        app.lets_in(&ann, &key(other), "browser");
    }
    assert_eq!(app.seen(&ann).0.len(), 50);
    app.does(&ann, "POST invitations", &inviting("browser", 9));
    let more = joining(&key(51), "browser", 9);
    app.refuses(&key(51), ("POST ways", &more), (409, "full"));
}

#[test]
fn a_way_leads_into_one_account() {
    let (ann, bob) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.does(&bob, "POST account", &passkey(&bob));
    app.does(&ann, "POST invitations", &inviting("browser", 9));
    let join = joining(&bob, "browser", 9);
    app.refuses(&bob, ("POST ways", &join), (409, "conflict"));
    assert_eq!(app.seen(&bob).0.len(), 1);
}

#[test]
fn a_browser_uses_the_account_but_does_not_take_it_over() {
    let (ann, browser, next) = (key(1), key(2), key(3));
    let mut app = App::opened(&ann);
    app.lets_in(&ann, &browser, "browser");
    for kind in ["passkey", "recovery"] {
        let invite = inviting(kind, 8);
        app.refuses(&browser, ("POST invitations", &invite), (403, "weak"));
    }
    let keep = json!({ "keep": [browser.name()] });
    for (line, body) in [
        (format!("DELETE ways/{}", ann.name()), &Value::Null),
        ("POST recovery".to_owned(), &keep),
        ("DELETE account".to_owned(), &Value::Null),
    ] {
        app.refuses(&browser, (&line, body), (403, "weak"));
    }
    app.lets_in(&browser, &next, "browser");
    app.does(&next, "POST sign-ins", &signing(20, "a.example", &new(1)));
    // It may have itself forgotten, which signs it out everywhere.
    let gone = format!("DELETE ways/{}", next.name());
    app.does(&next, &gone, &Value::Null);
    assert_eq!(
        app.seen(&ann),
        (vec!["browser".to_owned(), "passkey".to_owned()], 0)
    );
    app.refuses(&ann, (&gone, &Value::Null), (404, "missing"));
}

#[test]
fn an_account_keeps_a_passkey() {
    let (ann, browser) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.lets_in(&ann, &browser, "browser");
    let last = format!("DELETE ways/{}", ann.name());
    app.refuses(&ann, (&last, &Value::Null), (409, "conflict"));
    app.lets_in(&ann, &key(3), "passkey");
    app.does(&ann, &last, &Value::Null);
    app.refuses(&ann, ("GET account", &Value::Null), (403, "stranger"));
    // It can open another, which has nothing of the first.
    app.0.advance(Duration::from_millis(1));
    app.does(&ann, "POST account", &passkey(&ann));
    assert_eq!(app.seen(&ann).0.len(), 1);
}

#[test]
fn a_recovery_code_gets_the_owner_back_in_and_nobody_else_stays() {
    let (lost, code, found) = (key(1), key(2), key(3));
    let mut app = App::opened(&lost);
    app.lets_in(&lost, &code, "recovery");
    app.does(&lost, "POST sign-ins", &signing(20, "a.example", &new(1)));
    let sign_in = signing(21, "a.example", &new(1));
    app.refuses(&code, ("POST sign-ins", &sign_in), (403, "weak"));
    let browser = inviting("browser", 9);
    app.refuses(&code, ("POST invitations", &browser), (403, "weak"));

    app.lets_in(&code, &found, "passkey");
    let keep = json!({ "keep": [code.name()] });
    app.refuses(&code, ("POST recovery", &keep), (409, "conflict"));
    let found_alone = json!({ "keep": [found.name()] });
    app.does(&code, "POST recovery", &found_alone);
    assert_eq!(app.seen(&found), (vec!["passkey".to_owned()], 0));
    for gone in [&lost, &code] {
        app.refuses(gone, ("GET account", &Value::Null), (403, "stranger"));
    }
}

#[test]
fn each_space_knows_somebody_by_a_number_of_its_own() {
    let (ann, bob) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.does(&bob, "POST account", &passkey(&bob));
    // The same draw by another, or for another space, makes another number.
    let first = app.tells(&ann, "POST sign-ins", &signing(20, "a.example", &new(1)));
    let of_bob = app.tells(&bob, "POST sign-ins", &signing(21, "a.example", &new(1)));
    let mut elsewhere = signing(22, "a.example", &new(1));
    elsewhere["space"] = json!("10");
    let elsewhere = app.tells(&ann, "POST sign-ins", &elsewhere);
    assert_eq!(first["audience"], "9");
    assert_eq!(elsewhere["audience"], "10");
    assert_eq!(first["until"], 24 * 60 * 60 * 1000);
    assert_ne!(first["person"], of_bob["person"]);
    assert_ne!(first["person"], elsewhere["person"]);

    // She is the same to a second page, at another domain that she chose.
    let who = json!({ "person": first["person"] });
    let again = app.tells(&ann, "POST sign-ins", &signing(23, "b.example", &who));
    assert_eq!(again["person"], first["person"]);
    let known = app.tells(&ann, "GET spaces/9", &Value::Null);
    assert_eq!(known.as_array().unwrap().len(), 1);
    assert_eq!(known[0]["number"], first["person"]);
    assert_eq!(known[0]["domains"], json!(["a.example", "b.example"]));
    // Nobody takes the number of another.
    let taking = signing(24, "a.example", &who);
    app.refuses(&bob, ("POST sign-ins", &taking), (404, "missing"));

    let fresh = app.tells(&ann, "POST sign-ins", &signing(25, "b.example", &new(2)));
    assert_ne!(fresh["person"], first["person"]);
    let both = app.tells(&ann, "GET spaces/9", &Value::Null);
    assert_eq!(both.as_array().unwrap().len(), 2);
}

#[test]
fn a_number_is_used_at_five_domains() {
    let ann = key(1);
    let mut app = App::opened(&ann);
    let first = app.tells(&ann, "POST sign-ins", &signing(20, "0.example", &new(1)));
    let who = json!({ "person": first["person"] });
    for nth in 1..5 {
        let page = 20 + nth;
        let domain = format!("{nth}.example");
        app.does(&ann, "POST sign-ins", &signing(page, &domain, &who));
    }
    let sixth = signing(30, "5.example", &who);
    app.refuses(&ann, ("POST sign-ins", &sixth), (409, "full"));
    app.does(&ann, "POST sign-ins", &signing(30, "4.example", &who));
}

#[test]
fn a_page_s_key_speaks_for_one_number() {
    let (ann, bob) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.does(&bob, "POST account", &passkey(&bob));
    let sign_in = signing(20, "a.example", &new(1));
    app.does(&ann, "POST sign-ins", &sign_in);
    app.refuses(&ann, ("POST sign-ins", &sign_in), (409, "conflict"));
    app.refuses(&bob, ("POST sign-ins", &sign_in), (409, "conflict"));
}

#[test]
fn a_sign_in_names_an_app_a_key_and_a_number() {
    let ann = key(1);
    let mut app = App::opened(&ann);
    let good = signing(20, "a.example:8443", &new(1));
    let bad = [
        ("space", json!("")),
        ("space", json!("09")),
        ("space", json!("9/shop")),
        ("domain", json!("")),
        ("domain", json!("a.example/b")),
        ("domain", json!("A.example")),
        ("domain", json!("a".repeat(260))),
        ("key", json!("00")),
        ("key", json!(Key::of(1, Algorithm::EcdsaP256).hex())),
        ("who", json!({ "new": "00" })),
        ("who", json!({ "person": "00" })),
        ("who", json!("new")),
    ];
    for (part, value) in bad {
        let mut asking = good.clone();
        asking[part] = value;
        app.refuses(&ann, ("POST sign-ins", &asking), (400, "malformed"));
    }
    app.refuses(&ann, ("GET spaces/x", &Value::Null), (404, "missing"));
    app.does(&ann, "POST sign-ins", &good);
    let longest = signing(21, &"a".repeat(259), &new(2));
    app.does(&ann, "POST sign-ins", &longest);
}

#[test]
fn the_owner_signs_out_of_one_place_or_of_all_and_a_day_ends_each() {
    let ann = key(1);
    let mut app = App::opened(&ann);
    for page in 20..23 {
        let sign_in = signing(page, "a.example", &new(page));
        app.does(&ann, "POST sign-ins", &sign_in);
    }
    let said = app.tells(&ann, "GET account", &Value::Null);
    let first = &said["signIns"][0];
    assert_eq!(first["domain"], "a.example");
    assert_eq!(first["name"], "passkey");
    let one = format!("DELETE sign-ins/{}", first["id"].as_str().unwrap());
    app.does(&ann, &one, &Value::Null);
    app.refuses(&ann, (&one, &Value::Null), (404, "missing"));
    let id: Hex = serde_json::from_value(first["id"].clone()).unwrap();
    let word = WordId::new(id.array().unwrap());
    let stood = app.0.update(|update| word.withdraw(update));
    assert!(!stood.unwrap(), "the app's word stands no more");
    assert_eq!(app.seen(&ann).1, 2);
    app.does(&ann, "DELETE sign-ins", &Value::Null);
    assert_eq!(app.seen(&ann).1, 0);

    app.does(&ann, "POST sign-ins", &signing(30, "a.example", &new(1)));
    app.0.advance(DAY);
    assert_eq!(app.seen(&ann).1, 0);
}

#[test]
fn a_way_that_goes_takes_only_its_own_sign_ins_along() {
    let (ann, browser) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.lets_in(&ann, &browser, "browser");
    let used = |asked: &mut App| {
        let said = asked.tells(&ann, "GET account", &Value::Null);
        let ways = said["ways"].as_array().unwrap();
        ways.iter().filter(|way| !way["used"].is_null()).count()
    };
    assert_eq!(used(&mut app), 0);
    app.does(&ann, "POST sign-ins", &signing(20, "a.example", &new(1)));
    assert_eq!(used(&mut app), 1, "the way that signed in");
    app.does(
        &browser,
        "POST sign-ins",
        &signing(21, "b.example", &new(2)),
    );
    assert_eq!(app.seen(&ann).1, 2);
    let gone = format!("DELETE ways/{}", browser.name());
    app.does(&ann, &gone, &Value::Null);
    assert_eq!(app.seen(&ann).1, 1, "what the passkey signed in to");
}

#[test]
fn a_closed_account_leaves_nothing() {
    let (ann, browser) = (key(1), key(2));
    let mut app = App::opened(&ann);
    app.lets_in(&ann, &browser, "browser");
    app.does(&ann, "POST sign-ins", &signing(20, "a.example", &new(1)));
    app.does(&ann, "DELETE account", &Value::Null);
    for gone in [&ann, &browser] {
        app.refuses(gone, ("GET account", &Value::Null), (403, "stranger"));
    }
    let id = ann.id();
    let read = app.ask(None, &format!("GET passkeys/{id}"), &Value::Null);
    assert_eq!(read.0, 404);
    let everybody =
        (Vec::new(), String::new(), Vec::new())..(vec![u8::MAX; 64], String::new(), Vec::new());
    let known = app.0.query(|query| query.range(&persons(), &everybody, 1));
    assert!(known.unwrap().is_empty(), "no space's number stays");
}
