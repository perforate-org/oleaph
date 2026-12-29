//! What a server that asks for keys answers, and to whom.

use std::sync::Arc;

use oleaph_doors::senders::{Act, Senders};
use serde_json::{Value, json};

use super::{Memory, Served};
use crate::key::tests::narrowed;
use crate::{Access, Key};

const SEARCH: &str = "POST /indexes/goods/search";

fn first() -> Key {
    Key::of(([1; 8], [1; 32]))
}

/// A server that asks for keys.
struct Keyed(Served);

/// A server of `shelf` that the first key opens.
async fn keyed(shelf: &Arc<Memory>) -> Keyed {
    Keyed(Served::of(Arc::clone(shelf), Access::Keyed(first())).await)
}

impl Keyed {
    /// The answer to `asked` with `body` from a page elsewhere that shows
    /// `key`.
    async fn shown(&self, key: &str, asked: &str, body: &str) -> (u16, Value) {
        let headers = format!(
            "host: search.example\r\norigin: https://shop.example\r\nauthorization: Bearer {key}\r\n"
        );
        let (status, _, told) = self.0.told(asked, &headers, body).await;
        (status, serde_json::from_str(&told).unwrap_or_default())
    }

    /// A key of `terms`, made with the first, and its id.
    async fn made(&self, terms: Value) -> (String, String) {
        let first = first().to_string();
        let (status, made) = self.shown(&first, "POST /keys", &terms.to_string()).await;
        assert_eq!(status, 201, "{made}");
        let text = |name: &str| made[name].as_str().unwrap().to_owned();
        (text("key"), text("id"))
    }
}

/// Two indexes with two documents each.
async fn stocked() -> (Arc<Memory>, Keyed) {
    let shelf = Arc::default();
    let served = keyed(&shelf).await;
    let goods = r#"[{"id": 1, "of": "a", "to": "x"}, {"id": 2, "of": "b", "to": "x"}, {"id": 3, "of": "a", "to": "y"}]"#;
    for index in ["goods", "drafts"] {
        let put = format!("POST /indexes/{index}/documents");
        let first = first().to_string();
        assert_eq!(served.shown(&first, &put, goods).await.0, 200);
    }
    (shelf, served)
}

//= docs/search-engine.md#keys
//# has it ask everyone for a key instead
//= docs/protection.md#who-asks-too-often
//# and so is a key, a token or a password that does not hold
#[tokio::test]
async fn nobody_is_answered_without_a_key_that_holds() {
    let (_, served) = stocked().await;
    let of_none = Key::of(([1; 8], [2; 32])).to_string();
    let of_no_id = Key::of(([2; 8], [1; 32])).to_string();
    for headers in [
        String::new(),
        "authorization: Basic YTpi\r\n".to_owned(),
        "authorization: Bearer ols_\r\n".to_owned(),
        format!("authorization: Bearer {of_none}\r\n"),
        format!("authorization: Bearer {of_no_id}\r\n"),
    ] {
        let failures = || Senders::here().tally(Act::Failure).all();
        let before = failures();
        let headers = format!("host: localhost\r\n{headers}");
        for asked in ["GET /indexes", SEARCH, "GET /keys", "GET /nothing"] {
            assert_eq!(served.0.told(asked, &headers, "").await.0, 401, "{headers}");
        }
        let shows_some = headers.contains("Bearer");
        assert!(!shows_some || failures() >= before + 4, "{headers}");
        let health = served.0.told("GET /health", &headers, "").await;
        assert_eq!(health.0, 200, "it takes no key");
    }
}

#[tokio::test]
async fn a_key_does_what_it_was_made_for() {
    let (_, served) = stocked().await;
    let all = [
        (SEARCH, "{}"),
        ("POST /indexes/drafts/search", "{}"),
        ("POST /indexes/goods/documents", r#"{"id": 1}"#),
        ("GET /indexes/goods/documents/1", ""),
        ("DELETE /indexes/goods/documents/1", ""),
        ("GET /keys", ""),
        ("GET /sources", ""),
        ("DELETE /indexes/goods", ""),
    ];
    for (terms, statuses) in [
        (
            json!({"rights": ["search"], "indexes": ["goo*"]}),
            [200, 403, 403, 403, 403, 403, 403, 403],
        ),
        (
            json!({"rights": ["documents"]}),
            [403, 403, 200, 200, 204, 403, 403, 403],
        ),
        (
            json!({"rights": ["documents", "search"], "indexes": ["goods"]}),
            [200, 403, 200, 200, 204, 403, 403, 403],
        ),
        (
            json!({"rights": ["admin"]}),
            [200, 200, 200, 200, 204, 200, 200, 204],
        ),
    ] {
        let (key, _) = served.made(terms.clone()).await;
        for ((asked, body), expected) in all.into_iter().zip(statuses) {
            let (status, told) = served.shown(&key, asked, body).await;
            assert_eq!(status, expected, "{terms} {asked}: {told}");
        }
    }
}

#[tokio::test]
async fn a_key_sees_the_indexes_it_is_for() {
    let (_, served) = stocked().await;
    let (key, _) = served
        .made(json!({"rights": ["search"], "indexes": ["d*", "e"]}))
        .await;
    let drafts = json!({"indexes": [{"name": "drafts"}]});
    assert_eq!(served.shown(&key, "GET /indexes", "").await, (200, drafts));
    let less = narrowed(&key, r#"{"indexes": ["goods"]}"#);
    let none = json!({"indexes": []});
    assert_eq!(served.shown(&less, "GET /indexes", "").await, (200, none));
    assert_eq!(served.shown(&less, SEARCH, "{}").await.0, 403);
}

//= docs/search-engine.md#keys
//# A narrowed key only searches, and ends with the key it was made from.
#[tokio::test]
async fn a_narrowed_key_finds_what_its_filters_let_it() {
    let (_, served) = stocked().await;
    let (key, _) = served
        .made(json!({"rights": ["search", "documents"]}))
        .await;
    let once = narrowed(&key, r#"{"filter": "of = 'a'"}"#);
    let twice = narrowed(&once, r#"{"filter": "to = 'x'"}"#);
    let either = r#"{"filter": "id = 1 OR id = 2 OR id = 3"}"#;
    for (some, body, total) in [
        (&key, "{}", 3),
        (&once, "{}", 2),
        (&once, either, 2),
        (&twice, "{}", 1),
        (&twice, either, 1),
        (&twice, r#"{"filter": "of = 'b'"}"#, 0),
    ] {
        let (status, found) = served.shown(some, SEARCH, body).await;
        assert_eq!((status, &found["total"]), (200, &json!(total)), "{body}");
    }
    let both = json!({"searches": [{"index": "goods"}, {"index": "drafts"}]}).to_string();
    let (_, found) = served.shown(&twice, "POST /search", &both).await;
    let totals = [&found["results"][0]["total"], &found["results"][1]["total"]];
    assert_eq!(totals, [&json!(1), &json!(1)]);
    let confined = narrowed(&key, r#"{"indexes": ["goods"]}"#);
    assert_eq!(served.shown(&confined, "POST /search", &both).await.0, 403);
    let get = "GET /indexes/goods/documents/1";
    assert_eq!(served.shown(&key, get, "").await.0, 200);
    assert_eq!(
        served.shown(&once, get, "").await.0,
        403,
        "it only searches"
    );

    let broken = narrowed(&key, r#"{"filter": "of ="}"#);
    let (status, told) = served.shown(&broken, SEARCH, "{}").await;
    assert_eq!(status, 403, "{told}");
    let ended = narrowed(&key, r#"{"expires": 2}"#);
    assert_eq!(served.shown(&ended, SEARCH, "{}").await.0, 401);
}

//= docs/search-engine.md#keys
//# The answer shows the key once; the server keeps only a hash of it.
#[tokio::test]
async fn a_key_is_told_once_and_holds_until_it_is_removed() {
    let (shelf, served) = stocked().await;
    let own = format!("DELETE /keys/{}", first().id());
    let first = first().to_string();
    let terms = json!({"name": "shop", "rights": ["search"], "expires": 9_000_000_000_u64});
    let (key, id) = served.made(terms).await;
    let listed = json!({"keys": [{
        "id": id, "name": "shop", "rights": ["search"], "indexes": ["*"],
        "expires": 9_000_000_000_u64,
    }]});
    assert_eq!(served.shown(&first, "GET /keys", "").await, (200, listed));

    let again = keyed(&shelf).await;
    assert_eq!(again.shown(&key, SEARCH, "{}").await.0, 200, "it is kept");
    let less = narrowed(&key, "{}");
    assert_eq!(again.shown(&less, SEARCH, "{}").await.0, 200);
    let delete = format!("DELETE /keys/{id}");
    assert_eq!(again.shown(&first, &delete, "").await.0, 204);
    for ended in [&key, &less] {
        assert_eq!(again.shown(ended, SEARCH, "{}").await.0, 401);
    }
    assert_eq!(again.shown(&first, &delete, "").await.0, 404);
    assert_eq!(
        again.shown(&first, &own, "").await.0,
        404,
        "nor is the first"
    );
    let last = keyed(&shelf).await;
    assert_eq!(
        last.shown(&key, SEARCH, "{}").await.0,
        401,
        "it stays removed"
    );
}

#[tokio::test]
async fn a_key_is_made_of_terms_that_mean_something() {
    let (_, served) = stocked().await;
    let first = first().to_string();
    for terms in [
        json!({}),
        json!({"rights": []}),
        json!({"rights": ["write"]}),
        json!({"rights": ["admin"], "indexes": ["goods"]}),
        json!({"rights": ["search"], "indexes": ["Goods"]}),
        json!({"rights": ["search"], "until": 5}),
    ] {
        let (status, _) = served.shown(&first, "POST /keys", &terms.to_string()).await;
        assert_eq!(status, 400, "{terms}");
    }
    for (asked, expected) in [
        ("PUT /keys", 405),
        ("GET /keys/x", 405),
        ("DELETE /keys/x", 404),
    ] {
        assert_eq!(served.shown(&first, asked, "").await.0, expected, "{asked}");
    }
    let local = Served::new().await;
    let refused = local.refused("GET /keys", "").await;
    assert_eq!(refused, (404, "this server asks for no keys".to_owned()));
}

#[tokio::test]
async fn a_page_of_any_origin_may_ask_a_server_with_keys() {
    let head = async |served: &Served, asked: &str| {
        let page = "host: search.example\r\norigin: https://shop.example\r\n";
        served.head(asked, page).await.to_ascii_lowercase()
    };
    let served = keyed(&Arc::default()).await;
    let asked = head(&served.0, "OPTIONS /indexes/goods/search").await;
    assert!(asked.starts_with("http/1.1 204"), "{asked}");
    for line in [
        "access-control-allow-origin: *",
        "access-control-allow-methods: get, post, delete",
        "access-control-allow-headers: authorization, content-type",
        "access-control-max-age: 86400",
    ] {
        assert!(asked.contains(line), "{asked}");
    }
    let refused = head(&served.0, "GET /indexes").await;
    assert!(refused.starts_with("http/1.1 401"), "{refused}");
    assert!(refused.contains("www-authenticate: bearer"), "{refused}");
    assert!(
        refused.contains("access-control-allow-origin: *"),
        "{refused}"
    );

    let local = Served::new().await;
    for either in ["OPTIONS /indexes", "GET /indexes"] {
        let told = head(&local, either).await;
        assert!(told.starts_with("http/1.1 403"), "{told}");
        assert!(!told.contains("access-control"), "{told}");
        assert!(!told.contains("www-authenticate"), "{told}");
    }
}
