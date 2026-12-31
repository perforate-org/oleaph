//! What nobody may ask the apps of a space for a while.
//!
//! ```text
//! pauses/<id u32 BE><name>  as text, such as `POST+/login@1767225600000`
//! ```
//!
//! A pause ends by itself: its record stays until the next change.

use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Edition, Pauses, Pausing};

use super::super::{editions, named_key, spelled};
use super::{Act, Change};
use crate::Result;

/// The prefix of the key of every app's pauses.
pub(crate) const PAUSES: &[u8] = b"pauses/";
/// The first key after those of every app's pauses.
pub(crate) const PAUSES_END: &[u8] = b"pauses0";

/// Records in `txn` that what nobody may ask an app of a space changes as
/// `pausing` says, by `act`: the history of an installed app tells of it.
///
/// # Errors
///
/// When the medium fails, or what is recorded does not read.
pub(crate) fn change(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    pausing: &Pausing,
    act: &Act,
) -> Result<()> {
    let key = key(of);
    let record = txn.get(&key)?;
    let before = record.map(|record| told(&record)).transpose()?;
    let before = before.unwrap_or_default();
    let mut pauses = before.clone();
    pauses.change(pausing.clone());
    if pauses == before {
        return Ok(());
    }
    if pauses == Pauses::NONE {
        txn.delete(key);
    } else {
        txn.put(key, pauses.to_string());
    }
    if let Some(kept) = editions(txn, of.0, of.1)? {
        let change = Change::Pausing(pausing.clone());
        super::note(txn, of, (change, Edition::of(kept.live())), act)?;
    }
    Ok(())
}

/// Deletes in `txn` what is recorded of an app of a space.
pub(super) fn forget(txn: &mut impl Transaction, of: (SpaceId, &AppName)) {
    txn.delete(key(of));
}

/// The pauses that `record` holds: some, since an app without any keeps none.
pub(crate) fn told(record: &[u8]) -> std::result::Result<Pauses, DecodeError> {
    Some(spelled(record)?)
        .filter(|pauses| *pauses != Pauses::NONE)
        .ok_or(DecodeError::Invalid)
}

fn key((space, app): (SpaceId, &AppName)) -> Vec<u8> {
    named_key(PAUSES, space, app)
}
