//! How who sees what of a space's graph changes.

use std::borrow::Cow;

use oleaph_client::{Basis, Direct, Next, Shards};
use oleaph_codec::DecodeError;
use oleaph_gql::{Allowed, Changes, Permission, Recall};
use oleaph_grants::{Grants, Mistaken};
use oleaph_shard::SpaceId;
use oleaph_storage::group;
use oleaph_system::Standing;

use crate::asker::Asker;

/// Why who sees what could not be read or changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Ungranted {
    /// What the client said.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// What the space keeps is no grants.
    #[error("the grants do not decode: {0}")]
    Malformed(#[from] DecodeError),
    /// The grants do not encode.
    #[error("the grants do not encode: {0}")]
    Encode(#[from] std::io::Error),
    /// It is a mistake. Nothing changed.
    #[error(transparent)]
    Mistaken(#[from] Mistaken),
}

/// Who may do what of a space once a transaction comes to pass.
#[derive(Debug, Clone, Default)]
pub(crate) struct Regranted {
    /// All of that, if the transaction says so itself.
    now: Option<Grants>,
    /// What is called otherwise than where that is kept, in the order that it
    /// came to be, as long as it does not.
    recalled: Vec<Recall>,
}

impl Regranted {
    /// Who may do what in the transaction over `basis`.
    pub(crate) async fn held<S: Shards>(
        &self,
        basis: &Basis<'_, S>,
    ) -> Result<Cow<'_, Grants>, Ungranted> {
        if let Some(grants) = &self.now {
            return Ok(Cow::Borrowed(grants));
        }
        let held = basis.value(&group::grants()).await;
        let grants = Grants::decode(held?.as_deref())?;
        Ok(Cow::Owned(recalled(grants, &self.recalled)))
    }

    /// Does as `permission` says as well, in the transaction over `basis`.
    pub(crate) async fn grant<S: Shards>(
        &mut self,
        basis: &Basis<'_, S>,
        permission: &Permission,
    ) -> Result<(), Ungranted> {
        let after = after(&*self.held(basis).await?, permission)?;
        self.now = Some(after);
        Ok(())
    }

    /// Has it go by other names, as each of `recalls` says.
    pub(crate) fn recall(&mut self, recalls: Vec<Recall>) {
        match self.now.take() {
            Some(grants) => self.now = Some(recalled(grants, &recalls)),
            None => self.recalled.extend(recalls),
        }
    }

    /// Has `changes`, those of the transaction over `basis`, say so if they
    /// have to, and be made only if nobody else said so meanwhile.
    pub(crate) async fn beside<S: Shards>(
        &self,
        basis: &Basis<'_, S>,
        changes: &mut Changes,
    ) -> Result<(), Ungranted> {
        if self.now.is_none() && self.recalled.is_empty() {
            return Ok(());
        }
        let key = group::grants();
        basis.rely(&key)?;
        let kept = basis.value(&key).await?;
        let bytes = self.held(basis).await?.encode()?;
        if bytes != kept {
            changes.beside.push((key, bytes));
        }
        Ok(())
    }
}

/// `grants` by the names that `recalls` say, one after another.
fn recalled(grants: Grants, recalls: &[Recall]) -> Grants {
    let recalls = recalls.iter();
    recalls.fold(grants, |held, recall| held.recalled(recall))
}

/// What `asker` is told of who may do what by `grants`.
pub(crate) fn standing(asker: &Asker, grants: &Grants) -> Standing {
    let each = || grants.each().into_iter().flatten();
    let (asker, unless_granted): (_, fn() -> Allowed) = match asker {
        Asker::Trusted(_) => {
            let named = each().map(|(who, allowed)| {
                let name = who.map(ToString::to_string);
                (name, allowed.clone())
            });
            return Standing::of_owner(named);
        }
        Asker::Caller(caller) => (caller.as_ref(), Allowed::to_read),
        Asker::Granted(caller) => (Some(caller), Allowed::default),
        Asker::Signed(caller, _) => (Some(caller), Allowed::to_read),
    };
    let of = |who| {
        let mut each = each();
        each.find_map(|(other, allowed)| (other == who).then(|| allowed.clone()))
    };
    let everyone = of(None).unwrap_or_else(unless_granted);
    let own = asker.and_then(|asker| of(Some(asker)));
    let name = asker.map(ToString::to_string);
    Standing::of_other(name, everyone, own.unwrap_or_default())
}

/// `grants` once all that `permission` says is done.
fn after(grants: &Grants, permission: &Permission) -> Result<Grants, Mistaken> {
    let mut each = permission.iter();
    each.try_fold(grants.clone(), |held, granting| held.after(granting))
}

/// Does all that `permission` says, or nothing, in `space` on `shards`: two
/// round trips, and again when another change came between.
///
/// # Errors
///
/// [`Ungranted`].
pub(crate) async fn grant<S: Shards>(
    shards: &S,
    space: SpaceId,
    permission: &Permission,
) -> Result<(), Ungranted> {
    let next = |held: Option<&[u8]>| {
        let grants = Grants::decode(held)?;
        let after = after(&grants, permission)?;
        Ok(if after == grants {
            Next::Keep
        } else {
            after.encode()?.map_or(Next::Keep, Next::Put)
        })
    };
    Direct::new(shards)
        .change(space, &group::grants(), |held| match next(held) {
            Ok(write) => (write, Ok(())),
            Err(error) => (Next::Keep, Err(error)),
        })
        .await?
}
