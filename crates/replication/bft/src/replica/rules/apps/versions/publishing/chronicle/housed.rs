//! What is told of the versions of the apps of a space that shares its shard:
//! the space keeps it among its keys, and takes it along when it moves.
//!
//! ```text
//! app.history/ | app | "/" | number u32    an entry, as text
//! ```
//!
//! The number is high byte first, and that of an app's next entry is one more
//! than its last one's. So a change writes that entry alone.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_changes::{Entry, History};
use oleaph_storage::{AppName, End, FieldedState, Installed, PagedError, Prefix, WriteBatch};

use super::{KEPT, Telling};
use crate::rejection::{Faulty as _, Undone};
use crate::replica::rules::Disallowed;

/// What ends the name of an app in a key.
const ENDS: u8 = b'/';

/// What is told of `app` of the space of `area`, by `kv`.
///
/// # Errors
///
/// When `kv` cannot be read, or what it holds does not read.
pub(crate) fn of(
    kv: &FieldedState,
    area: &Prefix,
    app: &AppName,
) -> Result<History, Undone<Disallowed>> {
    let garbled = || Disallowed::new("the history of the app is garbled");
    let mut entries = Vec::new();
    for (_, told) in held(kv, &before(area, app)).faulty()? {
        let told = std::str::from_utf8(&told).map_err(|_| garbled())?;
        entries.push(told.parse::<Entry>().map_err(|_| garbled())?);
    }
    entries.reverse();
    Ok(History::new(entries))
}

/// What has the space of `area` tell what is `told` of its apps too, the oldest
/// first, but no more of each than the newest, and nothing of those that are not
/// among the `installed`, by `kv`.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn following(
    kv: &FieldedState,
    area: &Prefix,
    (installed, told): (&Installed, &[Telling]),
) -> Result<Vec<WriteBatch>, PagedError> {
    let all = Installed::history(area);
    let stays = |key: &[u8]| {
        let own = key.strip_prefix(all.as_slice());
        let app = own.and_then(|own| own.split(|byte| *byte == ENDS).next());
        let mut names = installed.apps();
        names.any(|(name, _)| app == Some(name.as_str().as_bytes()))
    };
    let mut of_each: BTreeMap<&AppName, Vec<&Entry>> = BTreeMap::new();
    for Telling { app, entry } in told {
        of_each.entry(app).or_default().push(entry);
    }
    let mut batches = Vec::new();
    let held = held(kv, &all)?.into_iter().map(|(key, _)| key);
    let gone: Vec<_> = held.filter(|key| !stays(key)).collect();
    if !gone.is_empty() {
        let batch = WriteBatch::new();
        batches.push(gone.into_iter().fold(batch, WriteBatch::delete));
    }
    for (app, more) in of_each {
        batches.push(telling(kv, &before(area, app), &more)?);
    }
    Ok(batches)
}

/// What has the keys that begin with `of_app` tell `more` too, and no longer the
/// oldest of what `kv` has there.
fn telling(kv: &FieldedState, of_app: &[u8], more: &[&Entry]) -> Result<WriteBatch, PagedError> {
    let held = held(kv, of_app)?;
    let last = held.last().and_then(|(key, _)| numbered(of_app, key));
    let next = last.map_or(0, |last| last.saturating_add(1));
    let gone = held.len().saturating_add(more.len()).saturating_sub(KEPT);
    let oldest = held.into_iter().take(gone).map(|(key, _)| key);
    let batch = oldest.fold(WriteBatch::new(), WriteBatch::delete);
    let told = (next..).zip(more);
    Ok(told.fold(batch, |batch, (number, entry)| {
        let key = [of_app, &number.to_be_bytes()].concat();
        batch.put(key, entry.to_string())
    }))
}

/// What the keys of what is told of `app` begin with.
fn before(area: &Prefix, app: &AppName) -> Vec<u8> {
    let mut key = Installed::history(area);
    key.extend_from_slice(app.as_str().as_bytes());
    key.push(ENDS);
    key
}

/// The number of the entry of `key`, one that begins with `of_app`.
fn numbered(of_app: &[u8], key: &[u8]) -> Option<u32> {
    let number = key.strip_prefix(of_app)?.try_into().ok()?;
    Some(u32::from_be_bytes(number))
}

/// A key of what is told, and what is under it.
type Held = (Vec<u8>, Vec<u8>);

/// What `kv` holds under the keys that begin with `prefix`.
fn held(kv: &FieldedState, prefix: &[u8]) -> Result<Vec<Held>, PagedError> {
    let past = End::past_prefix(prefix);
    let mut held = Vec::new();
    for entry in kv.range(Bound::Included(prefix), past.bound()) {
        let (key, value) = entry?;
        held.push((key.to_vec(), value.to_vec()));
    }
    Ok(held)
}
