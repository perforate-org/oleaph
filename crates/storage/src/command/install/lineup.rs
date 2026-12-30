//! Every app of a space at once, as its records said after a certain change.
//!
//! The meta shard counts the changes of the versions that the apps of a
//! crash fault tolerant space keep, and a shard takes them all in one
//! command with that count. So a shard at a [`Revision`] keeps no version
//! that the records named only before it: what `specs/disuse` calls a stamp,
//! by which the body of a version that no app keeps may be told to be needed
//! no more.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader, put_count};

use super::{AppName, Editions};
use crate::error::{Error, Result};

/// How often the versions that the apps of a space keep changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Revision(u64);

impl Revision {
    /// The revision after `changes` changes.
    #[must_use]
    pub const fn new(changes: u64) -> Self {
        Self(changes)
    }

    /// How many changes it is after.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The one after the next change.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Appends the count, a u64.
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Revision::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

/// What a [`Lineup`] says of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "an app is taken as recorded or left alone, and whoever reads a lineup has to do either"
)]
pub enum Listed {
    /// It keeps these versions.
    Recorded(Editions),
    /// It stays as the shard has it, installed or not: whoever proposed
    /// this could not run the version recorded yet.
    Awaited,
}

/// The tag of [`Listed::Recorded`].
const RECORDED: u8 = 0;
/// The tag of [`Listed::Awaited`].
const AWAITED: u8 = 1;

/// The apps of a space at a [`Revision`]: a shard has no other from then
/// on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lineup {
    revision: Revision,
    apps: BTreeMap<AppName, Listed>,
}

impl Lineup {
    /// The `apps` that the records list at `revision`.
    #[must_use]
    pub const fn new(revision: Revision, apps: BTreeMap<AppName, Listed>) -> Self {
        Self { revision, apps }
    }

    /// Whether a shard with `apps` at `revision` that takes this has other
    /// apps, or is at another revision, from then on.
    #[must_use]
    pub fn alters(&self, apps: &BTreeMap<AppName, Editions>, revision: Revision) -> bool {
        let differs = || {
            let changes = |(app, editions): (_, &Editions)| {
                let kept = apps.get(app);
                kept != Some(editions) && editions.are_news(kept)
            };
            self.recorded().any(changes) || !apps.keys().all(|app| self.apps.contains_key(app))
        };
        match revision.cmp(&self.revision) {
            Ordering::Less => self.is_whole() || differs(),
            // An app may have gone from the shard alone since.
            Ordering::Equal => differs(),
            Ordering::Greater => false,
        }
    }

    /// Which of `apps`, which are at `revision`, are gone, and the new versions
    /// of the others and of those that come: `revision` is the shard's from
    /// then on. One of an earlier revision than that changes nothing: a leader
    /// may be slow to propose what it read.
    pub(crate) fn renews(
        &self,
        apps: &BTreeMap<AppName, Editions>,
        revision: &mut Revision,
    ) -> (Vec<AppName>, Vec<(AppName, Editions)>) {
        if self.revision < *revision {
            return (Vec::new(), Vec::new());
        }
        let unlisted = apps.keys().filter(|app| !self.apps.contains_key(*app));
        let new = self
            .recorded()
            .filter(|(app, editions)| editions.are_news(apps.get(*app)))
            .map(|(app, editions)| (app.clone(), editions.clone()));
        // An app left as it was may be of a version no longer recorded.
        if self.is_whole() {
            *revision = self.revision;
        }
        (unlisted.cloned().collect(), new.collect())
    }

    /// Whether it leaves no app as it is.
    fn is_whole(&self) -> bool {
        !self.apps.values().any(|listed| *listed == Listed::Awaited)
    }

    /// The apps it says the versions of, by name.
    fn recorded(&self) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.apps.iter().filter_map(|(app, listed)| match listed {
            Listed::Recorded(editions) => Some((app, editions)),
            Listed::Awaited => None,
        })
    }

    /// Appends `revision u64 | count u32 | (name | 0 versions, or 1)*`, by
    /// name.
    ///
    /// # Errors
    ///
    /// When there are more apps than can be counted.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.revision.encode(out);
        put_count(out, self.apps.len()).map_err(Error::too_large)?;
        for (app, listed) in &self.apps {
            app.encode(out)?;
            match listed {
                Listed::Recorded(editions) => {
                    out.push(RECORDED);
                    editions.encode(out);
                }
                Listed::Awaited => out.push(AWAITED),
            }
        }
        Ok(())
    }

    /// Reads what [`Lineup::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or an app is out of order or there twice.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let revision = Revision::decode(reader)?;
        let mut apps: BTreeMap<AppName, Listed> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let app = AppName::decode(reader)?;
            let listed = match reader.read::<u8>()? {
                RECORDED => Listed::Recorded(Editions::decode(reader)?),
                AWAITED => Listed::Awaited,
                other => return Err(DecodeError::Tag(other)),
            };
            if apps.last_key_value().is_some_and(|(last, _)| *last >= app) {
                return Err(DecodeError::Invalid);
            }
            let _new = apps.insert(app, listed);
        }
        Ok(Self { revision, apps })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_codec::{DecodeError, Reader};

    use super::{Lineup, Listed, Revision};
    use crate::command::app::AppName;
    use crate::command::body::{Digest, Writing};
    use crate::command::install::Editions;

    #[test]
    fn apps_out_of_order_or_twice_do_not_decode() {
        let of = |names: [&str; 2]| {
            let mut out = Revision::new(7).get().to_le_bytes().to_vec();
            out.extend_from_slice(&2_u32.to_le_bytes());
            for name in names {
                name.parse::<AppName>().unwrap().encode(&mut out).unwrap();
                out.push(super::AWAITED);
            }
            Lineup::decode(&mut Reader::new(&out))
        };
        let apps = ["cart", "shop"].map(|name| (name.parse().unwrap(), Listed::Awaited));
        assert_eq!(
            of(["cart", "shop"]),
            Ok(Lineup::new(Revision::new(7), apps.into()))
        );
        assert_eq!(of(["shop", "cart"]), Err(DecodeError::Invalid));
        assert_eq!(of(["shop", "shop"]), Err(DecodeError::Invalid));
    }

    #[test]
    fn only_what_a_shard_lacks_alters_it() {
        let shop: AppName = "shop".parse().unwrap();
        let of = |body: &[u8]| Editions::new(Digest::component(body));
        let runs = |body: &[u8]| BTreeMap::from([(shop.clone(), of(body))]);
        let lineup = |listed| {
            let apps = BTreeMap::from([(shop.clone(), listed)]);
            Lineup::new(Revision::new(4), apps)
        };
        let whole = lineup(Listed::Recorded(of(b"new")));
        assert!(whole.alters(&runs(b"old"), Revision::new(3)));
        assert!(
            whole.alters(&runs(b"new"), Revision::new(3)),
            "its revision"
        );
        let same = Revision::new(4);
        assert!(!whole.alters(&runs(b"new"), same), "it is there");
        assert!(whole.alters(&BTreeMap::new(), same), "it went alone");
        assert!(!whole.alters(&runs(b"old"), Revision::new(5)), "late");
        let changed = of(b"late").writes(Writing::FIRST.stamped());
        let later = BTreeMap::from([(shop.clone(), changed)]);
        assert!(!whole.alters(&later, same), "the app is of a later record");
        let part = lineup(Listed::Awaited);
        assert!(!part.alters(&runs(b"old"), Revision::new(3)));
        assert!(!part.alters(&BTreeMap::new(), Revision::new(3)));
        let cart = "cart".parse::<AppName>().unwrap();
        let new = (cart.clone(), of(b"cart"));
        let more = runs(b"old").into_iter().chain([new]).collect();
        assert!(part.alters(&more, Revision::new(3)), "cart is gone");
        let listed = [
            (shop.clone(), Listed::Awaited),
            (cart.clone(), Listed::Recorded(of(b"cart"))),
        ];
        let both = Lineup::new(Revision::new(4), listed.into());
        let with = |body: &[u8]| {
            let mut apps = runs(b"old");
            let _new = apps.insert(cart.clone(), of(body));
            apps
        };
        assert!(!both.alters(&with(b"cart"), Revision::new(3)), "as it is");
        assert!(both.alters(&with(b"other"), Revision::new(3)), "a new cart");
    }
}
