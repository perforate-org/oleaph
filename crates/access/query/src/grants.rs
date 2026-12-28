//! How who sees what of a space's graph changes.

use std::borrow::Cow;

use oleaph_client::{Basis, Direct, Next, Shards};
use oleaph_codec::DecodeError;
use oleaph_gql::{Changes, Permission};
use oleaph_grants::{Grants, Mistaken};
use oleaph_shard::SpaceId;
use oleaph_storage::group;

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

/// Who may do what of a space once a transaction comes to pass, if that is
/// another than now.
#[derive(Debug, Clone, Default)]
pub(crate) struct Regranted(Option<Grants>);

impl Regranted {
    /// Does as `permission` says as well, in the transaction over `basis`.
    pub(crate) async fn grant<S: Shards>(
        &mut self,
        basis: &Basis<'_, S>,
        permission: &Permission,
    ) -> Result<(), Ungranted> {
        let held = if let Some(grants) = &self.0 {
            Cow::Borrowed(grants)
        } else {
            let held = basis.value(&group::grants()).await;
            Cow::Owned(Grants::decode(held?.as_deref())?)
        };
        self.0 = Some(after(&held, permission)?);
        Ok(())
    }

    /// Has `changes`, those of the transaction over `basis`, say so, and be
    /// made only if nobody else said so meanwhile.
    pub(crate) fn beside<S: Shards>(
        &self,
        basis: &Basis<'_, S>,
        changes: &mut Changes,
    ) -> Result<(), Ungranted> {
        if let Some(grants) = &self.0 {
            basis.rely(&group::grants())?;
            let bytes = grants.encode()?;
            changes.beside.push((group::grants(), bytes));
        }
        Ok(())
    }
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
