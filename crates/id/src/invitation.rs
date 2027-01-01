//! How another way comes to lead into an account: one that does invites it with
//! a secret, and the new one shows the secret, signed with its own key. So neither
//! an account nor a key is taken without its owner's doing.

use std::time::Duration;

use oleaph_procedure::{Map, Update};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::hex::Hex;
use crate::kept::Kept;
use crate::key::digest;
use crate::refused::Refused;
use crate::way::{self, Arriving, Kind, Way};

/// How long an invitation stands.
const STANDS: Duration = Duration::from_secs(10 * 60);

/// The fewest bytes of a secret.
const SECRET: usize = 32;

/// What a way in asks for to let another in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Inviting {
    /// What the other is to be.
    kind: Kind,
    /// What the secret is known by: see [`name_of`].
    name: Hex,
}

/// What a new way in shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Joining {
    secret: Hex,
    #[serde(flatten)]
    arriving: Arriving,
}

/// An invitation, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Invited {
    kind: Kind,
    /// The way in that invites.
    by: Hex,
}

/// The invitations that stand, by the names of their secrets.
fn invitations() -> Map<Vec<u8>, Kept<Invited>> {
    Map::named("invitations")
}

/// What an invitation with `secret` is known by: the database, which its replicas
/// read, holds no secret.
fn name_of(secret: &[u8]) -> Vec<u8> {
    digest("oleaph-id 2027-01 invitation", &[secret]).to_vec()
}

/// Has `way`, which is `by`, invite another.
pub(crate) fn invite(
    update: &mut Update<'_>,
    (by, way): (&[u8], &Way),
    Inviting { kind, name }: Inviting,
) -> Result<(), Refused> {
    if !way.kind().lets_in(kind) {
        return Err(Refused::Weak);
    }
    let name: [u8; 32] = name.array().ok_or(Refused::Malformed)?;
    let invited = Invited {
        kind,
        by: Hex::from(by),
    };
    let _before =
        update.put_expiring(&invitations(), &name.to_vec(), &Kept::new(invited), STANDS)?;
    Ok(())
}

/// Makes `principal` a way into the account that invited it, once.
pub(crate) fn join(
    update: &mut Update<'_>,
    principal: &[u8],
    Joining { secret, arriving }: Joining,
) -> Result<Account, Refused> {
    if secret.as_bytes().len() < SECRET {
        return Err(Refused::Malformed);
    }
    let name = name_of(secret.as_bytes());
    let invited = update.get(&invitations(), &name)?;
    let Invited { kind, by } = invited.ok_or(Refused::Missing)?.into_inner();
    // Who was put out of the account since lets nobody in.
    let (account, _) = way::through(**update, by.as_bytes())?.ok_or(Refused::Missing)?;
    way::check(**update, principal, kind, &arriving)?;
    way::check_room(**update, &account)?;
    let _spent = update.remove(&invitations(), &name)?;
    way::add(update, &account, principal, (kind, arriving))?;
    Ok(account)
}
