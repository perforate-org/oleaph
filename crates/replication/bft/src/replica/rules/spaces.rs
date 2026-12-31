//! What the spaces that share a ledger's shard do in the height it applies:
//! what they use of the shard, and by how much what it holds for them grows.

use std::mem;

use oleaph_storage::{Command, Deadline, FieldedState, Noted, Notes as _, WriteBatch};

use super::Disallowed;
use super::apps::housed;
use super::shared::{Grown, Meter, Quota, Remade, Tenant, second_of};
use crate::rejection::{Fault, Undone};

/// The count of both, which is empty between heights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::replica) struct Spaces {
    /// What they used: none before the first command that counts.
    meter: Option<Meter>,
    grown: Grown,
}

impl Spaces {
    /// Counts what `noted` tells of the keys of one.
    pub(in crate::replica) fn note(&mut self, noted: Noted<'_>) {
        self.grown.note(noted);
    }

    /// Counts what the bodies of the apps of one take now.
    pub(in crate::replica) fn remade(&mut self, made: Remade) {
        self.grown.remade(made);
    }

    /// Takes what grew so far.
    fn take_grown(&mut self) -> Grown {
        mem::take(&mut self.grown)
    }

    /// Counts what `grown` tells of too: it came after what was counted.
    pub(in crate::replica) fn grew(&mut self, grown: Grown) {
        self.grown.join(grown);
    }

    /// The meter of the height at `now`, on `quota`, of the shard whose state is
    /// `kv`. Why there is none is the inner error.
    fn metering(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        quota: Quota,
    ) -> Result<Result<&mut Meter, Disallowed>, Fault> {
        let open = match self.meter.take() {
            Some(open) => open,
            None => match Undone::apart(Meter::new(kv, second_of(now), quota))? {
                Ok(meter) => meter,
                Err(why) => return Ok(Err(why)),
            },
        };
        Ok(Ok(self.meter.insert(open)))
    }

    /// Counts `command`, of `bytes`, against `quota` at `now`, for the space of
    /// the shard whose state is `kv` that it is of. What becomes of one past
    /// the quota is the inner error.
    pub(in crate::replica) fn charge(
        &mut self,
        on: (&FieldedState, Deadline),
        (quota, bytes): (Quota, usize),
        command: &Command,
    ) -> Result<Result<(), Disallowed>, Fault> {
        match self.metering(on, quota)? {
            Ok(meter) => Undone::apart(meter.charge(on.0, command, bytes)),
            Err(why) => Ok(Err(why)),
        }
    }

    /// Counts the `fuel` that apps of `tenant` burned against `quota` at `now`,
    /// once they did, on the shard whose state is `kv`.
    pub(in crate::replica) fn burn(
        &mut self,
        on: (&FieldedState, Deadline),
        quota: Quota,
        (tenant, fuel): (Tenant, u64),
    ) -> Result<(), Fault> {
        if let Ok(meter) = self.metering(on, quota)? {
            // A record that does not read is of no space whose app ran.
            let _unread = Undone::apart(meter.burn(on.0, tenant, fuel))?;
        }
        Ok(())
    }

    /// What writes down in `kv` at `now` what they used, if they share the shard on
    /// `quota`, what they hold after it, and when their next timers are due.
    pub(in crate::replica) fn used(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        quota: Option<Quota>,
    ) -> Result<WriteBatch, Fault> {
        let grown = self.take_grown();
        let Some(quota) = quota else {
            return Ok(WriteBatch::new());
        };
        if grown.written().next().is_some() {
            // What the shard did by itself for one counts too, if none of them
            // did anything.
            let _garbled = self.metering((kv, now), quota)?.err();
        }
        let used = self.meter.take().map(|meter| meter.close(kv, &grown));
        // A record that does not read is of no space that wrote.
        let used = used.map(Undone::apart).transpose()?;
        grown.listing(
            (kv, housed::are_open),
            used.and_then(Result::ok).unwrap_or_default(),
        )
    }

    /// Goes on after what the shard keeps of them was written down: that
    /// itself counts for none of them.
    pub(in crate::replica) fn written(&mut self) {
        let _kept = self.take_grown();
    }

    /// What writes down in `kv` at `now` by how much what the shard holds for
    /// them on `quota` grew by what was shown to it, and when the next timers
    /// are due of one that came. That counts for none of
    /// them: what it erased, no space holds any more, and what it brought
    /// counts already where it came from.
    pub(in crate::replica) fn moved(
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
        grown.listing(
            (kv, housed::are_open),
            Undone::apart(moved)?.unwrap_or_default(),
        )
    }
}
