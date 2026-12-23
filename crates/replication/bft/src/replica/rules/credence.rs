//! Whom a shard believes about who made a call.

use oleaph_crypto::Trust;
use oleaph_storage::{Body, Call, Deadline, Face, FieldedState, Language, face};
use oleaph_web::vouched;

use super::Disallowed;

/// What a shard checks its callers with, the same on every replica: whose
/// keys count, and which namespace a request has to be to.
///
/// A node that takes a request in over HTTP signs the ingress that carries
/// its call, and so could name any caller. The call therefore carries the
/// request, which its caller signed, and the shard checks that itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Credence<'ledger> {
    trust: &'ledger Trust,
    /// The namespace's name, if the shard's charter gives it one: a shard
    /// that has none takes no signed request.
    name: Option<&'ledger str>,
}

impl<'ledger> Credence<'ledger> {
    /// In what `trust` checks, of the namespace called `name`.
    pub(crate) const fn new(trust: &'ledger Trust, name: Option<&'ledger str>) -> Self {
        Self { trust, name }
    }

    /// Checks at `now` that the request `call` carries is its caller's, to
    /// an app installed in `kv`, and asks for this very call.
    pub(crate) fn vouches(
        self,
        kv: &FieldedState,
        call: &Call,
        now: Deadline,
    ) -> Result<(), Disallowed> {
        let name = self
            .name
            .ok_or_else(|| Disallowed::new("the shard's namespace has no name to sign for"))?;
        vouched(call, (name, met(kv, call)), (now, self.trust)).map_err(Disallowed::new)
    }
}

/// How the app `call` runs in `kv` meets the web.
fn met(kv: &FieldedState, call: &Call) -> Face {
    let kept = kv.resolve(call).ok();
    let installed = kept
        .as_ref()
        .and_then(|kept| Some(Body::new(kept.digest()?, kept.body()?, kept.fuel())));
    match installed {
        Some(body) => face(Language::Wasm, body),
        // A call that cannot run is taken for what it says it is: it comes
        // to why it cannot, whoever made it.
        None if call.is_web() => Face::Handler,
        None => Face::Procedures,
    }
}
