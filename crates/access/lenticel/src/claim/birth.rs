//! When a daemon was made.
//!
//! Whoever deletes a daemon's data and starts it again has another one of the
//! same name, whose turns count from the first. Its birth tells them apart.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lenticel_core::PlotError;
use oleaph_storage::Deadline;

use crate::value::number;

/// When the first runner of a daemon claimed its Plot, shared with all that
/// name its turns.
#[derive(Debug, Clone, Default)]
pub(crate) struct Birth(Arc<AtomicU64>);

impl Birth {
    /// What its key holds for a daemon made `now`.
    pub(crate) fn encoded(now: Deadline) -> Vec<u8> {
        now.millis().to_string().into_bytes()
    }

    /// Learns it from what its key held as a claim came `now`, which found
    /// none if the daemon is new.
    ///
    /// # Errors
    ///
    /// When the key held something else.
    pub(crate) fn learn(&self, held: Option<&[u8]>, now: Deadline) -> Result<(), PlotError> {
        let born = held.map_or_else(|| Ok(now.millis()), number)?;
        self.0.store(born, Ordering::Relaxed);
        Ok(())
    }

    /// When it was: no turn has a name before a claim.
    pub(crate) fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}
