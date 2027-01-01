//! Where a structure keeps its data, and the structures an app makes.

use std::time::Duration;

use oleaph_data::{Key, KeyPart, KeyReader, Malformed, Map, Path, ScopeKey, Standard, Value};

use crate::kept::cell::Cell;
use crate::kept::limit::Limit;
use crate::kept::records::journal::Journal;
use crate::kept::records::queue::Queue;
use crate::kept::set::Set;
use crate::kept::volume::Volume;

/// Where a structure keeps its data: a place of its own in the app's area,
/// for the parts it is made of ([`Structure`]).
///
/// A scope holds nothing. It says where the data lies, so it costs nothing to
/// make in each call.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    path: Path,
}

/// So it can be the argument of a [`Cache`](crate::Cache), whose results are
/// then of the structure that lies there.
impl KeyPart for Scope {
    fn put(&self, out: &mut Vec<u8>) {
        self.path.put(out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        Path::read(reader).map(|path| Self { path })
    }
}

impl Scope {
    /// The scope `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            path: Path::named(name),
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
        }
    }

    /// The scope in the plot `plot`, as [`Map::in_plot`] has it: all that
    /// lies in one plot lies on one shard.
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self {
            path: self.path.in_plot(plot),
        }
    }

    /// The scope `name` within this one: for a structure that is a part of
    /// another.
    #[must_use]
    pub fn scope(&self, name: &str) -> Self {
        Self {
            path: self.within(name),
        }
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

/// A structure an app makes of maps, sets and cells, all in one scope.
///
/// ```
/// use oleaph_procedure::{Error, Map, Scope, Structure, Update};
///
/// /// Players, best first.
/// struct Ranking {
///     scores: Map<String, u64>,
///     order: Map<(u64, String), ()>,
/// }
///
/// impl Structure for Ranking {
///     const KIND: &'static str = "ranking";
///
///     fn within(scope: &Scope) -> Self {
///         Self {
///             scores: scope.map("scores"),
///             order: scope.map("order"),
///         }
///     }
/// }
///
/// impl Ranking {
///     fn set(&self, update: &mut Update<'_>, name: String, score: u64) -> Result<(), Error> {
///         if let Some(old) = update.put(&self.scores, &name, &score)? {
///             update.remove(&self.order, &(old, name.clone()))?;
///         }
///         update.put(&self.order, &(score, name), &())?;
///         Ok(())
///     }
/// }
///
/// // The ranking of each room.
/// let ranking = Ranking::over(Scope::named("game").of("lobby"));
/// ```
pub trait Structure: Sized {
    /// What it is. Structures of different kinds over one scope share no key,
    /// so change it when the parts come to mean something else.
    const KIND: &'static str;

    /// The structure whose parts lie in `scope`, which is its own.
    #[must_use]
    fn within(scope: &Scope) -> Self;

    /// The structure over `scope`.
    #[must_use]
    fn over(scope: Scope) -> Self {
        Self::within(&Scope {
            path: scope.path.kind(Self::KIND),
        })
    }
}

#[cfg(test)]
mod tests;
