//! What a call logged, for a program that knows nothing of this one: in the
//! words of [OpenTelemetry], where it has some.
//!
//! [OpenTelemetry]: https://opentelemetry.io/docs/specs/semconv/

use std::borrow::Cow;

use crate::Level;

/// All that is told of a call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Records<'a> {
    /// The app's version, in hexadecimal digits, if it was a call of one.
    pub version: Option<String>,
    /// One for each line it printed, then one for what it came to.
    pub all: Vec<Record<'a>>,
}

/// A line, or what a call came to.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Record<'a> {
    /// What tells it from the others of the call.
    pub name: String,
    /// What kind of thing happened, if it is no line.
    pub event: Option<&'static str>,
    /// How much it matters.
    pub level: Level,
    /// What it says.
    pub text: Cow<'a, str>,
    /// What else there is to know, by its name.
    pub facts: Vec<(&'static str, Fact<'a>)>,
}

/// Something about a call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Fact<'a> {
    /// A text.
    Text(Cow<'a, str>),
    /// How many of something.
    Count(u64),
    /// How long something took, in seconds.
    Seconds(f64),
    /// Several names.
    Names(Vec<&'a str>),
}

impl<'a> Fact<'a> {
    pub(super) fn text(text: &'a str) -> Self {
        Self::Text(text.into())
    }
}
