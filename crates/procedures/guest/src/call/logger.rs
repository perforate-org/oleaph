//! What a call says through the crate `log`, handed to the node that runs it.

use std::fmt::{self, Write as _};

use log::kv::{self, Key, Value, VisitSource, VisitValue};
use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::__bindings::oleaph::db::log as node;

#[cfg(feature = "tracing")]
mod spans;

/// Has what the call says from now on logged by the node, unless the app set
/// a logger of its own.
pub(crate) fn install() {
    if log::set_logger(&NODE).is_ok() {
        log::set_max_level(LevelFilter::Debug);
    }
    #[cfg(feature = "tracing")]
    spans::install();
}

/// Hands each line to what it holds, with its level.
struct Told(fn(node::Level, &str));

/// The node that runs the call.
static NODE: Told = Told(node::print);

impl Log for Told {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        level(metadata.level()).is_some()
    }

    fn log(&self, record: &Record<'_>) {
        if let Some(level) = level(record.level()) {
            (self.0)(level, &worded(record));
        }
    }

    fn flush(&self) {}
}

/// What the node calls `level`, if it keeps what is said at that.
const fn level(level: Level) -> Option<node::Level> {
    match level {
        Level::Error => Some(node::Level::Error),
        Level::Warn => Some(node::Level::Warn),
        Level::Info => Some(node::Level::Info),
        Level::Debug => Some(node::Level::Debug),
        Level::Trace => None,
    }
}

/// A record's message; as JSON, with the values that stand beside it, when
/// there are any.
fn worded(record: &Record<'_>) -> String {
    let message = record.args().to_string();
    let values = record.key_values();
    if values.count() == 0 {
        return message;
    }
    let mut line = Line(format!("{{\"message\":{}", quoted(&message)));
    if values.visit(&mut line).is_err() {
        return message;
    }
    line.0.push('}');
    line.0
}

/// `text` as a string of JSON. By hand: `serde_json` would add its size to
/// every app, also those that log nothing.
fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len().saturating_add(2));
    quoted.push('"');
    for letter in text.chars() {
        match letter {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            control @ '\0'..='\u{1f}' => {
                let _written = write!(quoted, "\\u{:04x}", u32::from(control));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// An object of JSON that is being written, without its end.
struct Line(String);

impl<'kvs> VisitSource<'kvs> for Line {
    fn visit_pair(&mut self, key: Key<'kvs>, value: Value<'kvs>) -> Result<(), kv::Error> {
        self.0.push(',');
        self.0.push_str(&quoted(key.as_str()));
        self.0.push(':');
        value.visit(Written(&mut self.0))
    }
}

/// Writes one value as JSON: what JSON has no word for as text.
struct Written<'line>(&'line mut String);

impl Written<'_> {
    /// Writes what reads the same in JSON as in Rust.
    fn bare(&mut self, value: impl fmt::Display) {
        self.0.push_str(&value.to_string());
    }

    fn text(&mut self, value: impl fmt::Display) {
        self.0.push_str(&quoted(&value.to_string()));
    }

    /// Writes a number, or as text what is none.
    fn float(&mut self, value: f64) {
        if value.is_finite() {
            self.bare(value);
        } else {
            self.text(value);
        }
    }
}

impl VisitValue<'_> for Written<'_> {
    fn visit_any(&mut self, value: Value<'_>) -> Result<(), kv::Error> {
        self.text(value);
        Ok(())
    }

    fn visit_null(&mut self) -> Result<(), kv::Error> {
        self.bare("null");
        Ok(())
    }

    fn visit_u64(&mut self, value: u64) -> Result<(), kv::Error> {
        self.bare(value);
        Ok(())
    }

    fn visit_i64(&mut self, value: i64) -> Result<(), kv::Error> {
        self.bare(value);
        Ok(())
    }

    fn visit_f64(&mut self, value: f64) -> Result<(), kv::Error> {
        self.float(value);
        Ok(())
    }

    fn visit_bool(&mut self, value: bool) -> Result<(), kv::Error> {
        self.bare(value);
        Ok(())
    }

    fn visit_str(&mut self, value: &str) -> Result<(), kv::Error> {
        self.text(value);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fmt::Write as _;

    use log::kv::Value;
    use log::{Level, Log as _, Record};

    use super::{Told, node, worded};

    #[test]
    fn a_line_is_told_at_its_level_and_a_trace_is_not() {
        thread_local! {
            static TOLD: RefCell<String> = const { RefCell::new(String::new()) };
        }
        let told = Told(|level: node::Level, line| {
            TOLD.with_borrow_mut(|told| writeln!(told, "{level:?} {line}").unwrap());
        });
        for level in Level::iter() {
            let args = format_args!("a");
            let record = Record::builder().level(level).args(args).build();
            assert_eq!(told.enabled(record.metadata()), level != Level::Trace);
            told.log(&record);
        }
        let all = "Level::Error a\nLevel::Warn a\nLevel::Info a\nLevel::Debug a\n";
        assert_eq!(TOLD.take(), all);
    }

    fn said(beside: &[(&str, Value<'_>)]) -> String {
        worded(
            &Record::builder()
                .args(format_args!("sold \"{}\"", "out"))
                .key_values(&beside)
                .build(),
        )
    }

    #[test]
    fn a_message_alone_stands_as_it_is() {
        assert_eq!(said(&[]), "sold \"out\"");
    }

    #[test]
    fn values_beside_it_make_it_json() {
        let line = said(&[
            ("user", Value::from(5_u64)),
            ("left", Value::from(-1_i64)),
            ("share", Value::from(0.5)),
            ("rate", Value::from(f64::NAN)),
            ("paid", Value::from(false)),
            ("na\"me", Value::from("a\n\t\\b")),
            ("at", Value::from_debug(&Some(1))),
            ("none", Value::null()),
        ]);
        let shown = concat!(
            r#"{"message":"sold \"out\"","user":5,"left":-1,"share":0.5,"rate":"NaN","#,
            r#""paid":false,"na\"me":"a\n\u0009\\b","at":"Some(1)","none":null}"#,
        );
        assert_eq!(line, shown);
    }
}
