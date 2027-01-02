//! What `OpenAI`'s API asks a model for.

use std::sync::Arc;

use hyper::StatusCode;
use minijinja::{Value, context, value::Serde};
use oleaph_canon::{Asked, Hears, Sampling, Seed, Temperature, Token};
use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};
use sha2::{Digest as _, Sha256};

use crate::{
    desk::{Crowded, Desk},
    fault::Fault,
    reply::{Calls, Heard, Reply},
    talk::{Talk, Told},
    telling::{Head, Telling},
};

/// A request to answer the last of some messages. What would change the
/// answer in a way that this server does not know is refused, never left out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Chat {
    model: String,
    messages: Vec<Message>,
    tools: Option<Value>,
    tool_choice: Option<serde_json::Value>,
    temperature: Option<f32>,
    max_completion_tokens: Option<usize>,
    max_tokens: Option<usize>,
    seed: Option<i64>,
    stop: Option<Stops>,
    #[serde(default, deserialize_with = "delivery")]
    stream: Delivery,
    stream_options: Option<Streaming>,
    reasoning_effort: Option<Effort>,
    /// What the model's template is given besides, as vLLM has it.
    #[serde(rename = "chat_template_kwargs")]
    others: Option<Value>,

    // What only one value of is known.
    n: Option<f64>,
    top_p: Option<f64>,
    frequency_penalty: Option<f64>,
    presence_penalty: Option<f64>,
    logprobs: Option<bool>,
    response_format: Option<Format>,

    // What no answer depends on.
    #[serde(rename = "user")]
    _user: Option<IgnoredAny>,
    #[serde(rename = "metadata")]
    _metadata: Option<IgnoredAny>,
    #[serde(rename = "store")]
    _store: Option<IgnoredAny>,
    #[serde(rename = "service_tier")]
    _tier: Option<IgnoredAny>,
    #[serde(rename = "safety_identifier")]
    _safety: Option<IgnoredAny>,
    #[serde(rename = "prompt_cache_key")]
    _cache: Option<IgnoredAny>,
    #[serde(rename = "parallel_tool_calls")]
    _parallel: Option<IgnoredAny>,
    #[serde(rename = "prediction")]
    _prediction: Option<IgnoredAny>,
}

/// How an answer is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Once it is complete.
    #[default]
    Whole,
    /// As it is written.
    Streamed,
}

fn delivery<'de, D: Deserializer<'de>>(from: D) -> Result<Delivery, D::Error> {
    Ok(match Option::<bool>::deserialize(from)? {
        Some(true) => Delivery::Streamed,
        Some(false) | None => Delivery::Whole,
    })
}

/// What a stream is to have.
#[derive(Debug, Deserialize)]
struct Streaming {
    include_usage: Option<bool>,
}

/// How much a model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// What form an answer has.
#[derive(Debug, Deserialize)]
struct Format {
    r#type: String,
}

/// Texts at which an answer stops.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Stops {
    One(String),
    Many(Vec<String>),
}

/// A message, as the templates of models want it.
#[derive(Debug, Deserialize, Serialize)]
struct Message {
    role: Role,
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// Whose a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    #[serde(alias = "developer")]
    System,
    User,
    Assistant,
    Tool,
}

/// What a message says: a text, or the same in parts.
#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Deserialize)]
struct Part {
    r#type: String,
    text: Option<String>,
}

fn text<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    let parts = match Option::<Content>::deserialize(from)? {
        None => return Ok(None),
        Some(Content::Text(text)) => return Ok(Some(text)),
        Some(Content::Parts(parts)) => parts,
    };
    let texts = parts.into_iter().map(|part| match part {
        Part {
            r#type,
            text: Some(text),
        } if r#type == "text" => Ok(text),
        Part { r#type, .. } => Err(serde::de::Error::custom(format!(
            "the model reads text alone, not {type}"
        ))),
    });
    texts.collect::<Result<String, _>>().map(Some)
}

/// A request that the model can answer.
#[derive(Debug)]
pub(crate) struct Question {
    asked: Asked,
    reply: Reply,
    /// How many tokens the model reads first.
    prompt: usize,
}

impl Question {
    /// Asks it at `desk`, for an answer that begins with `head`.
    ///
    /// # Errors
    ///
    /// If too many others wait there.
    pub(crate) fn put(self, desk: &Desk, head: Head) -> Result<Telling, Fault> {
        let answer = desk.ask(self.asked).map_err(|Crowded| {
            let why = "too many requests wait for the model: try again soon".to_owned();
            Fault::new(StatusCode::SERVICE_UNAVAILABLE, why)
        })?;
        Ok(Telling::new(head, answer, self.reply, self.prompt))
    }
}

/// Ends an answer where `reply` stops, so that nothing is computed that nobody
/// is told.
fn stops_with(mut reply: Reply) -> impl FnMut(Token) -> Hears {
    let mut told = Vec::new();
    move |token| {
        told.clear();
        // What does not read fails where the answer is told.
        match reply.take(token, &mut told) {
            Ok(Heard::More) => Hears::More,
            Ok(Heard::Stop) | Err(_) => Hears::Enough,
        }
    }
}

impl Chat {
    /// The model that is asked.
    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    /// How the answer is to be sent.
    pub(crate) const fn delivery(&self) -> Delivery {
        self.stream
    }

    /// Whether a stream is to end with how many tokens there were.
    pub(crate) fn tells_usage(&self) -> bool {
        let options = self.stream_options.as_ref();
        options.is_some_and(|options| options.include_usage == Some(true))
    }

    /// What to ask the model of `talk`, which picks with `seed` unless the
    /// request has its own.
    ///
    /// # Errors
    ///
    /// If the request wants something that the model or this server cannot do.
    pub(crate) fn question(self, talk: &Arc<Talk>, seed: Seed) -> Result<Question, Fault> {
        self.known()?;
        let sampling = self.sampling(talk, seed)?;
        let most = self.max_completion_tokens.or(self.max_tokens);
        // A model that may call none is not told of any.
        let may_call = match &self.tool_choice {
            None => true,
            Some(choice) if choice == "auto" => true,
            Some(choice) if choice == "none" => false,
            Some(_) => return Err(Fault::cannot("tool_choice", "other than auto or none")),
        };
        let tools = self.tools.filter(|tools| may_call && tools.is_true());
        let thinks = self.reasoning_effort.map(|effort| effort != Effort::None);
        let others = self.others.unwrap_or_else(|| context! {});
        let others = match thinks {
            Some(thinks) => context! { enable_thinking => thinks, ..others },
            None => others,
        };
        let tells = if tools.is_some() {
            Calls::May
        } else {
            Calls::Never
        };
        let told = Told::new(Value::from(Serde(&self.messages)), tools, others);
        let prompt = talk.prompt(&told).map_err(Fault::wrong)?;
        let stops = match self.stop {
            None => Vec::new(),
            Some(Stops::One(stop)) => vec![stop],
            Some(Stops::Many(stops)) => stops,
        };
        let stops: Vec<_> = stops.into_iter().filter(|stop| !stop.is_empty()).collect();
        let listens = !stops.is_empty();
        let reply = Reply::new(Arc::clone(talk), &prompt, tells, stops);
        let read = prompt.len();
        let asked = talk.asked(prompt, most.unwrap_or(usize::MAX), sampling);
        Ok(Question {
            asked: if listens {
                asked.heard_by(stops_with(reply.clone()))
            } else {
                asked
            },
            reply,
            prompt: read,
        })
    }

    /// Whether what this server knows one value of has it.
    fn known(&self) -> Result<(), Fault> {
        let numbers = [
            ("n", self.n, 1.0),
            ("top_p", self.top_p, 1.0),
            ("frequency_penalty", self.frequency_penalty, 0.0),
            ("presence_penalty", self.presence_penalty, 0.0),
        ];
        for (name, number, known) in numbers {
            if number.is_some_and(|number| number.total_cmp(&known).is_ne()) {
                return Err(Fault::cannot(name, &format!("other than {known}")));
            }
        }
        if self.logprobs == Some(true) {
            return Err(Fault::cannot("logprobs", "true"));
        }
        match &self.response_format {
            Some(format) if format.r#type != "text" => {
                Err(Fault::cannot("response_format", "other than text"))
            }
            Some(_) | None => Ok(()),
        }
    }

    fn sampling(&self, talk: &Talk, seed: Seed) -> Result<Sampling, Fault> {
        let temperature = self.temperature.unwrap_or_else(|| talk.temperature());
        let temperature = (temperature <= 2.0)
            .then(|| Temperature::new(temperature))
            .flatten()
            .ok_or_else(|| Fault::wrong("temperature is a number from 0 to 2".to_owned()))?;
        let own = |own: i64| Sha256::digest(own.to_le_bytes()).into();
        let seed = self.seed.map_or(seed, own);
        Ok(Sampling::new(temperature, seed))
    }
}
