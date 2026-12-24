//! Taking a BFT namespace back to a moment: as a new shard, which its own
//! committee starts, each member on what it checked itself.
//!
//! What a committee decided stays decided: the old shard keeps its history
//! and its members, and goes on if they do. Whoever starts the new one
//! rewinds an archive, any member's, against the old charter, and gets the
//! state the old committee signed, or nothing. The state's hash goes into
//! the new charter, so that members who start from different states never
//! make one shard.
//!
//! The namespace may have lain in several shards by then. The charter shows
//! the first of them, what that one believed at the moment shows the shards
//! its splits made, and so on: the new shard starts from them all
//! ([`oleaph_bft::reunite`]).

use std::collections::BTreeMap;
use std::fmt;

use oleaph_bft::{Ledger, Parted, Time, Unwhole, Vouchers, reunite};
use oleaph_charter::{Charter, Keeps};
use oleaph_raft::{Archive, Broken, Held};
use oleaph_shard::{NamespaceId, ShardId};

use crate::NodeError;
use crate::args::Rewinding;
use crate::bodies::Uncarried;
use crate::charter::chronicle::{Chronicle, Told, Untold};
use crate::charter::founding;

/// Why a namespace was not taken back to a moment.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unwound {
    /// The archive does not show the shard as it was at the moment.
    #[error(transparent)]
    Untold(#[from] Untold),
    /// The shard is the registry of BFT shards.
    #[error("{0} keeps the registry of the BFT shards: a new one starts empty")]
    Registry(ShardId),
    /// The shards the archives show make no whole namespace.
    #[error("{0}{1}")]
    Unwhole(#[source] Unwhole, Gaps),
    /// The bodies of its large objects do not come back.
    #[error("the large objects: {0}")]
    Bodies(#[from] Uncarried),
}

/// Why the archives do not show some shards of a namespace.
#[derive(Debug)]
pub struct Gaps(Vec<Untold>);

impl fmt::Display for Gaps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|gap| write!(f, "; {gap}"))
    }
}

/// The shards that splits of a chartered shard made, as archives hold them.
struct Kindred<'charter> {
    charter: &'charter Charter,
    to: Time,
    /// The records of each that nothing vouched for yet.
    lines: BTreeMap<ShardId, Vec<(Chronicle, Told)>>,
    gaps: Vec<Untold>,
}

impl<'charter> Kindred<'charter> {
    /// Those `archives` hold of the namespace of `charter`, to be taken back
    /// to `to`.
    fn of(charter: &'charter Charter, archives: &[Archive], to: Time) -> Result<Self, Broken> {
        let namespace = namespace(charter);
        let mut lines = BTreeMap::<_, Vec<_>>::new();
        for archive in archives {
            for chronicle in Chronicle::all(archive)? {
                let ours = chronicle.told()?;
                let ours = ours.filter(|told| told.namespace() == namespace);
                let of = lines.entry(chronicle.shard()).or_default();
                of.extend(ours.map(|told| (chronicle, told)));
            }
        }
        Ok(Self {
            charter,
            to,
            lines,
            gaps: Vec::new(),
        })
    }

    /// `root`, and each shard that one of those shown believed at the moment,
    /// as it was then: what the shard that goes on from them starts from.
    fn reunite(mut self, root: Ledger) -> Result<Parted, Unwound> {
        let mut shown = Vec::new();
        let mut next = vec![root];
        while let Some(ledger) = next.pop() {
            for (shard, believed) in ledger.terms().peers() {
                next.extend(self.find(shard, believed));
            }
            shown.push(ledger);
        }
        reunite(shown).map_err(|why| Unwound::Unwhole(why, Gaps(self.gaps)))
    }

    /// The shard `shard`, which a shard shown believes `believed` to decide,
    /// if a record shows it.
    fn find(&mut self, shard: ShardId, believed: &Vouchers) -> Option<Ledger> {
        for line in self.lines.get(&shard)? {
            match self.show(line, believed) {
                Ok(None) => {}
                Ok(Some(ledger)) => {
                    drop(self.lines.remove(&shard));
                    return Some(ledger);
                }
                Err(gap) => self.gaps.push(gap),
            }
        }
        None
    }

    /// The shard whose record is `line` as it was at the moment, if it is the
    /// one `believed` decide.
    fn show(
        &self,
        (chronicle, told): &(Chronicle, Told),
        believed: &Vouchers,
    ) -> Result<Option<Ledger>, Untold> {
        let shard = chronicle.shard();
        let lineage = chronicle.lineage(told.vouchers().clone())?;
        if !told.is_of(shard, &lineage, believed) {
            return Ok(None);
        }
        let founding = founding::descendant(self.charter, shard, chronicle.born()?);
        let founding = founding.map_err(Broken::Io)?;
        chronicle.rewind(&founding, &lineage, self.to).map(Some)
    }
}

/// The namespace of `charter`.
fn namespace(charter: &Charter) -> NamespaceId {
    let named = charter.namespace();
    named.map_or(NamespaceId::DEFAULT, |(id, _)| *id)
}

/// The shard of `charter` as it was at `to`, which `founding` makes, as the
/// first of `archives` that shows it does.
fn root(
    charter: &Charter,
    founding: &Ledger,
    (archives, to): (&[Archive], Time),
) -> Result<Ledger, Untold> {
    let mut untold = Untold::Late(charter.shard());
    for archive in archives {
        let vouchers = founding::vouchers(charter);
        let chronicle = Chronicle::of(archive.clone(), charter.shard(), vouchers.domain());
        let lineage = chronicle.lineage(vouchers);
        match lineage.and_then(|lineage| chronicle.rewind(founding, &lineage, to)) {
            // An archive that holds nothing says less than any other.
            Err(Untold::Late(_)) => {}
            Err(error) => untold = error,
            shown => return shown,
        }
    }
    Err(untold)
}

/// Writes the state `rewinding` asks for: the lines a new charter starts from
/// it with.
///
/// # Errors
///
/// When an archive or the charter cannot be read, the archives do not show
/// the state, or the shard is one no other can start from; or the state
/// cannot be written.
pub async fn rewind(rewinding: &Rewinding) -> Result<String, NodeError> {
    let (path, at) = (rewinding.charter(), rewinding.at());
    let charter = Charter::read(path)?;
    let shard = charter.shard();
    if *charter.keeps() == Keeps::Registry {
        return Err(Unwound::Registry(shard).into());
    }
    let ledger = founding::ledger(&charter, founding::state(&charter, path)?)?;
    let mut archives = Vec::new();
    for place in rewinding.from() {
        archives.push(place.open()?);
    }
    let root = root(&charter, &ledger, (&archives, at.time())).map_err(Unwound::from)?;
    let kindred = Kindred::of(&charter, &archives, at.time())?;
    let parted = kindred.reunite(root)?;
    let (hash, to) = founding::keep(&parted, rewinding.to())?;
    let mut lost = 0;
    for archive in archives {
        let held = (&Held::of(archive), namespace(&charter));
        lost = founding::stash(&parted, held, &to)
            .await
            .map_err(Unwound::from)?;
    }
    let lost = match lost {
        0 => String::new(),
        lost => format!(
            "# the archives lack {lost} chunks of large objects: rewind that of another member \
             to the same folder too\n"
        ),
    };
    Ok(format!(
        "# {shard} as it was at {at}, for a charter beside {}\n{lost}restored {hash}",
        to.display()
    ))
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Unwhole;
    use oleaph_shard::ShardId;

    use super::{Gaps, Unwound};
    use crate::charter::chronicle::Untold;

    #[test]
    fn a_namespace_that_is_not_whole_says_which_shards_were_not_shown() {
        let late = |shard| Untold::Late(ShardId::new(shard));
        let early = || Unwhole::Early(ShardId::new(3));
        let unwound = Unwound::Unwhole(early(), Gaps(vec![late(4), late(5)]));
        let said = format!("{}; {}; {}", early(), late(4), late(5));
        assert_eq!(unwound.to_string(), said);
    }
}
