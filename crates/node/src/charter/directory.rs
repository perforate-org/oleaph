//! What an operator asks, on the console, of a directory of the namespaces
//! that share shards, which this node keeps a replica of.

use oleaph_bft::{Settled, Tenant};
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::{Ask, Listed, Phase, Tenants, Unlistable};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::Outcome;

use super::Committees;

/// The most namespaces shown at once.
const SHOWN: usize = 1000;

/// Why the directory did not do what it was asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
enum Unasked {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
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
    /// To do this.
    Do(ShardId, Ask),
}

impl Asking {
    /// What `verb` and the console's `words` after it ask: `tenants <id>`,
    /// or `tenant <id>` and `share <shard id>`, `open <name> [<owner>]`, `erase
    /// <number>`, `move <number> <shard id>` or `reserve <number> <shard id>`.
    #[must_use]
    pub fn read(verb: &str, words: &[&str]) -> Option<Self> {
        let shard = |id: &str| Some(ShardId::new(id.parse().ok()?));
        let tenant = |number: &str| Some(Tenant::new(number.parse().ok()?));
        let (directory, ask) = match (verb, words) {
            ("tenants", [id]) => return shard(id).map(Self::Show),
            ("tenant", [id, "share", taker]) => (id, Ask::Share(shard(taker)?)),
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
    /// as this node's caller: what to show for it.
    pub async fn run(&self, committees: &Committees) -> String {
        let told = match self {
            Self::Show(directory) => show(committees, *directory).await,
            Self::Do(directory, ask) => ask_for(committees, *directory, ask).await,
        };
        told.unwrap_or_else(|error| format!("error: {error}"))
    }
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
            ("tenant 90 share 91", asks(Ask::Share(ShardId::new(91)))),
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
