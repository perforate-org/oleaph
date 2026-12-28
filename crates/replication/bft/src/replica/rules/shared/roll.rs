//! The lists a shard keeps of some of its spaces, so that whoever looks
//! for those need not look at all of them.

use std::collections::BTreeSet;

use oleaph_storage::{FieldedState, WriteBatch};

use super::Disallowed;
use super::tenant::{AWAITED_HERE, ENDED_HERE, LEAVING_HERE, Tenant};
use crate::rejection::{Faulty as _, Undone};

/// A list a shard keeps of some of its spaces, under a key of its own:
/// their numbers, `u64` each, in order. There is no empty one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roll(&'static [u8]);

impl Roll {
    /// Those on their way to the shard.
    pub const AWAITED: Self = Self(AWAITED_HERE);

    /// Those there that [ended](super::Standing::Ended), and are to be erased.
    pub const ENDED: Self = Self(ENDED_HERE);

    /// Those that leave the shard, or left it, until it erased what it keeps
    /// of them.
    pub const LEAVING: Self = Self(LEAVING_HERE);

    /// The key the shard holds it under.
    #[must_use]
    pub const fn key(self) -> &'static [u8] {
        self.0
    }

    /// The spaces a shard lists that holds `value` under the key of a
    /// list; `None` when that is no list.
    #[must_use]
    pub fn read(value: Option<&[u8]>) -> Option<BTreeSet<Tenant>> {
        let (numbers, rest) = value.unwrap_or_default().as_chunks();
        let numbers = numbers.iter().map(|number| u64::from_le_bytes(*number));
        rest.is_empty().then(|| numbers.map(Tenant::new).collect())
    }

    /// The spaces the shard whose state is `kv` lists.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in their place.
    pub fn of(self, kv: &FieldedState) -> Result<BTreeSet<Tenant>, Undone<Disallowed>> {
        let value = kv.get(self.0).faulty()?;
        Self::read(value.as_deref())
            .ok_or_else(|| Disallowed::new("a list of the shard's spaces is garbled").into())
    }

    /// `batch`, which also has `kv` list `tenant`.
    pub(super) fn with(
        self,
        kv: &FieldedState,
        tenant: Tenant,
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let mut tenants = self.of(kv)?;
        let _is_new = tenants.insert(tenant);
        Ok(self.note(batch, &tenants))
    }

    /// `batch`, which also has `kv` list `tenant` no more, if it does.
    pub(super) fn without(
        self,
        kv: &FieldedState,
        tenant: Tenant,
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let mut tenants = self.of(kv)?;
        Ok(if tenants.remove(&tenant) {
            self.note(batch, &tenants)
        } else {
            batch
        })
    }

    /// `batch`, which also makes `tenants` those it lists.
    fn note(self, batch: WriteBatch, tenants: &BTreeSet<Tenant>) -> WriteBatch {
        if tenants.is_empty() {
            return batch.delete(self.0);
        }
        let numbers = tenants.iter().flat_map(|tenant| tenant.get().to_le_bytes());
        batch.put(self.0, numbers.collect::<Vec<u8>>())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Command, FieldedState, Version, WriteBatch};

    use super::{Roll, Tenant};

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(1 << 40);

    fn apply(kv: &mut FieldedState, batch: WriteBatch) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, Command::Kv(batch)).unwrap();
    }

    #[test]
    fn a_list_holds_each_space_once_until_it_is_taken_off() {
        let roll = Roll::ENDED;
        let mut kv = FieldedState::default();
        assert_eq!(roll.of(&kv).unwrap(), [].into());
        for tenant in [GAME, SHOP, GAME] {
            let batch = roll.with(&kv, tenant, WriteBatch::new()).unwrap();
            apply(&mut kv, batch);
        }
        assert_eq!(roll.of(&kv).unwrap(), [SHOP, GAME].into());
        assert_eq!(Roll::AWAITED.of(&kv).unwrap(), [].into(), "another list");

        let other = roll.without(&kv, Tenant::new(9), WriteBatch::new());
        assert!(other.unwrap().is_empty(), "nothing to take off");
        for (tenant, left) in [(SHOP, vec![GAME]), (GAME, vec![])] {
            let batch = roll.without(&kv, tenant, WriteBatch::new()).unwrap();
            apply(&mut kv, batch);
            assert_eq!(roll.of(&kv).unwrap(), left.into_iter().collect());
        }
        assert_eq!(kv.get(roll.key()).unwrap(), None, "no empty one is kept");
    }

    #[test]
    fn what_is_no_list_does_not_read() {
        let mut kv = FieldedState::default();
        apply(&mut kv, WriteBatch::new().put(Roll::AWAITED.key(), [0; 9]));
        assert!(Roll::AWAITED.of(&kv).is_err());
        assert_eq!(Roll::read(Some(&[0; 9])), None);
        assert_eq!(Roll::read(None), Some([].into()));
    }
}
