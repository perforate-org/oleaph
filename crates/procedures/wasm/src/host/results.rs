//! Results that an app works out itself, and that may be kept for other calls.
//!
//! The app itself ([`App`]) works each out, in a store of its
//! own: what the call holds in memory is no part of it, as the call that finds
//! it kept holds something else. It reads through the call's session, which
//! notes what it reads, and changes nothing.
//!
//! What a result burns, a call that may keep it takes from what it has to
//! [spare](Host::spare), and any other from its own fuel, as whether one is kept
//! is each node's own affair.

use std::pin::Pin;
use std::sync::Arc;

use oleaph_storage::Recalled;
use wasmtime::component::Linker;
use wasmtime::{Engine, StoreContextMut};

use super::standing::Stands;
use super::{Hosting, pay};
use crate::Refused;
use crate::limits::RESULTS_WITHIN;

/// What an app imports that asks for its results.
const INTERFACE: &str = "oleaph:db/results@0.1.0";
const GET: &str = "get";
/// What the question of a result begins with that an app works out.
const QUESTION: u8 = 1;

/// Why there is no result of what is of its call alone.
const OWN: &str = "ERR a result that is kept cannot depend on this, unless it is an argument: ";

/// What a result comes to: it, or why there is none.
pub(crate) type Answered = Result<Vec<u8>, Vec<u8>>;

/// What an app is doing until it answers.
pub(crate) type Working<'a> =
    Pin<Box<dyn Future<Output = wasmtime::Result<(Answered, Work)>> + Send + 'a>>;

/// The app of a call, as what works out its results in stores that hold an `H`
/// for it.
pub(crate) trait App<H>: Send + Sync {
    /// What it answers to `asked`, a name and an argument, in a store of its own
    /// of `engine`, which holds `host` and has `fuel`: and how that went.
    fn work<'a>(
        &'a self,
        engine: &'a Engine,
        host: H,
        asked: [Vec<u8>; 2],
        fuel: u64,
    ) -> Working<'a>;
}

/// How the work on a result went.
pub(crate) struct Work {
    /// For how long what it came to is right.
    stands: Stands,
    /// The fuel that it burned, with that on the results it asked for.
    burned: u64,
}

impl Work {
    /// Some that came to what `stands` so, and burned `burned`.
    pub(crate) const fn new(stands: Stands, burned: u64) -> Self {
        Self { stands, burned }
    }

    /// For how long what it came to is right.
    pub(crate) const fn stands(&self) -> Stands {
        self.stands
    }

    /// The fuel that it burned, with that on the results it asked for.
    pub(crate) const fn burned(&self) -> u64 {
        self.burned
    }

    /// What is to be kept of it, which `answered` this: the result, and the fuel
    /// it took. A failure can be for what the call had left.
    pub(crate) fn kept<E>(&self, answered: &Result<Vec<u8>, E>) -> Option<(Arc<[u8]>, u64)> {
        match (answered, self.stands) {
            (Ok(result), Stands::Lasting) => Some((result.as_slice().into(), self.burned)),
            (Ok(_), Stands::Fleeting | Stands::Asked(_)) | (Err(_), _) => None,
        }
    }
}

/// Has the apps that `linker` links find their results.
pub(crate) fn link<T: Hosting>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    linker.instance(INTERFACE)?.func_wrap_async(
        GET,
        |store, (name, argument): (String, Vec<u8>)| {
            Box::new(async move { Ok((get(store, [name.into_bytes(), argument]).await?,)) })
        },
    )
}

/// The question that asks for the result of a name and an argument.
fn question([name, argument]: &[Vec<u8>; 2]) -> Arc<[u8]> {
    let length = u64::try_from(name.len()).unwrap_or(u64::MAX);
    let length = length.to_be_bytes();
    [&[QUESTION], length.as_slice(), name, argument]
        .concat()
        .into()
}

/// The result that `asked` names in the call of `store`: as it is kept, or as
/// the app works it out now.
async fn get<T: Hosting>(
    mut store: StoreContextMut<'_, T>,
    asked: [Vec<u8>; 2],
) -> wasmtime::Result<Answered> {
    let question = question(&asked);
    let mailbox = store.data_mut().host().mailbox().clone();
    let recalling = Arc::clone(&question);
    let recalled = mailbox.ask(move |session, _| Ok(session.recall(&recalling)));
    let answered = match recalled.await {
        Recalled::Kept(result) => Ok(result.to_vec()),
        Recalled::Begun => {
            let spare = store.data_mut().host().spare();
            let (answered, work) = work(&mut store, asked, spare).await?;
            store.data_mut().host().uses(&work, &answered);
            let worked = work.kept(&answered);
            let ended = mailbox.ask(move |session, _| {
                session.end_work(&question, worked);
                Ok(())
            });
            ended.await;
            answered
        }
        Recalled::Nowhere | _ => {
            let fuel = store.get_fuel()?;
            let (answered, work) = work(&mut store, asked, fuel).await?;
            store.set_fuel(fuel.saturating_sub(work.burned))?;
            return Ok(answered);
        }
    };
    if let Ok(result) = &answered {
        pay(&mut store, result)?;
    }
    Ok(answered)
}

/// What the app of the call of `store` answers to `asked`, in a store of its own
/// with `fuel`.
async fn work<T: Hosting>(
    store: &mut StoreContextMut<'_, T>,
    asked: [Vec<u8>; 2],
    fuel: u64,
) -> wasmtime::Result<(Answered, Work)> {
    let host = store.data_mut().host();
    let apart = host.apart();
    let refused = |refused: Refused| Ok((Err(refused.says().into()), apart.did(0)));
    if host.within() >= RESULTS_WITHIN {
        return refused(Refused::Within);
    }
    let Some(app) = host.app() else {
        return refused(Refused::NoProcedures);
    };
    let (told, work) = app.work(store.engine(), apart, asked, fuel).await?;
    // It is refused whether the call may keep it or not, so that it is found out
    // at once.
    let answered = match work.stands {
        Stands::Asked(own) => Err(format!("{OWN}{}", own.says()).into_bytes()),
        Stands::Lasting | Stands::Fleeting => told,
    };
    Ok((answered, work))
}
