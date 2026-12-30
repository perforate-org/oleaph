//! The statements that something is to be learned from one by one: those that
//! were slow, and those that failed.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_logs::{Entry, Lines, Logs, Moment, Outcome, Owner, Place, Trigger, Work};
use parking_lot::Mutex;

use crate::{Language, Statement};

/// How many that failed are told apart within a minute, by what they were and
/// why. All others are one for each reason, language and space.
const MOST: usize = 1_000;

/// Notes in the logs of a node what is remarkable of the statements it was
/// asked, by the database of their space.
#[derive(Debug)]
pub(crate) struct Remarks {
    /// Whoever holds them closes them, whatever is asked.
    logs: Weak<Logs>,
    /// Those that failed lately.
    failed: Mutex<BTreeMap<Failure, Again>>,
}

/// A statement that failed, and why.
type Failure = (Arc<Statement>, Cow<'static, str>);

/// What failed as something did that is in the logs already.
#[derive(Debug, Default)]
struct Again {
    times: u64,
    /// How long the longest took.
    longest: Duration,
}

impl Remarks {
    pub(crate) fn in_logs(logs: &Arc<Logs>) -> Self {
        Self {
            logs: Arc::downgrade(logs),
            failed: Mutex::default(),
        }
    }

    /// `statement` took `took` until just now and was answered with so many
    /// `rows`: it is noted if it was slow.
    pub(crate) fn answered(&self, statement: &Statement, took: Duration, rows: u64) {
        let language = statement.language();
        if took >= language.slow() {
            let outcome = match language {
                Language::Sql | Language::Gql => Outcome::Rows(rows),
                // What a command gives is no rows.
                Language::Redis => Outcome::Done,
            };
            self.note(statement, outcome, (took, 1));
        }
    }

    /// `statement` failed so many `times` just now, for the reason `why`, each
    /// after `took`. The first is noted at once, and those that follow
    /// together, [within the minute](Self::settle).
    pub(crate) fn failed(
        &self,
        statement: &Arc<Statement>,
        why: Cow<'static, str>,
        (took, times): (Duration, u64),
    ) {
        let mut failed = self.failed.lock();
        let mut failure = (Arc::clone(statement), why);
        if failed.len() >= MOST && !failed.contains_key(&failure) {
            failure.0 = Arc::new(statement.others());
        }
        if let Some(again) = failed.get_mut(&failure) {
            again.times = again.times.saturating_add(times);
            again.longest = again.longest.max(took);
            return;
        }
        let outcome = Outcome::Failed(failure.1.clone().into_owned());
        let _new = failed.insert(failure, Again::default());
        drop(failed);
        self.note(statement, outcome, (took, times));
    }

    /// Notes what failed again since it was called last, and forgets what did
    /// not: the next time that it does is noted at once.
    pub(crate) fn settle(&self) {
        let mut failed = self.failed.lock();
        failed.retain(|_, again| again.times > 0);
        for ((statement, why), again) in &mut *failed {
            let Again { times, longest } = std::mem::take(again);
            let outcome = Outcome::Failed(why.clone().into_owned());
            self.note(statement, outcome, (longest, times));
        }
    }

    /// Writes that `statement` came to `outcome` so many `times`, the last
    /// just now, and took `took`.
    fn note(&self, statement: &Statement, outcome: Outcome, (took, times): (Duration, u64)) {
        let Some(logs) = self.logs.upgrade() else {
            return;
        };
        let trigger = match statement.language() {
            Language::Sql => Trigger::Sql,
            Language::Gql => Trigger::Gql,
            Language::Redis => Trigger::Redis,
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let began = now.unwrap_or_default().saturating_sub(took);
        let began = Moment::from_millis(u64::try_from(began.as_millis()).unwrap_or(u64::MAX));
        let work = Work::statement(trigger, statement.text());
        let entry = Entry::new(began, work, outcome, Lines::NONE);
        let owner = Owner::database(Place::Space(statement.space()));
        logs.of(owner).keep(entry.costing(took, 0).times(times));
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_logs::{Limits, Logs, Owner, Place, Query};

    use super::{MOST, Remarks};
    use crate::{Language, Statement};

    /// What is noted of the space 1: what it was, how long it took and how
    /// often it was.
    fn noted(logs: &Logs) -> Vec<(String, u128)> {
        let found = logs
            .find(&Owner::database(Place::Space(1)), &Query::last(9_999))
            .unwrap();
        let entries = found.entries().iter();
        let told = entries.map(|entry| {
            let said = entry.to_string();
            let (said, _number) = said.split_once(" request ").unwrap();
            (said.to_owned(), entry.took().as_millis())
        });
        told.collect()
    }

    fn statement(language: Language, text: &str) -> Arc<Statement> {
        Arc::new(Statement::of(1, language, text))
    }

    /// The logs in a new folder, and what notes in them.
    fn open() -> (tempfile::TempDir, Arc<Logs>, Remarks) {
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path(), Limits::default()).unwrap());
        let remarks = Remarks::in_logs(&logs);
        (dir, logs, remarks)
    }

    //= docs/queries.md#see-each-one-that-is-slow-or-fails
    //# SQL and GQL are slow from 100 ms on, and a Redis command from 10 ms on.
    #[test]
    fn a_slow_one_is_noted_without_its_values() {
        let (_dir, logs, remarks) = open();
        let millis = Duration::from_millis;
        for (language, slow) in [
            (Language::Sql, 100),
            (Language::Gql, 100),
            (Language::Redis, 10),
        ] {
            let one = statement(language, "GET");
            remarks.answered(&one, millis(slow - 1), 2);
            remarks.answered(&one, millis(slow), 3);
        }
        remarks.answered(&statement(Language::Sql, "SELECT 5"), millis(900), 1);
        let mut all = noted(&logs);
        all.sort();
        let expected = [
            ("gql GET 3 rows", 100),
            ("redis GET ok", 10),
            ("sql GET 3 rows", 100),
            ("sql SELECT ? 1 row", 900),
        ];
        assert_eq!(all, expected.map(|(said, took)| (said.to_owned(), took)));
    }

    //= docs/queries.md#see-each-one-that-is-slow-or-fails
    //# Those of the same statement for the same reason that follow within a minute show as
    //# one, with their number and the time of the longest.
    #[test]
    fn those_that_fail_alike_are_noted_together() {
        let (_dir, logs, remarks) = open();
        let one = statement(Language::Sql, "SELECT 1");
        let fail = |why: &'static str, millis, times| {
            let took = Duration::from_millis(millis);
            remarks.failed(&one, Cow::Borrowed(why), (took, times));
        };
        fail("twice", 1, 1);
        fail("once", 2, 1);
        fail("twice", 7, 2);
        fail("twice", 5, 1);
        let mut told = vec![
            ("sql SELECT ? failed".to_owned(), 1),
            ("sql SELECT ? failed".to_owned(), 2),
        ];
        let sorted = || {
            let mut all = noted(&logs);
            all.sort();
            all
        };
        assert_eq!(sorted(), told, "the first of each at once");
        remarks.settle();
        told.push(("sql SELECT ? failed 3 times".to_owned(), 7));
        assert_eq!(sorted(), told);
        fail("twice", 9, 1);
        assert_eq!(sorted(), told, "it goes on");
        remarks.settle();
        remarks.settle();
        told.insert(2, ("sql SELECT ? failed".to_owned(), 9));
        assert_eq!(sorted(), told);
        fail("twice", 9, 1);
        told.insert(2, ("sql SELECT ? failed".to_owned(), 9));
        assert_eq!(sorted(), told, "it did not for a while");
    }

    #[test]
    fn those_past_the_room_are_noted_by_their_reason() {
        let (_dir, logs, remarks) = open();
        for table in 0..MOST + 3 {
            let one = statement(Language::Sql, &format!("SELECT a FROM t{table}"));
            remarks.failed(&one, Cow::Borrowed("why"), (Duration::ZERO, 1));
        }
        assert_eq!(remarks.failed.lock().len(), MOST + 1);
        remarks.settle();
        let last = noted(&logs).pop().unwrap();
        assert_eq!(last.0, "sql (others) failed 2 times");
    }

    #[test]
    fn logs_that_closed_are_told_nothing() {
        let (_dir, logs, remarks) = open();
        drop(logs);
        let one = statement(Language::Sql, "SELECT 1");
        remarks.answered(&one, Duration::from_secs(1), 1);
    }
}
