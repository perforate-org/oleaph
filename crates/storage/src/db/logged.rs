//! The embedded database's state: the keys, and how far its log is
//! applied to them.

use oleaph_wal::Lsn;

use crate::command::Command;
use crate::outcome::Outcome;
use crate::state::{KvState, Sure as _};
use crate::version::Version;

/// A [`KvState`] and the last log record applied to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LoggedState {
    state: KvState,
    applied: Lsn,
}

impl LoggedState {
    pub(super) const fn new(state: KvState, applied: Lsn) -> Self {
        Self { state, applied }
    }

    /// Applies the command logged at `lsn`, which must come after
    /// [`LoggedState::applied`], at the version `lsn` names.
    pub(super) fn apply(&mut self, lsn: Lsn, command: Command) -> Outcome {
        debug_assert!(lsn > self.applied, "records apply in log order");
        self.applied = lsn;
        self.state.apply(Version::from(lsn), command).sure()
    }

    pub(super) const fn state(&self) -> &KvState {
        &self.state
    }

    /// The last record applied, or [`Lsn::ZERO`].
    pub(super) const fn applied(&self) -> Lsn {
        self.applied
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::batch::WriteBatch;

    #[test]
    fn records_apply_at_the_versions_they_name() {
        let mut logged = LoggedState::default();
        let _first = logged.apply(Lsn::new(1), Command::Kv(WriteBatch::new().put("a", "1")));
        let _second = logged.apply(Lsn::new(2), Command::Kv(WriteBatch::new().put("a", "2")));
        assert_eq!(logged.applied(), Lsn::new(2), "applied");
        assert_eq!(logged.state().version(), Version::new(2), "version");
    }
}
