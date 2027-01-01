//! The ways into an account.

use oleaph_procedure::{Map, Query, Update};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::hex::Hex;
use crate::kept::Kept;
use crate::key::principal_of;
use crate::refused::Refused;

/// The most ways into an account.
const MOST: u32 = 50;

/// The longest that a name may be, in bytes.
const LONGEST_NAME: usize = 100;

/// What a way into an account is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Kind {
    /// A passkey, which asks its owner each time it signs.
    Passkey,
    /// The key of a browser that the account remembers, which asks nobody.
    Browser,
    /// A code on paper, for who lost every other way.
    Recovery,
}

impl Kind {
    /// Whether it may add and remove ways into the account, and close it.
    pub(crate) const fn manages(self) -> bool {
        match self {
            Self::Passkey | Self::Recovery => true,
            Self::Browser => false,
        }
    }

    /// Whether it may sign in to apps.
    pub(crate) const fn signs_in(self) -> bool {
        match self {
            Self::Passkey | Self::Browser => true,
            Self::Recovery => false,
        }
    }

    /// Whether it may let another way in that is `other`.
    pub(crate) const fn lets_in(self, other: Self) -> bool {
        match (self, other) {
            (Self::Passkey, _)
            | (Self::Browser, Self::Browser)
            | (Self::Recovery, Self::Passkey | Self::Recovery) => true,
            (Self::Browser, Self::Passkey | Self::Recovery) | (Self::Recovery, Self::Browser) => {
                false
            }
        }
    }
}

/// A passkey: what a browser calls it, and its public key, which a browser
/// tells only as the passkey is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Passkey {
    id: Hex,
    key: Hex,
}

/// What a way in says of itself as it comes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Arriving {
    /// What its owner knows it by, such as the browser and the system.
    name: String,
    /// The passkey, if it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passkey: Option<Passkey>,
}

/// A way into an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Way {
    kind: Kind,
    arrived: Arriving,
    /// When it became one, and when it last signed in to an app, in
    /// milliseconds from the Unix epoch.
    since: u64,
    used: Option<u64>,
}

impl Way {
    /// What it is.
    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    /// What its owner knows it by.
    pub(crate) fn name(&self) -> &str {
        &self.arrived.name
    }

    /// The same, which signed in to an app at `now`.
    pub(crate) fn used_at(self, now: u64) -> Self {
        Self {
            used: Some(now),
            ..self
        }
    }
}

/// A way into an account, as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Shown {
    principal: Hex,
    kind: Kind,
    name: String,
    since: u64,
    used: Option<u64>,
}

impl From<(Vec<u8>, Way)> for Shown {
    fn from((principal, way): (Vec<u8>, Way)) -> Self {
        Self {
            principal: Hex::from(principal),
            kind: way.kind,
            name: way.arrived.name,
            since: way.since,
            used: way.used,
        }
    }
}

/// The ways into an account, by their principals.
fn ways() -> Map<(Vec<u8>, Vec<u8>), Kept<Way>> {
    Map::named("ways")
}

/// The account that each way leads into, by the way's principal.
fn doors() -> Map<Vec<u8>, Vec<u8>> {
    Map::named("doors")
}

/// The passkeys, by what browsers call them: their public keys.
fn passkeys() -> Map<Vec<u8>, Vec<u8>> {
    Map::named("passkeys")
}

/// The public key of the passkey that browsers call `id`.
pub(crate) fn passkey(query: Query<'_>, id: &Hex) -> Result<Option<Hex>, Refused> {
    let key = query.get(&passkeys(), &id.as_bytes().to_vec())?;
    Ok(key.map(Hex::from))
}

/// The account that the way `principal` leads into, and the way.
pub(crate) fn through(
    query: Query<'_>,
    principal: &[u8],
) -> Result<Option<(Account, Way)>, Refused> {
    let Some(account) = query.get(&doors(), &principal.to_vec())? else {
        return Ok(None);
    };
    let way = query.get(&ways(), &(account.clone(), principal.to_vec()))?;
    Ok(way.map(|way| (Account::new(account), way.into_inner())))
}

/// The ways into `account`, by their principals.
pub(crate) fn all(query: Query<'_>, account: &Account) -> Result<Vec<(Vec<u8>, Way)>, Refused> {
    let kept = query.range(&ways(), &account.all(), MOST)?;
    Ok(kept
        .into_iter()
        .map(|((_, principal), way)| (principal, way.into_inner()))
        .collect())
}

/// Checks that `principal` can become a way in that is `kind`, as `arriving`
/// says.
pub(crate) fn check(
    query: Query<'_>,
    principal: &[u8],
    kind: Kind,
    arriving: &Arriving,
) -> Result<(), Refused> {
    let Arriving { name, passkey } = arriving;
    if name.is_empty() || name.len() > LONGEST_NAME || name.chars().any(char::is_control) {
        return Err(Refused::Malformed);
    }
    match (kind, passkey) {
        (Kind::Passkey, Some(Passkey { id, key })) => {
            if principal_of(key.as_bytes()).as_deref() != Some(principal) {
                return Err(Refused::Malformed);
            }
            if query.get(&passkeys(), &id.as_bytes().to_vec())?.is_some() {
                return Err(Refused::Conflict);
            }
        }
        (Kind::Browser | Kind::Recovery, None) => {}
        (Kind::Passkey, None) | (Kind::Browser | Kind::Recovery, Some(_)) => {
            return Err(Refused::Malformed);
        }
    }
    if query.get(&doors(), &principal.to_vec())?.is_some() {
        return Err(Refused::Conflict);
    }
    Ok(())
}

/// Checks that `account` has room for another way in.
pub(crate) fn check_room(query: Query<'_>, account: &Account) -> Result<(), Refused> {
    let most = usize::try_from(MOST).unwrap_or(usize::MAX);
    if all(query, account)?.len() < most {
        Ok(())
    } else {
        Err(Refused::Full)
    }
}

/// Makes `principal` a way into `account` that is `kind`, which was checked.
pub(crate) fn add(
    update: &mut Update<'_>,
    account: &Account,
    principal: &[u8],
    (kind, arrived): (Kind, Arriving),
) -> Result<(), Refused> {
    if let Some(Passkey { id, key }) = &arrived.passkey {
        let _none = update.put(
            &passkeys(),
            &id.as_bytes().to_vec(),
            &key.as_bytes().to_vec(),
        )?;
    }
    let since = update.now();
    let way = Way {
        kind,
        arrived,
        since,
        used: None,
    };
    let _none = update.put(&doors(), &principal.to_vec(), &account.bytes())?;
    put(update, account, principal, way)
}

/// Keeps `way`, the way `principal` into `account`.
pub(crate) fn put(
    update: &mut Update<'_>,
    account: &Account,
    principal: &[u8],
    way: Way,
) -> Result<(), Refused> {
    let key = (account.bytes(), principal.to_vec());
    let _before = update.put(&ways(), &key, &Kept::new(way))?;
    Ok(())
}

/// Has the way `principal` lead into `account` no more.
pub(crate) fn remove(
    update: &mut Update<'_>,
    account: &Account,
    principal: &[u8],
) -> Result<(), Refused> {
    let gone = update.remove(&ways(), &(account.bytes(), principal.to_vec()))?;
    let passkey = gone.and_then(|way| way.into_inner().arrived.passkey);
    if let Some(Passkey { id, .. }) = passkey {
        let _key = update.remove(&passkeys(), &id.as_bytes().to_vec())?;
    }
    let _account = update.remove(&doors(), &principal.to_vec())?;
    Ok(())
}
