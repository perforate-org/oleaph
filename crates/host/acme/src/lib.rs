//! Has the certificates of the names a node serves made and renewed.
//!
//! An [`Issuer`] asks an [`Authority`] for them by ACME (RFC 8555), one for
//! each name, when the first client asks for it: only names that [`Serves`]
//! says are served, so that nobody has any made by asking for what is not
//! there. It proves that it runs a name in the very handshake that the
//! authority begins with it (TLS-ALPN-01, RFC 8737), so all it needs is that
//! the name leads to the node, on port 443: no other port, and nobody's
//! leave to change the name's records.
//!
//! A certificate is renewed when the authority says (RFC 9773), so that one
//! it has to revoke is replaced before it is, or once a third of its time is
//! left. Certificates, and the account at the authority, are kept as
//! [`Records`], and asked for again only when they are due.
//!
//! Issuers on several nodes that a name leads to share the records: one has
//! the certificate made while the others wait for it, and whichever of them
//! the authority reaches shows it what it asks for.

mod account;
mod authority;
mod order;
mod pem;
mod records;
mod shelf;
mod state;
mod term;
mod turn;

use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_tls::{Certificates, Certifies, Proof};
use parking_lot::Mutex;
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

use crate::account::Accounts;
pub use crate::authority::{Authority, NotAnAuthority};
use crate::order::Order;
use crate::pem::Pem;
pub use crate::records::{Change, Files, Next, Records, Told};
use crate::shelf::Shelf;
use crate::state::State;
use crate::term::Term;
use crate::turn::{Turn, Wanted};

/// How long a client waits for the certificate of a name nobody asked for
/// before. It is made all the same when that takes longer.
const WAIT: Duration = Duration::from_secs(60);
/// How long an authority has to make one.
const MAKING: Duration = Duration::from_secs(300);
/// How many are made at once.
const MOST_AT_ONCE: usize = 8;
/// How often the certificates are looked at that may have to be renewed: each
/// hour.
const LOOK_EVERY: Duration = Duration::from_secs(3600);
/// How soon they are again when the records could not be read, as before a
/// node that starts has found where they are.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
/// How often one is looked for that another issuer has made.
const LOOK_FOR_OTHERS: Duration = Duration::from_millis(500);
/// How long a client waits for the records of a node that just started.
const REACHING: Duration = Duration::from_secs(10);

/// Why a name has no certificate, or not another.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The authority could not be asked, or refused.
    #[error("{0}")]
    Acme(#[from] instant_acme::Error),
    /// The authority did not find that the node runs the name.
    #[error("the authority was not shown who runs it: {0}")]
    Unproven(String),
    /// The authority took too long.
    #[error("the authority took too long")]
    Late(#[from] tokio::time::error::Elapsed),
    /// No key, or no proof, could be made.
    #[error("nothing to have certified could be made: {0}")]
    Made(#[from] rcgen::Error),
    /// The certificate is of no use.
    #[error(transparent)]
    Unusable(#[from] oleaph_tls::Unusable),
    /// It does not say how long it lasts.
    #[error("the certificate cannot be read")]
    Unread,
    /// Its record could not be read or written.
    #[error(transparent)]
    Kept(#[from] std::io::Error),
}

/// Who knows which names a node serves.
pub trait Serves: Send + Sync + 'static {
    /// Whether `name`, in lowercase, is one of them.
    fn serves<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'asked>>;

    /// Is told that `name` has no certificate, or not another, for now.
    fn failed(&self, name: &str, error: &Error);
}

/// Has certificates made for names, and shown. Clones are one and the same.
#[derive(Clone)]
pub struct Issuer(Arc<Inner>);

struct Inner {
    accounts: Accounts,
    shelf: Shelf,
    certificates: Certificates,
    serves: Box<dyn Serves>,
    names: Mutex<HashMap<String, Arc<Name>>>,
    making: Semaphore,
}

/// A name that is served: whoever has its certificate made holds it.
type Name = tokio::sync::Mutex<State>;

impl fmt::Debug for Issuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issuer")
            .field("accounts", &self.0.accounts)
            .field("certificates", &self.0.certificates)
            .finish_non_exhaustive()
    }
}

impl Issuer {
    /// Has `authority` make those of the names that `serves` says, keeps them
    /// in `records`, which are of that authority alone, and shows them among
    /// `certificates`.
    ///
    /// # Errors
    ///
    /// When TLS refuses how the authority is to be asked.
    pub fn new(
        authority: Authority,
        records: impl Records,
        certificates: Certificates,
        serves: impl Serves,
    ) -> std::io::Result<Self> {
        Ok(Self(Arc::new(Inner {
            accounts: Accounts::at(authority)?,
            shelf: Shelf::of(records),
            certificates,
            serves: Box::new(serves),
            names: Mutex::default(),
            making: Semaphore::new(MOST_AT_ONCE),
        })))
    }

    /// Shows the certificates that are kept, and renews those that are due,
    /// for good.
    pub async fn renew(self) {
        loop {
            let looked = self.0.look().await;
            let next = looked.map_or(LOOK_AGAIN, |()| LOOK_EVERY);
            sleep(next).await;
        }
    }
}

impl Certifies for Issuer {
    fn certify<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'asked>> {
        Box::pin(async move {
            if !self.0.serves.serves(name).await {
                return;
            }
            let (inner, name) = (Arc::clone(&self.0), name.to_owned());
            // It goes on when the client does not wait.
            let made = tokio::spawn(async move { inner.have(&name).await });
            let _made = timeout(WAIT, made).await;
        })
    }

    fn proof<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = Option<Proof>> + Send + 'asked>> {
        Box::pin(async move {
            let digest = self.0.shelf.proof(name).await.ok()??;
            order::proof(name, &digest).ok()
        })
    }
}

impl Inner {
    fn name(&self, name: &str) -> Arc<Name> {
        Arc::clone(self.names.lock().entry(name.to_owned()).or_default())
    }

    /// Has a certificate for `name`, unless there is one by now, or another
    /// was refused a moment ago.
    async fn have(&self, name: &str) {
        let state = self.name(name);
        let mut state = state.lock().await;
        if !self.certificates.covers(name) {
            let _reached = timeout(REACHING, self.reached(name)).await;
            self.tell(name, self.wait(name, &mut state).await);
        }
    }

    /// Goes on until the records can be read, that of `name` at least.
    async fn reached(&self, name: &str) {
        while self.shelf.certificate(name).await.is_err() {
            sleep(LOOK_FOR_OTHERS).await;
        }
    }

    /// Goes on until `name` has a certificate that is not due, or has none for
    /// now: this one has it made, or another.
    async fn wait(&self, name: &str, state: &mut State) -> Result<(), Error> {
        loop {
            self.follow(name, state).await?;
            if !state.is_wanting(SystemTime::now()) {
                return Ok(());
            }
            match self.shelf.want(name).await? {
                Wanted::Had(turn) => return self.take(name, state, turn).await,
                Wanted::Refused => return Ok(()),
                Wanted::Others => sleep(LOOK_FOR_OTHERS).await,
            }
        }
    }

    /// Shows for `name` the certificate that is kept, which another may have
    /// had made, if it is a new one that lasts.
    async fn follow(&self, name: &str, state: &mut State) -> std::io::Result<()> {
        let kept = self.shelf.certificate(name).await?;
        // One that is of no use is made again when it is asked for.
        if let Some(pem) = kept.filter(|pem| !state.is(pem))
            && let Ok(term) = pem.term()
            && term.lasts_at(SystemTime::now())
            && self.show(name, &pem).is_ok()
        {
            *state = State::of(pem, term);
        }
        Ok(())
    }

    fn show(&self, name: &str, pem: &Pem) -> Result<(), oleaph_tls::Unusable> {
        let pem = pem.as_bytes();
        self.certificates.show_for(name, pem, pem)
    }

    /// Has a certificate made for `name` as it is the `turn` of this one to,
    /// unless another had it made just before.
    async fn take(&self, name: &str, state: &mut State, turn: Turn) -> Result<(), Error> {
        self.follow(name, state).await?;
        let made = if state.is_wanting(SystemTime::now()) {
            let before = state.term().filter(|_| turn.is_first());
            tokio::select! {
                made = timeout(MAKING, self.made(name, before)) => made?.map(Some),
                () = self.shelf.hold(name, turn) => Ok(None),
            }
        } else {
            Ok(None)
        };
        let refused = made.is_err().then(|| turn.refused(SystemTime::now()));
        let ended = self.shelf.end(name, turn, refused).await;
        if let Some((pem, term)) = made? {
            *state = State::of(pem, term);
        }
        Ok(ended?)
    }

    /// One that was made for `name`, is shown and kept, in place of the one of the
    /// term `before`.
    async fn made(&self, name: &str, before: Option<&Term>) -> Result<(Pem, Term), Error> {
        let Ok(_permit) = self.making.acquire().await else {
            return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe).into());
        };
        let account = self.accounts.open(&self.shelf).await?;
        let order = Order::new(name, &self.shelf);
        let pem = order.fulfilled(&account, before).await?;
        let term = pem.term()?;
        self.show(name, &pem)?;
        self.shelf.keep(name, &pem).await?;
        Ok((pem, term))
    }

    /// Says so if `name` has no certificate, or not another, as `came`.
    fn tell(&self, name: &str, came: Result<(), Error>) {
        if let Err(error) = came {
            self.serves.failed(name, &error);
        }
    }

    /// Looks at every certificate once: shows those that others had made,
    /// renews those that are due, and shows those no more that ran out.
    async fn look(&self) -> std::io::Result<()> {
        for name in self.shelf.names().await? {
            // None is where the operator brought one.
            if !self.certificates.covers(&name) {
                let _new = self.name(&name);
            }
        }
        // Nobody waits for the names while one is made.
        let names = self.names.lock().clone();
        if names.is_empty() {
            return Ok(());
        }
        let account = self.accounts.open(&self.shelf).await.ok();
        for (name, state) in names {
            let mut state = state.lock().await;
            self.follow(&name, &mut state).await?;
            if let Some(account) = &account {
                state.ask(account).await;
            }
            // One that is not due stays.
            if state.term().is_some() && self.serves.serves(&name).await {
                self.tell(&name, self.wait(&name, &mut state).await);
            }
            if let Some(over) = state.over(SystemTime::now()) {
                self.certificates.drop_for(&name);
                self.shelf.forget(&name, over).await?;
                *state = State::default();
            }
            let is_gone = state.term().is_none();
            drop(state);
            if is_gone {
                let _forgotten = self.names.lock().remove(&name);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
