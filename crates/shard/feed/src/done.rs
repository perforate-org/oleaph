//! What a command did, found as it applies.

use std::collections::BTreeSet;
use std::mem;

use oleaph_graph::{Deed, GlobalVertexId};
use oleaph_shard::ShardStateOn;
use oleaph_storage::{Deadline, Keys, Noted, Notes, Recording, Version, group};

use crate::{Act, Entry, Error, Feed};

/// What commands do, as they apply.
#[derive(Debug, Default)]
pub struct Acts {
    /// Each with the version that did it.
    acts: Vec<(Version, Act)>,
    keys: Handling,
}

/// Whether a command had keys change hands between the shards of the space:
/// neither they nor the graph beside them changed then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Handling {
    #[default]
    Stayed,
    Handed,
}

/// Some commands may apply side by side, each to its own keys.
impl Notes for Acts {
    /// Takes in what applying the command changed, but what it did to indexes:
    /// that follows from the rest.
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Put(version, key, stored) = noted {
            if group::is_of_an_index(key) {
                return;
            }
            let key = key.to_vec();
            let act = match stored {
                Some(stored) => Act::Put {
                    key,
                    value: stored.value().to_vec(),
                    lifetime: stored.lifetime(),
                },
                None => Act::Removed(key),
            };
            self.acts.push((version, act));
        } else if let Noted::Handed(_) = noted {
            self.keys = Handling::Handed;
        }
    }

    fn join(&mut self, later: Self) {
        self.acts.extend(later.acts);
        if later.keys == Handling::Handed {
            self.keys = Handling::Handed;
        }
    }
}

impl Acts {
    /// What the next command on `state`, or some of keys alone, are to tell what
    /// they do; `None` when its space does not have that kept.
    #[must_use]
    pub fn of<M: Keys>(state: &ShardStateOn<M>) -> Option<Self> {
        (state.kv().recording() == Recording::Changes).then(Self::default)
    }

    /// All that was done that made `state` after the version `before`: by each
    /// version apart, whichever replica applied them side by side.
    fn done<M: Keys>(self, state: &ShardStateOn<M>, before: Version) -> Result<Done, M::Error> {
        let (last, clock) = (state.kv().version(), state.kv().now());
        let deeds = match self.keys {
            Handling::Handed => None,
            Handling::Stayed => match state.deeds(before) {
                Some(deeds) => Some(deeds),
                None => return Ok(Done::unknown(state)),
            },
        };
        let (mut acts, moment) = (self.acts, state.kv().made_at());
        acts.sort_by_key(|(version, _)| *version);
        let mut entries: Vec<Entry> = Vec::new();
        for (version, act) in acts {
            match entries.last_mut().filter(|entry| entry.version == version) {
                Some(entry) => entry.acts.push(act),
                None => entries.push(Entry::new(version, moment, vec![act])),
            }
        }
        // What changes the graph applies alone.
        if let Some(mut deeds) = deeds {
            if entries.last().is_none_or(|entry| entry.version != last) {
                entries.push(Entry::new(last, moment, Vec::new()));
            }
            for entry in &mut entries {
                let its = (entry.version == last).then(|| mem::take(&mut deeds));
                let its = its.unwrap_or_default();
                entry.acts = with(mem::take(&mut entry.acts), its, state)?;
            }
        }
        Ok(Done(Did::Changed(entries), clock))
    }
}

/// `acts` with what `deeds` tell of the graph of `state`. What a vertex has lies
/// in the graph and in its record: when either changed, both are told, so that
/// whoever reads this knows all it has.
fn with<M: Keys>(
    mut acts: Vec<Act>,
    deeds: Vec<Deed>,
    state: &ShardStateOn<M>,
) -> Result<Vec<Act>, M::Error> {
    let recorded = acts.iter().filter_map(|act| match act {
        Act::Put { key, .. } | Act::Removed(key) => group::recorded(key),
        Act::Graph(_) => None,
    });
    let recorded: BTreeSet<GlobalVertexId> = recorded.collect();
    let changed = deeds.iter().filter_map(|deed| match deed {
        Deed::Changed(row) => Some(row.vertex),
        Deed::Gone(_) | Deed::Linked(..) | Deed::Unlinked(..) | _ => None,
    });
    let changed: BTreeSet<GlobalVertexId> = changed.collect();
    for vertex in changed.difference(&recorded) {
        let key = group::record(*vertex);
        if let Some((value, lifetime)) = state.kv().latest().stored(&key)? {
            acts.push(Act::Put {
                key,
                value,
                lifetime,
            });
        }
    }
    // One that is gone has no row.
    let unchanged = recorded.difference(&changed);
    let rows = unchanged.filter_map(|vertex| state.graph().row(*vertex));
    let rows = rows.map(|row| Deed::Changed(Box::new(row)));
    acts.extend(rows.chain(deeds).map(Act::Graph));
    Ok(acts)
}

/// What commands did, once they applied, and where the clock stood then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done(Did, Deadline);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Did {
    /// This, by version, any of which may have done nothing.
    Changed(Vec<Entry>),
    /// Nobody knows what, up to this version.
    Unknown(Version),
}

impl Done {
    /// What `acts` came to, if a command was to tell what it did, that made
    /// `state` after the version `before`.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn of<M: Keys>(
        acts: Option<Acts>,
        state: &ShardStateOn<M>,
        before: Version,
    ) -> Result<Option<Self>, M::Error> {
        acts.map(|acts| acts.done(state, before)).transpose()
    }

    /// That nobody knows all that was done up to `state`.
    const fn unknown<M: Keys>(state: &ShardStateOn<M>) -> Self {
        Self(Did::Unknown(state.kv().version()), state.kv().now())
    }

    /// Has `feed` keep it.
    pub(crate) fn note_in(self, feed: &mut Feed) -> Result<(), Error> {
        let Self(did, clock) = self;
        match did {
            Did::Changed(entries) => entries
                .into_iter()
                .filter(|entry| !entry.acts.is_empty())
                .try_for_each(|entry| feed.note(entry, clock)),
            Did::Unknown(version) => feed.begin(version, clock),
        }
    }
}
