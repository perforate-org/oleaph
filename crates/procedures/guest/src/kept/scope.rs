//! Where a structure keeps its data, and the structures an app makes.

use std::time::Duration;

use oleaph_data::{
    Format, Key, KeyPart, KeyReader, Malformed, Map, Path, ScopeKey, Standard, Value,
};

use crate::kept::cell::Cell;
use crate::kept::limit::Limit;
use crate::kept::records::journal::Journal;
use crate::kept::records::queue::Queue;
use crate::kept::set::Set;
use crate::kept::volume::Volume;

/// Where a structure keeps its data: a place of its own in the app's area,
/// for the parts it is made of ([`Structure`](crate::Structure)).
///
/// A scope holds nothing. It says where the data lies, so it costs nothing to
/// make in each call.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    path: Path,
    /// To which versions of its type the app's changes bring the structure that
    /// lies here, the first one first.
    upgrades: Vec<Upgrade>,
}

/// What an app says with [`Scope::upgrade`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Upgrade {
    number: u32,
    version: u32,
}

impl KeyPart for Upgrade {
    fn put(&self, out: &mut Vec<u8>) {
        (self.number, self.version).put(out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        let (number, version) = KeyPart::read(reader)?;
        Ok(Self { number, version })
    }
}

/// So it can be the argument of a [`Cache`](crate::Cache), whose results are
/// then of the structure that lies there.
impl KeyPart for Scope {
    fn put(&self, out: &mut Vec<u8>) {
        self.path.put(out);
        u32::try_from(self.upgrades.len())
            .unwrap_or(u32::MAX)
            .put(out);
        self.upgrades.iter().for_each(|upgrade| upgrade.put(out));
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        let path = Path::read(reader)?;
        let count = u32::read(reader)?;
        let upgrades = (0..count).map(|_| Upgrade::read(reader));
        let upgrades = upgrades.collect::<Result<_, _>>()?;
        Ok(Self { path, upgrades })
    }
}

impl Scope {
    /// The scope `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    const fn at(path: Path) -> Self {
        Self {
            path,
            upgrades: Vec::new(),
        }
    }

    /// The same scope, where the change `number` of the app brings the
    /// [structure](crate::Structure) that lies in it to `version` of its type: from that
    /// which the change before brought it to, or else from 1.
    ///
    /// An app says it as often as the type changed since the app has data of it.
    /// Of one that it begins with now, it says the newest version alone.
    #[must_use]
    pub fn upgrade(mut self, number: u32, version: u32) -> Self {
        self.upgrades.push(Upgrade { number, version });
        self
    }

    /// The number of the app's change that brings the structure which lies here to
    /// `version` of its type: what [`Map::change`] and the others are to be given
    /// for it.
    ///
    /// Without one, nothing is read or written of what the change is of.
    #[must_use]
    pub fn number(&self, version: u32) -> u32 {
        let mut upgrades = self.upgrades.iter();
        let first = upgrades.find(|upgrade| upgrade.version >= version);
        first.map_or(Format::UNSAID.get(), |upgrade| upgrade.number)
    }

    /// What is wrong with how the app brings the structure that lies here to
    /// `newest`, the version of its type, if anything is.
    pub(crate) fn wrong(&self, newest: u32) -> Option<String> {
        let mut before = Upgrade {
            number: Format::FIRST.get(),
            version: 1,
        };
        for upgrade in &self.upgrades {
            let Upgrade { number, version } = *upgrade;
            if number <= before.number || version <= before.version || version > newest {
                return Some(format!("there is no upgrade({number}, {version}) of it"));
            }
            before = *upgrade;
        }
        (before.version < newest).then(|| format!("it says no upgrade to version {newest}"))
    }

    /// The same in no plot and split by nothing.
    pub(crate) fn unsplit(&self) -> Self {
        Self {
            path: self.path.unsplit(),
            ..self.clone()
        }
    }

    /// The one that is this one in no plot and split by nothing, and that `key`
    /// lies in.
    pub(crate) fn around(&self, key: &[u8]) -> Option<Self> {
        Some(Self {
            path: self.path.around(key)?,
            ..self.clone()
        })
    }

    /// Whether the parts lie in it of a structure of the kind `kind`.
    pub(crate) fn is_of(&self, kind: &str) -> bool {
        self.path.is_of(kind)
    }

    /// The scope in which the parts lie of a structure of the kind `kind` here.
    pub(crate) fn kind(&self, kind: &str) -> Self {
        Self {
            path: self.path.clone().kind(kind),
            ..self.clone()
        }
    }

    /// The part of the scope for `key`: one for each room, or each user.
    ///
    /// Integers name the same part whatever their width: `of(&7_u32)` is
    /// `of(&7_u64)`.
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self {
            path: self.path.of(key),
            ..self.clone()
        }
    }

    /// The scope in the plot `plot`, as [`Map::in_plot`] has it: all that
    /// lies in one plot lies on one shard.
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self {
            path: self.path.in_plot(plot),
            ..self.clone()
        }
    }

    /// The scope `name` within this one: for a structure that is a part of
    /// another.
    #[must_use]
    pub fn scope(&self, name: &str) -> Self {
        Self::at(self.within(name))
    }

    /// The map `name` of the scope.
    #[must_use]
    pub fn map<K: Key, V: Value>(&self, name: &str) -> Map<K, V> {
        self.within(name).holding(Standard::Map)
    }

    /// The set `name` of the scope.
    #[must_use]
    pub fn set<T: Key>(&self, name: &str) -> Set<T> {
        Set::at(self.within(name))
    }

    /// The cell `name` of the scope.
    #[must_use]
    pub fn cell<V: Value>(&self, name: &str) -> Cell<V> {
        Cell::at(self.within(name))
    }

    /// The volume `name` of the scope.
    #[must_use]
    pub fn volume(&self, name: &str) -> Volume {
        Volume::at(self.within(name))
    }

    /// The journal `name` of the scope.
    #[must_use]
    pub fn journal<V: Value>(&self, name: &str) -> Journal<V> {
        Journal::at(self.within(name))
    }

    /// The queue `name` of the scope.
    #[must_use]
    pub fn queue<V: Value>(&self, name: &str) -> Queue<V> {
        Queue::at(self.within(name))
    }

    /// The limit `name` of the scope: see [`Limit::named`].
    #[must_use]
    pub fn limit(&self, name: &str, times: u32, per: Duration) -> Limit {
        Limit::at(self.within(name), times, per)
    }

    /// The bytes that every key of the scope begins with: what a procedure
    /// that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.path.prefix()
    }

    /// The path of its part `name`.
    fn within(&self, name: &str) -> Path {
        self.path.clone().name(name)
    }
}

#[cfg(test)]
mod tests;
