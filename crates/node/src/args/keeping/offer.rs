//! What a node offers to keep of large objects: `--room` and `--place`.

use oleaph_meta::keepers::{Keeper, Room};
use oleaph_raft::NodeId;

use crate::args::{UsageError, read};

/// The offer as the arguments say it so far.
#[derive(Debug, Default)]
pub(super) struct Offer {
    room: Option<Room>,
    place: Option<oleaph_meta::Place>,
}

impl Offer {
    /// Notes the `value` of `--room`.
    pub(super) fn room(&mut self, value: &str) -> Result<(), UsageError> {
        self.room = Some(read("--room", value, |text| text.parse().ok())?);
        Ok(())
    }

    /// Notes the `value` of `--place`.
    pub(super) fn stand(&mut self, value: &str) -> Result<(), UsageError> {
        self.place = Some(read("--place", value, |text| text.parse().ok())?);
        Ok(())
    }

    /// The keeper that the node `id` is, if it offers room: where it stands
    /// means nothing otherwise.
    pub(super) fn of(self, id: NodeId) -> Result<Option<Keeper>, UsageError> {
        match (self.room, self.place) {
            (Some(room), place) => Ok(Some(Keeper::new(id, room, place))),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(UsageError::Without("--place", "--room")),
        }
    }
}
