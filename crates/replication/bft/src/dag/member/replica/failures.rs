//! How what went wrong on a member reads to whoever asked it.

use std::io;

use oleaph_consensus::{Error, Result};
use oleaph_shard::Shard;
use oleaph_storage::PagedError;

use crate::rejection::{Fault, Rejection};
use crate::replica::{Lookup, Settled};

/// The failure a rejection is.
pub(super) fn refused(rejection: Rejection) -> Error {
    Error::Failed(rejection.to_string().into())
}

/// The failure an order that does not encode is.
pub(super) fn unwritten(error: io::Error) -> Error {
    Error::Failed(error.into())
}

/// The failure an order of what a registry says is that the ledger did not
/// take, as it `settled`.
pub(super) fn untaken(settled: &Settled) -> Error {
    let why = if let Settled::Unlisted(unlisted) = settled {
        unlisted.to_string()
    } else {
        format!("the order settled as {settled:?}")
    };
    Error::Failed(why.into())
}

/// The failure of an order that `settled` as nothing it asked for.
pub(super) fn failed(settled: &Settled) -> Error {
    let why = if let Settled::Disallowed(why) = settled {
        why.to_string()
    } else {
        format!("the order settled as {settled:?}")
    };
    Error::Failed(why.into())
}

/// What came of an ingress that was waited for until `lookup`, if that tells.
pub(super) fn told(lookup: Lookup) -> Result<Settled> {
    match lookup {
        Lookup::Settled(receipt) => Ok(Settled::Repeated(receipt)),
        Lookup::Pending | Lookup::Expired | Lookup::Forgotten => Err(Error::Failed(
            "the outcome is unknown: the replica went on without the blocks that tell".into(),
        )),
    }
}

/// The failure of a read of keys the replica could not read.
pub(super) fn unread(error: PagedError) -> Error {
    Error::Failed(Fault::from(error).into())
}

/// The failure of a command given for keys of `shard`, another's.
pub(super) fn misrouted(shard: Shard) -> Error {
    Error::Misrouted {
        shard: Box::new(shard),
    }
}
