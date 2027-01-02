//! Tells a client the answer to its request: whole, or as it is written.

use std::{
    collections::VecDeque,
    convert::Infallible,
    future::poll_fn,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use hyper::body::{Body, Bytes, Frame};
use oleaph_canon::{Digest, Ended, Refused, Token};
use serde_json::{Value, json};

use crate::{
    desk::{Answer, News},
    fault::Fault,
    origin::Origin,
    reply::{Heard, Piece, Reply},
};

/// What every part of an answer says of it.
#[derive(Debug, Clone)]
pub(crate) struct Head {
    id: String,
    origin: Origin,
    model: Arc<str>,
    print: Arc<str>,
}

impl Head {
    /// Of the answer of `origin` by `model`, which `print` computes.
    pub(crate) fn new(origin: Origin, model: Arc<str>, print: Arc<str>) -> Self {
        Self {
            id: origin.id(),
            origin,
            model,
            print,
        }
    }

    fn json(&self, object: &str, choices: &Value, usage: Option<Value>) -> Value {
        let mut whole = json!({
            "id": format!("chatcmpl-{}", self.id),
            "object": object,
            "created": self.origin.at(),
            "model": &*self.model,
            "system_fingerprint": &*self.print,
            "choices": choices,
        });
        if let (Some(usage), Some(fields)) = (usage, whole.as_object_mut()) {
            let _none = fields.insert("usage".to_owned(), usage);
        }
        whole
    }
}

/// Why an answer is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    Stop,
    Length,
    Calls,
}

impl Finish {
    const fn name(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::Calls => "tool_calls",
        }
    }
}

/// How an answer goes on.
#[derive(Debug)]
struct Step {
    pieces: Vec<Piece>,
    finish: Option<Finish>,
}

/// An answer as it comes.
#[derive(Debug)]
pub(crate) struct Telling {
    head: Head,
    answer: Answer,
    reply: Reply,
    prompt: usize,
    written: usize,
    /// How many calls were asked for.
    calls: usize,
    /// What the model computed, once the answer is complete.
    memory: Option<Digest>,
}

/// An answer with the digest of all that the model computed for it.
pub(crate) type Worked<T> = (T, Digest);

impl Telling {
    /// Of the `answer` to a prompt of `prompt` tokens, which `reply` takes.
    pub(crate) const fn new(head: Head, answer: Answer, reply: Reply, prompt: usize) -> Self {
        Self {
            head,
            answer,
            reply,
            prompt,
            written: 0,
            calls: 0,
            memory: None,
        }
    }

    /// What is next. Nothing may be asked for after the end or a fault.
    fn poll_step(&mut self, cx: &mut Context<'_>) -> Poll<Result<Step, Fault>> {
        let (tokens, ended) = match ready!(self.answer.poll_next(cx)) {
            Some(News::Tokens(tokens, ended)) => (tokens, ended),
            Some(News::Refused(refused)) => return Poll::Ready(Err(refused_as(refused))),
            Some(News::Failed(failed)) => return Poll::Ready(Err(Fault::broken(&failed))),
            None => return Poll::Ready(Err(Fault::broken(&"the model stopped"))),
        };
        let ended = ended.map(|(ended, memory)| {
            self.memory = Some(memory);
            ended
        });
        Poll::Ready(
            self.heard(&tokens, ended)
                .map_err(|why| Fault::broken(&why)),
        )
    }

    fn heard(&mut self, tokens: &[Token], ended: Option<Ended>) -> tokenizers::Result<Step> {
        let mut pieces = Vec::new();
        let mut heard = Heard::More;
        // One by one, so that no count depends on how many came at once.
        for &token in tokens {
            self.written = self.written.saturating_add(1);
            heard = self.reply.take(token, &mut pieces)?;
            if heard == Heard::Stop {
                break;
            }
        }
        if heard == Heard::More && ended.is_some() {
            heard = self.reply.finish(&mut pieces)?;
        }
        let calls = pieces
            .iter()
            .filter(|piece| matches!(piece, Piece::Call { .. }));
        self.calls = self.calls.saturating_add(calls.count());
        let finish = match (heard, ended) {
            (Heard::More, None) => None,
            (Heard::More, Some(Ended::Full)) => Some(Finish::Length),
            (Heard::More, Some(_)) if self.calls > 0 => Some(Finish::Calls),
            (Heard::More, Some(_)) | (Heard::Stop, _) => Some(Finish::Stop),
        };
        Ok(Step { pieces, finish })
    }

    fn usage(&self) -> Value {
        json!({
            "prompt_tokens": self.prompt,
            "completion_tokens": self.written,
            "total_tokens": self.prompt.saturating_add(self.written),
        })
    }

    /// A part of a stream.
    fn part(&self, choices: &Value, usage: Option<Value>) -> Value {
        self.head.json("chat.completion.chunk", choices, usage)
    }

    /// The id of the call `index` of the answer.
    fn call(&self, index: usize) -> String {
        format!("call_{}_{index}", self.head.id)
    }

    /// The whole answer, once it is complete.
    ///
    /// # Errors
    ///
    /// If there is none.
    pub(crate) async fn whole(mut self) -> Result<Worked<Value>, Fault> {
        let mut message = Message::default();
        let finish = loop {
            let step = poll_fn(|cx| self.poll_step(cx)).await?;
            for piece in step.pieces {
                message.add(piece, &self);
            }
            if let Some(finish) = step.finish {
                break finish;
            }
        };
        let message = message.json();
        let choice = json!({ "index": 0, "message": message, "finish_reason": finish.name() });
        let usage = Some(self.usage());
        let whole = self.head.json("chat.completion", &json!([choice]), usage);
        self.worked(whole)
    }

    /// `told`, which is the whole answer.
    fn worked<T>(&self, told: T) -> Result<Worked<T>, Fault> {
        let memory = self
            .memory
            .ok_or_else(|| Fault::broken(&"the answer has no end"));
        Ok((told, memory?))
    }
}

/// A whole answer.
#[derive(Debug, Default)]
struct Message {
    thought: String,
    said: String,
    calls: Vec<Value>,
}

impl Message {
    fn add(&mut self, piece: Piece, telling: &Telling) {
        match piece {
            Piece::Thought(text) => self.thought.push_str(&text),
            Piece::Said(text) => self.said.push_str(&text),
            Piece::Call { name, arguments } => {
                let function = json!({ "name": name, "arguments": arguments });
                let id = telling.call(self.calls.len());
                self.calls
                    .push(json!({ "id": id, "type": "function", "function": function }));
            }
        }
    }

    fn json(self) -> Value {
        let content = (!self.said.is_empty() || self.calls.is_empty()).then_some(self.said);
        let mut message = json!({ "role": "assistant", "content": content });
        if let Some(message) = message.as_object_mut() {
            if !self.thought.is_empty() {
                let _none = message.insert("reasoning_content".to_owned(), self.thought.into());
            }
            if !self.calls.is_empty() {
                let _none = message.insert("tool_calls".to_owned(), self.calls.into());
            }
        }
        message
    }
}

fn refused_as(refused: Refused) -> Fault {
    Fault::wrong(refused.to_string())
}

/// Whether a stream ends with how many tokens there were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Usage {
    Told,
    Not,
}

/// An answer as a stream of events (`text/event-stream`).
#[derive(Debug)]
pub(crate) struct Events {
    telling: Telling,
    usage: Usage,
    ready: VecDeque<Bytes>,
    over: Over,
}

/// Whether the last event is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    Not,
    Is,
}

impl Events {
    /// Of `telling`.
    pub(crate) fn new(telling: Telling, usage: Usage) -> Self {
        let mut events = Self {
            telling,
            usage,
            ready: VecDeque::new(),
            over: Over::Not,
        };
        events.delta(&json!({ "role": "assistant", "content": "" }), None);
        events
    }

    /// All of them, once the answer is complete.
    ///
    /// # Errors
    ///
    /// If there is none.
    pub(crate) async fn whole(mut self) -> Result<Worked<Bytes>, Fault> {
        while self.over == Over::Not {
            let before = self.telling.calls;
            let step = poll_fn(|cx| self.telling.poll_step(cx)).await?;
            self.step(before, step);
        }
        let all: Vec<u8> = self.ready.drain(..).flatten().collect();
        self.telling.worked(all.into())
    }

    fn event(&mut self, data: &Value) {
        self.ready.push_back(format!("data: {data}\n\n").into());
    }

    fn chunk(&mut self, choices: &Value, usage: Option<Value>) {
        let data = self.telling.part(choices, usage);
        self.event(&data);
    }

    fn delta(&mut self, delta: &Value, finish: Option<Finish>) {
        let finish = finish.map(Finish::name);
        let choice = json!({ "index": 0, "delta": delta, "finish_reason": finish });
        self.chunk(&json!([choice]), None);
    }

    fn step(&mut self, before: usize, step: Step) {
        let mut index = before;
        for piece in step.pieces {
            let delta = match piece {
                Piece::Thought(text) => json!({ "reasoning_content": text }),
                Piece::Said(text) => json!({ "content": text }),
                Piece::Call { name, arguments } => {
                    let call = json!({
                        "index": index,
                        "id": self.telling.call(index),
                        "type": "function",
                        "function": { "name": name, "arguments": arguments },
                    });
                    index = index.saturating_add(1);
                    json!({ "tool_calls": [call] })
                }
            };
            self.delta(&delta, None);
        }
        if let Some(finish) = step.finish {
            self.delta(&json!({}), Some(finish));
            if self.usage == Usage::Told {
                let usage = self.telling.usage();
                self.chunk(&json!([]), Some(usage));
            }
            self.ready
                .push_back(Bytes::from_static(b"data: [DONE]\n\n"));
            self.over = Over::Is;
        }
    }
}

impl Body for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Poll::Ready(Some(Ok(Frame::data(event))));
            }
            if self.over == Over::Is {
                return Poll::Ready(None);
            }
            let before = self.telling.calls;
            match ready!(self.telling.poll_step(cx)) {
                Ok(step) => self.step(before, step),
                Err(fault) => {
                    self.event(&fault.told());
                    self.over = Over::Is;
                }
            }
        }
    }
}
