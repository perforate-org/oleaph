//! The server against a namespace held in memory: what each era of
//! client sees, and what each tool does.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{Mutex, PoisonError};

use oleaph_client::{Call, Hit, Procedure, Reply, Routed, Shards};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{
    Access, Card, Command, Deadline, Interpreted, Kind, KvOp, Need, Outcome, Parameter, Stamp,
    TxnId, Version,
};
use serde_json::{Value, json};

/// One shard that holds what was written, and whose search finds the
/// values that hold the query.
#[derive(Debug, Default)]
struct Held {
    values: Mutex<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Held {
    fn values(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Vec<u8>>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shards for Held {
    fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    /// A judge that keeps the order found, and scores apart.
    async fn judge(&self, judging: &oleaph_client::Judging) -> Option<Vec<oleaph_client::Placed>> {
        (0..judging.passages().len())
            .map(|place| Some(oleaph_client::Placed::new(u16::try_from(place).ok()?, 2)))
            .collect()
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the server makes no other call"
    )]
    async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
        let whole = Shard::whole(NamespaceId::DEFAULT, ShardId::FIRST);
        match call {
            Call::Propose(Command::Kv(batch)) => {
                self.values()
                    .extend(batch.ops().iter().filter_map(|op| match op {
                        KvOp::Put { key, value, .. } => Some((key.clone(), value.clone())),
                        KvOp::Delete { .. } | _ => None,
                    }));
                Some(Reply::Applied(Outcome::Committed(Version::new(5))))
            }
            Call::Latest(keys) => {
                let values = self.values();
                let found = keys.iter().map(|key| values.get(key).cloned()).collect();
                Some(Reply::Values(Version::new(5), found))
            }
            Call::Search(search) => {
                let score = 1;
                let hits = self
                    .values()
                    .iter()
                    .filter(|(_, value)| String::from_utf8_lossy(value).contains(search.query()))
                    .map(|(key, value)| {
                        Hit::new(
                            key.clone(),
                            0,
                            String::from_utf8_lossy(value).into_owned(),
                            score,
                        )
                    })
                    .collect();
                Some(Reply::Found(whole, hits))
            }
            // A node that routes nothing: every question goes to search.
            Call::Route(_) => Some(Reply::Routed(Routed::Abstained)),
            Call::Procedures => Some(Reply::Procedures(vec![notes_about()])),
            // A procedure answers with its arguments, joined.
            Call::Propose(Command::Call(called)) => Some(Reply::Applied(Outcome::Called {
                at: Stamp::new(Version::new(5), Deadline::ZERO),
                reply: Interpreted::Replied(called.args().join(&b'+')),
            })),
            _ => None,
        }
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

/// The notes app's `about`, which reads the notes about a topic.
#[expect(clippy::expect_used, reason = "the app's name is a plain name")]
fn notes_about() -> Procedure {
    let card = Card::new(
        "about".to_owned(),
        "Find the notes about a topic".to_owned(),
        Access::Read,
        vec![b"note/".to_vec()],
    )
    .taking(vec![
        Parameter::new(
            "topic".to_owned(),
            "What they are about".to_owned(),
            Kind::Text,
            Need::Required,
        ),
        Parameter::new(
            "year".to_owned(),
            String::new(),
            Kind::Integer,
            Need::Optional,
        ),
    ]);
    Procedure::new("notes".parse().expect("a plain name"), card)
}

/// What the server answers `requests`, one a line.
async fn exchange(held: &Held, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
    let input: String = requests
        .iter()
        .flat_map(|request| [request.to_string(), "\n".to_owned()])
        .collect();
    let mut output = Vec::new();
    let served = oleaph_mcp::Served::new(oleaph_client::Direct::new(held), NamespaceId::DEFAULT);
    oleaph_mcp::serve(served, input.as_bytes(), &mut output).await?;
    Ok(String::from_utf8(output)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

/// A request of revision 2026-07-28: `members` and the `_meta` it names
/// its revision in.
fn modern(id: u32, method: &str, members: &[(&str, Value)]) -> Value {
    let mut params: serde_json::Map<String, Value> = members
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    let _none = params.insert(
        "_meta".to_owned(),
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }),
    );
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn call(id: u32, tool: &str, arguments: &Value) -> Value {
    modern(
        id,
        "tools/call",
        &[("name", json!(tool)), ("arguments", arguments.clone())],
    )
}

#[tokio::test]
async fn a_modern_client_discovers_the_server_and_its_tools() {
    let replies = exchange(
        &Held::default(),
        &[
            modern(1, "server/discover", &[]),
            modern(2, "tools/list", &[]),
        ],
    )
    .await
    .unwrap();
    let [discovered, listed] = replies.as_slice() else {
        panic!("two replies: {replies:?}");
    };
    assert_eq!(discovered["id"], 1);
    assert_eq!(discovered["result"]["resultType"], "complete");
    assert_eq!(discovered["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(discovered["result"]["capabilities"], json!({ "tools": {} }));
    assert_eq!(
        discovered["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "oleaph"
    );
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["ask", "call", "get", "procedures", "remember", "search"],
        "in a fixed order"
    );
    assert_eq!(listed["result"]["cacheScope"], "public");
    assert_eq!(
        listed["result"]["tools"][4]["annotations"]["readOnlyHint"], false,
        "remember writes"
    );
    for tool in [0, 5] {
        assert_eq!(
            listed["result"]["tools"][tool]["inputSchema"]["properties"]["quality"]["enum"],
            json!(["fast", "reranked", "judged"]),
            "ask and search take how to rank"
        );
    }
}

#[tokio::test]
async fn a_legacy_client_initializes_then_calls() {
    let initialize = |id: u32, version: &str| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "initialize",
                "params": { "protocolVersion": version, "capabilities": {},
                            "clientInfo": { "name": "old", "version": "1" } } })
    };
    let replies = exchange(
        &Held::default(),
        &[
            initialize(1, "2025-06-18"),
            initialize(2, "2024-11-05"),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
        ],
    )
    .await
    .unwrap();
    assert_eq!(replies.len(), 4, "no reply to a notification: {replies:?}");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        replies[1]["result"]["protocolVersion"], "2025-11-25",
        "the newest legacy revision for one it does not speak"
    );
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "oleaph");
    assert_eq!(replies[2]["id"], 3);
    assert!(replies[2]["result"].is_object(), "ping answers");
    assert_eq!(replies[3]["result"]["tools"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn what_is_remembered_is_found_and_read() {
    let held = Held::default();
    let remembered = exchange(
        &held,
        &[call(
            1,
            "remember",
            &json!({ "text": "the spare key is under the blue pot", "source": "chat", "tags": ["home"] }),
        )],
    )
    .await
    .unwrap();
    let result = &remembered[0]["result"];
    assert_eq!(result["isError"], false, "{result}");
    let key = result["structuredContent"]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(key.starts_with("note/"), "{key}");
    assert_eq!(result["structuredContent"]["version"], 5);
    let stored: Value = serde_json::from_slice(held.values().get(key.as_bytes()).unwrap()).unwrap();
    assert_eq!(stored["text"], "the spare key is under the blue pot");
    assert_eq!(stored["source"], "chat");
    assert_eq!(stored["tags"], json!(["home"]));
    assert!(stored["at"].as_u64().unwrap() > 0, "when: {stored}");

    let replies = exchange(
        &held,
        &[
            call(2, "ask", &json!({ "question": "blue pot" })),
            call(
                3,
                "search",
                &json!({ "query": "spare key", "most": 3, "quality": "judged" }),
            ),
            call(4, "get", &json!({ "key": key })),
            call(5, "get", &json!({ "key": "nothing" })),
        ],
    )
    .await
    .unwrap();
    let asked = &replies[0]["result"]["structuredContent"];
    assert_eq!(asked["answer"], "passages");
    assert_eq!(asked["passages"][0]["key"], key.as_str());
    let text = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        *asked,
        "the same as text"
    );
    assert_eq!(
        replies[1]["result"]["structuredContent"]["passages"][0]["key"],
        key.as_str()
    );
    assert_eq!(asked["passages"][0]["score"], 1, "fast unless asked");
    assert_eq!(
        replies[1]["result"]["structuredContent"]["passages"][0]["score"], 2,
        "judged as asked"
    );
    assert_eq!(
        replies[2]["result"]["structuredContent"]["value"]
            .as_str()
            .map(|value| value.contains("blue pot")),
        Some(true)
    );
    assert_eq!(
        replies[3]["result"]["structuredContent"]["value"],
        Value::Null
    );
}

#[tokio::test]
async fn bad_requests_answer_why() {
    let replies = exchange(
        &Held::default(),
        &[
            json!("not a request"),
            modern(2, "nothing/here", &[]),
            call(3, "forget", &json!({})),
            call(4, "ask", &json!({})),
            call(5, "remember", &json!({ "text": "x", "tags": [1] })),
            call(7, "call", &json!({ "app": "notes" })),
            call(8, "call", &json!({ "app": "Not An App", "procedure": "about" })),
            call(9, "call", &json!({ "app": "notes", "procedure": "about", "arguments": [] })),
            call(10, "call", &json!({ "app": "notes", "procedure": "about",
                                       "arguments": { "topic": 1.5 } })),
            call(11, "call", &json!({ "app": "notes", "procedure": "about",
                                       "arguments": { "topic": null } })),
            call(12, "ask", &json!({ "question": "tea?", "quality": "best" })),
            json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/list",
                    "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": "1900-01-01" } } }),
        ],
    )
    .await
    .unwrap();
    let codes: Vec<i64> = replies
        .iter()
        .map(|reply| reply["error"]["code"].as_i64().unwrap_or_default())
        .collect();
    assert_eq!(
        codes,
        [
            -32_600, -32_601, -32_602, -32_602, -32_602, -32_602, -32_602, -32_602, -32_602,
            -32_602, -32_602, -32_022
        ]
    );
    let refused = replies.last().unwrap();
    assert_eq!(refused["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(refused["error"]["data"]["supported"][0], "2026-07-28");
}

#[tokio::test]
async fn a_line_that_is_not_json_answers_a_parse_error() {
    let held = Held::default();
    let mut output = Vec::new();
    let served = oleaph_mcp::Served::new(oleaph_client::Direct::new(&held), NamespaceId::DEFAULT);
    oleaph_mcp::serve(served, b"{not json\n".as_slice(), &mut output)
        .await
        .unwrap();
    let reply: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(reply["error"]["code"], -32_700);
    assert_eq!(reply["id"], Value::Null);
}

#[tokio::test]
async fn an_ai_lists_the_procedures_and_calls_one_with_what_was_missing() {
    let replies = exchange(
        &Held::default(),
        &[
            call(1, "procedures", &json!({})),
            call(
                2,
                "call",
                &json!({ "app": "notes", "procedure": "about",
                                     "arguments": { "topic": "tea", "year": 2026 } }),
            ),
            call(
                3,
                "call",
                &json!({ "app": "notes", "procedure": "about",
                                     "arguments": { "topic": true, "year": -5 } }),
            ),
            call(4, "call", &json!({ "app": "notes", "procedure": "about" })),
            call(
                5,
                "call",
                &json!({ "app": "notes", "procedure": "below",
                                     "arguments": { "topic": "tea" } }),
            ),
        ],
    )
    .await
    .unwrap();
    let [listed, called, truth, asked, lacking] = replies.as_slice() else {
        panic!("five replies: {replies:?}");
    };
    assert_eq!(
        listed["result"]["structuredContent"]["procedures"],
        json!([{ "app": "notes", "procedure": "about",
                 "description": "Find the notes about a topic", "results": [],
                 "parameters": [
                     { "name": "topic", "description": "What they are about", "kind": "text", "required": true },
                     { "name": "year", "description": "", "kind": "integer", "required": false },
                 ] }])
    );
    let answer = &called["result"]["structuredContent"];
    assert_eq!(answer["answer"], "called", "{answer}");
    assert_eq!(answer["reply"], "tea+2026");
    assert_eq!(
        truth["result"]["structuredContent"]["reply"], "true+-5",
        "a boolean and a negative number spelled as text"
    );
    assert_eq!(
        asked["result"]["structuredContent"],
        json!({ "answer": "needs_input", "app": "notes", "procedure": "about", "missing": ["topic"] })
    );
    assert_eq!(lacking["result"]["isError"], true, "{lacking}");
}
