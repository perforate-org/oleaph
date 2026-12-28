//! How far a table is followed.

use serde::Serialize;
use tokio::sync::watch;

/// How far a table is followed, as JSON shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[non_exhaustive]
pub struct Status {
    /// What is done now.
    #[serde(flatten)]
    pub state: State,
    /// The rows that were copied since the start.
    pub copied: u64,
    /// The changes that were taken from the log since the start.
    pub changes: u64,
    /// The rows met since the start that cannot be documents.
    pub skipped: u64,
    /// How many bytes of its log the database keeps for this, as last seen.
    pub behind: u64,
    /// What its owner better knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<String>,
}

impl Status {
    /// Whether anything was done since it was `before`.
    pub(crate) const fn is_past(&self, before: &Self) -> bool {
        self.copied != before.copied || self.changes != before.changes
    }
}

/// Has `status` change as `change` does, and who watches it know if that is a
/// change.
pub(crate) fn tell(status: &watch::Sender<Status>, change: impl FnOnce(&mut Status)) {
    let _changed = status.send_if_modified(|status| {
        let before = status.clone();
        change(status);
        *status != before
    });
}

/// What is done with a table now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
#[non_exhaustive]
pub enum State {
    /// The database is asked what there is.
    #[default]
    Starting,
    /// The rows that were there are copied. Changes are taken too.
    Copying,
    /// Changes are taken as they are made.
    Following,
    /// It is tried again after a while.
    Failing {
        /// Why it did not work.
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use tokio::sync::watch;

    use super::{State, Status, tell};

    #[test]
    fn a_status_is_flat_json() {
        let failing = Status {
            state: State::Failing {
                error: "gone".to_owned(),
            },
            ..Status::default()
        };
        assert_eq!(
            serde_json::to_string(&failing).unwrap(),
            r#"{"state":"failing","error":"gone","copied":0,"changes":0,"skipped":0,"behind":0}"#
        );
    }

    #[test]
    fn who_watches_knows_of_changes_alone() {
        let (status, watching) = watch::channel(Status::default());
        tell(&status, |status| status.behind = 0);
        assert!(!watching.has_changed().unwrap());
        tell(&status, |status| status.behind = 1);
        assert!(watching.has_changed().unwrap());
    }

    #[test]
    fn rows_and_changes_get_it_somewhere() {
        let before = Status::default();
        let copied = Status {
            copied: 1,
            behind: 1,
            ..Status::default()
        };
        let changed = Status {
            changes: 1,
            ..Status::default()
        };
        assert!(copied.is_past(&before) && changed.is_past(&before));
        assert!(!copied.is_past(&copied));
        let failing = State::Failing {
            error: String::new(),
        };
        let failed = Status {
            state: failing,
            ..Status::default()
        };
        assert!(!failed.is_past(&before));
    }
}
