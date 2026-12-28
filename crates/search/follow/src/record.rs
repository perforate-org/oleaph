//! What is known of a followed table over a restart.

use std::hash::{BuildHasher as _, RandomState};

use serde::{Deserialize, Serialize};

use crate::rows::key::Key;
use crate::source::Source;
use crate::table::Making;
use crate::wire::change::TableId;

/// The database a table is in, and which of its tables it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    /// What tells a database from every other, but for its copies.
    pub system: String,
    /// Which of its histories it is in: another once a copy took over.
    pub timeline: String,
    pub database: String,
    pub table: TableId,
}

impl Place {
    /// Whether the table of `other` is in the same database.
    pub(crate) fn is_beside(&self, other: &Self) -> bool {
        self.system == other.system && self.database == other.database
    }
}

/// What is done after the rows were copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Then {
    /// Documents were there before, some perhaps of rows that are gone:
    /// they are looked for.
    Sweep,
    /// All there is was copied.
    Follow,
}

/// How far it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Phase {
    /// The slot is made, and perhaps there. All is to be copied.
    Opening(Then),
    /// The rows up to the one of `after` were copied.
    Copying { after: Option<Key>, then: Then },
    /// The rows of the documents up to `after` were looked for.
    Sweeping { after: Option<String> },
    /// Only changes are taken.
    Following,
}

/// What is known of a followed table over a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    /// The replication slot, which keeps the log for this. The publication
    /// that was made for it is called so too.
    pub slot: String,
    /// The publication that was there, if it is one.
    pub publication: Option<String>,
    pub place: Place,
    /// The columns of the key, each with its type: documents are named by
    /// it.
    pub key: Vec<(String, String)>,
    pub making: Making,
    pub phase: Phase,
}

impl Record {
    /// One to begin with, whose slot has a name that no other has.
    pub(crate) fn new(
        source: &Source,
        place: Place,
        key: Vec<(String, String)>,
        then: Then,
    ) -> Self {
        // It is seeded by the system, for each anew.
        let [a, b, c, d, ..] = RandomState::new().hash_one(source.table()).to_be_bytes();
        Self {
            slot: format!("oleaph_{:08x}", u32::from_be_bytes([a, b, c, d])),
            publication: source.publication().map(str::to_owned),
            place,
            key,
            making: Making::default(),
            phase: Phase::Opening(then),
        }
    }

    /// The publication that tells what is in the log.
    pub(crate) fn publication(&self) -> &str {
        self.publication.as_deref().unwrap_or(&self.slot)
    }

    /// The statements that remove from its database what was made there.
    pub(crate) fn removal(&self) -> String {
        let slot = &self.slot;
        let publication = match self.publication {
            Some(_) => String::new(),
            None => format!(" DROP PUBLICATION IF EXISTS {slot};"),
        };
        format!(
            "SELECT pg_drop_replication_slot(slot_name) FROM pg_replication_slots \
             WHERE slot_name = '{slot}';{publication}"
        )
    }
}

/// The statements by which its owner removes from the database what was made
/// there to follow a table, by the `record` that was kept of it; none if it
/// is none.
#[must_use]
pub fn removal(record: &str) -> Option<String> {
    let record: Record = serde_json::from_str(record).ok()?;
    Some(record.removal())
}

#[cfg(test)]
mod tests {
    use super::{Place, Record, Source, Then, removal};

    //= docs/search-engine.md#from-postgresql
    //# `GET /sources` then shows the SQL that removes what was made in the
    //# database.
    #[test]
    fn a_record_says_how_to_remove_what_was_made() {
        let source = |rest: &str| {
            let text = format!(r#"{{"a": {{"postgres": "postgres://u@h", "table": "t"{rest}}}}}"#);
            Source::read_all(&text).unwrap().remove("a").unwrap()
        };
        let place = Place {
            system: "1".to_owned(),
            timeline: "1".to_owned(),
            database: "d".to_owned(),
            table: 7,
        };
        assert!(place.is_beside(&Place {
            timeline: "2".to_owned(),
            table: 8,
            ..place.clone()
        }));
        for (system, database) in [("2", "d"), ("1", "e")] {
            assert!(!place.is_beside(&Place {
                system: system.to_owned(),
                database: database.to_owned(),
                ..place.clone()
            }));
        }
        let new = |rest| Record::new(&source(rest), place.clone(), Vec::new(), Then::Follow);
        let (ours, theirs) = (new(""), new(r#", "publication": "p""#));
        assert_ne!(ours.slot, theirs.slot);
        assert_eq!(ours.slot.len(), "oleaph_".len() + 8);
        assert_eq!(ours.publication(), ours.slot);
        assert_eq!(theirs.publication(), "p");
        let told = removal(&serde_json::to_string(&ours).unwrap()).unwrap();
        assert!(told.contains(&format!("slot_name = '{}'", ours.slot)));
        assert!(told.contains(&format!("DROP PUBLICATION IF EXISTS {}", ours.slot)));
        let rest = removal(&serde_json::to_string(&theirs).unwrap()).unwrap();
        assert!(!rest.contains("PUBLICATION"), "it was there before");
        assert_eq!(removal("{}"), None);
    }
}
