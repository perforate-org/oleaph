//! What an operator asks, on the console, of a directory of the spaces
//! that share shards, which this node keeps a replica of.

use std::collections::BTreeMap;

use oleaph_bft::{Settled, Tenant};
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::founding::{self, Purpose};
use oleaph_meta::tenants::{Ask, Listed, Phase, Taking, Tenants, Unlistable, standings};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::Outcome;

use super::Committees;
use crate::{Net, client};

/// The most spaces shown at once.
const SHOWN: usize = 1000;

/// Why the directory did not do what it was asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
enum Unasked {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The node was given no charter of the shard.
    #[error("no charter here tells where {0} stands")]
    Unchartered(ShardId),
    /// The directory refused it.
    #[error("{0}")]
    Refused(String),
    /// What the directory holds does not read.
    #[error(transparent)]
    Unlistable(#[from] Unlistable),
    /// The ask does not encode.
    #[error(transparent)]
    Unwritten(#[from] std::io::Error),
    /// The directory could not be asked.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// What a line of the console asks of the directory in a shard.
///
/// ```text
/// tenants <id>             the spaces that share shards, as the directory shard <id> keeps lists them, each with its
///                          number, name, shard, stage and owner
/// tenant <id> share <id>   have that directory place spaces on the second shard from now on; a steward's to ask
///                          it tells clients where that stands, as the charter this node was given of it says
/// tenant <id> stand <id>   have it tell only that, of a shard that holds no space yet or that it told nothing of
/// tenant <id> shards       the shards that directory tells of, each with the epoch it stands in, and whose it is alone
/// tenant <id> open <name> [<principal>]
///                          open a space there, which is then this node's caller's, or that principal's
/// tenant <id> move <n> <id>
///                          move the space of that number to the second shard, where it is written to again once all
///                          of it came; a steward's to ask
/// tenant <id> reserve <n> <id>
///                          the same, to a shard that holds no other, and from then on holds that one alone
/// tenant <id> share <id> like <id>
///                          have the committee of the third shard found the second, which is not there yet, on its own
///                          nodes, and place spaces there once it runs; a steward's to ask, and up to each node
///                          (`run --founding`)
/// tenant <id> reserve <n> <id> like <id>
///                          the same, for the space of that number alone, which then moves there
/// tenant <id> empty <id>   place no space on the second shard any more, and move those there to others; `share` it to
///                          undo that; a steward's to ask
/// tenant <id> remove <id>  remove the second shard, which that directory had founded and which holds no space, for
///                          good: its nodes delete it; a steward's to ask, unless it was one space's alone, when the
///                          directory does so by itself
/// tenant <id> erase <n>    erase the space of that number for good; its owner's to ask
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asking {
    /// To show the spaces it lists.
    Show(ShardId),
    /// To show the shards it places spaces on, or tells of.
    Shards(ShardId),
    /// To tell whoever asks where the second stands.
    Stand(ShardId, ShardId),
    /// To do this, and to tell first where the shard stands that is to take
    /// spaces by it, unless it does already.
    Do(ShardId, Ask),
}

impl Asking {
    /// What `verb` and the console's `words` after it ask: `tenants <id>`,
    /// or `tenant <id>` and `shards`, `share <shard id>`, `stand <shard id>`, `remove <shard id>`, `empty <shard id>`, `open <name>
    /// [<owner>]`, `erase <number>`, `move <number> <shard id>` or `reserve
    /// <number> <shard id>`. A shard to share or to reserve that is not there
    /// yet is founded beside another by `like <shard id>` after it.
    #[must_use]
    pub fn read(verb: &str, words: &[&str]) -> Option<Self> {
        let shard = |id: &str| Some(ShardId::new(id.parse().ok()?));
        let tenant = |number: &str| Some(Tenant::new(number.parse().ok()?));
        let found = |beside: &str, new: &str, purpose| {
            Some(Ask::Found(shard(beside)?, shard(new)?, purpose))
        };
        let (directory, ask) = match (verb, words) {
            ("tenants", [id]) => return shard(id).map(Self::Show),
            ("tenant", [id, "shards"]) => return shard(id).map(Self::Shards),
            ("tenant", [id, "stand", taker]) => {
                return Some(Self::Stand(shard(id)?, shard(taker)?));
            }
            ("tenant", [id, "share", taker]) => (id, Ask::Share(shard(taker)?)),
            ("tenant", [id, "empty", shut]) => (id, Ask::Empty(shard(shut)?)),
            ("tenant", [id, "remove", gone]) => (id, Ask::Remove(shard(gone)?)),
            ("tenant", [id, "share", new, "like", beside]) => {
                (id, found(beside, new, Purpose::Shared)?)
            }
            ("tenant", [id, "reserve", number, new, "like", beside]) => {
                (id, found(beside, new, Purpose::Only(tenant(number)?))?)
            }
            ("tenant", [id, "open", name]) => (id, Ask::Open(name.parse().ok()?)),
            ("tenant", [id, "open", name, owner]) => {
                (id, Ask::OpenFor(name.parse().ok()?, owner.parse().ok()?))
            }
            ("tenant", [id, "erase", number]) => (id, Ask::Erase(tenant(number)?)),
            ("tenant", [id, "move", number, taker]) => {
                (id, Ask::Move(tenant(number)?, shard(taker)?))
            }
            ("tenant", [id, "reserve", number, taker]) => {
                (id, Ask::Reserve(tenant(number)?, shard(taker)?))
            }
            _ => return None,
        };
        Some(Self::Do(shard(directory)?, ask))
    }

    /// Asks it of this node's replica of the directory, among `committees`,
    /// as this node's caller: what to show for it. Where a shard stands is
    /// as the clients that `net` starts begin with.
    pub(crate) async fn run(&self, net: Net<'_>, committees: &Committees) -> String {
        let told = match self {
            Self::Show(directory) => show(committees, *directory).await,
            Self::Shards(directory) => shards(committees, *directory).await,
            Self::Stand(directory, shard) => stand(net, committees, (*directory, *shard)).await,
            Self::Do(directory, ask) => place(net, committees, (*directory, ask)).await,
        };
        told.unwrap_or_else(|error| format!("error: {error}"))
    }
}

/// Has `directory` do `ask`, once it tells where the shard stands that is to
/// take spaces by it, if one is.
async fn place(
    net: Net<'_>,
    committees: &Committees,
    (directory, ask): (ShardId, &Ask),
) -> Result<String, Unasked> {
    if let Ask::Share(shard) | Ask::Reserve(_, shard) = *ask {
        let replica = committees
            .get(&directory)
            .ok_or(Unasked::NoReplica(directory))?;
        let said = replica.read(move |state| standings::of(state.kv(), shard));
        if said.await??.is_none() {
            let _ok = stand(net, committees, (directory, shard)).await?;
        }
    }
    ask_for(committees, directory, ask).await
}

/// Has `directory` tell that `shard` stands where this node knows it to.
async fn stand(
    net: Net<'_>,
    committees: &Committees,
    (directory, shard): (ShardId, ShardId),
) -> Result<String, Unasked> {
    let standing = client(net).standings().remove(&shard);
    let standing = standing.ok_or(Unasked::Unchartered(shard))?;
    ask_for(
        committees,
        directory,
        &Ask::Stand(shard, Box::new(standing)),
    )
    .await
}

/// Has the directory in the shard `directory` do `ask`.
async fn ask_for(
    committees: &Committees,
    directory: ShardId,
    ask: &Ask,
) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let settled = replica.issue(ask.to_bytes()?).await?;
    taken(&settled).map_err(Unasked::Refused)?;
    Ok("ok".to_owned())
}

/// Whether a shard took the command that `settled` so, or why not.
pub(crate) fn taken(settled: &Settled) -> Result<(), String> {
    if let Settled::Applied(Applied::Data(Outcome::Committed(_))) = settled {
        return Ok(());
    }
    Err(if let Settled::Disallowed(refusal) = settled {
        refusal.to_string()
    } else {
        format!("{settled:?}")
    })
}

/// A line for each of the first spaces that the directory in the shard
/// `directory` lists: its number, name, shard, stage and owner.
async fn show(committees: &Committees, directory: ShardId) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let listed = replica.read(|state| Tenants::first(state.kv(), SHOWN));
    let lines: Vec<_> = listed.await??.iter().map(line).collect();
    if lines.is_empty() {
        return Ok("no space".to_owned());
    }
    Ok(lines.join("\n"))
}

/// A line for each shard that `directory` places spaces on, or tells of:
/// the epoch it stands in, whom it is reserved for, and beside which it is
/// founded until it runs.
async fn shards(committees: &Committees, directory: ShardId) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let read = replica.read(|state| {
        let kv = state.kv();
        Ok((
            Tenants::sharers(kv)?,
            standings::all(kv)?,
            founding::all(kv)?,
        ))
    });
    let (sharers, standings, wanted): (Vec<_>, Vec<_>, Vec<_>) =
        read.await?.map_err(Unasked::Unlistable)?;
    let mut lines: BTreeMap<_, _> = standings
        .iter()
        .map(|(shard, standing)| (*shard, format!("epoch {}", standing.epoch().get())))
        .collect();
    for (shard, taking) in sharers {
        let line = lines
            .entry(shard)
            .or_insert_with(|| "nowhere told".to_owned());
        let taken = match taking {
            Taking::Only(only) => format!("only {only}"),
            Taking::Nothing => "emptying".to_owned(),
            Taking::Any | _ => "shared".to_owned(),
        };
        line.extend([" ", &taken]);
    }
    for (beside, one) in wanted {
        let line = lines
            .entry(one.shard())
            .or_insert_with(|| "wanted".to_owned());
        line.push_str(" beside ");
        line.push_str(&beside.to_string());
    }
    if lines.is_empty() {
        return Ok("no shard".to_owned());
    }
    let lines: Vec<_> = lines
        .iter()
        .map(|(shard, line)| format!("{shard} {line}"))
        .collect();
    Ok(lines.join("\n"))
}

/// The line of one space.
fn line((tenant, listed): &(Tenant, Listed)) -> String {
    let stage = match listed.phase() {
        Phase::Erasing(_) => "erasing",
        Phase::Moving(to) => &format!("moving to {}", to.to()),
        Phase::Open | _ => "open",
    };
    let (name, shard, owner) = (listed.name(), listed.shard(), listed.owner());
    format!("{tenant} {name} {shard} {stage} {owner}")
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Tenant;
    use oleaph_meta::tenants::Ask;
    use oleaph_meta::tenants::founding::Purpose;
    use oleaph_shard::ShardId;

    use super::Asking;

    #[test]
    fn a_line_asks_the_directory_of_a_shard() {
        let directory = ShardId::new(90);
        let asks = |ask| Some(Asking::Do(directory, ask));
        for (line, asked) in [
            ("tenants 90", Some(Asking::Show(directory))),
            ("tenant 90 share 91", asks(Ask::Share(ShardId::new(91)))),
            (
                "tenant 90 stand 91",
                Some(Asking::Stand(directory, ShardId::new(91))),
            ),
            ("tenant 90 stand", None),
            ("tenant 90 shards", Some(Asking::Shards(directory))),
            (
                "tenant 90 open shop",
                asks(Ask::Open("shop".parse().unwrap())),
            ),
            (
                "tenant 90 open shop 2vxsx-fae",
                asks(Ask::OpenFor(
                    "shop".parse().unwrap(),
                    "2vxsx-fae".parse().unwrap(),
                )),
            ),
            ("tenant 90 open shop ann", None),
            ("tenant 90 erase 1", asks(Ask::Erase(Tenant::new(1)))),
            (
                "tenant 90 move 1 92",
                asks(Ask::Move(Tenant::new(1), ShardId::new(92))),
            ),
            (
                "tenant 90 reserve 1 92",
                asks(Ask::Reserve(Tenant::new(1), ShardId::new(92))),
            ),
            (
                "tenant 90 reserve 1 93 like 91",
                asks(Ask::Found(
                    ShardId::new(91),
                    ShardId::new(93),
                    Purpose::Only(Tenant::new(1)),
                )),
            ),
            (
                "tenant 90 share 93 like 91",
                asks(Ask::Found(
                    ShardId::new(91),
                    ShardId::new(93),
                    Purpose::Shared,
                )),
            ),
            ("tenant 90 remove 93", asks(Ask::Remove(ShardId::new(93)))),
            ("tenant 90 remove", None),
            ("tenant 90 empty 91", asks(Ask::Empty(ShardId::new(91)))),
            ("tenant 90 share 93 like", None),
            ("tenant 90 reserve 1", None),
            ("tenant 90 move 1", None),
            ("tenant 90 move shop 92", None),
            ("tenants", None),
            ("tenants s90", None),
            ("tenant 90 share s91", None),
            ("tenant 90 erase shop", None),
            ("tenant 90 learn 1", None),
            ("tenant 90 shop", None),
        ] {
            let words: Vec<_> = line.split(' ').collect();
            let (verb, rest) = words.split_first().unwrap();
            assert_eq!(Asking::read(verb, rest), asked, "{line}");
        }
    }
}
