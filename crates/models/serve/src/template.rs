//! How a model is told a conversation: by the template, in Jinja, that it was
//! published with.

use std::{io, sync::Arc};

use minijinja::{Environment, ErrorKind, Value, syntax::SyntaxConfig, value::ValueKind};
use serde::Serialize as _;
use serde_json::ser::Formatter;

/// The one template's name.
const CHAT: &str = "chat";

/// What makes a text of a conversation.
#[derive(Debug)]
pub(crate) struct Template(Environment<'static>);

impl Template {
    /// Of the template's `source`.
    pub(crate) fn new(source: String) -> Result<Self, minijinja::Error> {
        let mut environment = Environment::new();
        // As those who publish models have them rendered.
        let mut syntax = SyntaxConfig::builder();
        environment.set_syntax(syntax.trim_blocks(true).lstrip_blocks(true).build()?);
        environment
            .set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
        environment.add_filter("tojson", as_python_writes);
        environment.add_function("raise_exception", refuse);
        environment.add_template_owned(CHAT, source)?;
        Ok(Self(environment))
    }

    /// The text of what `context` says.
    pub(crate) fn render(&self, context: Value) -> Result<String, minijinja::Error> {
        self.0.get_template(CHAT)?.render(context)
    }
}

/// What a template says when it does not take a conversation.
fn refuse(why: String) -> Result<Value, minijinja::Error> {
    Err(minijinja::Error::new(ErrorKind::InvalidOperation, why))
}

/// `value` in JSON, with the spaces that Python puts: models learnt it so.
fn as_python_writes(value: &Value) -> Result<String, minijinja::Error> {
    let bad = |why| minijinja::Error::new(ErrorKind::BadSerialization, format!("{why}"));
    let mut written = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(&mut written, Python);
    value.serialize(&mut writer).map_err(bad)?;
    String::from_utf8(written)
        .map_err(|why| minijinja::Error::new(ErrorKind::BadSerialization, format!("{why}")))
}

/// Puts a space after each comma and colon.
struct Python;

impl Formatter for Python {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

/// `value` with every text in it, at any depth, changed by `change`.
pub(crate) fn each_text(value: &Value, change: &Arc<dyn Fn(&str) -> String>) -> Value {
    match value.kind() {
        ValueKind::String => value
            .as_str()
            .map_or_else(Value::default, |text| Value::from(change(text))),
        ValueKind::Seq | ValueKind::Iterable => value
            .try_iter()
            .into_iter()
            .flatten()
            .map(|one| each_text(&one, change))
            .collect::<Vec<_>>()
            .into(),
        ValueKind::Map => Value::from_pairs(value.try_iter().into_iter().flatten().map(|key| {
            let held = value.get_item(&key).unwrap_or_default();
            (each_text(&key, change), each_text(&held, change))
        })),
        // Nothing else has a text in it.
        ValueKind::Undefined | ValueKind::None | ValueKind::Bool | ValueKind::Number | _ => {
            value.clone()
        }
    }
}
