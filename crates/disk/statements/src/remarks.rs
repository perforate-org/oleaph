//! What is to be learned from one by one: the statements that were slow, those
//! that failed, and the clients that were not let in to ask any.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_logs::{
    Effort, Entry, Level, Lines, Logs, Moment, Outcome, Owner, Place, RequestId, Trigger, Work,
};
use parking_lot::Mutex;

use crate::{Language, Statement};

/// How many statements that failed are told apart within a minute, by what they
/// were and why, and how many clients. All others are one for each reason,
/// language and space.
const MOST: usize = 1_000;

/// How long a statement waits for a lock at least that is noted for it.
const LOCKED: Duration = Duration::from_secs(1);

/// Which of the statements that are answered are noted one by one. Those that
/// fail are, either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted {
    /// Those that take long for their [`Language`].
    #[default]
    Slow,
    /// All of them.
    Every,
}

impl Noted {
    /// How long one in `language` takes at least that is noted.
    pub(crate) const fn at_least(self, language: Language) -> Duration {
        match self {
            Self::Slow => language.slow(),
            Self::Every => Duration::ZERO,
        }
    }
}

/// Notes in the logs of a node what is remarkable of the statements it was
/// asked, by the database of their space.
#[derive(Debug)]
pub(crate) struct Remarks {
    /// Whoever holds them closes them, whatever is asked.
    logs: Weak<Logs>,
    noted: Noted,
    /// The statements that failed lately.
    failed: Mutex<Failures>,
    /// The clients that were not let in lately. Strangers who come from many
    /// places take no room of the statements.
    turned_away: Mutex<Failures>,
}

/// What failed, and why.
type Failure = (Subject, Cow<'static, str>);

type Failures = BTreeMap<Failure, Again>;

/// What there is something to note of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Subject {
    Statement(Arc<Statement>),
    /// A client that wanted to connect to a space from an address, `None` for
    /// all that there is no room for.
    Login(u64, Option<IpAddr>),
    /// How long a space's values are noted from then on.
    Revealed(u64, Duration),
}

impl Subject {
    /// All of its kind and space that there is no room for.
    fn others(&self) -> Self {
        match self {
            Self::Statement(statement) => Self::Statement(Arc::new(statement.others())),
            Self::Login(space, _) => Self::Login(*space, None),
            Self::Revealed(..) => self.clone(),
        }
    }

    /// The space that it is of.
    fn space(&self) -> u64 {
        match self {
            Self::Statement(statement) => statement.space(),
            Self::Login(space, _) | Self::Revealed(space, _) => *space,
        }
    }

    /// What a log says that it was.
    fn work(&self) -> Work {
        match self {
            Self::Statement(statement) => {
                let trigger = match statement.language() {
                    Language::Sql => Trigger::Sql,
                    Language::Gql => Trigger::Gql,
                    Language::Redis => Trigger::Redis,
                };
                Work::statement(trigger, statement.text())
            }
            Self::Login(_, Some(from)) => Work::statement(Trigger::Login, &from.to_string()),
            Self::Login(_, None) => Work::statement(Trigger::Login, Statement::OTHERS),
            Self::Revealed(_, Duration::ZERO) => {
                Work::statement(Trigger::Setting, "values are not noted")
            }
            Self::Revealed(_, lasting) => {
                let told = format!("values are noted for {}s", lasting.as_secs());
                Work::statement(Trigger::Setting, &told)
            }
        }
    }
}

/// What it took to ask for something.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cost<'said> {
    /// How long each took at most, until just now.
    took: Duration,
    /// How often it was asked for.
    times: u64,
    /// The number of the request that it was first asked for by, if it has one.
    request: Option<RequestId>,
    /// What was asked, with its values, if they are to be noted.
    said: Option<&'said str>,
}

impl<'said> Cost<'said> {
    /// The same, asked for by `request`.
    pub(crate) const fn of(self, request: Option<RequestId>) -> Self {
        Self { request, ..self }
    }

    /// The same, asked for in the words `said`.
    pub(crate) const fn saying(self, said: Option<&'said str>) -> Self {
        Self { said, ..self }
    }
}

impl From<(Duration, u64)> for Cost<'_> {
    /// How long each took, and how often it was asked for.
    fn from((took, times): (Duration, u64)) -> Self {
        Self {
            took,
            times,
            request: None,
            said: None,
        }
    }
}

/// What a log tells of a subject.
#[derive(Debug)]
struct Told {
    outcome: Outcome,
    effort: Option<Effort>,
    lines: Lines,
}

impl From<Outcome> for Told {
    fn from(outcome: Outcome) -> Self {
        Self {
            outcome,
            effort: None,
            lines: Lines::NONE,
        }
    }
}

/// What failed as something did that is in the logs already.
#[derive(Debug, Default)]
struct Again {
    times: u64,
    /// How long the longest took.
    longest: Duration,
}

impl Remarks {
    pub(crate) fn in_logs(logs: &Arc<Logs>, noted: Noted) -> Self {
        Self {
            logs: Arc::downgrade(logs),
            noted,
            failed: Mutex::default(),
            turned_away: Mutex::default(),
        }
    }

    /// Whether `statement` is noted when it is answered after `took`.
    pub(crate) fn notes(&self, statement: &Statement, took: Duration) -> bool {
        took >= self.noted.at_least(statement.language())
    }

    /// `statement` was answered with so many `rows`, after such an `effort`, at
    /// a `cost`: it is [noted](Self::notes) if it was slow, once, however often
    /// it was asked for.
    pub(crate) fn answered(
        &self,
        statement: &Arc<Statement>,
        cost: Cost<'_>,
        (rows, effort): (u64, Option<Effort>),
    ) {
        if self.notes(statement, cost.took) {
            let outcome = match statement.language() {
                Language::Sql | Language::Gql => Outcome::Rows(rows),
                // What a command gives is no rows.
                Language::Redis => Outcome::Done,
            };
            let subject = Subject::Statement(Arc::clone(statement));
            let told = Told {
                effort,
                ..outcome.into()
            };
            self.note(&subject, told, Cost { times: 1, ..cost });
        }
    }

    /// `statement` came by the locks that it needs at such a `cost`, before it
    /// ran: it is noted if that was long.
    pub(crate) fn locked(&self, statement: &Arc<Statement>, cost: Cost<'_>) {
        if cost.took >= LOCKED {
            let mut lines = Lines::NONE;
            lines.push(Level::Warn, "waited for a lock");
            let told = Told {
                lines,
                ..Outcome::Done.into()
            };
            let subject = Subject::Statement(Arc::clone(statement));
            self.note(&subject, told, cost);
        }
    }

    /// `statement` failed at such a `cost`, for the reason `why`. The first is noted at once, and those that follow
    /// together, [within the minute](Self::settle).
    pub(crate) fn failed(
        &self,
        statement: &Arc<Statement>,
        why: Cow<'static, str>,
        cost: Cost<'_>,
    ) {
        let subject = Subject::Statement(Arc::clone(statement));
        self.remark(&self.failed, (subject, why), cost);
    }

    /// A client at `from` was not let in to the space with the id `space` just
    /// now, for the reason `why`. It is noted as a statement that failed.
    pub(crate) fn turned_away(&self, space: u64, from: IpAddr, why: Cow<'static, str>) {
        let failure = (Subject::Login(space, Some(from)), why);
        self.remark(&self.turned_away, failure, (Duration::ZERO, 1).into());
    }

    /// The statements of `space` are noted with their values for as long as
    /// `lasting` from now on, as `who` asked for.
    pub(crate) fn revealed(&self, (space, lasting): (u64, Duration), who: &str) {
        let mut lines = Lines::NONE;
        lines.push(Level::Info, &format!("asked by {who}"));
        let told = Told {
            lines,
            ..Outcome::Done.into()
        };
        let subject = Subject::Revealed(space, lasting);
        self.note(&subject, told, (Duration::ZERO, 1).into());
    }

    /// `failure` came at such a `cost`, and is one of `lately`: the first is noted at once.
    fn remark(&self, lately: &Mutex<Failures>, mut failure: Failure, cost: Cost<'_>) {
        let mut lately = lately.lock();
        if lately.len() >= MOST && !lately.contains_key(&failure) {
            failure.0 = failure.0.others();
        }
        if let Some(again) = lately.get_mut(&failure) {
            again.times = again.times.saturating_add(cost.times);
            again.longest = again.longest.max(cost.took);
            return;
        }
        let (subject, why) = failure.clone();
        let _new = lately.insert(failure, Again::default());
        drop(lately);
        let outcome = Outcome::Failed(why.into_owned());
        self.note(&subject, outcome.into(), cost);
    }

    /// Notes what failed again since it was called last, and forgets what did
    /// not: the next time that it does is noted at once.
    pub(crate) fn settle(&self) {
        for lately in [&self.failed, &self.turned_away] {
            let mut lately = lately.lock();
            lately.retain(|_, again| again.times > 0);
            for ((subject, why), again) in &mut *lately {
                let Again { times, longest } = std::mem::take(again);
                let outcome = Outcome::Failed(why.clone().into_owned());
                self.note(subject, outcome.into(), (longest, times).into());
            }
        }
    }

    /// Writes what is `told` of `subject`, which came to that at such a `cost`.
    /// What was asked for by no request with a number is given one, to be found
    /// again by.
    fn note(&self, subject: &Subject, told: Told, cost: Cost<'_>) {
        let Some(logs) = self.logs.upgrade() else {
            return;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let began = now.unwrap_or_default().saturating_sub(cost.took);
        let began = Moment::from_millis(u64::try_from(began.as_millis()).unwrap_or(u64::MAX));
        let mut lines = told.lines;
        for line in cost.said.unwrap_or_default().lines() {
            lines.push(Level::Info, line);
        }
        let entry = Entry::new(began, subject.work(), told.outcome, lines);
        let owner = Owner::database(Place::Space(subject.space()));
        let entry = entry.costing(cost.took, 0).times(cost.times);
        let entry = match cost.request.or_else(|| RequestId::drawn(began)) {
            Some(request) => entry.of(request),
            None => entry,
        };
        logs.of(owner).keep(match told.effort {
            Some(effort) => entry.after(effort),
            None => entry,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_logs::{Entry, Limits, Logs, Owner, Place, Query, RequestId};

    use super::{Cost, MOST, Noted, Remarks};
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
            (said.to_owned(), entry.took().unwrap().as_millis())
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
        let remarks = Remarks::in_logs(&logs, Noted::Slow);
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
            remarks.answered(&one, (millis(slow - 1), 1).into(), (2, None));
            remarks.answered(&one, (millis(slow), 1).into(), (3, None));
        }
        remarks.answered(
            &statement(Language::Sql, "SELECT 5"),
            (millis(900), 3).into(),
            (1, None),
        );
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
            remarks.failed(&one, Cow::Borrowed(why), (took, times).into());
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
            remarks.failed(&one, Cow::Borrowed("why"), (Duration::ZERO, 1).into());
        }
        assert_eq!(remarks.failed.lock().len(), MOST + 1);
        remarks.settle();
        let last = noted(&logs).pop().unwrap();
        assert_eq!(last.0, "sql (others) failed 2 times");
    }

    #[test]
    fn clients_that_are_turned_away_are_noted_by_where_they_come_from() {
        let (_dir, logs, remarks) = open();
        let turn = |from: [u8; 4], why| remarks.turned_away(1, from.into(), Cow::Borrowed(why));
        turn([192, 0, 2, 1], "why");
        turn([192, 0, 2, 1], "why");
        turn([192, 0, 2, 1], "why");
        turn([192, 0, 2, 2], "why");
        turn([192, 0, 2, 1], "another");
        remarks.settle();
        let mut said: Vec<_> = noted(&logs).into_iter().map(|(said, _)| said).collect();
        said.sort();
        let expected = [
            "login 192.0.2.1 failed",
            "login 192.0.2.1 failed",
            "login 192.0.2.1 failed 2 times",
            "login 192.0.2.2 failed",
        ];
        assert_eq!(said, expected);
        remarks.settle();
        for client in 0..u32::try_from(MOST).unwrap() + 3 {
            turn(client.to_be_bytes(), "why");
        }
        assert!(
            remarks.failed.lock().is_empty(),
            "they take no room of the statements"
        );
        remarks.settle();
        let last = noted(&logs).pop().unwrap();
        assert_eq!(last.0, "login (others) failed 2 times");
    }

    #[test]
    fn what_is_noted_has_the_number_of_its_request_or_one_of_its_own() {
        let (_dir, logs, remarks) = open();
        let one = statement(Language::Sql, "SELECT 1");
        let request = RequestId::from_bytes([7; 16]);
        for asked in [Some(request), None, None] {
            let cost = Cost::from((Duration::from_secs(1), 1)).of(asked);
            remarks.answered(&one, cost, (1, None));
        }
        let found = logs
            .find(&Owner::database(Place::Space(1)), &Query::last(9))
            .unwrap();
        let numbers: BTreeSet<_> = found.entries().iter().map(Entry::request).collect();
        assert_eq!(numbers.len(), 3, "{numbers:?}");
        assert!(numbers.contains(&request));
    }

    #[test]
    fn logs_that_closed_are_told_nothing() {
        let (_dir, logs, remarks) = open();
        drop(logs);
        let one = statement(Language::Sql, "SELECT 1");
        remarks.answered(&one, (Duration::from_secs(1), 1).into(), (1, None));
    }
}
