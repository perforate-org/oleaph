//! The entry point as a client meets it, over a shelf in memory.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Document, Hit, Id, IndexName, Kept, Search, Shelf, Unserved, serve};

/// Indexes in memory, whose searches find the documents that have the words
/// as they are. Its index `later` takes documents in later.
#[derive(Default)]
struct Memory(Mutex<BTreeMap<IndexName, BTreeMap<Id, String>>>);

impl Memory {
    fn on<T>(
        &self,
        index: &IndexName,
        read: impl FnOnce(&mut BTreeMap<Id, String>) -> T,
    ) -> Result<T, Unserved> {
        let mut indexes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let done = indexes.get_mut(index).map(read);
        drop(indexes);
        done.ok_or_else(|| Unserved::NoIndex(index.clone()))
    }
}

fn kept(index: &IndexName) -> Kept {
    if index.as_str() == "later" {
        Kept::Stored
    } else {
        Kept::Searchable
    }
}

impl Shelf for Memory {
    async fn names(&self) -> Result<Vec<IndexName>, Unserved> {
        Ok(self.0.lock().unwrap().keys().cloned().collect())
    }

    async fn put(&self, index: &IndexName, documents: Vec<Document>) -> Result<Kept, Unserved> {
        let failing = [
            ("busy", Unserved::Unavailable),
            ("unsure", Unserved::Uncertain),
            ("broken", Unserved::Failed("no disk".to_owned())),
        ];
        for (name, unserved) in failing {
            if index.as_str() == name {
                return Err(unserved);
            }
        }
        let documents = documents
            .iter()
            .map(|document| (document.id().clone(), document.as_json().to_owned()));
        let mut indexes = self.0.lock().unwrap();
        indexes.entry(index.clone()).or_default().extend(documents);
        drop(indexes);
        Ok(kept(index))
    }

    async fn get(&self, index: &IndexName, id: &Id) -> Result<Option<Document>, Unserved> {
        self.on(index, |documents| {
            let json = documents.get(id)?.clone().into_bytes();
            Document::read(id.clone(), json)
        })
    }

    async fn remove(&self, index: &IndexName, ids: Vec<Id>) -> Result<Kept, Unserved> {
        self.on(index, |documents| {
            documents.retain(|id, _| !ids.contains(id));
        })?;
        Ok(kept(index))
    }

    async fn drop_index(&self, index: &IndexName) -> Result<(), Unserved> {
        let dropped = self.0.lock().unwrap().remove(index);
        dropped
            .map(drop)
            .ok_or_else(|| Unserved::NoIndex(index.clone()))
    }

    async fn search(&self, index: &IndexName, search: Search) -> Result<Vec<Hit>, Unserved> {
        self.on(index, |documents| {
            documents
                .iter()
                .filter(|(_, json)| json.contains(search.query()))
                .take(search.limit().into())
                .filter_map(|(id, json)| {
                    let document = Document::read(id.clone(), json.clone().into_bytes())?;
                    Some(Hit::new(document, search.query().to_owned(), 0.5))
                })
                .collect()
        })
    }
}

/// A server of an empty shelf.
struct Served(SocketAddr);

/// An answer: its status, its content type and its body.
type Told = (u16, Option<String>, String);

impl Served {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(tokio::spawn(serve(listener, Arc::new(Memory::default()))));
        Self(addr)
    }

    /// The answer to `asked`, a method and a path, with `headers` and `body`.
    async fn told(&self, asked: &str, headers: &str, body: &str) -> Told {
        let mut stream = TcpStream::connect(self.0).await.unwrap();
        let length = body.len();
        let request = format!(
            "{asked} HTTP/1.1\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let _read = stream.read_to_string(&mut answer).await.unwrap();
        let (head, told) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let kind = head
            .lines()
            .find_map(|line| line.strip_prefix("content-type: "));
        (status, kind.map(str::to_owned), told.to_owned())
    }

    /// The status and the JSON it answers `asked` with.
    async fn ask(&self, asked: &str, body: &str) -> (u16, Value) {
        let (status, kind, body) = self.told(asked, "host: localhost:7700\r\n", body).await;
        let expected = match status {
            204 => None,
            _ if body.is_empty() => None,
            200 | 202 => Some("application/json"),
            _ => Some("application/problem+json"),
        };
        assert_eq!(kind.as_deref(), expected, "{asked}: {body}");
        let json = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&body).unwrap()
        };
        (status, json)
    }

    /// The status it answers `asked` with, and why.
    async fn refused(&self, asked: &str, body: &str) -> (u16, String) {
        let (status, problem) = self.ask(asked, body).await;
        assert_eq!(problem["status"], status, "{problem}");
        assert!(problem["title"].is_string(), "{problem}");
        (status, problem["detail"].as_str().unwrap().to_owned())
    }
}

#[tokio::test]
async fn documents_are_put_and_found() {
    let served = Served::new().await;
    assert_eq!(
        served.ask("GET /health", "").await,
        (200, json!({"status": "ok"}))
    );
    assert_eq!(
        served.ask("GET /indexes", "").await,
        (200, json!({"indexes": []}))
    );
    let shirts = r#"[{"id": "a1", "name": "linen shirt"}, {"name": "cap", "id": 7}]"#;
    assert_eq!(
        served.ask("POST /indexes/goods/documents", shirts).await,
        (200, json!({"stored": 2}))
    );
    assert_eq!(
        served.ask("GET /indexes", "").await,
        (200, json!({"indexes": [{"name": "goods"}]}))
    );
    let shirt = json!({"id": "a1", "name": "linen shirt"});
    let hit = json!({"id": "a1", "score": 0.5, "text": "linen", "document": shirt});
    assert_eq!(
        served
            .ask("POST /indexes/goods/search", r#"{"q": "linen"}"#)
            .await,
        (200, json!({"hits": [hit]}))
    );
    let few = r#"{"q": "name", "limit": 1}"#;
    let (_, found) = served.ask("POST /indexes/goods/search", few).await;
    assert_eq!(found["hits"].as_array().unwrap().len(), 1);
    for (id, count) in (0..).zip(1..=30) {
        let one = format!(r#"{{"id": {id}, "of": "tea"}}"#);
        let _stored = served.ask("POST /indexes/teas/documents", &one).await;
        let (_, some) = served
            .ask("POST /indexes/teas/search", r#"{"q": "tea"}"#)
            .await;
        let most = usize::from(Search::DEFAULT_LIMIT);
        assert_eq!(some["hits"].as_array().unwrap().len(), most.min(count));
    }
}

#[tokio::test]
async fn a_whole_number_is_an_id() {
    let served = Served::new().await;
    for id in ["-7", "18446744073709551615"] {
        let one = format!(r#"{{"id": {id}}}"#);
        let stored = served.ask("POST /indexes/goods/documents", &one).await;
        assert_eq!(stored, (200, json!({"stored": 1})), "{id}");
        let asked = format!("GET /indexes/goods/documents/{id}");
        assert_eq!(served.told(&asked, "", "").await.2, one);
    }
}

#[tokio::test]
async fn a_document_comes_back_to_the_letter() {
    let served = Served::new().await;
    let priced = r#"{"z": 1.10, "id": "a/b c", "a": 12345678901234567890123}"#;
    let _stored = served.ask("POST /indexes/goods/documents", priced).await;
    let (status, _, body) = served
        .told("GET /indexes/goods/documents/a%2Fb%20c", "", "")
        .await;
    assert_eq!((status, body.as_str()), (200, priced));
}

#[tokio::test]
async fn a_body_holds_one_document_or_one_a_line() {
    let served = Served::new().await;
    for (body, count) in [
        (r#"{"id": 1}"#, 1),
        ("{\"id\": 1}\n{\"id\": 2}\n", 2),
        (" [{\"id\": 3}]", 1),
    ] {
        let stored = served.ask("POST /indexes/goods/documents", body).await;
        assert_eq!(stored, (200, json!({ "stored": count })), "{body}");
    }
}

#[tokio::test]
async fn documents_and_indexes_are_removed() {
    let served = Served::new().await;
    let four = r#"[{"id": 1}, {"id": "2"}, {"id": 3}, {"id": "delete"}]"#;
    let _stored = served.ask("POST /indexes/goods/documents", four).await;
    let gone = (204, Value::Null);
    let one = "DELETE /indexes/goods/documents/1";
    assert_eq!(served.ask(one, "").await, gone);
    assert_eq!(served.ask(one, "").await, gone, "again");
    let some = "POST /indexes/goods/documents/delete";
    assert_eq!(served.ask(some, r#"{"ids": [2, "3"]}"#).await, gone);
    for (id, status) in [("1", 404), ("2", 404), ("3", 404), ("delete", 200)] {
        let asked = format!("GET /indexes/goods/documents/{id}");
        assert_eq!(served.ask(&asked, "").await.0, status, "{id}");
    }
    assert_eq!(
        served.refused("GET /indexes/goods/documents/1", "").await,
        (404, "goods has no document 1".to_owned())
    );
    assert_eq!(served.ask("DELETE /indexes/goods", "").await, gone);
    assert_eq!(
        served.refused("DELETE /indexes/goods", "").await,
        (404, "there is no index goods".to_owned())
    );
}

#[tokio::test]
async fn what_is_indexed_later_is_accepted() {
    let served = Served::new().await;
    let put = "POST /indexes/later/documents";
    assert_eq!(
        served.ask(put, r#"{"id": 1}"#).await,
        (202, json!({"stored": 1}))
    );
    let asked = "DELETE /indexes/later/documents/1";
    assert_eq!(served.ask(asked, "").await, (202, Value::Null));
}

#[tokio::test]
async fn what_the_database_cannot_do_is_told() {
    let served = Served::new().await;
    for (index, status) in [("busy", 503), ("unsure", 504), ("broken", 500)] {
        let put = format!("POST /indexes/{index}/documents");
        assert_eq!(
            served.refused(&put, r#"{"id": 1}"#).await.0,
            status,
            "{index}"
        );
    }
}

#[tokio::test]
async fn a_bad_request_is_told_what_is_wrong() {
    let served = Served::new().await;
    let long = format!(r#"{{"id": "{}"}}"#, "x".repeat(Id::MOST + 1));
    let put = "POST /indexes/goods/documents";
    let search = "POST /indexes/goods/search";
    for (asked, body, status, why) in [
        (put, "", 400, "the body holds no document"),
        (put, "[]", 400, "the body holds no document"),
        (put, "{\"id\": 1", 400, "the body is not JSON"),
        (
            put,
            "[{\"id\": 1}, 2]",
            400,
            "document 2 is not a JSON object",
        ),
        (put, "{\"id\": 1} {}", 400, "document 2 has no id"),
        (put, "{\"id\": 1.5}", 400, "document 1: an id is"),
        (put, "{\"id\": \"\"}", 400, "document 1: an id is"),
        (put, "{\"id\": \"a\\nb\"}", 400, "document 1: an id is"),
        (put, &long, 400, "document 1: an id is"),
        (
            "POST /indexes/Goods/documents",
            "{\"id\": 1}",
            400,
            "an index name is",
        ),
        ("GET /indexes/goods/documents/%FF", "", 400, "an id is"),
        (
            search,
            "{}",
            400,
            "the body does not read: missing field `q`",
        ),
        (
            search,
            "{\"q\": \"a\", \"limits\": 1}",
            400,
            "the body does not read: unknown field",
        ),
        (
            search,
            "{\"q\": \"a\", \"limit\": 0}",
            400,
            "limit is 1 to 100",
        ),
        (
            search,
            "{\"q\": \"a\", \"limit\": 101}",
            400,
            "limit is 1 to 100",
        ),
        (
            search,
            "{\"q\": \"a\", \"limit\": 100}",
            404,
            "there is no index goods",
        ),
        (
            "POST /indexes/goods/documents/delete",
            "[1]",
            400,
            "the body does not read",
        ),
        (
            "GET /indexes/goods/search",
            "",
            405,
            "this path does not take this method",
        ),
        (
            "PUT /indexes/goods/documents/1",
            "",
            405,
            "this path does not take",
        ),
        ("GET /", "", 404, "there is nothing at this path"),
        (
            "GET /indexes/goods/more",
            "",
            404,
            "there is nothing at this path",
        ),
    ] {
        let (told, detail) = served.refused(asked, body).await;
        assert_eq!(told, status, "{asked} {body}: {detail}");
        assert!(detail.starts_with(why), "{asked} {body}: {detail}");
    }
}

#[tokio::test]
async fn an_id_is_as_long_as_it_may_be() {
    let served = Served::new().await;
    let longest = format!(r#"{{"id": "{}"}}"#, "x".repeat(Id::MOST));
    let put = served.ask("POST /indexes/goods/documents", &longest).await;
    assert_eq!(put, (200, json!({"stored": 1})));
}

#[tokio::test]
async fn web_pages_are_turned_away() {
    let served = Served::new().await;
    for (headers, status) in [
        ("", 200),
        ("host: localhost\r\n", 200),
        ("host: LocalHost:7700\r\n", 200),
        ("host: 127.0.0.1:7700\r\n", 200),
        ("host: [::1]:7700\r\n", 200),
        ("host: shop.example\r\n", 403),
        ("host: 192.0.2.1\r\n", 403),
        ("host: a b\r\n", 403),
        ("host: localhost\r\norigin: http://localhost\r\n", 403),
        ("host: localhost\r\norigin: null\r\n", 403),
    ] {
        let (told, _, body) = served.told("GET /health", headers, "").await;
        assert_eq!(told, status, "{headers}: {body}");
    }
}
