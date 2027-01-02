use oleaph_storage::{Method, Request};
use serde_json::{Value, json};

use super::{BadModels, Models, Routed};

const LISTS: &str = "
    # on our own machine
    qwen3-8b http://10.0.0.5:8000/v1/

    claude https://api.example.com/v1 secret
";

fn models() -> Models {
    LISTS.parse().unwrap()
}

fn asking(path: &str, body: &Value) -> Request {
    let url = format!("http://models.internal{path}");
    Request::new(Method::Post, &url, 7).with_body(body.to_string().into_bytes())
}

/// What becomes of `request`.
fn routed(request: &Request) -> Routed {
    models().route(request, request.of_model().unwrap())
}

/// The URL that the server of `model` is asked at for `path`, and what headers
/// it is shown.
fn sent(path: &str, model: &str) -> (String, Vec<(String, String)>) {
    let body = json!({ "model": model, "stream": false });
    let own = ["Authorization", "X-Api-Key", "cookie", "Accept"];
    let own = own.map(|name| (name.into(), b"own".to_vec())).to_vec();
    let asked = asking(path, &body).with_headers(own);
    let Routed::To(server) = routed(&asked) else {
        panic!("{path}");
    };
    assert_eq!((server.method(), server.limit()), (Method::Post, 7));
    assert_eq!(server.body(), asked.body(), "as the app wrote it");
    let text = |(name, value): &(Box<str>, Vec<u8>)| {
        (name.to_string(), String::from_utf8(value.clone()).unwrap())
    };
    let headers = server.headers().iter().map(text);
    (server.url().to_owned(), headers.collect())
}

/// The status and the body with which the node answers `request` itself.
fn here(request: &Request) -> (u16, Value) {
    let Routed::Here(response) = routed(request) else {
        panic!("{request:?}");
    };
    let (status, headers, body) = response.into_parts();
    assert_eq!(
        headers,
        [("content-type".into(), b"application/json".to_vec())]
    );
    (status, serde_json::from_slice(&body).unwrap())
}

//= docs/apps.md#ask-a-model
//# The node finds the server by the `model` in the body, and sends it its key in place of the
//# app's.
#[test]
fn a_model_is_asked_at_its_server_with_the_key_of_the_node() {
    let asks = |path: &str, model, url: &str, key: Option<(&str, &str)>| {
        let accept = Some(("Accept", "own"));
        let headers = accept.into_iter().chain(key);
        let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(sent(path, model), (url.to_owned(), headers.collect()));
    };
    let own = "http://10.0.0.5:8000/v1/chat/completions";
    asks("/v1/chat/completions?beta=1", "qwen3-8b", own, None);
    for (path, key) in [
        ("/responses", ("authorization", "Bearer secret")),
        ("/completions", ("authorization", "Bearer secret")),
        ("/embeddings", ("authorization", "Bearer secret")),
        ("/messages", ("x-api-key", "secret")),
    ] {
        let url = format!("https://api.example.com/v1{path}");
        asks(&format!("/v1{path}"), "claude", &url, Some(key));
    }
    let told = format!("{:?}", models());
    assert!(
        told.contains("Key(..)") && !told.contains("secret"),
        "told nobody: {told}"
    );
}

#[test]
fn the_models_are_listed() {
    let list = Request::new(Method::Get, "http://models.internal/v1/models", 1);
    let (status, body) = here(&list);
    assert_eq!((status, &body["object"]), (200, &json!("list")));
    let names: Vec<_> = (0..3).map(|nth| &body["data"][nth]["id"]).collect();
    assert_eq!(names, [&json!("claude"), &json!("qwen3-8b"), &Value::Null]);
}

//= docs/apps.md#ask-a-model
//# Nothing else of the server is open to them.
#[test]
fn what_no_server_is_asked_is_answered_as_the_apis_do() {
    let chat = "/v1/chat/completions";
    let qwen = json!({ "model": "qwen3-8b" });
    let get = |path: &str| {
        let url = format!("http://models.internal{path}");
        Request::new(Method::Get, &url, 1).with_body(qwen.to_string().into_bytes())
    };
    let cases = [
        (
            asking(chat, &json!({ "model": "gpt" })),
            404,
            "model_not_found",
        ),
        (
            asking(chat, &json!({ "messages": [] })),
            400,
            "invalid_body",
        ),
        (asking(chat, &json!({ "model": 7 })), 400, "invalid_body"),
        // What would change the server is not for apps.
        (asking("/v1/load_lora_adapter", &qwen), 404, "not_found"),
        (asking("/v1/models", &qwen), 404, "not_found"),
        (asking("/chat/completions", &qwen), 404, "not_found"),
        (get(chat), 404, "not_found"),
    ];
    for (request, status, code) in cases {
        let (told, body) = here(&request);
        assert_eq!((told, &body["error"]["code"]), (status, &json!(code)));
        assert!(body["error"]["message"].is_string(), "{body}");
    }
    let unknown = asking(chat, &json!({ "model": "gpt" }));
    let (_, body) = here(&unknown);
    let why = "the node that sends this reaches no model called `gpt`: its `--models` lists them";
    assert_eq!(body["error"]["message"], why);
}

#[test]
fn a_file_of_models_says_what_is_wrong_with_it() {
    let read = |text: &str| text.parse::<Models>();
    assert_eq!(read("# none\n"), Ok(Models::default()));
    for line in ["a", "a http://s/v1 key more"] {
        assert_eq!(read(&format!("\n{line}")), Err(BadModels::Line(2)));
    }
    for url in ["s/v1", "ftp://s/v1", "/v1", "http://s/v1?a=b", "http://"] {
        assert_eq!(read(&format!("a {url}")), Err(BadModels::Url(1)), "{url}");
    }
    let twice = "a http://s/v1\na http://t/v1";
    assert_eq!(read(twice), Err(BadModels::Twice(2)));
}
