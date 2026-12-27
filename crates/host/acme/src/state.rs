//! The certificate that is shown for a name.

use std::time::SystemTime;

use instant_acme::Account;

use crate::pem::Pem;
use crate::term::Term;

/// The certificate that is shown for a name, if there is one, and how long it
/// lasts.
#[derive(Default)]
pub(crate) struct State(Option<(Pem, Term)>);

impl State {
    /// It is `pem`, of `term`.
    pub(crate) const fn of(pem: Pem, term: Term) -> Self {
        Self(Some((pem, term)))
    }

    /// Whether it is `pem`.
    pub(crate) fn is(&self, pem: &Pem) -> bool {
        self.0.as_ref().is_some_and(|(shown, _)| shown == pem)
    }

    /// The term of the one that is shown.
    pub(crate) fn term(&self) -> Option<&Term> {
        self.0.as_ref().map(|(_, term)| term)
    }

    /// Asks the authority of `account` when it is to be renewed.
    pub(crate) async fn ask(&mut self, account: &Account) {
        if let Some((_, term)) = &mut self.0 {
            term.ask(account).await;
        }
    }

    /// Whether another is to be made `now`: there is none, or it is due.
    pub(crate) fn is_wanting(&self, now: SystemTime) -> bool {
        self.term().is_none_or(|term| term.is_due(now))
    }

    /// The one that lasts no more `now`, if it does not.
    pub(crate) fn over(&self, now: SystemTime) -> Option<&Pem> {
        let shown = self.0.as_ref().filter(|(_, term)| !term.lasts_at(now));
        shown.map(|(pem, _)| pem)
    }
}
