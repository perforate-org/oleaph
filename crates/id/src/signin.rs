//! Where an account is signed in.

use std::time::Duration;

use oleaph_procedure::{Map, Query, Update, Word, WordId};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::hex::Hex;
use crate::kept::Kept;
use crate::key::{digest, is_of_a_page};
use crate::person::{self, As, Place};
use crate::refused::Refused;
use crate::way::{self, Way};

/// How long somebody stays signed in.
const LASTS: Duration = Duration::from_secs(24 * 60 * 60);

/// The most places an account is signed in at, and how many are read at once.
const MOST: u32 = 500;

/// What signing in to an app takes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Asking {
    /// Where the app is, as the page of this app was told by its server, never by
    /// the page that asks.
    #[serde(flatten)]
    place: Place,
    /// The key of the page that asks, encoded.
    key: Hex,
    who: As,
}

/// What the page that asked is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SignedIn {
    audience: String,
    person: Hex,
    until: u64,
}

/// A place at which an account is signed in, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SignIn {
    #[serde(flatten)]
    place: Place,
    /// The way in that signed in, and what it was called.
    way: Hex,
    name: String,
    since: u64,
    until: u64,
}

impl SignIn {
    /// Whether it was through the way `principal`.
    pub(crate) fn through(&self, principal: &[u8]) -> bool {
        self.way.as_bytes() == principal
    }
}

/// A place at which an account is signed in, as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Shown {
    id: Hex,
    #[serde(flatten)]
    sign_in: SignIn,
}

/// Where accounts are signed in: by the account, and the app's word.
fn sign_ins() -> Map<(Vec<u8>, Vec<u8>), Kept<SignIn>> {
    Map::named("sign-ins")
}

/// The keys of pages that speak for somebody already, by their hashes.
fn taken() -> Map<Vec<u8>, ()> {
    Map::named("taken")
}

/// Signs in to an app: the app's word that the page's key speaks for the number
/// that `account` has there.
pub(crate) fn begin(
    update: &mut Update<'_>,
    account: &Account,
    (principal, way): (&[u8], Way),
    Asking { place, key, who }: Asking,
) -> Result<SignedIn, Refused> {
    if !way.kind().signs_in() {
        return Err(Refused::Weak);
    }
    if !place.is_well_formed() || !is_of_a_page(key.as_bytes()) {
        return Err(Refused::Malformed);
    }
    // One key for two numbers would tell that they are the same person's, and
    // signing out would end one of them alone.
    let hash = digest("oleaph-id 2027-01 key", &[key.as_bytes()]).to_vec();
    if update.get(&taken(), &hash)?.is_some() {
        return Err(Refused::Conflict);
    }
    if update.range(&sign_ins(), &account.all(), MOST)?.len()
        >= usize::try_from(MOST).unwrap_or(usize::MAX)
    {
        return Err(Refused::Full);
    }
    let (number, kept) = person::chosen(**update, account, &place, &who)?;
    let now = Duration::from_millis(update.now());
    let until = now.saturating_add(LASTS);
    let word = Word {
        audience: place.space().to_owned(),
        person: number,
        key: key.as_bytes().to_vec(),
        until,
    };
    let id = word.give(update)?;
    let _none = update.put_expiring(&taken(), &hash, &(), LASTS)?;
    person::put(update, account, (place.space(), &number), kept)?;
    let signed_in = SignedIn {
        audience: place.space().to_owned(),
        person: Hex::from(number),
        until: millis(until),
    };
    let sign_in = SignIn {
        place,
        way: Hex::from(principal),
        name: way.name().to_owned(),
        since: millis(now),
        until: millis(until),
    };
    let at = (account.bytes(), id.as_bytes().to_vec());
    let _before = update.put_expiring(&sign_ins(), &at, &Kept::new(sign_in), LASTS)?;
    way::put(update, account, principal, way.used_at(millis(now)))?;
    Ok(signed_in)
}

/// `length` in whole milliseconds.
fn millis(length: Duration) -> u64 {
    u64::try_from(length.as_millis()).unwrap_or(u64::MAX)
}

/// The places at which `account` is signed in, as its owner sees them.
pub(crate) fn shown(query: Query<'_>, account: &Account) -> Result<Vec<Shown>, Refused> {
    let kept = query.range(&sign_ins(), &account.all(), MOST)?;
    Ok(kept
        .into_iter()
        .map(|((_, id), sign_in)| Shown {
            id: Hex::from(id),
            sign_in: sign_in.into_inner(),
        })
        .collect())
}

/// Signs `account` out of the place `id`.
pub(crate) fn end_one(update: &mut Update<'_>, account: &Account, id: &Hex) -> Result<(), Refused> {
    let gone = update.remove(&sign_ins(), &(account.bytes(), id.as_bytes().to_vec()))?;
    if gone.is_none() {
        return Err(Refused::Missing);
    }
    withdraw(update, id)
}

/// Takes back the app's word `id`.
fn withdraw(update: &mut Update<'_>, id: &Hex) -> Result<(), Refused> {
    let word = WordId::new(id.array().ok_or(Refused::Missing)?);
    // One that just ended needs no taking back.
    let _stood = word.withdraw(update)?;
    Ok(())
}

/// Signs `account` out of the places that `ends` says.
pub(crate) fn end(
    update: &mut Update<'_>,
    account: &Account,
    ends: impl Fn(&SignIn) -> bool,
) -> Result<(), Refused> {
    for Shown { id, sign_in } in shown(**update, account)? {
        if ends(&sign_in) {
            end_one(update, account, &id)?;
        }
    }
    Ok(())
}
