//! The entry point as a client meets it, over a shelf in memory.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_index::{Encoder, Index};
use oleaph_storage::Version;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::searching::DEFAULT_LIMIT;
use super::{
    Access, Document, Found, Grant, Hit, Id, IndexName, Kept, KeyId, Query, Server, Shelf, Sourced,
    Unserved,
};

mod keys;

/// Documents in memory, which each search indexes anew. Its index `later` takes documents in later.
#[derive(Default)]
struct Memory {
    indexes: Mutex<BTreeMap<IndexName, BTreeMap<Id, String>>>,
    grants: Mutex<BTreeMap<KeyId, String>>,
}

impl Memory {
    fn on<T>(
        &self,
        index: &IndexName,
        read: impl FnOnce(&mut BTreeMap<Id, String>) -> T,
    ) -> Result<T, Unserved> {
        let mut indexes = self.indexes.lock().unwrap_or_else(PoisonError::into_inner);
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
        Ok(self.indexes.lock().unwrap().keys().cloned().collect())
    }

    async fn put(&self, index: &IndexName, documents: Vec<Document>) -> Result<Kept, Unserved> {
        let failing = [
            ("busy", Unserved::Unavailable),
            ("unsure", Unserved::Uncertain),
            ("broken", Unserved::Failed("no disk".to_owned())),
            ("copied", Unserved::Sourced(index.clone())),
        ];
        for (name, unserved) in failing {
            if index.as_str() == name {
                return Err(unserved);
            }
        }
        let documents = documents
            .iter()
            .map(|document| (document.id().clone(), document.as_json().to_owned()));
        let mut indexes = self.indexes.lock().unwrap();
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
        let dropped = self.indexes.lock().unwrap().remove(index);
        dropped
            .map(drop)
            .ok_or_else(|| Unserved::NoIndex(index.clone()))
    }

    async fn sources(&self) -> Result<Vec<Sourced>, Unserved> {
        let told = json!({"state": "following"}).as_object().unwrap().clone();
        Ok(vec![Sourced::new(&"copied".parse().unwrap(), told)])
    }

    async fn search(&self, index: &IndexName, query: Query) -> Result<Found, Unserved> {
        let documents = self.on(index, |documents| documents.clone())?;
        let searched = Index::new(Encoder::Lexical);
        let taken = documents.iter().map(|(id, json)| {
            let key = id.as_str().as_bytes().to_vec();
            (key, Some(json.clone().into_bytes()))
        });
        let _applied = searched.apply(Version::new(1), taken).unwrap();
        let found = searched.find(&query, None).unwrap();
        let hits = found.hits().iter().map(|hit| {
            let id: Id = std::str::from_utf8(hit.key()).unwrap().parse().unwrap();
            let json = documents[&id].clone().into_bytes();
            let score = (hit.score() > 0).then_some(0.5);
            Hit::new(
                Document::read(id, json).unwrap(),
                hit.text().to_owned(),
                score,
            )
        });
        Ok(Found::new(
            hits.collect(),
            (found.total(), found.facets().to_vec()),
            found.words().clone(),
        ))
    }

    async fn grants(&self) -> Result<Vec<Grant>, Unserved> {
        let grants = self.grants.lock().unwrap().clone();
        let read = |(id, json): (KeyId, String)| Grant::read(id, json.as_bytes()).unwrap();
        Ok(grants.into_iter().map(read).collect())
    }

    async fn keep(&self, grant: &Grant) -> Result<(), Unserved> {
        let kept = (grant.id().clone(), grant.to_json());
        self.grants.lock().unwrap().extend([kept]);
        Ok(())
    }

    async fn forget(&self, id: &KeyId) -> Result<(), Unserved> {
        let _grant = self.grants.lock().unwrap().remove(id);
        Ok(())
    }
}

/// A server.
struct Served(SocketAddr);

/// An answer: its status, its content type and its body.
type Told = (u16, Option<String>, String);

impl Served {
    async fn new() -> Self {
        Self::of(Arc::default(), Access::Local).await
    }

    /// One of `shelf`, which answers whom `access` says.
    async fn of(shelf: Arc<Memory>, access: Access) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = Server::open(shelf, &access).await.unwrap();
        drop(tokio::spawn(server.serve(listener)));
        Self(addr)
    }

    /// The head and the body of the answer to `asked`, a method and a path,
    /// with `headers` and `body`.
    async fn sent(&self, asked: &str, headers: &str, body: &str) -> (String, String) {
        let mut stream = TcpStream::connect(self.0).await.unwrap();
        let length = body.len();
        let request = format!(
            "{asked} HTTP/1.1\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let _read = stream.read_to_string(&mut answer).await.unwrap();
        let (head, told) = answer.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), told.to_owned())
    }

    /// The head of the answer to `asked` with `headers`.
    async fn head(&self, asked: &str, headers: &str) -> String {
        self.sent(asked, headers, "").await.0
    }

    /// The answer to `asked` with `headers` and `body`.
    async fn told(&self, asked: &str, headers: &str, body: &str) -> Told {
        let (head, told) = self.sent(asked, headers, body).await;
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let kind = head
            .lines()
            .find_map(|line| line.strip_prefix("content-type: "));
        (status, kind.map(str::to_owned), told)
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

//= docs/search-engine.md#oleaph-search-on-its-own
//# takes the place of the one that had the same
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
    let hit = json!({"id": "a1", "score": 0.5, "text": "a1\nlinen shirt", "document": shirt});
    assert_eq!(
        served
            .ask("POST /indexes/goods/search", r#"{"q": "linen"}"#)
            .await,
        (200, json!({"hits": [hit], "total": 1}))
    );
    let few = r#"{"limit": 1}"#;
    let (_, found) = served.ask("POST /indexes/goods/search", few).await;
    assert_eq!(found["hits"].as_array().unwrap().len(), 1);
    assert_eq!(found["total"], 2);
    for (id, count) in (0..).zip(1..=30) {
        let one = format!(r#"{{"id": {id}, "of": "tea"}}"#);
        let _stored = served.ask("POST /indexes/teas/documents", &one).await;
        let (_, some) = served
            .ask("POST /indexes/teas/search", r#"{"q": "tea"}"#)
            .await;
        let most = DEFAULT_LIMIT;
        assert_eq!(some["hits"].as_array().unwrap().len(), most.min(count));
        assert_eq!(some["total"], count);
    }
}

#[tokio::test]
async fn what_is_found_is_filtered_put_in_order_and_counted() {
    let served = Served::new().await;
    let goods = json!([
        {"id": "a", "name": "linen shirt", "price": 9800, "brand": "foo"},
        {"id": "b", "name": "wool shirt", "price": 19800, "brand": "bar"},
        {"id": "c", "name": "silk shirt", "price": 29800, "brand": "foo"},
        {"id": "d", "name": "denim shirt", "price": 7800, "brand": "foo", "sale:price": 1},
        {"id": "e", "name": "red cap", "price": 100, "brand": "cap"},
    ]);
    let _stored = served
        .ask("POST /indexes/goods/documents", &goods.to_string())
        .await;
    let search = json!({
        "q": "shirt", "filter": "price < 20000", "sort": ["price:desc"],
        "limit": 1, "offset": 1, "facets": ["price", "brand"], "facet_limit": 1,
    });
    let found = served
        .ask("POST /indexes/goods/search", &search.to_string())
        .await;
    let hit = json!({"id": "a", "text": "foo\na\nlinen shirt", "document": goods[0]});
    let facets = json!({
        "brand": {"values": [{"value": "foo", "count": 2}], "distinct": 2},
        "price": {
            "values": [{"value": 7800, "count": 1}],
            "distinct": 3, "min": 7800, "max": 19800,
        },
    });
    let expected = json!({"hits": [hit], "total": 3, "facets": facets});
    assert_eq!(found, (200, expected));
    for (sort, first) in [
        ("price:asc", "e"),
        ("sale:price:asc", "d"),
        ("brand:desc", "a"),
    ] {
        let sorted = json!({"sort": [sort], "limit": 1}).to_string();
        let (_, answer) = served.ask("POST /indexes/goods/search", &sorted).await;
        assert_eq!(answer["hits"][0]["id"], first, "{sort}");
        assert_eq!(answer["total"], 5);
    }
    let counted = served.ask("POST /indexes/goods/search", r#"{"limit": 0}"#);
    assert_eq!(counted.await, (200, json!({"hits": [], "total": 5})));
}

#[tokio::test]
async fn what_is_found_is_shown_with_its_words_marked() {
    let served = Served::new().await;
    let long = format!(
        "{}Woven of linen. {}",
        "Soft. ".repeat(9),
        "Cool. ".repeat(9)
    );
    let shirt = json!({
        "id": 1, "name": "Shirts & <linen>", "tags": ["linen", "white"], "body": long,
    });
    let stored = served
        .ask("POST /indexes/goods/documents", &shirt.to_string())
        .await;
    assert_eq!(stored.0, 200);
    let search = "POST /indexes/goods/search";
    let asked = json!({
        "q": "linen shirt", "highlight": ["name", "tags", "none"],
        "snippet": ["body", "name"], "snippet_length": 20,
    });
    let (status, found) = served.ask(search, &asked.to_string()).await;
    assert_eq!(status, 200, "{found}");
    let name = "<mark>Shirts</mark> &amp; &lt;<mark>linen</mark>&gt;";
    let hit = &found["hits"][0];
    assert_eq!(
        hit["highlight"],
        json!({"name": name, "tags": ["<mark>linen</mark>", "white"]})
    );
    let body = "…of <mark>linen</mark>. Cool.…";
    assert_eq!(hit["snippet"], json!({"name": name, "body": body}));
    let phrase = json!({"q": "\"of linen\"", "highlight": ["body"]}).to_string();
    let (_, phrased) = served.ask(search, &phrase).await;
    let marked = phrased["hits"][0]["highlight"]["body"].as_str().unwrap();
    assert!(marked.contains(" <mark>of linen</mark>. "), "{marked}");
    let (_, none) = served.ask(search, r#"{"q": "\"linen woven\""}"#).await;
    assert_eq!(none, json!({"hits": [], "total": 0}));
    let (_, answer) = served.ask(search, r#"{"q": "linen"}"#).await;
    let plain = answer["hits"][0].as_object().unwrap();
    assert!(!plain.contains_key("highlight") && !plain.contains_key("snippet"));
}

#[tokio::test]
async fn what_is_left_out_of_a_search_is_enough_of_it() {
    let served = Served::new().await;
    let far = "and so on ".repeat(100);
    let put: Vec<_> = (0..3)
        .map(|of| json!({"id": of, "of": of, "text": format!("linen {far}")}))
        .collect();
    let put = Value::from(put).to_string();
    let _stored = served.ask("POST /indexes/goods/documents", &put).await;
    let search = r#"{"q": "linen", "facets": ["of"], "snippet": ["text"]}"#;
    let (_, found) = served.ask("POST /indexes/goods/search", search).await;
    let values = found["facets"]["of"]["values"].as_array().unwrap();
    assert_eq!(values.len(), 3);
    let excerpt = found["hits"][0]["snippet"]["text"].as_str().unwrap();
    assert!((100..=200).contains(&excerpt.chars().count()), "{excerpt}");
}

//= docs/search-engine.md#what-a-search-can-ask
//# A request may hold several searches, 50 at most, which are answered
//# together
#[tokio::test]
async fn several_searches_are_answered_together() {
    let served = Served::new().await;
    for (index, body) in [
        (
            "goods",
            r#"{"id": 1, "of": "tea", "to": {"whom": "a cat"}}"#,
        ),
        (
            "drafts",
            r#"[{"id": 2, "of": "tea"}, {"id": 3, "of": "tea"}]"#,
        ),
    ] {
        let put = format!("POST /indexes/{index}/documents");
        assert_eq!(served.ask(&put, body).await.0, 200);
    }
    let shown = json!({"index": "goods", "q": "tea cat", "highlight": ["*"], "snippet": ["*"]});
    let searches = json!({"searches": [{"index": "drafts", "limit": 0}, shown]});
    let (status, answer) = served.ask("POST /search", &searches.to_string()).await;
    assert_eq!(status, 200, "{answer}");
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0], json!({"hits": [], "total": 2}));
    let marked = json!({"of": "<mark>tea</mark>", "to.whom": "a <mark>cat</mark>"});
    let hit = &results[1]["hits"][0];
    assert_eq!((&hit["highlight"], &hit["snippet"]), (&marked, &marked));

    let one = json!({"index": "goods"});
    for (wanted, expected) in [
        (json!([]), 200),
        (json!(vec![&one; 50]), 200),
        (json!(vec![&one; 51]), 400),
        (json!([{"q": "tea"}]), 400),
        (json!([{"index": 3}]), 400),
        (json!([{"index": "goods", "p": "tea"}]), 400),
        (json!([one, {"index": "none"}]), 404),
    ] {
        let body = json!({ "searches": wanted }).to_string();
        assert_eq!(
            served.ask("POST /search", &body).await.0,
            expected,
            "{body}"
        );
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

//= docs/search-engine.md#oleaph-search-on-its-own
//# After `200`, searches find the documents already. After `202` they are
//# stored, and found a little later.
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
    for (index, status) in [
        ("busy", 503),
        ("unsure", 504),
        ("broken", 500),
        ("copied", 409),
    ] {
        let put = format!("POST /indexes/{index}/documents");
        assert_eq!(
            served.refused(&put, r#"{"id": 1}"#).await.0,
            status,
            "{index}"
        );
    }
}

#[tokio::test]
async fn what_is_told_of_sources_is_shown() {
    let served = Served::new().await;
    let sources = json!({"sources": [{"index": "copied", "state": "following"}]});
    assert_eq!(served.ask("GET /sources", "").await, (200, sources));
    assert_eq!(served.refused("POST /sources", "").await.0, 405);
}

/// Asks each of `cases`, a request and its body, and expects its status and
/// what its detail starts with.
async fn each_refused(cases: &[(&str, &str, u16, &str)]) {
    let served = Served::new().await;
    for &(asked, body, status, why) in cases {
        let (told, detail) = served.refused(asked, body).await;
        assert_eq!(told, status, "{asked} {body}: {detail}");
        assert!(detail.starts_with(why), "{asked} {body}: {detail}");
    }
}

#[tokio::test]
async fn a_bad_request_is_told_what_is_wrong() {
    let long = format!(r#"{{"id": "{}"}}"#, "x".repeat(Id::MOST + 1));
    let put = "POST /indexes/goods/documents";
    each_refused(&[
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
    ])
    .await;
}

//= docs/search-engine.md#what-a-search-can-ask
//# A request may hold several searches, 50 at most, which are answered
//# together
#[tokio::test]
async fn a_search_asks_for_so_much_and_no_more() {
    let many = |field: &str, value: &str, many| json!({ field: vec![value; many] }).to_string();
    let cases = [
        (
            json!({"q": "a", "limits": 1}).to_string(),
            "the body does not read: unknown field",
        ),
        (
            json!({"filter": "price <"}).to_string(),
            "filter, at character 8: a value is expected here",
        ),
        (
            json!({"sort": ["price"]}).to_string(),
            r#"sort holds fields with a direction, as price:asc or price:desc, not "price""#,
        ),
        (json!({"limit": 101}).to_string(), "limit is at most 100"),
        (
            json!({"offset": 9981}).to_string(),
            "offset and limit together are at most 10000",
        ),
        (many("sort", "price:asc", 9), "sort holds at most 8 fields"),
        (
            many("facets", "price", 33),
            "facets holds at most 32 fields",
        ),
        (
            json!({"facet_limit": 1001}).to_string(),
            "facet_limit is at most 1000",
        ),
        (
            many("highlight", "name", 33),
            "highlight and snippet hold at most 32 fields each",
        ),
        (
            many("snippet", "name", 33),
            "highlight and snippet hold at most 32 fields each",
        ),
        (
            json!({"snippet_length": 1001}).to_string(),
            "snippet_length is at most 1000",
        ),
    ];
    let search = "POST /indexes/goods/search";
    let cases = cases
        .each_ref()
        .map(|(body, why)| (search, body.as_str(), 400, *why));
    each_refused(&cases).await;
    let most = [
        json!({"offset": 9900, "limit": 100}).to_string(),
        many("sort", "price:asc", 8),
        many("facets", "price", 32),
        json!({"facet_limit": 1000}).to_string(),
        many("highlight", "name", 32),
        many("snippet", "name", 32),
        json!({"snippet_length": 1000}).to_string(),
    ];
    let most = most
        .each_ref()
        .map(|body| (search, body.as_str(), 404, "there is no index goods"));
    each_refused(&most).await;
}

#[tokio::test]
async fn an_id_is_as_long_as_it_may_be() {
    let served = Served::new().await;
    let longest = format!(r#"{{"id": "{}"}}"#, "x".repeat(Id::MOST));
    let put = served.ask("POST /indexes/goods/documents", &longest).await;
    assert_eq!(put, (200, json!({"stored": 1})));
}

//= docs/search-engine.md#keys
//# Without keys, the server answers only programs on its own machine.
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
