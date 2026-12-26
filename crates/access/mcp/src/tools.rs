//! The tools: what each takes, and what a call of it answers.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_client::{Direct, MOST_HITS, Quality, Search, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::{AppName, WriteBatch};
use serde_json::{Map, Value, json};

/// How long a client may keep the list of tools, in milliseconds: it
/// changes only with the server.
pub(crate) const LIST_TTL_MS: u64 = 3_600_000;

/// How many passages `search` answers with unless asked.
const SEARCHED: u16 = 10;

/// The prefix of the keys `remember` writes under.
const NOTES: &str = "note/";

/// One namespace, and the client that reaches it: what the tools work on.
#[derive(Debug)]
pub struct Served<'shards, S> {
    direct: Direct<'shards, S>,
    namespace: NamespaceId,
}

impl<S> Clone for Served<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Served<'_, S> {}

impl<'shards, S: Shards> Served<'shards, S> {
    /// `namespace`, reached through `direct`.
    #[must_use]
    pub const fn new(direct: Direct<'shards, S>, namespace: NamespaceId) -> Self {
        Self { direct, namespace }
    }

    pub(crate) const fn direct(self) -> Direct<'shards, S> {
        self.direct
    }

    pub(crate) const fn namespace(self) -> NamespaceId {
        self.namespace
    }
}

/// A tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Ask,
    Call,
    Get,
    Procedures,
    Remember,
    Search,
}

impl Tool {
    /// Every tool, in the order the list gives them.
    const ALL: [Self; 6] = [
        Self::Ask,
        Self::Call,
        Self::Get,
        Self::Procedures,
        Self::Remember,
        Self::Search,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Call => "call",
            Self::Get => "get",
            Self::Procedures => "procedures",
            Self::Remember => "remember",
            Self::Search => "search",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    fn described(self) -> Value {
        let (title, description, input) = match self {
            Self::Ask => (
                "Ask",
                "Answers a question in words from what the namespace holds: the reply of the \
                 procedure that answers it, or the passages that best match it, each with the key \
                 of its document, to read the answer from. When a procedure answers it but the \
                 question left out an argument, it names the procedure and what is missing: give \
                 them to call.",
                json!({
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "The question." },
                        "quality": quality(),
                    },
                    "required": ["question"],
                }),
            ),
            Self::Call => (
                "Call",
                "Calls a procedure of the namespace's apps that only reads, one that procedures \
                 lists, with its arguments by name, and answers its reply; or names the \
                 required arguments left out or spelled wrong for their kinds.",
                json!({
                    "type": "object",
                    "properties": {
                        "app": { "type": "string" },
                        "procedure": { "type": "string" },
                        "arguments": {
                            "type": "object",
                            "description": "Each argument by its parameter's name.",
                            "additionalProperties": { "type": ["string", "integer", "boolean"] },
                        },
                    },
                    "required": ["app", "procedure"],
                }),
            ),
            Self::Procedures => (
                "Procedures",
                "The procedures of the namespace's apps that only read: what each does, the \
                 arguments it takes and what it answers, to call.",
                json!({ "type": "object", "properties": {} }),
            ),
            Self::Get => (
                "Get",
                "The value a key holds, as text, or that it holds none.",
                json!({
                    "type": "object",
                    "properties": { "key": { "type": "string", "description": "The key, as UTF-8." } },
                    "required": ["key"],
                }),
            ),
            Self::Remember => (
                "Remember",
                "Keeps a note: its text, where it came from and its tags, under a new key it \
                 answers. Searches find it a moment later.",
                json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "description": "What to remember." },
                        "source": { "type": "string", "description": "Where it came from." },
                        "tags": { "type": "array", "items": { "type": "string" } },
                    },
                    "required": ["text"],
                }),
            ),
            Self::Search => (
                "Search",
                "The passages that best match a query, in words or in meaning, best first.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "most": { "type": "integer", "minimum": 1, "maximum": MOST_HITS },
                        "quality": quality(),
                    },
                    "required": ["query"],
                }),
            ),
        };
        let read_only = !matches!(self, Self::Remember);
        json!({
            "name": self.name(),
            "title": title,
            "description": description,
            "inputSchema": input,
            "annotations": { "readOnlyHint": read_only, "openWorldHint": false },
        })
    }
}

/// The schema of the argument that says how a search ranks.
fn quality() -> Value {
    let names: Vec<&str> = [Quality::Fast, Quality::Reranked, Quality::Judged]
        .into_iter()
        .map(Quality::name)
        .collect();
    json!({
        "type": "string",
        "enum": names,
        "description": "fast ranks by words and meaning; reranked also has a small model read \
                        the best passages beside the question, which takes a fraction of a \
                        second and nodes that have one; judged has a judge model read them \
                        together and order them by how likely each answers, which takes \
                        seconds and a node that runs one. Unless given, as the namespace \
                        declares.",
    })
}

/// What a call of a tool came to.
#[derive(Debug)]
pub(crate) enum Called {
    /// A result: what the tool found, or why it failed.
    Result(Map<String, Value>),
    /// No such tool, or its arguments are wrong: why.
    Unknown(String),
}

/// What `tools/list` answers.
pub(crate) fn listed() -> Map<String, Value> {
    let tools: Vec<Value> = Tool::ALL.into_iter().map(Tool::described).collect();
    object(json!({ "tools": tools, "ttlMs": LIST_TTL_MS, "cacheScope": "public" }))
}

/// The members of `value`, if it is an object; none otherwise.
pub(crate) fn object(value: Value) -> Map<String, Value> {
    if let Value::Object(members) = value {
        members
    } else {
        Map::new()
    }
}

/// Runs the call `params` asks for on `served`.
pub(crate) async fn call<S: Shards>(served: Served<'_, S>, params: &Map<String, Value>) -> Called {
    let (direct, namespace) = (served.direct(), served.namespace());
    let Some(tool) = params
        .get("name")
        .and_then(Value::as_str)
        .and_then(Tool::named)
    else {
        return Called::Unknown("no such tool".to_owned());
    };
    let empty = Map::new();
    let args = params
        .get("arguments")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let text = |name: &str| args.get(name).and_then(Value::as_str);
    let Ok(quality) = text("quality").map_or(Ok(Quality::Declared), str::parse::<Quality>) else {
        return Called::Unknown("quality is fast, reranked or judged".to_owned());
    };
    let ran = match tool {
        Tool::Ask => {
            let Some(question) = text("question") else {
                return Called::Unknown("ask takes a question".to_owned());
            };
            direct
                .ask(namespace, question, quality)
                .await
                .map(|answered| oleaph_client::json::answered(&answered))
        }
        Tool::Search => {
            let Some(query) = text("query") else {
                return Called::Unknown("search takes a query".to_owned());
            };
            let most = args
                .get("most")
                .and_then(Value::as_u64)
                .and_then(|most| u16::try_from(most).ok())
                .unwrap_or(SEARCHED);
            let search = Search::new(query, most);
            direct
                .search(namespace, &search, quality)
                .await
                .map(|hits| json!({ "passages": oleaph_client::json::hits(&hits) }))
        }
        Tool::Procedures => direct.procedures(namespace).await.map(
            |procedures| json!({ "procedures": oleaph_client::json::procedures(&procedures) }),
        ),
        Tool::Call => {
            let (Some(app), Some(procedure), Some(given)) = (
                text("app").and_then(|app| app.parse::<AppName>().ok()),
                text("procedure"),
                given(args.get("arguments")),
            ) else {
                return Called::Unknown(
                    "call takes an app, a procedure and arguments as strings, integers or \
                     booleans"
                        .to_owned(),
                );
            };
            direct
                .invoke(namespace, &app, procedure, &given)
                .await
                .map(|answered| oleaph_client::json::answered(&answered))
        }
        Tool::Get => {
            let Some(key) = text("key") else {
                return Called::Unknown("get takes a key".to_owned());
            };
            direct.get(namespace, key.as_bytes()).await.map(|value| {
                json!({ "key": key, "value": value.map(|value| String::from_utf8_lossy(&value).into_owned()) })
            })
        }
        Tool::Remember => {
            let Some(note) = Note::of(args) else {
                return Called::Unknown("remember takes a text, and tags as strings".to_owned());
            };
            let key = note.key();
            let batch = WriteBatch::new().put(key.as_bytes(), note.value());
            direct
                .write(namespace, batch)
                .await
                .map(|version| json!({ "key": key, "version": version.get() }))
        }
    };
    Called::Result(match ran {
        Ok(found) => result(&found, IsError::No),
        Err(error) => result(&json!({ "error": error.to_string() }), IsError::Yes),
    })
}

/// The arguments `arguments` gives by name, each spelled as text: none
/// when it is absent; `None` when it is not an object of strings,
/// integers and booleans.
fn given(arguments: Option<&Value>) -> Option<BTreeMap<String, String>> {
    let Some(arguments) = arguments.filter(|arguments| !arguments.is_null()) else {
        return Some(BTreeMap::new());
    };
    arguments
        .as_object()?
        .iter()
        .map(|(name, value)| {
            let spelled = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) if number.is_i64() || number.is_u64() => number.to_string(),
                Value::Bool(truth) => truth.to_string(),
                Value::Null | Value::Number(_) | Value::Array(_) | Value::Object(_) => return None,
            };
            Some((name.clone(), spelled))
        })
        .collect()
}

/// Whether a tool's result says it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsError {
    No,
    Yes,
}

/// A tool's result: `found` as structured content and as its text.
fn result(found: &Value, is_error: IsError) -> Map<String, Value> {
    object(json!({
        "content": [{ "type": "text", "text": found.to_string() }],
        "structuredContent": found,
        "isError": is_error == IsError::Yes,
    }))
}

/// A note to remember.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Note {
    text: String,
    source: Option<String>,
    tags: Vec<String>,
    /// When it was taken, in microseconds since the Unix epoch.
    at: u64,
}

impl Note {
    /// The note `args` give, taken now: `None` without a text, or with
    /// tags that are not all strings.
    fn of(args: &Map<String, Value>) -> Option<Self> {
        let text = args.get("text")?.as_str()?.to_owned();
        let source = match args.get("source") {
            None | Some(Value::Null) => None,
            Some(source) => Some(source.as_str()?.to_owned()),
        };
        let tags = match args.get("tags") {
            None | Some(Value::Null) => Vec::new(),
            Some(tags) => tags
                .as_array()?
                .iter()
                .map(|tag| tag.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_micros()).ok())
            .unwrap_or_default();
        Some(Self {
            text,
            source,
            tags,
            at,
        })
    }

    /// A new key for it: [`NOTES`], when it was taken, and a random part,
    /// so that notes sort by time and two never share a key.
    fn key(&self) -> String {
        let random = RandomState::new().build_hasher().finish();
        format!("{NOTES}{:016x}-{random:016x}", self.at)
    }

    /// The JSON document it is kept as.
    fn value(&self) -> Vec<u8> {
        let mut document = object(json!({ "text": self.text, "at": self.at }));
        if let Some(source) = &self.source {
            let _none = document.insert("source".to_owned(), json!(source));
        }
        if !self.tags.is_empty() {
            let _was = document.insert("tags".to_owned(), json!(self.tags));
        }
        Value::Object(document).to_string().into_bytes()
    }
}
