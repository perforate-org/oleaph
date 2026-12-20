use std::sync::{Arc, Mutex, PoisonError};

use oleaph_client::{Answered, Error, Hit, Quality, Search};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Access, AppName, Call, Face, Incoming, Interpreted, Method, Response};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Apps, MOST_BODY, serve};

/// One namespace, `games`, whose app answers each call with what it was
/// given, and remembers the calls.
#[derive(Debug, Default)]
struct Echo {
    calls: Mutex<Vec<(NamespaceId, Call)>>,
}

/// The app of `games` with an HTTP handler: `site`, whose handler
/// responds `201 Created` with what it was called with.
fn site() -> AppName {
    "site".parse().unwrap()
}

impl Apps for Echo {
    async fn namespace(&self, name: &str) -> Option<NamespaceId> {
        (name == "games").then_some(NamespaceId::new(7))
    }

    async fn face(&self, _namespace: NamespaceId, app: &AppName) -> Face {
        if *app == site() {
            Face::Handler
        } else {
            Face::Procedures
        }
    }

    async fn call(&self, namespace: NamespaceId, call: Call) -> Result<Interpreted, Error> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((namespace, call.clone()));
        let args: Vec<u8> = call.args().concat();
        if call.home() == b"app/site/" {
            if args.ends_with(b"down") {
                return Err(Error::Unanswered);
            }
            let headers = vec![
                ("x-handled".into(), b"yes".to_vec()),
                ("set-cookie".into(), b"a=1".to_vec()),
                ("set-cookie".into(), b"b=2".to_vec()),
                ("connection".into(), b"upgrade".to_vec()),
                ("bad name".into(), b"x".to_vec()),
            ];
            let status = if args.ends_with(b"teapot") { 42 } else { 201 };
            let response = Response::new(status, headers, args);
            return Ok(Interpreted::Replied(Vec::try_from(&response).unwrap()));
        }
        if args == b"fail" {
            Ok(Interpreted::Failed(args))
        } else if args == b"down" {
            Err(Error::Unanswered)
        } else {
            Ok(Interpreted::Replied(args))
        }
    }

    async fn search(
        &self,
        _namespace: NamespaceId,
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
        namespace: NamespaceId,
        question: String,
        quality: Quality,
    ) -> Result<Answered, Error> {
        let hits = self
            .search(namespace, Search::new(question, 1), quality)
            .await?;
        Ok(Answered::Passages(hits))
    }
}

/// The response to `request`, sent as is to a server of `apps`.
async fn exchange(apps: &Arc<Echo>, request: &[u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(serve(listener, Arc::clone(apps)));
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = Vec::new();
    let _read = stream.read_to_end(&mut response).await.unwrap();
    server.abort();
    String::from_utf8(response).unwrap()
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
    assert_eq!(calls, [(NamespaceId::new(7), expected)]);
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
async fn what_cannot_be_called_answers_why() {
    let apps = Arc::new(Echo::default());
    let too_long = "x".repeat(MOST_BODY + 1);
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
    assert!(response.ends_with("hi"), "{response}");
    let incoming = |method, target: &str, body: &[u8]| {
        let headers = vec![
            ("host".into(), b"x".to_vec()),
            ("connection".into(), b"close".to_vec()),
            ("content-length".into(), body.len().to_string().into_bytes()),
        ];
        Call::web(
            site(),
            &Incoming::new(method, target, headers, body.to_vec()),
        )
        .unwrap()
    };
    let _bare = exchange(&apps, &request("GET", "/games/site", "")).await;
    let _head = exchange(&apps, &request("HEAD", "/games/site/", "")).await;
    let calls = apps.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            (
                NamespaceId::new(7),
                incoming(Method::Post, "/notes/1?x=2", b"hi")
            ),
            (NamespaceId::new(7), incoming(Method::Get, "/", b"")),
            (NamespaceId::new(7), incoming(Method::Head, "/", b"")),
        ],
        "the handler sees the path under the app's"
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
