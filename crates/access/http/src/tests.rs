use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, PoisonError};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use oleaph_client::{Answered, Chunk, ChunkName, Error, Faced, Hit, Quality, Search};
use oleaph_crypto::{Ending, Principal};
use oleaph_doors::senders::{Act, Senders};
use oleaph_edge::Arriving;
use oleaph_logs::RequestId;
use oleaph_objects::{Failed, Found, Put, Store, When};
use oleaph_query::json::Request as Query;
use oleaph_query::{
    Answer, Broken, Fault, Refused, ResultColumn, Unanswered, Unfit, Ungranted, Value,
};
use oleaph_rates::Rules;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Access, AppName, Bodies, Call, Candidate, Delivery, Edition, Face, Incoming, Interpreted,
    Metered, Method, Pauses, Person, Response, Shown,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Apps, Door, Entrance, Handed, MOST_AHEAD, MOUNTED, Signer, Standing, serve};

/// One space, `games`, whose app answers each call with what it was
/// given, and remembers the calls.
#[derive(Debug, Default)]
pub(crate) struct Echo {
    calls: Mutex<Vec<(SpaceId, Call)>>,
    /// The number of the request each of them was made for.
    numbers: Mutex<Vec<Option<RequestId>>>,
    objects: Kept,
    /// Where it serves each app at an origin of its own, once a test says.
    hosting: std::sync::OnceLock<super::Hosting>,
    /// Whom the space believes, once a test says: the server until
    /// then.
    witness: std::sync::OnceLock<super::Witness>,
    /// The `TXT` records of domain names, and how often each was asked for.
    names: domains::Names,
    /// The app some people get another version of, and that, once a test
    /// says.
    candidate: std::sync::OnceLock<(AppName, Candidate)>,
    /// How often each may ask the apps, and that version, once a test says.
    limits: std::sync::OnceLock<Rules>,
    of_candidate: std::sync::OnceLock<Rules>,
    /// How many milliseconds passed since [`NOW`].
    passed: std::sync::atomic::AtomicU64,
    /// What nobody may ask the apps for a while, once a test says.
    pauses: std::sync::OnceLock<Pauses>,
    /// The digests of the words of apps that count, each for a space.
    words: Mutex<std::collections::BTreeSet<(SpaceId, [u8; 32])>>,
}

impl Echo {
    /// Has `passed` pass.
    pub(crate) fn pass(&self, passed: std::time::Duration) {
        let passed = u64::try_from(passed.as_millis()).unwrap();
        let _before = self
            .passed
            .fetch_add(passed, std::sync::atomic::Ordering::Relaxed);
    }

    /// Has its spaces believe `witness`.
    pub(crate) fn believing(self, witness: super::Witness) -> Self {
        self.witness.set(witness).unwrap();
        self
    }

    /// The number of the request of each call.
    fn numbers(&self) -> Vec<Option<RequestId>> {
        self.numbers.lock().unwrap().clone()
    }

    /// What `call` replies.
    fn reply(&self, space: SpaceId, call: &Call) -> Result<Interpreted, Error> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((space, unnumbered(call.clone())));
        self.numbers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call.request());
        let args: Vec<u8> = call.args().concat();
        if call.home() == b"app/chat/" {
            return Ok(socket::chatted(&args));
        }
        if call.home() == b"app/site/" {
            if args.ends_with(b"down") {
                return Err(Error::Unanswered);
            }
            if let Some(response) = domains::listing(&args)
                .or_else(|| objects::left(call.edition(), &args))
                .or_else(|| objects::pointing(&args))
                .or_else(|| hosted::keepable(&args))
            {
                return Ok(replied(&response));
            }
            let headers = vec![
                ("x-handled".into(), b"yes".to_vec()),
                ("set-cookie".into(), b"a=1".to_vec()),
                ("set-cookie".into(), b"b=2".to_vec()),
                ("connection".into(), b"upgrade".to_vec()),
                ("bad name".into(), b"x".to_vec()),
                ("CDN-Cache-Control".into(), b"max-age=1".to_vec()),
                ("oleaph-kept-while".into(), b"a".to_vec()),
                ("oleaph-drawn-by".into(), b"me".to_vec()),
                ("Oleaph-Request".into(), b"mine".to_vec()),
            ];
            let status = if args.ends_with(b"teapot") { 42 } else { 201 };
            let response = Response::new(status, headers, args);
            return Ok(replied(&response));
        }
        if args == b"fail" {
            Ok(Interpreted::Failed(args))
        } else if args == b"down" {
            Err(Error::Unanswered)
        } else {
            Ok(Interpreted::Replied(args))
        }
    }
}

/// `call`, whose number is that of no request: any two are the same but for it.
fn unnumbered(call: Call) -> Call {
    if call.delivery().is_some() {
        return call;
    }
    call.numbered(RequestId::hashed([0; 16]))
}

/// Keys in memory, as a space holds them, reached by `app`'s calls
/// or from outside the apps.
#[derive(Debug, Default, Clone)]
pub(crate) struct Kept {
    keys: Arc<Mutex<BTreeMap<Vec<u8>, Vec<u8>>>>,
    app: Option<AppName>,
}

impl Kept {
    /// The same keys, as `app`'s calls reach them.
    fn of_app(&self, app: &str) -> Self {
        Self {
            keys: Arc::clone(&self.keys),
            app: Some(app.parse().unwrap()),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Vec<u8>>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for Kept {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        Ok(self.held().get(key).cloned())
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        Ok(self
            .held()
            .range(start.to_vec()..end.to_vec())
            .take(most)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        let mut held = self.held();
        let present = when == When::Absent && held.contains_key(&key);
        if !present {
            let _before = held.insert(key, value);
        }
        drop(held);
        Ok(if present { Put::Present } else { Put::Stored })
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        let _before = self.held().remove(&key);
        Ok(())
    }

    async fn hold(&self, _key: &[u8], _chunk: &Chunk) -> Result<(), Failed> {
        Err(Failed::new("bodies here lie in their entries"))
    }

    async fn chunk(&self, _key: &[u8], _name: ChunkName) -> Result<Option<Chunk>, Failed> {
        Ok(None)
    }

    fn app(&self) -> Option<&AppName> {
        self.app.as_ref()
    }
}

/// The app of `games` with an HTTP handler: `site`, whose handler
/// responds `201 Created` with what it was called with.
fn site() -> AppName {
    "site".parse().unwrap()
}

/// The moment the tests' server takes it to be: 1 800 000 000 seconds
/// into the Unix epoch.
const NOW: u64 = 1_800_000_000_000;

/// The space of `games`, the one that anyone may search.
pub(crate) const GAMES: SpaceId = SpaceId::new(7);

/// The space of `open`, the one that anyone may query.
const OPEN: SpaceId = SpaceId::new(8);

/// The fuel that each call burns.
const BURNS: u64 = 10;

/// The reply of a handler that answers `response`.
fn replied(response: &Response) -> Interpreted {
    Interpreted::Replied(Vec::try_from(response).unwrap())
}

impl Apps for Echo {
    type Objects<'apps> = Kept;

    async fn heard(&self, space: SpaceId, word: &oleaph_crypto::Word) -> bool {
        tokio::task::yield_now().await;
        self.words.lock().unwrap().contains(&(space, word.digest()))
    }

    async fn ends(&self, space: SpaceId, word: &oleaph_crypto::Word, _: &Ending) -> bool {
        tokio::task::yield_now().await;
        space == GAMES && self.words.lock().unwrap().remove(&(space, word.digest()))
    }

    fn objects(&self, _space: SpaceId) -> Kept {
        self.objects.clone()
    }

    fn hosting(&self) -> Option<&super::Hosting> {
        self.hosting.get()
    }

    fn views(&self) -> Option<&super::Views> {
        None
    }

    fn witness(&self, _space: SpaceId) -> super::Witness {
        *self.witness.get().unwrap_or(&super::Witness::Node)
    }

    fn now(&self) -> std::time::SystemTime {
        let passed = self.passed.load(std::sync::atomic::Ordering::Relaxed);
        [NOW, passed]
            .map(std::time::Duration::from_millis)
            .into_iter()
            .try_fold(std::time::UNIX_EPOCH, |now, more| now.checked_add(more))
            .unwrap()
    }

    async fn texts(&self, name: &str) -> Result<Vec<String>, super::Untold> {
        // Others may ask before a name server answers.
        tokio::task::yield_now().await;
        self.names.texts(name)
    }

    /// It takes what is asked below `/_publish/`.
    async fn publish(&self, request: Request<Arriving>) -> Handed {
        if !request.uri().path().starts_with("/_publish/") {
            return ControlFlow::Continue(request);
        }
        let mut taken = hyper::Response::new(Full::new(Bytes::from("published")));
        *taken.status_mut() = StatusCode::ACCEPTED;
        ControlFlow::Break(taken)
    }

    async fn space(&self, name: &str) -> Option<SpaceId> {
        match name {
            "games" => Some(GAMES),
            "open" => Some(OPEN),
            _ => None,
        }
    }

    async fn face(&self, _space: SpaceId, shown: &Shown) -> Faced {
        let candidate = self.candidate.get().map(|(_, candidate)| candidate);
        let given = candidate.map(|candidate| Edition::of(candidate.digest()));
        // A version that some people get has a handler.
        let handles = shown
            .edition()
            .is_some_and(|edition| given == Some(edition));
        let limits = if handles {
            &self.of_candidate
        } else {
            &self.limits
        };
        let limits = limits.get().cloned().unwrap_or_default();
        let faced = if handles || [&site(), &socket::chat()].contains(&shown.app()) {
            Faced::new(Face::Handler, Bodies::new(3, 1).unwrap())
        } else {
            Faced::new(Face::Procedures, Bodies::DEFAULT)
        };
        let pauses = self.pauses.get().cloned().unwrap_or_default();
        faced.limited(limits).paused(pauses)
    }

    async fn candidate(&self, _space: SpaceId, app: &AppName) -> Option<Candidate> {
        let (of, candidate) = self.candidate.get()?;
        (of == app).then_some(*candidate)
    }

    async fn earlier(&self, _space: SpaceId, _app: &AppName) -> Vec<Edition> {
        let running = Edition::of(hosted::running());
        [vec![running], objects::earlier().to_vec()].concat()
    }

    async fn standing(
        &self,
        (space, _person): (SpaceId, Option<Person>),
        shown: &Shown,
        keys: Vec<Vec<u8>>,
    ) -> Result<Standing, Error> {
        // `site` stands on `games` alone, with one version beside the one
        // that runs, and holds nothing.
        let stands = [site().into(), hosted::tried()].contains(shown);
        if stands && space == GAMES && keys.is_empty() {
            return Ok(Standing::new(hosted::running(), Vec::new()));
        }
        Err(Error::Unanswered)
    }

    async fn call(&self, space: SpaceId, call: Call) -> Result<Metered, Error> {
        let reply = self.reply(space, &call)?;
        Ok(Metered::new(reply, BURNS))
    }

    async fn search(
        &self,
        _space: SpaceId,
        search: Search,
        quality: Quality,
    ) -> Result<Vec<Hit>, Error> {
        if search.query() == "down" {
            return Err(Error::Unanswered);
        }
        Ok(vec![Hit::new(
            b"k".to_vec(),
            0,
            // A judged search says so.
            match quality {
                Quality::Judged => format!("{} (judged)", search.query()),
                Quality::Declared | Quality::Fast | _ => search.query().to_owned(),
            },
            u64::from(search.most()),
        )])
    }

    async fn ask(
        &self,
        space: SpaceId,
        question: String,
        quality: Quality,
    ) -> Result<Answered, Error> {
        let hits = self
            .search(space, Search::new(question, 1), quality)
            .await?;
        Ok(Answered::Passages(hits))
    }

    fn is_open(&self, space: SpaceId, door: Door) -> bool {
        space
            == match door {
                Door::Queries => OPEN,
                Door::Searches => GAMES,
            }
    }

    /// The query, its parameters and who signed it, or why there is no answer.
    async fn query(
        &self,
        _space: SpaceId,
        signed: Option<(Principal, Delivery)>,
        (query, request): (Query, Option<RequestId>),
        _room: oleaph_query::Room,
    ) -> Result<Answer, Unanswered> {
        self.numbers.lock().unwrap().push(request);
        let caller = signed.map(|(caller, _)| caller);
        match query.text().as_str() {
            "down" => Err(Broken::Unread(Error::Unanswered).into()),
            "lost" => Err(oleaph_query::Error::Client(Error::Unanswered).into()),
            "fault" => Err(Broken::Fault(Fault::NotAList).into()),
            "large" => Err(Broken::TooMany.into()),
            "crowded" => Err(Broken::Fault(Fault::Crowded).into()),
            "ungranted" => Err(Ungranted::Client(Error::Unanswered).into()),
            "refused" => Err(Unfit::from(Refused::Unsupported("a change".to_owned())).into()),
            text => {
                let (names, mut values): (Vec<_>, Vec<_>) =
                    query.parameters().clone().into_iter().unzip();
                values.push(Value::Text(text.to_owned()));
                values.extend(caller.map(|caller| Value::Text(caller.to_string())));
                let names = names.into_iter().chain(["query".to_owned()]);
                let names = names.chain(caller.map(|_| "caller".to_owned()));
                let columns = names.map(ResultColumn::new).collect();
                Ok(Answer::new(columns, vec![values]))
            }
        }
    }
}

/// The response to `request`, sent as is to a server of `apps`.
async fn exchange(apps: &Arc<Echo>, request: &[u8]) -> String {
    String::from_utf8(exchanged(apps, request).await).unwrap()
}

/// The same, in bytes.
async fn exchanged(apps: &Arc<Echo>, request: &[u8]) -> Vec<u8> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(serve(Entrance::plain(listener), Arc::clone(apps)));
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = Vec::new();
    let _read = stream.read_to_end(&mut response).await.unwrap();
    server.abort();
    response
}

/// A request of `method` to `target` with `body`, after which the
/// server closes the connection.
fn request(method: &str, target: &str, body: &str) -> Vec<u8> {
    format!(
        "{method} {target} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[tokio::test]
async fn a_get_calls_a_query_and_answers_its_reply() {
    let apps = Arc::new(Echo::default());
    let response = exchange(
        &apps,
        &request("GET", "/games/shop/stock?key=item%2F&arg=7", ""),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.contains("content-type: application/octet-stream"),
        "{response}"
    );
    assert!(response.ends_with("\r\n\r\n7"), "{response}");
    let calls = apps.calls.lock().unwrap().clone();
    let expected = Call::app(
        "shop".parse().unwrap(),
        b"stock".to_vec(),
        vec![b"item/".to_vec()],
        vec![b"7".to_vec()],
    )
    .with_access(Access::Read);
    assert_eq!(calls, [(SpaceId::new(7), unnumbered(expected))]);
}

#[tokio::test]
async fn an_answer_that_repeats_itself_comes_in_fewer_bytes_to_who_takes_that() {
    let apps = Arc::new(Echo::default());
    let target = format!("/{}/shop/stock", "a".repeat(2000));
    let answered = async |accepted: &'static str| {
        let accepted = hyper::header::HeaderValue::from_static(accepted);
        let headers = [(hyper::header::ACCEPT_ENCODING, accepted)];
        let asked = request_with("GET", &target, "", &headers.into_iter().collect());
        exchanged(&apps, &asked).await
    };
    let whole = answered("gzip").await;
    let coded = answered("br, zstd").await;
    assert!(whole.len() > 2000 && coded.len() < 500);
    let named = b"content-encoding: zstd\r\n";
    let is_named = |said: &[u8]| said.windows(named.len()).any(|said| said == named);
    assert!(is_named(&coded) && !is_named(&whole));
}

#[tokio::test]
async fn a_post_calls_an_update_with_its_body() {
    let apps = Arc::new(Echo::default());
    let response = exchange(&apps, &request("POST", "/games/shop/buy?key=p", "sword")).await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.ends_with("sword"), "{response}");
    let calls = apps.calls.lock().unwrap().clone();
    assert_eq!(
        calls.first().map(|(_, call)| call.access()),
        Some(Access::Write)
    );
}

#[tokio::test]
async fn a_get_of_search_answers_what_it_found() {
    let apps = Arc::new(Echo::default());
    let response = exchange(&apps, &request("GET", "/games/_search?q=tea&most=3", "")).await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.contains("content-type: application/json"),
        "{response}"
    );
    assert!(
        response.ends_with(r#"{"hits":[{"key":"k","passage":0,"score":3,"text":"tea"}]}"#),
        "{response}"
    );
    for (target, status) in [
        ("/games/_search?q=down", "503"),
        ("/other/_search?q=tea", "404"),
        ("/open/_search?q=tea", "403"),
    ] {
        let failed = exchange(&apps, &request("GET", target, "")).await;
        assert!(
            failed.starts_with(&format!("HTTP/1.1 {status} ")),
            "{status}: {failed}"
        );
    }
}

#[tokio::test]
async fn a_post_to_ask_answers_the_question() {
    let apps = Arc::new(Echo::default());
    let response = exchange(&apps, &request("POST", "/games/_ask", "tea?")).await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.ends_with(
            r#"{"answer":"passages","passages":[{"key":"k","passage":0,"score":1,"text":"tea?"}]}"#
        ),
        "{response}"
    );
    let judged = exchange(
        &apps,
        &request("POST", "/games/_ask?quality=judged", "tea?"),
    )
    .await;
    assert!(judged.ends_with(r#""text":"tea? (judged)"}]}"#), "{judged}");
    for (body, target, status) in [
        ("down", "/games/_ask", "503"),
        ("tea?", "/games/_ask?quality=best", "400"),
        ("tea?", "/other/_ask", "404"),
        ("tea?", "/open/_ask", "403"),
        ("", "/games/_ask", "400"),
    ] {
        let failed = exchange(&apps, &request("POST", target, body)).await;
        assert!(
            failed.starts_with(&format!("HTTP/1.1 {status} ")),
            "{status}: {failed}"
        );
    }
}

#[tokio::test]
async fn a_post_answers_the_query_of_an_open_space() {
    let apps = Arc::new(Echo::default());
    let body = r#"{"query": "RETURN $a", "parameters": {"a": 1}}"#;
    let response = exchange(&apps, &request("POST", "/open/_gql", body)).await;
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.ends_with(r#"{"columns":["a","query"],"rows":[[1,"RETURN $a"]]}"#),
        "{response}"
    );
    let numbers = apps.numbers();
    let [Some(number)] = numbers[..] else {
        panic!("{numbers:?}");
    };
    assert!(
        response.contains(&format!("oleaph-request: {number}\r\n")),
        "{response}"
    );
    let sql = r#"{"query": "SELECT $1", "parameters": [1]}"#;
    let same = exchange(&apps, &request("POST", "/open/_sql", sql)).await;
    assert!(
        same.ends_with(r#"{"columns":["1","query"],"rows":[[1,"SELECT $1"]]}"#),
        "{same}"
    );
    let closed = exchange(&apps, &request("POST", "/games/_sql", sql)).await;
    assert!(closed.starts_with("HTTP/1.1 403 "), "{closed}");
    assert!(
        closed.ends_with("games is not open to queries here"),
        "{closed}"
    );
    for (method, target, query, status) in [
        ("POST", "/open/_gql", "down", "503"),
        ("POST", "/open/_gql", "lost", "503"),
        ("POST", "/open/_gql", "ungranted", "503"),
        ("POST", "/open/_gql", "fault", "422"),
        ("POST", "/open/_gql", "large", "422"),
        ("POST", "/open/_gql", "crowded", "503"),
        ("POST", "/open/_gql", "refused", "400"),
        ("POST", "/open/_gql?most=3", "RETURN 1", "400"),
        ("POST", "/other/_gql", "RETURN 1", "404"),
        ("GET", "/open/_gql", "RETURN 1", "405"),
        ("POST", "/open/_sql", "refused", "400"),
        ("POST", "/open/_sql?most=3", "SELECT 1", "400"),
        ("GET", "/open/_sql", "SELECT 1", "405"),
    ] {
        let asking = format!(r#"{{"query": "{query}"}}"#);
        let failed = exchange(&apps, &request(method, target, &asking)).await;
        assert!(
            failed.starts_with(&format!("HTTP/1.1 {status} ")),
            "{query} at {target}: {failed}"
        );
    }
    let bare = exchange(&apps, &request("POST", "/open/_gql", "RETURN 1")).await;
    assert!(bare.starts_with("HTTP/1.1 400 "), "{bare}");
}

#[tokio::test]
async fn what_cannot_be_called_answers_why() {
    let apps = Arc::new(Echo::default());
    let too_long = "x".repeat(Bodies::DEFAULT.request() + 1);
    for (request, status) in [
        (request("POST", "/games/shop/buy", "fail"), "422"),
        (request("POST", "/games/shop/buy", "down"), "503"),
        (request("GET", "/other/shop/buy", ""), "404"),
        (request("GET", "/games/shop", ""), "404"),
        (request("GET", "/games/shop/buy?x=1", ""), "400"),
        (request("HEAD", "/games/shop/buy", ""), "405"),
        (request("POST", "/games/shop/buy", &too_long), "413"),
    ] {
        let response = exchange(&apps, &request).await;
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{status}: {response}"
        );
    }
}

//= docs/protection.md#memory-for-requests
//# **What the head of an HTTP request shows to be in vain is refused
//# without its body**
#[tokio::test]
async fn a_body_that_would_be_read_in_vain_is_not_waited_for() {
    let apps = Arc::new(Echo::default());
    let past = oleaph_storage::Deadline::from_millis(NOW - 1);
    let (signer, _) = signer_of(1);
    let target = "/games/shop/buy";
    let headers = signer
        .headers((&hyper::Method::POST, "x", target), b"whole", past)
        .unwrap();
    let late = request_with("POST", target, "whole", &headers);
    for (whole, status) in [
        (request("POST", "/other/shop/buy", "whole"), "404"),
        (late, "401"),
    ] {
        let begun = whole.strip_suffix(b"hole").unwrap();
        let answer = exchange(&apps, begun).await;
        let line = answer.lines().next().unwrap();
        assert!(line.starts_with(&format!("HTTP/1.1 {status} ")), "{line}");
    }
}

#[tokio::test]
async fn a_request_is_as_large_as_its_app_takes() {
    let apps = Arc::new(Echo::default());
    let ask = async |target: &str, bytes: usize| {
        let answer = exchange(&apps, &request("POST", target, &"x".repeat(bytes))).await;
        answer.lines().next().unwrap().to_owned()
    };
    let most = Bodies::DEFAULT.request();
    assert_eq!(ask("/games/shop/buy", most).await, "HTTP/1.1 200 OK");
    assert_eq!(ask("/games/site/", 3 << 20).await, "HTTP/1.1 201 Created");
    let too_long = "HTTP/1.1 413 Payload Too Large";
    assert_eq!(ask("/games/shop/buy", most + 1).await, too_long);
    assert_eq!(ask("/games/site/", (3 << 20) + 1).await, too_long);
    // What names no app takes the default.
    assert_eq!(ask("/games/_ask", most + 1).await, too_long);
}

#[tokio::test]
async fn an_app_with_a_handler_answers_every_path_under_it() {
    let apps = Arc::new(Echo::default());
    let response = exchange(&apps, &request("POST", "/games/site/notes/1?x=2", "hi")).await;
    assert!(
        response.starts_with("HTTP/1.1 201 Created\r\n"),
        "{response}"
    );
    assert!(response.contains("x-handled: yes\r\n"), "{response}");
    assert!(
        response.contains("set-cookie: a=1\r\nset-cookie: b=2\r\n"),
        "every value of a header: {response}"
    );
    assert!(!response.contains("upgrade"), "{response}");
    assert!(!response.contains("bad name"), "{response}");
    for node in ["cdn-cache-control", "oleaph-kept", "oleaph-drawn", "mine"] {
        assert!(!response.contains(node), "told the node alone: {response}");
    }
    assert!(response.ends_with("hi"), "{response}");
    let incoming = |method, target: &str, body: &[u8]| {
        let headers = vec![
            ("host".into(), b"x".to_vec()),
            ("connection".into(), b"close".to_vec()),
            ("content-length".into(), body.len().to_string().into_bytes()),
            (MOUNTED.into(), b"/games/site".to_vec()),
        ];
        let incoming = Incoming::new(method, target, headers, body.to_vec());
        unnumbered(Call::web(site(), &incoming).unwrap())
    };
    let _bare = exchange(&apps, &request("GET", "/games/site", "")).await;
    let _head = exchange(&apps, &request("HEAD", "/games/site/", "")).await;
    let _query = exchange(&apps, &request("QUERY", "/games/site/preview", "= hi")).await;
    let calls = apps.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            (
                SpaceId::new(7),
                incoming(Method::Post, "/notes/1?x=2", b"hi")
            ),
            (SpaceId::new(7), incoming(Method::Get, "/", b"")),
            (SpaceId::new(7), incoming(Method::Head, "/", b"")),
            (
                SpaceId::new(7),
                incoming(Method::Query, "/preview", b"= hi")
            ),
        ],
        "the handler sees the path under the app's, and where it lies"
    );
}

#[tokio::test]
async fn a_handler_is_told_where_it_is_mounted_whatever_the_client_says() {
    let apps = Arc::new(Echo::default());
    let mut headers = hyper::HeaderMap::new();
    drop(headers.insert(MOUNTED, "/elsewhere".parse().unwrap()));
    let _answer = exchange(&apps, &request_with("GET", "/g%61mes/site/a", "", &headers)).await;
    let calls = apps.calls.lock().unwrap().clone();
    let [(_, call)] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    let (_, _, told, _) = Incoming::try_from(call.args().concat().as_slice())
        .unwrap()
        .into_parts();
    let mounts: Vec<_> = told
        .iter()
        .filter(|(name, _)| &**name == MOUNTED)
        .map(|(_, value)| value.as_slice())
        .collect();
    assert_eq!(
        mounts,
        [b"/g%61mes/site".as_slice()],
        "the node's, as the path spells it, in place of the client's"
    );
}

#[tokio::test]
async fn a_handler_that_gives_no_response_answers_why() {
    let apps = Arc::new(Echo::default());
    for (method, body, status) in [
        ("POST", "teapot", "500"),
        ("OPTIONS", "", "405"),
        ("POST", "down", "503"),
    ] {
        let response = exchange(&apps, &request(method, "/games/site/x", body)).await;
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{status}: {response}"
        );
    }
    let shop = exchange(&apps, &request("GET", "/games/shop/a/b", "")).await;
    assert!(
        shop.starts_with("HTTP/1.1 404 "),
        "procedures by name: {shop}"
    );
}

/// A signer whose key speaks for itself, of an algorithm that stands
/// against a quantum computer, and the principal it signs as.
pub(crate) fn signer_of(seed: u8) -> (Signer, Principal) {
    use oleaph_crypto::{Algorithm, Chain, SigningKey};
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]);
    let principal = Principal::of(&key.verifying_key());
    (
        Signer::new(Chain::direct(key.verifying_key()), key),
        principal,
    )
}

/// A request of `method` to `target` with `body`, with `headers` too.
fn request_with(method: &str, target: &str, body: &str, headers: &hyper::HeaderMap) -> Vec<u8> {
    let mut named = String::new();
    for (name, value) in headers {
        writeln!(named, "{name}: {}\r", value.to_str().unwrap()).unwrap();
    }
    format!(
        "{method} {target} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{named}content-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// A moment a minute after [`NOW`].
pub(crate) const fn soon() -> oleaph_storage::Deadline {
    oleaph_storage::Deadline::from_millis(NOW + 60_000)
}

#[tokio::test]
async fn a_signed_update_calls_as_its_signer_and_is_delivered_once() {
    use hyper::Method;
    use oleaph_storage::Caller;
    let apps = Arc::new(Echo::default());
    let (signer, principal) = signer_of(1);
    let target = "/games/shop/buy?arg=7";
    let headers = signer
        .headers((&Method::POST, "x", target), b"", soon())
        .unwrap();
    let buying = request_with("POST", target, "", &headers);
    for _ in 0..2 {
        let response = exchange(&apps, &buying).await;
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    }
    let calls = apps.calls.lock().unwrap().clone();
    let [(_, first), (_, again)] = calls.as_slice() else {
        panic!("two calls: {calls:?}");
    };
    assert_eq!(first.caller(), Caller::Principal(principal));
    let delivery = first.delivery().expect("an update is delivered once");
    // A replay is the same delivery, which the shard answers as before.
    assert_eq!(again.delivery(), Some(delivery));

    // Another signer's same request is another delivery.
    let (other, _) = signer_of(2);
    let headed = other
        .headers((&Method::POST, "x", target), b"", soon())
        .unwrap();
    let _response = exchange(&apps, &request_with("POST", target, "", &headed)).await;
    let (_, theirs) = apps.calls.lock().unwrap().last().unwrap().clone();
    assert_ne!(theirs.delivery(), Some(delivery));
}

//= docs/apps.md#who-calls
//# the app then sees who made it. Without one, the caller is nobody.
#[tokio::test]
async fn a_signed_query_calls_as_its_signer_and_an_unsigned_call_as_no_one() {
    use hyper::Method;
    use oleaph_storage::Caller;
    let apps = Arc::new(Echo::default());
    let (signer, principal) = signer_of(1);
    let target = "/games/shop/stock?arg=7";
    let headers = signer
        .headers((&Method::GET, "x", target), b"", soon())
        .unwrap();
    let _signed = exchange(&apps, &request_with("GET", target, "", &headers)).await;
    let _unsigned = exchange(&apps, &request("GET", target, "")).await;
    let calls = apps.calls.lock().unwrap().clone();
    let [(_, by_them), (_, by_no_one)] = calls.as_slice() else {
        panic!("two calls: {calls:?}");
    };
    assert_eq!(by_them.caller(), Caller::Principal(principal));
    assert_eq!(by_them.delivery(), None);
    assert_eq!(by_no_one.caller(), Caller::Anonymous);
}

#[test]
fn who_signed_a_request_to_what_is_no_app_is_told() {
    use hyper::Method;
    let now = oleaph_storage::Deadline::from_millis(NOW);
    let (signer, principal) = signer_of(1);
    let mut asked = Request::get("/seen").header("host", "x").body(());
    let who = |request: &Request<()>, body: &[u8]| {
        let (parts, ()) = request.clone().into_parts();
        crate::caller(&parts, body, (now, &oleaph_crypto::Trust::keys_only()))
    };
    let asked = asked.as_mut().unwrap();
    assert!(matches!(who(asked, b""), Ok(None)), "nobody");
    let headers = signer.headers((&Method::GET, "x", "/seen"), b"", soon());
    asked.headers_mut().extend(headers.unwrap());
    assert_eq!(who(asked, b"").unwrap(), Some(principal));
    let _forged = who(asked, b"more").unwrap_err();
}

#[tokio::test]
async fn a_query_of_the_graph_is_its_signers() {
    use hyper::Method;
    let apps = Arc::new(Echo::default());
    let (signer, principal) = signer_of(1);
    let (target, body) = ("/open/_gql", r#"{"query": "RETURN 1"}"#);
    let headers = signer
        .headers((&Method::POST, "x", target), body.as_bytes(), soon())
        .unwrap();
    let told = exchange(&apps, &request_with("POST", target, body, &headers)).await;
    let rows = format!(r#"{{"columns":["query","caller"],"rows":[["RETURN 1","{principal}"]]}}"#);
    assert!(told.ends_with(&rows), "{told}");
}

#[tokio::test]
async fn a_request_whose_signature_does_not_check_out_is_unauthorized() {
    use hyper::Method;
    let apps = Arc::new(Echo::default());
    let (signer, _) = signer_of(1);
    let target = "/games/shop/buy?arg=7";
    let headers = signer
        .headers((&Method::POST, "x", target), b"", soon())
        .unwrap();
    let mut partial = headers.clone();
    let _expiry = partial.remove("oleaph-expiry");
    let past = oleaph_storage::Deadline::from_millis(NOW - 1000);
    let far = oleaph_storage::Deadline::from_millis(
        NOW + u64::try_from(MOST_AHEAD.as_millis()).unwrap() + 1,
    );
    let mut garbled = headers.clone();
    let _chain = garbled.insert(
        "oleaph-chain",
        hyper::header::HeaderValue::from_static("AAAA"),
    );
    let classical = {
        use oleaph_crypto::{Algorithm, Chain, SigningKey};
        let key = SigningKey::from_seed(Algorithm::Ed25519, [3; 32]);
        Signer::new(Chain::direct(key.verifying_key()), key)
            .headers((&Method::POST, "x", target), b"", soon())
            .unwrap()
    };
    for request in [
        // Another body, another target, another method than signed.
        request_with("POST", target, "x", &headers),
        request_with("POST", "/games/shop/buy?arg=8", "", &headers),
        request_with("PUT", target, "", &headers),
        request_with("POST", target, "", &partial),
        request_with("POST", target, "", &garbled),
        request_with(
            "POST",
            target,
            "",
            &signer
                .headers((&Method::POST, "x", target), b"", past)
                .unwrap(),
        ),
        request_with(
            "POST",
            target,
            "",
            &signer
                .headers((&Method::POST, "x", target), b"", far)
                .unwrap(),
        ),
        // A classical key, which the server does not trust.
        request_with("POST", target, "", &classical),
    ] {
        let response = exchange(&apps, &request).await;
        assert!(
            response.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
            "{response}"
        );
    }
    assert!(apps.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_request_may_expire_as_far_ahead_as_the_most_and_through_a_live_delegation() {
    use hyper::Method;
    use oleaph_crypto::{Algorithm, Chain, Delegation, SignedDelegation, SigningKey};
    let apps = Arc::new(Echo::default());
    let target = "/games/shop/buy?arg=7";
    let latest =
        oleaph_storage::Deadline::from_millis(NOW + u64::try_from(MOST_AHEAD.as_millis()).unwrap());
    let (signer, _) = signer_of(1);
    let at_most = signer
        .headers((&Method::POST, "x", target), b"", latest)
        .unwrap();
    let root = SigningKey::from_seed(Algorithm::MlDsa65, [4; 32]);
    let session = SigningKey::from_seed(Algorithm::MlDsa65, [5; 32]);
    // Delegations end in nanoseconds since the Unix epoch.
    let delegated = |ends: u64| {
        let delegation = Delegation::new(session.verifying_key(), ends * 1_000_000);
        let chain = Chain::new(
            root.verifying_key(),
            vec![SignedDelegation::sign(&root, delegation)],
        );
        Signer::new(chain, session.clone())
            .headers((&Method::POST, "x", target), b"", soon())
            .unwrap()
    };
    for (headers, status) in [
        (at_most, "200 OK"),
        (delegated(NOW + 3_600_000), "200 OK"),
        (delegated(NOW - 1000), "401 Unauthorized"),
    ] {
        let response = exchange(&apps, &request_with("POST", target, "", &headers)).await;
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{response}"
        );
    }
}

#[tokio::test]
async fn a_signed_request_to_a_handler_calls_as_its_signer() {
    use hyper::Method;
    use oleaph_storage::Caller;
    let apps = Arc::new(Echo::default());
    let (signer, principal) = signer_of(1);
    let target = "/games/site/notes";
    let headers = signer
        .headers((&Method::POST, "x", target), b"hi", soon())
        .unwrap();
    let response = exchange(&apps, &request_with("POST", target, "hi", &headers)).await;
    assert!(
        response.starts_with("HTTP/1.1 201 Created\r\n"),
        "{response}"
    );
    let calls = apps.calls.lock().unwrap().clone();
    let [(_, call)] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    assert_eq!(call.caller(), Caller::Principal(principal));
    let forged = request_with("POST", target, "other", &headers);
    let refused = exchange(&apps, &forged).await;
    assert!(
        refused.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{refused}"
    );
}

/// How often this process saw one fail to prove who it is, by now.
fn failures() -> u64 {
    Senders::here().tally(Act::Failure).all()
}

//= docs/protection.md#who-asks-too-often
//# A signature that is wrong or has expired is one
#[tokio::test]
async fn that_a_signature_does_not_hold_goes_on_record() {
    use hyper::Method;
    use oleaph_storage::Deadline;
    let apps = Arc::new(Echo::default());
    let target = "/games/site/notes";
    let headed = |expiry| {
        let line = (&Method::POST, "x", target);
        signer_of(1).0.headers(line, b"hi", expiry).unwrap()
    };
    let late = headed(Deadline::from_millis(NOW - 1));
    for (headers, body) in [(headed(soon()), "other"), (late, "hi")] {
        let before = failures();
        let refused = exchange(&apps, &request_with("POST", target, body, &headers)).await;
        assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
        assert!(failures() > before, "{refused}");
    }
}

mod domains;
mod hosted;
mod limited;
mod numbered;
mod objects;
mod proven;
mod rollout;
pub(crate) mod socket;
mod speaking;
pub(crate) mod words;
