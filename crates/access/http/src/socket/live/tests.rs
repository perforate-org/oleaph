//! What a client that follows answers is told, by a stand-in for what keeps
//! them up to date.

mod kept;
mod served;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, StatusCode};
use oleaph_client::Results;
use oleaph_edge::Asker;
use oleaph_live::News;
use oleaph_shard::SpaceId;
use oleaph_storage::{Call, Caller, Deadline, Interpreted};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::apart;
use super::asks::{Ask, Said, What, bare};
use super::following::Following;
use super::reader::{Follows, Keeps, Live, Name, Told};
use crate::answer::{Answer, Called};
use crate::asked::rates::Tab;
use crate::pages::watched::{Later, Remains, Watcher};
use crate::tests::words::SignedIn;
use crate::tests::{Echo, GAMES, signer_of, soon};
use crate::{Signer, Witness};

/// What a session was asked for, by the name it is followed as.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Follow(Name, Ask),
    Exchange(Name, Ask),
    Leave(Name),
}

/// The one session of a stand-in, whose answers a test gives.
#[derive(Clone, Default)]
struct Script(Arc<Mutex<Scripted>>, Arc<Notify>);

#[derive(Default)]
struct Scripted {
    acts: Vec<Act>,
    /// What is told next, one after the other.
    coming: VecDeque<Vec<(Name, Told)>>,
}

impl Script {
    /// What it was asked for since it was looked at last.
    fn acts(&self) -> Vec<Act> {
        std::mem::take(&mut self.0.lock().acts)
    }

    /// Has the next news be that `name` is answered with `headers`.
    async fn answer(&self, of: &str, headers: &[(&'static str, &'static str)]) {
        let headers = headers.iter();
        let headers = headers.map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()));
        let answer = Answer::object(StatusCode::OK, headers.collect(), b"yes".to_vec());
        let (told, _fate) = Told::of(answer).await.unwrap();
        self.tell(vec![(of.to_owned(), told)]);
    }

    fn tell(&self, news: Vec<(Name, Told)>) {
        self.0.lock().coming.push_back(news);
        self.1.notify_one();
    }
}

impl Watcher for Script {
    fn run<'of>(
        &'of self,
        _call: (SpaceId, Call),
        _tab: &'of Tab,
    ) -> Later<'of, (Called, Option<Arc<dyn Remains>>)> {
        Box::pin(std::future::pending())
    }
}

impl Keeps for Script {
    fn listen(&self) -> Later<'_, ()> {
        Box::pin(std::future::pending())
    }

    fn session(&self) -> Box<dyn Follows> {
        Box::new(Session {
            script: self.clone(),
            told: BTreeMap::new(),
        })
    }

    fn results(&self) -> Arc<dyn Results> {
        panic!("no app works anything out")
    }
}

struct Session {
    script: Script,
    told: BTreeMap<Name, Told>,
}

impl Session {
    fn act(&self, act: Act) {
        self.script.0.lock().acts.push(act);
    }
}

impl Follows for Session {
    fn follow(&mut self, name: Name, ask: Ask) {
        self.act(Act::Follow(name, ask));
    }

    fn exchange(&mut self, name: &Name, ask: Ask) {
        self.act(Act::Exchange(name.clone(), ask));
    }

    fn leave(&mut self, name: &Name) {
        self.act(Act::Leave(name.clone()));
    }

    fn answer(&self, name: &Name) -> Option<&Told> {
        self.told.get(name)
    }

    fn next(&mut self) -> Later<'_, News<Name>> {
        Box::pin(async {
            let news = loop {
                let coming = self.script.0.lock().coming.pop_front();
                match coming {
                    Some(news) => break news,
                    None => self.script.1.notified().await,
                }
            };
            let changed = news.iter().map(|(name, _)| name.clone()).collect();
            self.told.extend(news);
            News::new(Deadline::from_millis(9), changed)
        })
    }
}

/// A client of `apps` that opened its connection with `headers`, and what it
/// follows is asked of.
fn client(apps: &Arc<Echo>, headers: &[(&'static str, &'static str)]) -> (Following<Echo>, Script) {
    let script = Script::default();
    let live = Live::kept_by(script.clone());
    let headers = headers.iter().map(|(name, value)| {
        (
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        )
    });
    let mut headers: HeaderMap = headers.collect();
    drop(headers.insert("host", HeaderValue::from_static("x")));
    let opened = (headers, Asker::default());
    (
        Following::new((Arc::clone(apps), &live), Arc::default(), opened),
        script,
    )
}

/// What `following` tells its client at once when that says `message`.
async fn say(following: &mut Following<Echo>, message: Value) -> Vec<Value> {
    let said = Said::read(&message.to_string()).expect("a message");
    lines(&following.take(said).await)
}

fn lines(lines: &[String]) -> Vec<Value> {
    let lines = lines.iter().map(|line| serde_json::from_str(line).unwrap());
    lines.collect()
}

/// The one question that a script was asked for.
fn asked(acts: &[Act]) -> Ask {
    match acts {
        [Act::Follow(_, ask) | Act::Exchange(_, ask)] => ask.clone(),
        other => panic!("not one question: {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_is_told_with_its_moment() {
    let apps = Arc::new(Echo::default());
    let (mut following, script) = client(&apps, &[]);
    let nothing = say(
        &mut following,
        json!({"follow": "a", "path": "/games/site/a"}),
    );
    assert_eq!(nothing.await, Vec::<Value>::new());
    script
        .answer("a", &[("x-a", "1"), ("x-a", "2"), ("set-cookie", "s=1")])
        .await;
    let told = lines(&following.next().await);
    let [answer, moment] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert_eq!(answer["name"], "a");
    assert_eq!(
        (&answer["status"], &answer["body"]),
        (&json!(200), &json!("yes"))
    );
    assert_eq!(answer["headers"]["x-a"], "1, 2");
    assert!(answer["headers"].get("set-cookie").is_none(), "{answer}");
    assert_eq!(*moment, json!({"moment": 9}));
}

//= docs/live.md#limits
//# | answers that one connection follows | 100 | the next is refused |
#[tokio::test]
async fn a_client_follows_a_hundred_at_most() {
    let apps = Arc::new(Echo::default());
    let (mut following, script) = client(&apps, &[]);
    let follow = |n: u32| json!({"follow": n.to_string(), "path": format!("/games/site/{n}")});
    for n in 0..100 {
        assert!(say(&mut following, follow(n)).await.is_empty());
    }
    let refused = say(&mut following, follow(100)).await;
    assert_eq!(refused[0]["ended"], "100");
    assert_eq!(refused[0]["status"], 429);
    assert_eq!(script.acts().len(), 100);
    assert!(say(&mut following, follow(7)).await.is_empty(), "again");
    assert!(say(&mut following, json!({"leave": "3"})).await.is_empty());
    assert!(say(&mut following, follow(100)).await.is_empty());
}

//= docs/live.md#answers-for-everyone
//# When an app answers with `cache-control: public`, one answer serves
//# everyone who follows the same path on a node
#[tokio::test]
async fn what_is_everybodys_is_asked_once_for_all_until_it_is_not() {
    let apps = Arc::new(Echo::default());
    let public = [("cache-control", "public")];
    let mut shared = Vec::new();
    for cookie in ["who=ann", "who=bob"] {
        let (mut following, script) = client(&apps, &[("cookie", cookie)]);
        let follow = json!({"follow": "a", "path": "/games/site/a"});
        assert!(say(&mut following, follow).await.is_empty());
        let own = asked(&script.acts());
        script.answer("a", &public).await;
        assert_eq!(following.next().await.len(), 2);
        let anyones = asked(&script.acts());
        assert_ne!(own, anyones);
        // It is asked of the same host, by nobody.
        let What::Call(_, call, _) = anyones.what() else {
            panic!("{anyones:?}");
        };
        let (_, _, headers, _) = call.incoming().expect("a request").into_parts();
        assert!(headers.contains(&("host".into(), b"x".to_vec())));
        assert!(headers.iter().all(|(name, _)| &**name != "cookie"));

        // Nobody is told what was made for nobody in particular, once the app
        // says that it is not for everybody.
        script.answer("a", &[]).await;
        assert!(following.next().await.is_empty());
        assert_eq!(script.acts(), [Act::Follow("a".to_owned(), own.clone())]);
        script.answer("a", &[]).await;
        assert_eq!(following.next().await.len(), 2);
        assert!(script.acts().is_empty());
        shared.push((own, anyones));
    }
    assert_ne!(shared[0].0, shared[1].0, "each as themselves");
    assert_eq!(shared[0].1, shared[1].1, "but one for both");
}

#[tokio::test]
async fn what_does_not_only_read_is_not_followed() {
    let apps = Arc::new(Echo::default());
    let (mut following, script) = client(&apps, &[]);
    for (request, status) in [
        (json!({"path": "/games/site/a", "method": "POST"}), 400),
        (json!({"path": "/games/shop/buy", "method": "POST"}), 400),
        (json!({"path": "/games/_search?q=a"}), 400),
        (json!({"path": "/open/_gql", "method": "GET"}), 405),
        (
            json!({"path": "/games/_gql", "method": "POST", "body": "{\"query\": \"a\"}"}),
            403,
        ),
        (json!({"path": "/gone/site/a"}), 404),
        (json!({"path": "https://elsewhere/games/site/a"}), 400),
        (
            json!({"path": "/games/site/a", "headers": {"cookie": "a=1"}}),
            400,
        ),
        (
            json!({"path": "/games/site/a", "headers": {"x-forwarded-for": "::1"}}),
            400,
        ),
        (
            json!({"path": "/games/site/a", "headers": {"accept": "a\nb"}}),
            400,
        ),
    ] {
        let mut message = request;
        message["follow"] = json!("a");
        let told = say(&mut following, message.clone()).await;
        assert_eq!(told.len(), 1, "{message}");
        assert_eq!(told[0]["ended"], "a", "{message}");
        assert_eq!(told[0]["status"], status, "{message}: {told:?}");
    }
    let acts = script.acts();
    assert!(
        acts.iter().all(|act| matches!(act, Act::Leave(_))),
        "{acts:?}"
    );

    for request in [
        json!({"path": "/games/shop/stock?arg=7"}),
        json!({"path": "/games/site/a", "method": "QUERY", "body": "a"}),
        json!({"path": "/games/site/a", "headers": {"accept-language": "ja"}}),
        json!({"path": "/open/_gql", "method": "POST", "body": "{\"query\": \"a\"}"}),
    ] {
        let mut message = request;
        message["follow"] = json!("a");
        assert!(
            say(&mut following, message.clone()).await.is_empty(),
            "{message}"
        );
        let _ask = asked(&script.acts());
    }
}

//= docs/live.md#on-bft-spaces
//# A signed request goes to the members with its signature, so they do not
//# take a node's word for who asks.
#[tokio::test]
async fn a_space_that_believes_only_callers_is_given_what_they_signed() {
    let apps = Arc::new(Echo::default().believing(Witness::Caller));
    let (mut following, script) = client(&apps, &[]);
    let follow = json!({"follow": "a", "path": "/games/site/a"});
    assert!(say(&mut following, follow).await.is_empty());
    let call = |ask: &Ask| {
        let What::Call(_, call, _) = ask.what() else {
            panic!("{ask:?}");
        };
        call.clone()
    };
    let anyones = call(&asked(&script.acts()));
    assert_eq!(
        (anyones.proof(), anyones.caller()),
        (None, Caller::Anonymous)
    );

    let (_, principal) = signer_of(1);
    let later = Deadline::from_millis(soon().millis() + 60_000);
    let mut former = None;
    for until in [soon(), later] {
        assert!(say(&mut following, signed(until)).await.is_empty());
        let ask = asked(&script.acts());
        let signed = call(&ask);
        assert!(signed.proof().is_some(), "{signed:?}");
        assert_eq!(signed.caller(), Caller::Principal(principal));
        assert_ne!(former.replace(ask.clone()), Some(ask), "signed anew");
    }

    let procedure = signed_to("/games/shop/stock?arg=7", soon());
    assert!(say(&mut following, procedure).await.is_empty());
    let signed = call(&asked(&script.acts()));
    assert!(signed.proof().is_some(), "{signed:?}");
    assert_eq!(signed.caller(), Caller::Principal(principal));
}

/// The message to follow `/games/site/a`, signed until `until`.
fn signed(until: Deadline) -> Value {
    signed_to("/games/site/a", until)
}

/// The message to follow `path`, signed until `until`.
fn signed_to(path: &str, until: Deadline) -> Value {
    let (signer, _) = signer_of(1);
    let line = (&Method::GET, "x", path);
    let headers = signer.headers(line, b"", until).unwrap();
    let headers = headers.iter();
    let headers: BTreeMap<_, _> = headers
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .collect();
    json!({"follow": "a", "path": path, "headers": headers})
}

//= docs/live.md#who-asks
//# A [signed](apps.md#who-calls) request is followed for as long as its
//# signature lasts
#[tokio::test]
async fn a_signed_request_is_followed_until_its_signature_expires() {
    let apps = Arc::new(Echo::default());
    let (mut following, script) = client(&apps, &[]);
    assert!(say(&mut following, signed(soon())).await.is_empty());
    let own = asked(&script.acts());
    script.answer("a", &[("cache-control", "public")]).await;
    assert_eq!(following.next().await.len(), 2);
    assert_eq!(script.acts(), [], "what was signed is no one else's");

    // Signed again, it is the same question.
    apps.pass(Duration::from_secs(50));
    let later = Deadline::from_millis(soon().millis() + 60_000);
    assert!(say(&mut following, signed(later)).await.is_empty());
    assert_eq!(asked(&script.acts()), own);
    apps.pass(Duration::from_secs(50));
    script.answer("a", &[]).await;
    assert_eq!(following.next().await.len(), 2);

    // Of an answer that comes after it expired the client hears nothing.
    apps.pass(Duration::from_secs(50));
    script.answer("a", &[]).await;
    let told = lines(&following.next().await);
    assert_eq!(
        told[0],
        json!({"ended": "a", "status": 401, "why": "the signature expired"})
    );
    assert!(
        told.iter().all(|line| line.get("name").is_none()),
        "{told:?}"
    );
    assert_eq!(script.acts(), [Act::Leave("a".to_owned())]);

    let refused = say(&mut following, signed(soon())).await;
    assert_eq!(refused[0]["status"], 401, "{refused:?}");
}

/// As [`signed`], by `signer`.
fn signed_by(signer: &Signer, until: Deadline) -> Value {
    let line = (&Method::GET, "x", "/games/site/a");
    let headers = signer.headers(line, b"", until).unwrap();
    let mut follow = signed(until);
    follow["headers"] = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .collect();
    follow
}

#[tokio::test]
async fn a_request_is_followed_until_whoever_signed_it_signs_out() {
    let (apps, ann) = (Arc::new(Echo::default()), SignedIn::new());
    let (mut following, script) = client(&apps, &[]);
    let refused = say(&mut following, signed_by(ann.signer(), soon())).await;
    assert_eq!(refused[0]["status"], 401, "{refused:?}");

    ann.known_to(&apps, GAMES);
    let follow = signed_by(ann.signer(), soon());
    assert!(say(&mut following, follow).await.is_empty());
    let _asked = script.acts();
    script.answer("a", &[]).await;
    assert_eq!(following.next().await.len(), 2);

    ann.leaves(&apps);
    script.answer("a", &[]).await;
    assert_eq!(
        lines(&following.next().await),
        [json!({"ended": "a", "status": 401, "why": "the sign-in ended"})]
    );
    assert_eq!(script.acts(), [Act::Leave("a".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn a_client_hears_that_the_server_is_there() {
    let apps = Arc::new(Echo::default());
    let (mut following, _script) = client(&apps, &[]);
    assert_eq!(following.next().await, ["{}"], "it follows nothing");
    let follow = json!({"follow": "a", "path": "/games/site/a"});
    assert!(say(&mut following, follow).await.is_empty());
    assert_eq!(following.next().await, ["{}"], "nothing is known");
}

//= docs/live.md#who-asks
//# A page of another origin may connect, but its cookies count for nothing,
//# so another site cannot read what a person sees.
#[test]
fn a_page_of_another_origin_brings_nobody() {
    let left = |headers: &[(&str, &str)]| {
        let mut request = Request::builder().uri("/_live").header("cookie", "a=1");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        apart(&mut parts);
        parts.headers.contains_key("cookie")
    };
    let host = ("host", "a.example");
    assert!(left(&[host]), "no browser");
    assert!(left(&[host, ("origin", "https://a.example")]));
    let forwarded = ("x-forwarded-host", "own.example");
    assert!(left(&[host, forwarded, ("origin", "https://own.example")]));
    for origin in ["https://b.example", "https://a.example:8443", "null", ""] {
        assert!(!left(&[host, ("origin", origin)]), "{origin}");
    }
}

#[tokio::test]
async fn a_question_is_put_down_to_who_asked_it_first() {
    use std::hash::BuildHasher as _;

    let network = oleaph_doors::Network::of([192, 0, 2, 1].into());
    let whom = Asker::from(network);
    let apps = Arc::new(Echo::default());
    let mut asks = Vec::new();
    for (asker, path) in [
        (whom, "/games/site/a"),
        (whom, "/games/site/b"),
        (Asker::default(), "/games/site/a"),
    ] {
        let script = Script::default();
        let live = Live::kept_by(script.clone());
        let headers = HeaderMap::from_iter([(hyper::header::HOST, HeaderValue::from_static("x"))]);
        let opened = (headers, asker);
        let mut following = Following::new((Arc::clone(&apps), &live), Arc::default(), opened);
        let follow = json!({"follow": "a", "path": path});
        assert!(say(&mut following, follow).await.is_empty());
        asks.push(asked(&script.acts()));
    }
    let [one, other, same] = asks.as_slice() else {
        panic!("{asks:?}");
    };
    assert_eq!(one.whom().network(), network);
    assert!(one.tab().sender().is_some());
    assert_eq!(same.whom().network(), None);
    // Whoever asks, it is the same question.
    let state = std::hash::RandomState::new();
    assert_eq!((one, state.hash_one(one)), (same, state.hash_one(same)));
    assert_ne!(state.hash_one(one), state.hash_one(other));
}

#[test]
fn all_that_a_client_says_is_held() {
    let said = json!({
        "follow": "ab",
        "path": "/cde",
        "headers": {"fghij": "klmnop"},
        "body": "qrstuvw",
    });
    let Some(Said::Follow(followed)) = Said::read(&said.to_string()) else {
        panic!("a message");
    };
    assert_eq!(followed.len(), 2 + 4 + 5 + 6 + 7);
}

#[test]
fn what_a_client_says_is_read_strictly() {
    for wrong in [
        "",
        "{}",
        "[]",
        r#"{"follow": "a"}"#,
        r#"{"follow": "a", "path": "/", "extra": 1}"#,
        r#"{"follow": "a", "path": "/", "leave": "a"}"#,
        r#"{"leave": 1}"#,
    ] {
        assert_eq!(Said::read(wrong), None, "{wrong}");
    }
    let named = |length| json!({"leave": "a".repeat(length)}).to_string();
    assert!(Said::read(&named(256)).is_some());
    assert_eq!(Said::read(&named(257)), None);

    let two = Said::of_lines(b"{\"leave\":\"a\"}\n\n{\"leave\":\"b\"}\n");
    assert_eq!(two.map(|said| said.len()), Some(2));
    assert_eq!(Said::of_lines(b"{\"leave\":\"a\"}\nno"), None);
    assert_eq!(Said::of_lines(b"\n"), None);
    assert_eq!(
        Said::of_query("path=%2Fa&path=%2Fb").map(|said| said.len()),
        Some(2)
    );
    assert_eq!(Said::of_query("path=%2Fa&other=1"), None);
    assert_eq!(Said::of_query(""), None);
}

#[test]
fn what_opened_the_connection_is_not_of_what_is_asked() {
    let mut headers = HeaderMap::new();
    for name in ["upgrade", "sec-websocket-key", "accept-encoding", "cookie"] {
        let name = HeaderName::from_static(name);
        drop(headers.insert(name, HeaderValue::from_static("a")));
    }
    bare(&mut headers);
    let left: Vec<_> = headers.keys().map(HeaderName::as_str).collect();
    assert_eq!(left, ["cookie"]);
}

//= docs/live.md#limits
//# | the size of an answer | 1 MiB | `413` |
#[tokio::test]
async fn an_answer_that_is_too_long_says_so() {
    let answer = |length| Answer::object(StatusCode::OK, Vec::new(), vec![b'a'; length]);
    let line = async |given| -> Value {
        let (told, _fate) = Told::of(given).await.unwrap();
        serde_json::from_str(&told.line("a")).unwrap()
    };
    assert_eq!(line(answer(1 << 20)).await["status"], 200);
    assert_eq!(line(answer((1 << 20) + 1)).await["status"], 413);
    let bytes = Answer::object(StatusCode::OK, Vec::new(), vec![0xFF]);
    let bytes = line(bytes).await;
    assert_eq!(
        (&bytes["base64"], bytes.get("body")),
        (&json!("/w=="), None)
    );
    let pointer = vec![("x-accel-redirect".into(), b"/_objects/files/a".to_vec())];
    let points = oleaph_storage::Response::new(200, pointer, Vec::new());
    let points = Interpreted::Replied(Vec::try_from(&points).unwrap());
    let points = line(Answer::visited((None, Ok(points)))).await;
    assert_eq!(points["status"], 501, "an object is not followed");
    let passing = Answer::why(StatusCode::SERVICE_UNAVAILABLE, String::new());
    assert!(Told::of(passing).await.is_err(), "it is asked again");
}
