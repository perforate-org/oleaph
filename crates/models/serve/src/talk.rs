//! What a model was published with, apart from its numbers: how it is told a
//! conversation, and where it says that its answer ends.

use std::{fs, path::Path, sync::Arc};

use minijinja::{Value, context};
use oleaph_canon::{Asked, Digest, Sampling, Token};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::{
    template::{Template, each_text},
    words::Words,
};

/// Why a model cannot be talked with.
#[derive(Debug, thiserror::Error)]
#[error("{file}: {why}")]
pub struct Mute {
    file: &'static str,
    why: String,
}

/// What `tokenizer_config.json` says.
#[derive(Debug, Deserialize)]
struct Configured {
    chat_template: Option<String>,
}

/// What `generation_config.json` says.
#[derive(Debug, Default, Deserialize)]
struct Generating {
    eos_token_id: Option<Ends>,
    do_sample: Option<bool>,
    temperature: Option<f32>,
}

/// One or more tokens that end an answer.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Ends {
    One(u32),
    Many(Vec<u32>),
}

/// Where a part of an answer begins or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sign {
    /// The model thinks from here on.
    Thinks,
    /// It does no longer.
    Thought,
    /// It asks for a call from here on.
    Calls,
    /// It does no longer.
    Called,
}

/// The signs that models were taught.
const SIGNS: [(&str, Sign); 4] = [
    ("<think>", Sign::Thinks),
    ("</think>", Sign::Thought),
    ("<tool_call>", Sign::Calls),
    ("</tool_call>", Sign::Called),
];

/// What a model is told.
#[derive(Debug, Clone)]
pub(crate) struct Told {
    messages: Value,
    tools: Option<Value>,
    others: Value,
}

impl Told {
    /// The `messages` so far, the `tools` that it may ask to have called, and
    /// what else its template is given, by name.
    pub(crate) const fn new(messages: Value, tools: Option<Value>, others: Value) -> Self {
        Self {
            messages,
            tools,
            others,
        }
    }
}

/// How a model is talked with.
#[derive(Debug)]
pub struct Talk {
    words: Arc<Words>,
    signs: Vec<(Token, Sign)>,
    template: Template,
    ends: Vec<Token>,
    temperature: f32,
    digest: Digest,
}

const WORDS: &str = "tokenizer.json";
const CONFIGURED: &str = "tokenizer_config.json";
/// Newer models have the template in a file of its own.
const TEMPLATE: &str = "chat_template.jinja";
const GENERATING: &str = "generation_config.json";

impl Talk {
    /// As the files next to a model's numbers in the directory `path` say.
    ///
    /// # Errors
    ///
    /// If one is missing or is not as it should be.
    pub fn open(path: &Path) -> Result<Self, Mute> {
        let mut hash = Sha256::new();
        let mut read = |file: &'static str| {
            let bytes = fs::read(path.join(file)).map_err(|why| mute(file, &why));
            // Each of its own, so that no two models have the same files in all.
            let own = bytes.as_deref().map_or_else(|_| [0; 32], sha256);
            hash.update(own);
            bytes
        };
        let words = read(WORDS)?;
        let configured = read(CONFIGURED)?;
        let apart = read(TEMPLATE).ok();
        let generating = read(GENERATING)?;
        let words = Words::new(&words).map_err(|why| mute(WORDS, &why))?;
        let (file, source) = if let Some(template) = apart {
            let source = String::from_utf8(template).map_err(|why| mute(TEMPLATE, &why))?;
            (TEMPLATE, source)
        } else {
            let Configured { chat_template } = json(CONFIGURED, &configured)?;
            let none = || mute(CONFIGURED, "it has no chat_template");
            (CONFIGURED, chat_template.ok_or_else(none)?)
        };
        let template = Template::new(source).map_err(|why| mute(file, &why))?;
        let generating: Generating = json(GENERATING, &generating)?;
        let ends = match generating.eos_token_id {
            Some(Ends::One(end)) => vec![end],
            Some(Ends::Many(ends)) => ends,
            None => return Err(mute(GENERATING, "it has no eos_token_id")),
        };
        let signs = SIGNS.iter();
        let signs = signs.filter_map(|&(name, sign)| Some((words.named(name)?, sign)));
        Ok(Self {
            signs: signs.collect(),
            words: Arc::new(words),
            template,
            ends: ends.into_iter().map(Token::new).collect(),
            temperature: match generating.do_sample {
                Some(false) => 0.0,
                Some(true) | None => generating.temperature.unwrap_or(1.0),
            },
            digest: hash.finalize().into(),
        })
    }

    /// The tokens that the model goes on from, once it was `told` this.
    ///
    /// # Errors
    ///
    /// With why the model's template does not take it.
    pub(crate) fn prompt(&self, told: &Told) -> Result<Vec<Token>, String> {
        let words = Arc::clone(&self.words);
        let mark: Arc<dyn Fn(&str) -> String> = Arc::new(move |text| words.marked(text));
        let marked = |value: &Value| each_text(value, &mark);
        let others = marked(&told.others);
        // What is named first counts: nobody else says what the messages are.
        let others = match told.tools.as_ref().map(marked) {
            Some(tools) => context! { tools => tools, ..others },
            None => others,
        };
        let own = context! {
            messages => marked(&told.messages),
            add_generation_prompt => true,
            ..others
        };
        let text = self.template.render(own).map_err(|why| {
            let why = why.detail().map_or_else(|| why.to_string(), str::to_owned);
            format!("the model's template does not take it: {why}")
        })?;
        self.words.encode(&text).map_err(|why| why.to_string())
    }

    /// Asks for what comes after `prompt`, up to where the model ends it.
    pub(crate) fn asked(&self, prompt: Vec<Token>, most: usize, sampling: Sampling) -> Asked {
        Asked::new(prompt, most, self.ends.clone(), sampling)
    }

    /// The temperature that is best for the model.
    pub(crate) const fn temperature(&self) -> f32 {
        self.temperature
    }

    /// What `token` is a sign of, if it is no text.
    pub(crate) fn sign(&self, token: Token) -> Option<Sign> {
        let found = self.signs.iter().find(|(sign, _)| *sign == token);
        found.map(|&(_, sign)| sign)
    }

    /// The text of `tokens`, without special ones: with U+FFFD at its end while
    /// a character is not complete.
    ///
    /// # Errors
    ///
    /// If the tokenizer does not know one.
    pub(crate) fn text(&self, tokens: &[Token]) -> tokenizers::Result<String> {
        self.words.decode(tokens)
    }

    /// SHA-256 over all that it depends on.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }
}

fn mute(file: &'static str, why: &(impl ToString + ?Sized)) -> Mute {
    Mute {
        file,
        why: why.to_string(),
    }
}

fn sha256(bytes: &[u8]) -> Digest {
    Sha256::digest(bytes).into()
}

fn json<'de, T: Deserialize<'de>>(file: &'static str, bytes: &'de [u8]) -> Result<T, Mute> {
    serde_json::from_slice(bytes).map_err(|why| mute(file, &why))
}
