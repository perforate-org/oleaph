//! Where a node notes what happens to it.

use parking_lot::Mutex;

use crate::{Entry, Keeping, Level, Lines, Logs, Moment, Outcome, Owner, RequestId, Trigger, Work};

/// The logs of a node, of what happened to the node itself. None of it holds
/// anything of what the spaces keep: the operators of all nodes of the
/// cluster read it.
#[derive(Debug, Clone)]
pub struct Journal(Keeping);

impl Journal {
    /// That in `logs`, those of the node of this process: it takes what goes
    /// [`wrong`] anywhere in the process from now on.
    #[must_use]
    pub fn open(logs: &Logs) -> Self {
        let journal = Self(logs.of(Owner::node()));
        *OPEN.lock() = Some(journal.clone());
        journal
    }

    /// Notes that `what` happened, which matters so much.
    pub fn note(&self, level: Level, what: &str) {
        let now = Moment::now();
        let number = RequestId::drawn(now).unwrap_or(RequestId::hashed([0; 16]));
        let work = Work::statement(Trigger::Node, what);
        let entry = Entry::new(now, work, Outcome::Happened(level), Lines::NONE);
        self.0.keep(entry.of(number));
    }
}

/// That of the node of this process, whose stderr there is only one of too.
/// It takes nothing once the logs are closed.
static OPEN: Mutex<Option<Journal>> = Mutex::new(None);

/// Notes that `what` went wrong.
pub fn wrong(what: &str) {
    let open = OPEN.lock().clone();
    if let Some(journal) = open {
        journal.note(Level::Error, what);
    }
}

#[cfg(test)]
mod tests {
    use super::{Journal, wrong};
    use crate::{Level, Limits, Logs, Owner, Query};

    #[test]
    fn what_happens_to_the_node_is_among_its_logs_each_with_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path(), Limits::default()).unwrap();
        wrong("nobody hears this");
        Journal::open(&logs).note(Level::Info, "it began");
        wrong("no disk");
        let found = logs.find(&Owner::node(), &Query::last(9)).unwrap();
        let noted = found.entries().iter();
        let noted = noted.map(|entry| (entry.outcome().level(), entry.work().asked()));
        let expected = [(Level::Info, "it began"), (Level::Error, "no disk")];
        assert_eq!(noted.collect::<Vec<_>>(), expected);
        for entry in found.entries() {
            assert_eq!(entry.request().at(), Some(entry.at()));
        }
    }
}
