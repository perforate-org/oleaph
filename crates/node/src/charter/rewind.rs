//! Taking a BFT shard back to a moment: as a new shard, which its own
//! committee starts, each member on what it checked itself.
//!
//! What a committee decided stays decided: the old shard keeps its history
//! and its members, and goes on if they do. Whoever starts the new one
//! rewinds an archive, any member's, against the old charter, and gets the
//! state the old committee signed, or nothing. The state's hash goes into
//! the new charter, so that members who start from different states never
//! make one shard.

use std::io;

use oleaph_charter::{Charter, Keeps};
use oleaph_shard::ShardId;

use crate::NodeError;
use crate::args::Rewinding;
use crate::charter::chronicle::{Chronicle, Untold};
use crate::charter::founding;

/// Why a shard was not taken back to a moment.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unwound {
    /// The archive does not show the shard as it was at the moment.
    #[error(transparent)]
    Untold(#[from] Untold),
    /// The shard is the registry of BFT shards.
    #[error("{0} keeps the registry of the BFT shards: a new one starts empty")]
    Registry(ShardId),
    /// Other shards held some keys of the namespace.
    #[error(
        "{0} had split by then, and holds only some keys of its namespace: ask for a moment before"
    )]
    Split(ShardId),
}

/// Writes the state `rewinding` asks for: the lines a new charter starts from
/// it with.
///
/// # Errors
///
/// When the archive or the charter cannot be read, the archive does not show
/// the state, or the shard is one no other can start from; or the state
/// cannot be written.
pub fn rewind(rewinding: &Rewinding) -> Result<String, NodeError> {
    let (path, at) = (rewinding.charter(), rewinding.at());
    let charter = Charter::read(path)?;
    let shard = charter.shard();
    if charter.keeps() == Keeps::Registry {
        return Err(Unwound::Registry(shard).into());
    }
    let ledger = founding::ledger(&charter, founding::state(&charter, path)?)?;
    let vouchers = founding::vouchers(&charter);
    let archive = rewinding.from().open()?;
    let chronicle = Chronicle::of(archive, shard, vouchers.domain());
    let then = chronicle.rewind(&ledger, vouchers, at.time());
    let then = then.map_err(Unwound::from)?;
    let parted = then.again().map_err(io::Error::from)?;
    let parted = parted.ok_or(Unwound::Split(shard))?;
    let (hash, to) = founding::keep(&parted, rewinding.to())?;
    Ok(format!(
        "# {shard} as it was at {at}, for a charter beside {}\nrestored {hash}",
        to.display()
    ))
}
