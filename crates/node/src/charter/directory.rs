//! What an operator asks, on the console, of a directory of the namespaces
//! that share shards, which this node keeps a replica of.

use std::collections::BTreeMap;

use oleaph_bft::{Settled, Tenant};
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::{Ask, Listed, Phase, Tenants, Unlistable, standings};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::Outcome;

use super::Committees;
use crate::{Net, client};

/// The most namespaces shown at once.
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asking {
    /// To show the namespaces it lists.
    Show(ShardId),
    /// To show the shards it places namespaces on, or tells of.
    Shards(ShardId),
    /// To place namespaces on the second from now on, and to tell whoever
    /// asks where that stands, unless it does already.
    Share(ShardId, ShardId),
    /// To tell whoever asks where the second stands.
    Stand(ShardId, ShardId),
    /// To do this.
    Do(ShardId, Ask),
}

impl Asking {
    /// What `verb` and the console's `words` after it ask: `tenants <id>`,
    /// or `tenant <id>` and `shards`, `share <shard id>`, `stand <shard id>`, `open <name>
    /// [<owner>]`, `erase <number>`, `move <number> <shard id>` or `reserve
    /// <number> <shard id>`.
    #[must_use]
    pub fn read(verb: &str, words: &[&str]) -> Option<Self> {
        let shard = |id: &str| Some(ShardId::new(id.parse().ok()?));
        let tenant = |number: &str| Some(Tenant::new(number.parse().ok()?));
        let (directory, ask) = match (verb, words) {
            ("tenants", [id]) => return shard(id).map(Self::Show),
            ("tenant", [id, "shards"]) => return shard(id).map(Self::Shards),
            ("tenant", [id, "share", taker]) => {
                return Some(Self::Share(shard(id)?, shard(taker)?));
            }
            ("tenant", [id, "stand", taker]) => {
                return Some(Self::Stand(shard(id)?, shard(taker)?));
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
            Self::Share(directory, shard) => share(net, committees, (*directory, *shard)).await,
            Self::Stand(directory, shard) => stand(net, committees, (*directory, *shard)).await,
            Self::Do(directory, ask) => ask_for(committees, *directory, ask).await,
        };
        told.unwrap_or_else(|error| format!("error: {error}"))
    }
}

/// Has `directory` place namespaces on `shard`, once it tells where that
/// stands.
async fn share(
    net: Net<'_>,
    committees: &Committees,
    (directory, shard): (ShardId, ShardId),
) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let said = replica.read(move |state| standings::of(state.kv(), shard));
    if said.await??.is_none() {
        let _ok = stand(net, committees, (directory, shard)).await?;
    }
    ask_for(committees, directory, &Ask::Share(shard)).await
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

/// A line for each of the first namespaces that the directory in the shard
/// `directory` lists: its number, name, shard, stage and owner.
async fn show(committees: &Committees, directory: ShardId) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let listed = replica.read(|state| Tenants::first(state.kv(), SHOWN));
    let lines: Vec<_> = listed.await??.iter().map(line).collect();
    if lines.is_empty() {
        return Ok("no namespace".to_owned());
    }
    Ok(lines.join("\n"))
}

/// A line for each shard that `directory` places namespaces on, or tells of:
/// the epoch it stands in, and whom it is reserved for.
async fn shards(committees: &Committees, directory: ShardId) -> Result<String, Unasked> {
    let replica = committees
        .get(&directory)
        .ok_or(Unasked::NoReplica(directory))?;
    let read =
        replica.read(|state| Ok((Tenants::sharers(state.kv())?, standings::all(state.kv())?)));
    let (sharers, standings): (Vec<_>, Vec<_>) = read.await?.map_err(Unasked::Unlistable)?;
    let mut lines: BTreeMap<_, _> = standings
        .iter()
        .map(|(shard, standing)| (*shard, format!("epoch {}", standing.epoch().get())))
        .collect();
    for (shard, only) in sharers {
        let line = lines
            .entry(shard)
            .or_insert_with(|| "nowhere told".to_owned());
        line.push_str(&only.map_or_else(|| " shared".to_owned(), |only| format!(" only {only}")));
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

/// The line of one namespace.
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
    use oleaph_shard::ShardId;

    use super::Asking;

    #[test]
    fn a_line_asks_the_directory_of_a_shard() {
        let directory = ShardId::new(90);
        let asks = |ask| Some(Asking::Do(directory, ask));
        for (line, asked) in [
            ("tenants 90", Some(Asking::Show(directory))),
            (
                "tenant 90 share 91",
                Some(Asking::Share(directory, ShardId::new(91))),
            ),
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
