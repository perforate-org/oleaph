//! What the owner of an account does with it as a whole.

use oleaph_procedure::Update;
use serde::Serialize;

use crate::hex::Hex;
use crate::key::digest;
use crate::number::Account;
use crate::refused::Refused;
use crate::way::{self, Arriving, Kind, Way};
use crate::{person, signin};

/// An account, as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Shown {
    ways: Vec<way::Shown>,
    #[serde(rename = "signIns")]
    sign_ins: Vec<signin::Shown>,
}

/// Opens an account whose one way in is the passkey `principal`.
pub(crate) fn open(
    update: &mut Update<'_>,
    principal: &[u8],
    arriving: Arriving,
) -> Result<(), Refused> {
    way::check(**update, principal, Kind::Passkey, &arriving)?;
    // A passkey that left an account may open another.
    let opened = update.now().to_le_bytes();
    let number = digest("oleaph-id 2027-01 account", &[principal, &opened]);
    let account = Account::new(number.to_vec());
    way::add(update, &account, principal, (Kind::Passkey, arriving))
}

/// `account`, as its owner sees it.
pub(crate) fn show(
    query: oleaph_procedure::Query<'_>,
    account: &Account,
) -> Result<Shown, Refused> {
    let ways = way::all(query, account)?.into_iter();
    Ok(Shown {
        ways: ways.map(way::Shown::from).collect(),
        sign_ins: signin::shown(query, account)?,
    })
}

/// Has the way `gone` lead into `account` no more, and signs out of every app
/// that was signed in to through it. A passkey stays: without one, only the
/// recovery code would get its owner in.
pub(crate) fn remove_way(
    update: &mut Update<'_>,
    account: &Account,
    gone: &[u8],
) -> Result<(), Refused> {
    let ways = way::all(**update, account)?;
    if !ways.iter().any(|(principal, _)| principal == gone) {
        return Err(Refused::Missing);
    }
    let left = ways.iter().filter(|(principal, _)| principal != gone);
    if !has_passkey(left) {
        return Err(Refused::Conflict);
    }
    way::remove(update, account, gone)?;
    signin::end(update, account, |sign_in| sign_in.through(gone))
}

/// Whether one of `ways` is a passkey.
fn has_passkey<'way>(mut ways: impl Iterator<Item = &'way (Vec<u8>, Way)>) -> bool {
    ways.any(|(_, way)| way.kind() == Kind::Passkey)
}

/// Leaves `keep` of the ways into `account` alone, one of which is a passkey, and
/// signs out everywhere: what its owner does who lost the others, or to whom
/// somebody else got in.
pub(crate) fn recover(
    update: &mut Update<'_>,
    account: &Account,
    keep: &[Hex],
) -> Result<(), Refused> {
    let ways = way::all(**update, account)?;
    let kept = |principal: &[u8]| keep.iter().any(|kept| kept.as_bytes() == principal);
    if !has_passkey(ways.iter().filter(|(principal, _)| kept(principal))) {
        return Err(Refused::Conflict);
    }
    for (principal, _) in ways.iter().filter(|(principal, _)| !kept(principal)) {
        way::remove(update, account, principal)?;
    }
    signin::end(update, account, |_| true)
}

/// Closes `account`: its owner is signed out everywhere, and nothing of it stays.
pub(crate) fn close(update: &mut Update<'_>, account: &Account) -> Result<(), Refused> {
    for (principal, _) in way::all(**update, account)? {
        way::remove(update, account, &principal)?;
    }
    person::forget(update, account)?;
    signin::end(update, account, |_| true)
}
