//! A model that says what it is told to, with a tokenizer of bytes.

use std::{collections::BTreeMap, path::Path};

use oleaph_canon::{Digest, Engine, Failed, Part, Place, Token};
use serde_json::json;
use tempfile::TempDir;

use crate::{Talk, words::Words};

/// Its special tokens and those that are not, from 256 on.
const ADDED: [(&str, bool); 6] = [
    ("<|im_start|>", true),
    ("<|im_end|>", true),
    ("<think>", false),
    ("</think>", false),
    ("<tool_call>", false),
    ("</tool_call>", false),
];

/// Each message, then the functions, then what the template is given besides.
const TEMPLATE: &str = "\
{%- if messages[0].content == 'refuse me' %}{{ raise_exception('no such talk') }}{% endif %}
{% for message in messages %}
    {{- '<|im_start|>' + message.role + '\\n' + (message.content or '-') + '<|im_end|>\\n' -}}
{% endfor %}
{% if tools %}
{{ tools | tojson }}
{% endif %}
{% if enable_thinking is defined %}
thinking: {{ enable_thinking }}
{% endif %}
<|im_start|>assistant
{% if begin_thinking %}
<think>
{% endif %}";

/// The character that stands for `byte` in the files of tokenizers: itself if
/// it is seen, or one from U+0100 on.
fn letter(byte: u8) -> char {
    let seen = |of: u8| matches!(of, b'!'..=b'~' | 0xa1..=0xac | 0xae..);
    if seen(byte) {
        return char::from(byte);
    }
    let unseen = (0..byte).filter(|&byte| !seen(byte)).count();
    char::from_u32(0x100 + u32::try_from(unseen).unwrap()).unwrap()
}

fn tokenizer() -> serde_json::Value {
    let vocab: BTreeMap<_, _> = (0..=255).map(|byte| (letter(byte), byte)).collect();
    let added: Vec<_> = (256..)
        .zip(ADDED)
        .map(|(id, (content, special))| {
            json!({
                "id": id, "content": content, "special": special, "normalized": false,
                "single_word": false, "lstrip": false, "rstrip": false,
            })
        })
        .collect();
    let bytes = json!({
        "type": "ByteLevel", "add_prefix_space": false, "trim_offsets": false, "use_regex": false,
    });
    json!({
        "version": "1.0", "truncation": null, "padding": null, "normalizer": null,
        "post_processor": null, "added_tokens": added, "pre_tokenizer": bytes, "decoder": bytes,
        "model": {
            "type": "BPE", "dropout": null, "unk_token": null, "continuing_subword_prefix": null,
            "end_of_word_suffix": null, "fuse_unk": false, "byte_fallback": false,
            "ignore_merges": false, "vocab": vocab, "merges": [],
        },
    })
}

/// The files next to the numbers of a model.
pub(super) fn files() -> TempDir {
    let files = tempfile::tempdir().unwrap();
    write(files.path(), "tokenizer.json", &tokenizer());
    let configured = json!({ "chat_template": TEMPLATE });
    write(files.path(), "tokenizer_config.json", &configured);
    let generating = json!({ "eos_token_id": [257, 0], "temperature": 0.5 });
    write(files.path(), "generation_config.json", &generating);
    files
}

pub(super) fn write(files: &Path, name: &str, json: &serde_json::Value) {
    std::fs::write(files.join(name), json.to_string()).unwrap();
}

pub(super) fn talk() -> Talk {
    Talk::open(files().path()).unwrap()
}

/// The tokens of `text`, in which those that were added go by their names.
pub(super) fn tokens(text: &str) -> Vec<Token> {
    Words::new(tokenizer().to_string().as_bytes())
        .unwrap()
        .encode(text)
        .unwrap()
}

/// The other way round, with `[n]` for the token `n` that was added.
pub(super) fn spelled(tokens: &[Token]) -> String {
    let mut bytes = Vec::new();
    for token in tokens {
        match u8::try_from(token.number()) {
            Ok(byte) => bytes.push(byte),
            Err(_) => bytes.extend(format!("[{}]", token.number()).bytes()),
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// Goes on with the same text after every prompt.
#[derive(Debug)]
pub(super) struct Parrot {
    says: Vec<Token>,
    /// At each place, how many tokens were read, and where the first was picked.
    read: [(usize, Option<usize>); 2],
    context: usize,
}

impl Parrot {
    pub(super) fn new(says: &str) -> Self {
        Self {
            says: tokens(says),
            read: [(0, None); 2],
            context: 400,
        }
    }

    /// The same, which takes texts of so many tokens.
    pub(super) fn with_context(self, context: usize) -> Self {
        Self { context, ..self }
    }
}

impl Engine for Parrot {
    fn model(&self) -> Digest {
        [7; 32]
    }

    fn places(&self) -> usize {
        self.read.len()
    }

    fn context(&self) -> usize {
        self.context
    }

    fn batch(&self) -> usize {
        1000
    }

    fn knows(&self, _token: Token) -> bool {
        true
    }

    /// Fails once it has nothing more to say.
    fn read(&mut self, parts: &[Part<'_>]) -> Result<Vec<Vec<Token>>, Failed> {
        let mut picked = Vec::new();
        for part in parts {
            let (length, first) = &mut self.read[part.place().number()];
            let mut own = Vec::new();
            for at in (0..part.tokens().len()).filter(|&at| part.picks(at)) {
                let said = *length + at - *first.get_or_insert(*length + at);
                let none = || Failed::new("it is hoarse".to_owned());
                own.push(*self.says.get(said).ok_or_else(none)?);
            }
            *length += part.tokens().len();
            picked.push(own);
        }
        Ok(picked)
    }

    fn keep(&mut self, place: Place, length: usize) {
        let read = &mut self.read[place.number()];
        *read = (length, read.1.filter(|_| length > 0));
    }

    /// It tells how much was read.
    fn memory(&mut self, place: Place) -> Result<Digest, Failed> {
        let (length, _) = self.read[place.number()];
        Ok([u8::try_from(length).unwrap_or(u8::MAX); 32])
    }
}
