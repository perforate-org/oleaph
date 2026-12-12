//! A state's keys as a script that applies to it runs on them.

use std::borrow::Cow;
use std::ops::Bound;

use super::medium::is_ordered;
use super::{Keys, KvStateOn};
use crate::command::script::Holding;
use crate::lifetime::Lifetime;

/// The newest version's keys, with what each holds: alive or not.
impl<M: Keys> Holding for &KvStateOn<M> {
    type Error = M::Error;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        self.stored(key)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        let mut keys = Vec::new();
        for record in self.histories(start, end) {
            let (key, history) = record?;
            if history.at(self.version).is_some() {
                keys.push(key.into_owned());
            }
        }
        Ok(keys)
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        let found = self.keys.nth_holding(start, index, self.version)?;
        // Within the end as a range from just past the key would be.
        Ok(found
            .filter(|key| is_ordered(Bound::Excluded(key), end))
            .map(Cow::into_owned))
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, M::Error> {
        self.keys.holding(start, end, self.version)
    }
}
