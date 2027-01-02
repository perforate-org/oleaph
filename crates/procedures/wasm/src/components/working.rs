//! How the procedures of a component work out its results: its own procedure
//! [`own::RESULT`] does each.

use wasmtime::{Engine, Store};

use super::Procedural;
use crate::host::dice::Seeds;
use crate::host::results::{Answered, Work, Working};
use crate::host::{Host, Hosting, ProceduresPre};
use crate::web::Visitor;
use crate::{own, trapped};

impl Procedural {
    /// What its procedures answer to `asked`, a name and an argument, in a store of
    /// their own of `engine`, which holds `host` and has `fuel`: and how that went.
    pub(super) fn work<'a>(
        &'a self,
        engine: &'a Engine,
        host: Host,
        asked: [Vec<u8>; 2],
        fuel: u64,
    ) -> Working<'a> {
        match self {
            Self::Plain(app) => {
                let mut store = Store::new(engine, host);
                store.limiter(Host::limits);
                Box::pin(run(store, app, asked, fuel))
            }
            Self::Visited(app) => {
                // No result comes of what is drawn, so all draw alike.
                let mut store = Store::new(engine, Visitor::new(host, &Seeds::UNUSED, None));
                store.limiter(Visitor::limits);
                Box::pin(run(store, app, asked, fuel))
            }
        }
    }
}

/// What `app` answers to `asked` in `store` with `fuel`, and how that went.
async fn run<T: Hosting>(
    mut store: Store<T>,
    app: &ProceduresPre<T>,
    asked: [Vec<u8>; 2],
    fuel: u64,
) -> wasmtime::Result<(Answered, Work)> {
    store.set_fuel(fuel)?;
    let running = async {
        let app = app.instantiate_async(&mut store).await?;
        app.call_call(&mut store, own::RESULT, &[], &asked).await
    };
    let answered = match running.await {
        Ok(answered) => answered,
        Err(error) => Err(trapped(&error).into_bytes()),
    };
    let burned = fuel.saturating_sub(store.get_fuel()?);
    Ok((answered, store.data_mut().host().did(burned)))
}
