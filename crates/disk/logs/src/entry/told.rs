//! How a call is told to a program that shows it, such as the console in the
//! browser.

use serde::{Serialize, Serializer};

use super::Entry;
use crate::Line;

/// The names of its parts are those that the program goes by.
#[derive(Serialize)]
struct Told<'a> {
    /// When it began, in milliseconds since the Unix epoch.
    at: u64,
    /// What it was called by, such as `http`, and which path or procedure.
    trigger: &'static str,
    asked: &'a str,
    /// What it answered an HTTP request with.
    status: Option<u16>,
    /// Why it failed, if it did.
    failed: Option<&'a str>,
    /// How much what it came to matters.
    level: &'static str,
    request: String,
    /// The id of its shard, which a number in JavaScript may not hold.
    shard: String,
    version: String,
    /// How long it took, in microseconds.
    took: u64,
    /// How many lines it printed, those that are not here too.
    printed: u32,
    lines: Vec<Printed<'a>>,
}

/// A line that it printed.
#[derive(Serialize)]
struct Printed<'a> {
    /// Which of its lines it is, from 0 on.
    number: u32,
    level: &'static str,
    text: &'a str,
}

impl<'a> From<&'a Line> for Printed<'a> {
    fn from(line: &'a Line) -> Self {
        Self {
            number: line.number(),
            level: line.level().name(),
            text: line.text(),
        }
    }
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let told = Told {
            at: self.at.millis(),
            trigger: self.work.trigger.name(),
            asked: &self.work.asked,
            status: self.outcome.status(),
            failed: self.outcome.reason(),
            level: self.level().name(),
            request: self.request.to_string(),
            shard: self.shard.to_string(),
            version: self.work.short_version(),
            took: self.took,
            printed: self.lines.count(),
            lines: self.lines.iter().map(Printed::from).collect(),
        };
        told.serialize(serializer)
    }
}
