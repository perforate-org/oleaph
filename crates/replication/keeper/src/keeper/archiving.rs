//! Copying what of an archive gives its last moment back, again and again.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_objects::{Moment, PlaceName};
use oleaph_vault::{Excerpt, Vault};

use crate::head::Holds;
use crate::keeper::filed::Filed;
use crate::keeper::line::Ended;
use crate::keeper::rack::Rack;
use crate::page::Identity;
use crate::place::Place;
use crate::place::audit::{Drawn, Finding};
use crate::trouble::Trouble;

/// Copies files of an archive to places, all that it knows: those that whoever
/// has it copy names, which together give back the archive's last moment.
///
/// A copy holds the files of one moment, and shares what is the same with
/// those of others. Like one of a bucket it is as of a moment, stays until it
/// is pruned, and is read back a little with each round.
#[derive(Debug)]
pub struct Archiving {
    of: Identity,
    rack: Rack,
}

/// How copying an archive went at each place.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Filing {
    /// What the copy at each place holds, or why there is none of now.
    pub places: Vec<(PlaceName, Result<Holds, Trouble>)>,
    /// The files that places lost or damaged, as reading some back found out.
    pub found: Vec<Finding>,
}

/// The places whose copy of an archive is to be made again.
#[derive(Debug)]
pub struct Due {
    places: Vec<(Place, Option<Drawn>)>,
    /// How it stands at the others.
    others: Filing,
}

impl Due {
    /// Whether none is to be.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.places.is_empty()
    }

    /// How it stands when none is copied to now, as `why` says for each that
    /// is due.
    #[must_use]
    pub fn put_off(self, why: impl Fn() -> Trouble) -> Filing {
        let mut filing = self.others;
        let due = self.places.into_iter();
        filing
            .places
            .extend(due.map(|(place, _)| (place.name().clone(), Err(why()))));
        filing
    }
}

impl Archiving {
    /// Copies the archive of what is called `name` to `places`. An archive of
    /// another cluster needs another name.
    #[must_use]
    pub fn new(name: String, places: Vec<Place>) -> Self {
        Self {
            of: Identity::Archive { name },
            rack: Rack::new(places),
        }
    }

    /// Until when each place is paid for, of those that know.
    pub async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)> {
        self.rack.paid().await
    }

    /// The places where a copy is due as of `now`: those whose last is older
    /// than the place takes one at the most
    /// ([`Files::every`](crate::Files::every)).
    pub async fn due(&mut self, now: SystemTime) -> Due {
        let now = Moment::of(now);
        let mut due = Due {
            places: Vec::new(),
            others: Filing::default(),
        };
        let places: Vec<Place> = self.rack.places().cloned().collect();
        for place in places {
            let name = place.name().clone();
            let head = match self.rack.head(&self.of, &place).await {
                Ok(Some(head)) => head,
                Ok(None) => {
                    due.places.push((place, None));
                    continue;
                }
                Err(error) => {
                    due.others.places.push((name, Err(error.into())));
                    continue;
                }
            };
            let last = head.name().through();
            if place.files().is_due(last, now) {
                due.places.push((place, Some(Drawn::between(last, now))));
            } else {
                due.others.places.push((name, Ok(head.holds())));
            }
        }
        due
    }

    /// Has the copies `due` hold `files` of `vault`, which give back the moment
    /// `at`, as of `now`: how it went.
    pub async fn copy(
        &mut self,
        due: Due,
        (vault, files, at): (Arc<dyn Vault>, Excerpt, Moment),
        now: SystemTime,
    ) -> Filing {
        let Due { places, mut others } = due;
        let names = places.iter().map(|(place, _)| place.name().clone());
        let failing: BTreeSet<PlaceName> = names.collect();
        let of = (self.of.clone(), at);
        let copied = async {
            let source = Filed::new(vault, files, at)?;
            self.rack.hold(source, of, places, Moment::of(now)).await
        };
        match copied.await {
            Ok(Ended {
                held,
                failed,
                found,
            }) => {
                let held = held.into_iter();
                let held = held.map(|(place, head)| (place, Ok(head.holds())));
                let failed = failed.into_iter();
                let failed = failed.map(|(place, trouble)| (place, Err(trouble)));
                others.places.extend(failed.chain(held));
                others.found = found;
            }
            Err(why) => {
                let failed = failing
                    .into_iter()
                    .map(|place| (place, Err(why.for_another())));
                others.places.extend(failed);
            }
        }
        others
    }
}

#[cfg(test)]
mod tests;
