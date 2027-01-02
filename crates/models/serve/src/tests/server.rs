use std::time::Duration;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::timeout,
};

use super::made_up::{Parrot, talk};
use crate::{Desk, Key, Server};

/// A server, until it is dropped, of a model that says something.
struct Serving {
    at: std::net::SocketAddr,
    running: tokio::task::JoinHandle<std::convert::Infallible>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.running.abort();
    }
}

impl Serving {
    async fn of(says: &str, most: usize) -> Self {
        let desk = Desk::open(Parrot::new(says), most).unwrap();
        Self::with(Server::new("parrot", [7; 32], talk(), desk)).await
    }

    async fn with(server: Server) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self {
            at: listener.local_addr().unwrap(),
            running: tokio::spawn(server.serve(listener)),
        }
    }

    /// Sends a request with `headers`, and gives back the connection.
    async fn send(&self, line: &str, headers: &str, body: &str) -> TcpStream {
        let mut stream = TcpStream::connect(self.at).await.unwrap();
        let length = body.len();
        let request = format!(
            "{line} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {length}\r\n{headers}\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    }

    /// The status, and the body without what HTTP puts between its chunks.
    async fn ask(&self, line: &str, headers: &str, body: &str) -> (u16, String) {
        let (head, rest) = self.whole(line, headers, body).await;
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, rest)
    }

    /// The status with the headers, and the body.
    async fn whole(&self, line: &str, headers: &str, body: &str) -> (String, String) {
        let mut stream = self.send(line, headers, body).await;
        let mut told = String::new();
        let read = timeout(Duration::from_secs(20), stream.read_to_string(&mut told));
        let _length = read.await.unwrap().unwrap();
        let (head, rest) = told.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), rest.to_owned())
    }

    /// What the model answers to `hi`, or why not, with `more` in the request.
    async fn chat(&self, more: Value) -> (u16, Value) {
        let mut body = json!({
            "model": "parrot", "temperature": 0, "messages": [{ "role": "user", "content": "hi" }],
        });
        let Value::Object(more) = more else {
            panic!("{more} is no object");
        };
        body.as_object_mut().unwrap().extend(more);
        let (status, told) = self.ask(CHAT, "", &body.to_string()).await;
        (status, serde_json::from_str(&told).unwrap())
    }
}

const CHAT: &str = "POST /v1/chat/completions";

/// How many tokens `hi` comes to in the template.
const PROMPT: usize = 1 + "user\nhi".len() + 1 + 1 + 1 + "assistant\n".len();

#[tokio::test]
async fn an_answer_has_the_form_that_openai_gives_it() {
    let serving = Serving::of("<think>hm</think>yes<|im_end|>", 9).await;
    let body = r#"{"model":"parrot","messages":[{"role":"user","content":"hi"}]}"#;
    let (head, _) = serving.whole(CHAT, "", body).await;
    assert!(!head.contains("oleaph-"), "{head}");
    let (status, told) = serving.chat(json!({})).await;
    let message = json!({ "role": "assistant", "content": "yes", "reasoning_content": "hm" });
    assert_eq!(status, 200);
    assert_eq!(
        told["choices"],
        json!([{ "index": 0, "message": message, "finish_reason": "stop" }])
    );
    let usage = json!({
        "prompt_tokens": PROMPT, "completion_tokens": 8, "total_tokens": PROMPT + 8,
    });
    assert_eq!(told["usage"], usage);
    assert_eq!(
        (&told["object"], &told["model"]),
        (&json!("chat.completion"), &json!("parrot"))
    );
    let id = told["id"].as_str().unwrap();
    assert!(id.starts_with("chatcmpl-") && id.len() == 33, "{id}");
    assert!(told["created"].as_u64().unwrap() > 1_700_000_000);
    let print = told["system_fingerprint"].as_str().unwrap();
    assert!(
        print.starts_with("canon-1-") && print.len() == 24,
        "{print}"
    );

    let (_, again) = serving.chat(json!({})).await;
    assert_ne!(again["id"], told["id"]);
    assert_eq!(again["system_fingerprint"], told["system_fingerprint"]);
    let desk = Desk::open(Parrot::new("<|im_end|>").with_context(300), 9).unwrap();
    let shorter = Serving::with(Server::new("parrot", [7; 32], talk(), desk)).await;
    let (_, silent) = shorter.chat(json!({})).await;
    assert_ne!(silent["system_fingerprint"], told["system_fingerprint"]);
    assert_eq!(silent["choices"][0]["message"]["content"], "");
}

#[tokio::test]
async fn an_answer_says_why_it_ends() {
    let call = r#"<tool_call>{"name":"f","arguments":{}}</tool_call><|im_end|>"#;
    let serving = Serving::of(call, 9).await;
    let (_, told) = serving.chat(json!({ "tools": [{ "a": 1 }] })).await;
    let choice = &told["choices"][0];
    assert_eq!(choice["finish_reason"], "tool_calls");
    assert_eq!(choice["message"]["content"], Value::Null);
    let called = &choice["message"]["tool_calls"][0];
    let id = told["id"].as_str().unwrap().replace("chatcmpl-", "call_") + "_0";
    let function = json!({ "name": "f", "arguments": "{}" });
    assert_eq!(
        called,
        &json!({ "id": id, "type": "function", "function": function })
    );
    // Told that it may call none, it calls none.
    let none = json!({ "tools": [{ "a": 1 }], "tool_choice": "none" });
    let (_, silent) = serving.chat(none).await;
    assert_eq!(silent["choices"][0]["finish_reason"], "stop");
    assert_eq!(silent["usage"]["prompt_tokens"], PROMPT);
}

#[tokio::test]
async fn an_answer_ends_where_the_request_says() {
    let serving = Serving::of("one two<|im_end|>", 9).await;
    for (more, content, reason, tokens) in [
        (json!({ "max_tokens": 3 }), "one", "length", 3),
        (
            json!({ "max_completion_tokens": 4, "max_tokens": 9 }),
            "one ",
            "length",
            4,
        ),
        (json!({ "stop": " t" }), "one", "stop", 5),
        (json!({ "stop": "two!" }), "one two", "stop", 8),
        (json!({ "stop": ["w", "", "e"] }), "on", "stop", 3),
    ] {
        let (_, told) = serving.chat(more).await;
        let choice = &told["choices"][0];
        assert_eq!(choice["message"]["content"], content);
        assert_eq!(
            (
                &choice["finish_reason"],
                &told["usage"]["completion_tokens"]
            ),
            (&json!(reason), &json!(tokens))
        );
    }
}

/// The data of each event of a stream: each comes in a chunk of its own.
fn events(stream: &str) -> Vec<&str> {
    stream
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .collect()
}

#[tokio::test]
async fn a_stream_tells_the_same_bit_by_bit() {
    let says = "<think>h</think>ab<tool_call>{\"name\":\"f\"}</tool_call>\
                <tool_call>{\"name\":\"g\"}</tool_call><|im_end|>";
    let serving = Serving::of(says, 9).await;
    let body = json!({
        "model": "parrot", "messages": [{ "role": "developer", "content": [{ "type": "text", "text": "hi" }] }],
        "tools": [{}], "stream": true, "stream_options": { "include_usage": true },
    });
    let (status, stream) = serving.ask(CHAT, "", &body.to_string()).await;
    assert_eq!(status, 200);
    let mut told = events(&stream);
    assert_eq!(told.pop(), Some("[DONE]"));
    let told: Vec<Value> = told
        .iter()
        .map(|data| serde_json::from_str(data).unwrap())
        .collect();
    let (usage, told) = told.split_last().unwrap();
    assert_eq!(usage["choices"], json!([]));
    assert_eq!(usage["usage"]["completion_tokens"], json!(34));
    let id = told[0]["id"].as_str().unwrap();
    let call = |index: usize, name: &str| {
        let id = format!("{}_{index}", id.replace("chatcmpl-", "call_"));
        let function = json!({ "name": name, "arguments": "{}" });
        json!({ "tool_calls": [{ "index": index, "id": id, "type": "function", "function": function }] })
    };
    let deltas: Vec<_> = told
        .iter()
        .map(|one| one["choices"][0]["delta"].clone())
        .collect();
    let expected = [
        json!({ "role": "assistant", "content": "" }),
        json!({ "reasoning_content": "h" }),
        json!({ "content": "a" }),
        json!({ "content": "b" }),
        call(0, "f"),
        call(1, "g"),
        json!({}),
    ];
    assert_eq!(deltas, expected);
    let finish: Vec<_> = told
        .iter()
        .filter_map(|one| one["choices"][0]["finish_reason"].as_str())
        .collect();
    assert_eq!(finish, ["tool_calls"]);
    for one in told {
        assert_eq!(
            (&one["object"], &one["id"]),
            (&json!("chat.completion.chunk"), &json!(id))
        );
        assert!(one.get("usage").is_none());
    }
    // Who does not ask how many tokens there were is not told.
    let mut body = body;
    body["stream_options"] = Value::Null;
    let (_, short) = serving.ask(CHAT, "", &body.to_string()).await;
    assert_eq!(events(&short).len(), told.len() + 1);
}

#[tokio::test]
async fn who_says_what_an_answer_is_made_of_gets_the_same_from_every_server() {
    let body = |more: &str| {
        format!(r#"{{"model":"parrot","messages":[{{"role":"user","content":"hi"}}]{more}}}"#)
    };
    let drawn = "0f".repeat(32);
    let header = format!("oleaph-asked: 1800000000-{drawn}\r\n");
    let worked = |tokens: usize| {
        let read = PROMPT + tokens - 1;
        format!("oleaph-worked: {}", format!("{read:02x}").repeat(32))
    };
    for (more, tokens) in [
        ("", 8),
        (
            r#","stream":true,"stream_options":{"include_usage":true}"#,
            8,
        ),
        // What comes after is not read, so that nobody reads more of it.
        (r#","stop":" t""#, 5),
        (r#","stop":[" t"],"stream":true"#, 5),
    ] {
        let mut told = Vec::new();
        for _ in 0..2 {
            let serving = Serving::of("one two<|im_end|>", 9).await;
            let (head, rest) = serving.whole(CHAT, &header, &body(more)).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(head.contains(&worked(tokens)), "{head}");
            assert!(rest.contains(r#""created":1800000000"#), "{rest}");
            assert_eq!(rest.contains("[DONE]"), more.contains("stream"), "{rest}");
            told.push(rest);
        }
        assert_eq!(told[0], told[1], "{more}");
    }
}

#[tokio::test]
async fn who_says_what_an_answer_is_made_of_is_told_at_once_why_there_is_none() {
    let body = |more: &str| {
        format!(r#"{{"model":"parrot","messages":[{{"role":"user","content":"hi"}}]{more}}}"#)
    };
    let serving = Serving::of("hoarse", 9).await;
    let header = format!("oleaph-asked: 1-{}\r\n", "0f".repeat(32));
    let (failed, hoarse) = serving.ask(CHAT, &header, &body(r#","stream":true"#)).await;
    assert_eq!(failed, 500);
    assert!(hoarse.contains("it is hoarse"), "{hoarse}");
    let (wrong, why) = serving.ask(CHAT, "oleaph-asked: 1\r\n", &body("")).await;
    assert_eq!(wrong, 400);
    assert!(why.contains("oleaph-asked is"), "{why}");
}

#[tokio::test]
async fn a_part_that_is_no_text_is_refused_even_if_it_has_some() {
    let serving = Serving::of("x<|im_end|>", 9).await;
    let content = json!([{ "type": "image", "text": "hi" }]);
    let messages = json!([{ "role": "user", "content": content }]);
    let (status, told) = serving.chat(json!({ "messages": messages })).await;
    assert_eq!(status, 400);
    let why = told["error"]["message"].as_str().unwrap();
    let begins = "the model reads text alone, not image";
    assert!(why.starts_with(begins), "{why}");
}

#[tokio::test]
async fn what_cannot_be_done_is_refused_and_never_left_out() {
    let serving = Serving::of("x<|im_end|>", 9).await;
    for (more, why) in [
        (json!({ "n": 2 }), "this server knows no n other than 1"),
        (
            json!({ "top_p": 0.9 }),
            "this server knows no top_p other than 1",
        ),
        (
            json!({ "presence_penalty": 1 }),
            "this server knows no presence_penalty other than 0",
        ),
        (
            json!({ "logprobs": true }),
            "this server knows no logprobs true",
        ),
        (
            json!({ "response_format": { "type": "json_object" } }),
            "this server knows no response_format other than text",
        ),
        (
            json!({ "tool_choice": "required" }),
            "this server knows no tool_choice other than auto or none",
        ),
        (
            json!({ "temperature": 2.1 }),
            "temperature is a number from 0 to 2",
        ),
        (
            json!({ "temperature": -1 }),
            "temperature is a number from 0 to 2",
        ),
        (
            json!({ "max_tokens": 0 }),
            "an answer has at least one token",
        ),
        (
            json!({ "messages": [{ "role": "user", "content": "refuse me" }] }),
            "the model's template does not take it: no such talk",
        ),
        (
            json!({ "messages": [{ "role": "user", "content": "x".repeat(400) }] }),
            "the model takes texts of at most 400 tokens, and the prompt has 419",
        ),
    ] {
        let (status, told) = serving.chat(more).await;
        assert_eq!(
            (status, told["error"]["message"].as_str()),
            (400, Some(why))
        );
        assert_eq!(told["error"]["type"], "invalid_request_error");
    }
    let image = json!([{ "type": "image_url", "image_url": { "url": "x" } }]);
    for (more, part) in [
        (json!({ "logit_bias": {} }), "unknown field `logit_bias`"),
        (
            json!({ "messages": [{ "role": "user", "content": image }] }),
            "text alone, not image_url",
        ),
    ] {
        let (status, told) = serving.chat(more).await;
        let why = told["error"]["message"].as_str().unwrap();
        assert!(status == 400 && why.contains(part), "{why}");
    }
    // What changes nothing is let pass.
    let harmless = json!({
        "n": 1, "top_p": 1.0, "frequency_penalty": 0, "logprobs": false, "user": "u",
        "response_format": { "type": "text" }, "tool_choice": "auto", "temperature": 2,
        "stream": false, "metadata": {}, "stop": null,
    });
    assert_eq!(serving.chat(harmless).await.0, 200);
    let (status, told) = serving.chat(json!({ "model": "cat" })).await;
    let why = "this server has the model parrot, not cat";
    assert_eq!(
        (status, told["error"]["message"].as_str()),
        (404, Some(why))
    );
}

#[tokio::test]
async fn how_much_it_is_to_think_reaches_the_template() {
    let serving = Serving::of("x<|im_end|>", 9).await;
    let read = async |more: Value| {
        let (_, told) = serving.chat(more).await;
        told["usage"]["prompt_tokens"].as_u64().unwrap() - u64::try_from(PROMPT).unwrap()
    };
    let length = |line: &str| u64::try_from(line.len()).unwrap();
    assert_eq!(
        read(json!({ "reasoning_effort": "none" })).await,
        length("thinking: false\n")
    );
    assert_eq!(
        read(json!({ "reasoning_effort": "low" })).await,
        length("thinking: true\n")
    );
    let others = json!({ "chat_template_kwargs": { "enable_thinking": false } });
    assert_eq!(read(others).await, length("thinking: false\n"));
}

#[tokio::test]
async fn a_key_is_asked_for_everything_but_its_health() {
    let desk = Desk::open(Parrot::new("x<|im_end|>"), 9).unwrap();
    let server = Server::new("parrot", [7; 32], talk(), desk).with_key(Key::new("secret"));
    assert!(format!("{server:?}").contains("Key(..)"));
    let serving = Serving::with(server).await;
    let models = "GET /v1/models";
    for shown in [
        "",
        "authorization: Bearer secre\r\n",
        "authorization: secret\r\n",
    ] {
        assert_eq!(serving.ask(models, shown, "").await.0, 401, "{shown}");
    }
    let shown = "authorization: Bearer secret\r\n";
    let (status, told) = serving.ask(models, shown, "").await;
    let model = json!({ "id": "parrot", "object": "model", "created": 0, "owned_by": "oleaph" });
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&told).unwrap(),
        json!({ "object": "list", "data": [model] })
    );
    assert_eq!(
        serving.ask("GET /health", "", "").await,
        (200, r#"{"status":"ok"}"#.to_owned())
    );
    assert_eq!(serving.ask("POST /v1/models", shown, "").await.0, 404);
}

#[tokio::test]
async fn one_request_too_many_is_told_to_come_again() {
    let serving = Serving::of("x<|im_end|>", 0).await;
    let (status, told) = serving.chat(json!({})).await;
    let why = "too many requests wait for the model: try again soon";
    assert_eq!(
        (status, told["error"]["message"].as_str()),
        (503, Some(why))
    );
}

#[tokio::test]
async fn a_machine_that_fails_is_told_and_the_next_request_is_answered() {
    let serving = Serving::of("abc", 9).await;
    let (status, told) = serving.chat(json!({})).await;
    let why = "the model could not be computed: it is hoarse";
    assert_eq!(
        (status, told["error"]["message"].as_str()),
        (500, Some(why))
    );
    assert_eq!(told["error"]["type"], "server_error");
    let body = json!({ "model": "parrot", "messages": [{ "role": "user" }], "stream": true });
    let (streamed, stream) = serving.ask(CHAT, "", &body.to_string()).await;
    let last: Value = serde_json::from_str(events(&stream).last().unwrap()).unwrap();
    assert_eq!(
        (streamed, last["error"]["message"].as_str()),
        (200, Some(why))
    );
    assert_eq!(serving.chat(json!({ "max_tokens": 3 })).await.0, 200);
}
