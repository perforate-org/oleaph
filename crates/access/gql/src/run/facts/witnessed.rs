//! What was done to rows that triggers do something about once a statement is over.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use leaph_sql::schema::{TriggerEvent, Version};
use oleaph_data::{PropertyId, Record};

use crate::catalog::table::Rows;

/// Something that was done to a row.
#[derive(Debug, Clone)]
pub(crate) struct Event {
    /// The table that it is in.
    pub rows: Rows,
    /// What was done.
    pub done: TriggerEvent,
    /// The columns that an update says something of.
    pub written: BTreeSet<PropertyId>,
    /// What it kept, if it was there.
    pub was: Option<Record>,
    /// What it keeps, if it is there.
    pub is: Option<Record>,
}

impl Event {
    /// What the row keeps that is this `version`, if there is one.
    pub(crate) const fn record(&self, version: Version) -> Option<&Record> {
        match version {
            Version::Old => self.was.as_ref(),
            Version::New => self.is.as_ref(),
        }
    }
}

/// What was done since somebody last asked, in order.
#[derive(Debug, Clone, Default)]
pub(super) struct Witnessed(Vec<Event>);

impl Witnessed {
    /// Notes that something kept what `before` says in each table that it was in, and keeps what
    /// `now` does, by having `written`.
    pub(super) fn add(
        &mut self,
        [mut before, now]: [BTreeMap<Rows, Record>; 2],
        written: &BTreeSet<PropertyId>,
    ) {
        for (rows, is) in now {
            let was = before.remove(&rows);
            let done = match was {
                None => TriggerEvent::Insert,
                Some(_) if written.is_empty() => continue,
                Some(_) => TriggerEvent::Update,
            };
            self.0.push(Event {
                rows,
                done,
                written: written.clone(),
                was,
                is: Some(is),
            });
        }
        let gone = before.into_iter().map(|(rows, was)| Event {
            rows,
            done: TriggerEvent::Delete,
            written: BTreeSet::new(),
            was: Some(was),
            is: None,
        });
        self.0.extend(gone);
    }

    /// All of it, which is nothing to ask for again.
    pub(super) fn take(&mut self) -> Vec<Event> {
        mem::take(&mut self.0)
    }
}
