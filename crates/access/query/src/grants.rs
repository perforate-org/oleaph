//! How who sees what of a namespace's graph changes.

use oleaph_client::{Direct, Next, Shards};
use oleaph_codec::DecodeError;
use oleaph_gql::Granting;
use oleaph_grants::{Grants, Mistaken};
use oleaph_shard::NamespaceId;
use oleaph_storage::group;

/// Why who sees what could not be read or changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Ungranted {
    /// What the client said.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// What the namespace keeps is no grants.
    #[error("the grants do not decode: {0}")]
    Malformed(#[from] DecodeError),
    /// The grants do not encode.
    #[error("the grants do not encode: {0}")]
    Encode(#[from] std::io::Error),
    /// It is a mistake. Nothing changed.
    #[error(transparent)]
    Mistaken(#[from] Mistaken),
}

/// Does as `granting` says in `namespace` on `shards`: two round trips, and
/// again when another change came between.
///
/// # Errors
///
/// [`Ungranted`].
pub(crate) async fn grant<S: Shards>(
    shards: &S,
    namespace: NamespaceId,
    granting: &Granting,
) -> Result<(), Ungranted> {
    let next = |held: Option<&[u8]>| {
        let grants = Grants::decode(held)?;
        let after = grants.after(granting)?;
        Ok(if after == grants {
            Next::Keep
        } else {
            after.encode()?.map_or(Next::Keep, Next::Put)
        })
    };
    Direct::new(shards)
        .change(namespace, &group::grants(), |held| match next(held) {
            Ok(write) => (write, Ok(())),
            Err(error) => (Next::Keep, Err(error)),
        })
        .await?
}
