//! How a call is shown to whoever looks after its app. Nothing in it moves the
//! cursor of a terminal, whatever the app printed.

use std::fmt;

use super::{Entry, Outcome};
use crate::lines::plain;

/// The call, but for when it was and how long it took, in one line; then the
/// lines that it printed, each after its level, and why it failed, set in:
///
/// ```text
/// http /pay 500 request <number> shard 3 version 5f0c2ad1b9e4
///     info   paying
///     error  declined
/// ```
///
/// What happened to the node is told in one line, `node warn  <what>`.
impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let came = match &self.outcome {
            Outcome::Answered(status) => status.to_string(),
            Outcome::Done => "ok".to_owned(),
            Outcome::Failed(_) => "failed".to_owned(),
            Outcome::Rows(1) => "1 row".to_owned(),
            Outcome::Rows(rows) => format!("{rows} rows"),
            Outcome::Happened(level) => {
                let what = plain(self.work.asked()).replace('\n', " ");
                return writeln!(
                    f,
                    "{} {:<5} {what}",
                    self.work.trigger().name(),
                    level.name()
                );
            }
        };
        let asked = plain(self.work.asked()).replace('\n', " ");
        let called = format!("{} {asked}", self.work.trigger().name());
        write!(f, "{} {came}", called.trim_end())?;
        if self.times > 1 {
            write!(f, " {} times", self.times)?;
        }
        write!(f, " request {}", self.request)?;
        // A statement ran no app, and on as many shards as it took.
        if let Some(version) = self.work.short_version() {
            write!(f, " shard {} version {version}", self.shard)?;
        }
        writeln!(f)?;
        let mut next = 0_u32;
        for line in self.lines.iter() {
            passed(f, line.number().saturating_sub(next))?;
            next = line.number().saturating_add(1);
            set_in(f, line.level().name(), line.text())?;
        }
        passed(f, self.lines.count().saturating_sub(next))?;
        if let Some(effort) = &self.effort {
            set_in(f, "read", &effort.to_string())?;
        }
        let reason = self.outcome.reason();
        reason.map_or(Ok(()), |reason| set_in(f, "failed", reason))
    }
}

/// Says that `count` lines are not shown, if there are any.
fn passed(f: &mut fmt::Formatter<'_>, count: u32) -> fmt::Result {
    if count == 0 {
        return Ok(());
    }
    writeln!(f, "    … {count} more")
}

/// Adds the lines of `text`, each after `label`.
fn set_in(f: &mut fmt::Formatter<'_>, label: &str, text: &str) -> fmt::Result {
    let text = plain(text);
    let mut lines = text.split('\n');
    lines.try_for_each(|line| writeln!(f, "    {label:<6} {line}"))
}

#[cfg(test)]
mod tests {
    use crate::{Effort, Entry, Level, Lines, Moment, Outcome, RequestId, Trigger, Work};

    fn entry((trigger, asked): (Trigger, &str), outcome: Outcome, lines: Lines) -> Entry {
        let work = Work::new([0xAB; 32], trigger, asked);
        let number = RequestId::hashed([1; 16]);
        Entry::new(Moment::from_millis(1), work, outcome, lines)
            .of(number)
            .on(3)
    }

    /// What `entry` says after its first line.
    fn set_in(entry: &Entry) -> String {
        let said = entry.to_string();
        let (_, rest) = said.split_once('\n').unwrap();
        rest.to_owned()
    }

    #[test]
    fn a_statement_says_what_it_read() {
        let work = (Trigger::Sql, "SELECT ?");
        let entry = entry(work, Outcome::Rows(1), Lines::NONE);
        assert_eq!(set_in(&entry), "");
        assert_eq!(entry.effort(), None);
        let effort = Effort::reading(9).by(["title"]);
        let entry = entry.after(effort.clone());
        assert_eq!(entry.effort(), Some(&effort));
        assert_eq!(set_in(&entry), "    read   9 rows by title\n");
    }

    #[test]
    fn a_call_says_what_it_was_and_came_to() {
        let number = RequestId::hashed([1; 16]);
        let rest = format!("request {number} shard 3 version abababababab");
        for (work, outcome, called) in [
            (
                (Trigger::Http, "/a\nb"),
                Outcome::Answered(500),
                "http /a b 500",
            ),
            ((Trigger::Message, "add"), Outcome::Done, "message add ok"),
            ((Trigger::Setup, ""), Outcome::Done, "setup ok"),
            (
                (Trigger::Procedure, "add"),
                Outcome::Failed("why".to_owned()),
                "procedure add failed",
            ),
        ] {
            let entry = entry(work, outcome, Lines::NONE);
            let said = entry.to_string();
            assert_eq!(said.lines().next(), Some(&*format!("{called} {rest}")));
        }
    }

    #[test]
    fn a_statement_says_what_it_was_and_came_to() {
        let number = RequestId::hashed([1; 16]);
        let failed = Outcome::Failed("23505 unique_violation".to_owned());
        for (outcome, times, came) in [
            (Outcome::Rows(1), 1, "1 row"),
            (Outcome::Rows(0), 1, "0 rows"),
            (failed, 7, "failed 7 times"),
        ] {
            let work = Work::statement(Trigger::Sql, "SELECT ?");
            let entry = Entry::new(Moment::from_millis(1), work, outcome, Lines::NONE);
            let said = entry.of(number).times(times).to_string();
            let expected = format!("sql SELECT ? {came} request {number}");
            assert_eq!(said.lines().next(), Some(&*expected));
        }
    }

    #[test]
    fn what_it_printed_is_set_in_and_moves_no_cursor() {
        let mut lines = Lines::NONE;
        lines.push(Level::Info, "a\x1b[2J");
        lines.push(Level::Error, "b");
        let failed = Outcome::Failed("out of\nfuel".to_owned());
        let entry = entry((Trigger::Http, "/"), failed, lines);
        let expected =
            "    info   a\u{fffd}[2J\n    error  b\n    failed out of\n    failed fuel\n";
        assert_eq!(set_in(&entry), expected);
    }

    #[test]
    fn lines_that_are_not_kept_are_counted_where_they_were() {
        let mut lines = Lines::NONE;
        for number in 0..1000 {
            lines.push(Level::Info, &format!("line {number}"));
        }
        let kept = lines.iter().count();
        let all = entry((Trigger::Http, "/"), Outcome::Done, lines);
        let said = set_in(&all);
        let passed = format!("\n    … {} more\n", 1000 - kept);
        assert!(said.contains(&passed), "{said}");
        assert_eq!(said.lines().count(), kept + 1);
        assert!(said.ends_with("line 999\n"), "{said}");
        let first = set_in(&all.only(|line| line.number() == 0));
        assert_eq!(first, "    info   line 0\n    … 999 more\n");
    }

    #[test]
    fn what_happened_to_the_node_is_told_in_a_line() {
        let work = Work::statement(Trigger::Node, "n2 leads\nshard 3");
        let warned = Outcome::Happened(Level::Warn);
        let entry = Entry::new(Moment::from_millis(1), work, warned, Lines::NONE);
        assert_eq!(entry.to_string(), "node warn  n2 leads shard 3\n");
        assert!(!entry.is_quiet());
        assert!(entry.concerns(Level::Warn, "leads"));
        assert!(!entry.concerns(Level::Error, "leads"));
    }
}
