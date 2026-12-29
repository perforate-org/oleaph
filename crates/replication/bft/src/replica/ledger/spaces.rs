//! What the spaces that share a ledger's shard do in the height it applies:
//! what they use of the shard, and by how much what it holds for them grows.

use std::mem;

use oleaph_storage::{Command, Deadline, FieldedState, Noted, Notes as _, WriteBatch};

use crate::rejection::{Fault, Undone};
use crate::replica::rules::Disallowed;
use crate::replica::rules::shared::{Grown, Meter, Quota, Remade, Tenant, second_of};

/// The count of both, which is empty between heights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Spaces {
    /// What they used: none before the first command that counts.
    meter: Option<Meter>,
    grown: Grown,
}

impl Spaces {
    /// The same, before anything it holds grew.
    pub(super) fn having_used(&self) -> Self {
        Self {
            meter: self.meter.clone(),
            grown: Grown::default(),
        }
    }

    /// Counts what `noted` tells of the keys of one.
    pub(super) fn note(&mut self, noted: Noted<'_>) {
        self.grown.note(noted);
    }

    /// Counts what the bodies of the apps of one take now.
    pub(super) fn remade(&mut self, made: Remade) {
        self.grown.remade(made);
    }

    /// Takes what grew so far.
    fn take_grown(&mut self) -> Grown {
        mem::take(&mut self.grown)
    }

    /// Counts what `grown` tells of too: it came after what was counted.
    pub(super) fn grew(&mut self, grown: Grown) {
        self.grown.join(grown);
    }

    /// Counts `command`, of `bytes`, against `quota` at `now`, for the space of
    /// the shard whose state is `kv` that it is of. What becomes of one past
    /// the quota is the inner error.
    pub(super) fn charge(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        (quota, bytes): (Quota, usize),
        command: &Command,
    ) -> Result<Result<(), Disallowed>, Fault> {
        if self.meter.is_none() {
            match Undone::apart(Meter::new(kv, second_of(now), quota))? {
                Ok(meter) => self.meter = Some(meter),
                Err(why) => return Ok(Err(why)),
            }
        }
        let meter = self.meter.as_mut();
        Undone::apart(meter.map_or(Ok(()), |meter| meter.charge(kv, command, bytes)))
    }

    /// Counts the `fuel` that apps of `tenant` burned, once they did.
    pub(super) fn burn(
        &mut self,
        kv: &FieldedState,
        (tenant, fuel): (Tenant, u64),
    ) -> Result<(), Fault> {
        let Some(meter) = &mut self.meter else {
            return Ok(());
        };
        // A record that does not read is of no space whose app ran.
        let _unread = Undone::apart(meter.burn(kv, tenant, fuel))?;
        Ok(())
    }

    /// What writes down in `kv` what they used, and what they hold after it.
    pub(super) fn used(&mut self, kv: &FieldedState) -> Result<WriteBatch, Fault> {
        let grown = self.take_grown();
        let Some(meter) = self.meter.take() else {
            return Ok(WriteBatch::new());
        };
        // A record that does not read is of no space that wrote.
        Ok(Undone::apart(meter.close(kv, &grown))?.unwrap_or_default())
    }

    /// What writes down in `kv` at `now` by how much what the shard holds for
    /// them on `quota` grew by what was shown to it. That counts for none of
    /// them: what it erased, no space holds any more, and what it brought
    /// counts already where it came from.
    pub(super) fn moved(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        quota: Option<Quota>,
    ) -> Result<WriteBatch, Fault> {
        let grown = self.take_grown();
        let Some(quota) = quota else {
            return Ok(WriteBatch::new());
        };
        let meter = Meter::new(kv, second_of(now), quota);
        let moved = meter.and_then(|meter| meter.moved(&grown));
        Ok(Undone::apart(moved)?.unwrap_or_default())
    }
}
