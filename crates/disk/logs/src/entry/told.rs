//! How a call is told to a program that shows it, such as the console in the
//! browser.

use serde::{Serialize, Serializer};

use super::{Effort, Entry};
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
    /// How many rows it was answered with, when it was a statement.
    rows: Option<u64>,
    /// Why it failed, if it did.
    failed: Option<&'a str>,
    /// How much what it came to matters.
    level: &'static str,
    request: String,
    /// The id of the shard, which a number in JavaScript may not hold, and the
    /// version of the app, when one ran.
    shard: Option<String>,
    version: Option<String>,
    /// How many alike it stands for.
    times: u64,
    /// How long it took, in microseconds.
    took: u64,
    /// What it did, when it was a statement that told of that.
    effort: Option<Done<'a>>,
    /// How many lines it printed, those that are not here too.
    printed: u32,
    lines: Vec<Printed<'a>>,
}

/// What a statement did.
#[derive(Serialize)]
struct Done<'a> {
    /// How long it ran in vain before, in microseconds.
    waited: u64,
    /// How many rows it read.
    read: u64,
    /// The names of the indexes that it looked into.
    indexes: &'a [String],
}

impl<'a> From<&'a Effort> for Done<'a> {
    fn from(effort: &'a Effort) -> Self {
        Self {
            waited: u64::try_from(effort.waited().as_micros()).unwrap_or(u64::MAX),
            read: effort.read(),
            indexes: effort.indexes(),
        }
    }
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
        let version = self.work.short_version();
        let told = Told {
            at: self.at.millis(),
            trigger: self.work.trigger.name(),
            asked: &self.work.asked,
            status: self.outcome.status(),
            rows: self.outcome.rows(),
            failed: self.outcome.reason(),
            level: self.level().name(),
            request: self.request.to_string(),
            shard: version.is_some().then(|| self.shard.to_string()),
            version,
            times: self.times,
            took: self.took,
            effort: self.effort.as_ref().map(Done::from),
            printed: self.lines.count(),
            lines: self.lines.iter().map(Printed::from).collect(),
        };
        told.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::Entry;
    use crate::{Lines, Moment, Outcome, Trigger, Work};

    #[test]
    fn what_it_came_to_is_told_as_what_it_is() {
        for (outcome, status, rows) in [
            (Outcome::Answered(404), Some(404), None),
            (Outcome::Rows(7), None, Some(7)),
            (Outcome::Done, None, None),
        ] {
            let work = Work::statement(Trigger::Sql, "SELECT ?");
            let entry = Entry::new(Moment::from_millis(1), work, outcome, Lines::NONE);
            let told = serde_json::to_value(&entry).unwrap();
            let number = |name: &str| told.get(name).unwrap().as_u64();
            assert_eq!((number("status"), number("rows")), (status, rows));
        }
    }
}
