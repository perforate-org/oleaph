//! What an app does once, before its first call.

use std::fmt;

use crate::call::{Call, Update};
use crate::card::Card;
use crate::error::Failed;

/// The procedure that the database calls to set up an app: no one else may.
const PROCEDURE: &str = "oleaph:setup";

/// What sets up an app, given what whoever installs it says of the space.
type Run = fn(&mut Update<'_>, &[u8]) -> Result<(), Failed>;

/// What an app does once, as it is installed in a space for the first time and
/// before it takes a call: the values that it starts with, say.
///
/// All that it writes lies in the app's area, or in the graph if the app is
/// granted that. Where it fails, the app is not installed and nothing that it
/// wrote is kept. No later version of the app runs it, nor does one that is
/// installed after the app was removed, as the app's data stays then. An app
/// that begins to need more changes its data with
/// [`Map::change`](oleaph_data::Map::change).
///
/// ```no_run
/// use oleaph_procedure::{Call, Failed, Map, Procedures, Setup};
///
/// struct Shop;
///
/// impl Procedures for Shop {
///     fn setup() -> Option<Setup> {
///         Some(Setup::new(|update, currency| {
///             let currency = String::from_utf8(currency.to_vec())
///                 .map_err(|_| Failed::with("the currency is no text"))?;
///             let settings = Map::<String, String>::named("settings");
///             update.put(&settings, &"currency".to_owned(), &currency)?;
///             Ok(())
///         }))
///     }
///
///     fn call(_call: Call) -> Result<Vec<u8>, Failed> {
///         Err(Failed::with("no such procedure"))
///     }
/// }
///
/// oleaph_procedure::procedures!(Shop);
/// ```
#[derive(Clone, Copy)]
pub struct Setup(Run);

impl Setup {
    /// The one that does `run`, given what whoever installs the app says of
    /// the space: the bytes of its config, none unless they gave any.
    #[must_use]
    pub const fn new(run: Run) -> Self {
        Self(run)
    }

    /// What `call` replies: the setup's, if it is the database's call of it,
    /// or else what `procedures` do.
    #[doc(hidden)]
    pub fn __call(
        setup: Option<Self>,
        mut call: Call,
        procedures: fn(Call) -> Result<Vec<u8>, Failed>,
    ) -> Result<Vec<u8>, Failed> {
        let Some(Self(run)) = setup.filter(|_| call.name() == PROCEDURE) else {
            return procedures(call);
        };
        let config = call.arg(0)?.to_vec();
        run(&mut call.update(), &config).map(|()| Vec::new())
    }

    /// `cards`, and the one that says that there is a `setup`, if there is.
    #[doc(hidden)]
    #[must_use]
    pub fn __cards(setup: Option<Self>, mut cards: Vec<Card>) -> Vec<Card> {
        cards.extend(setup.map(|_| Card::update(PROCEDURE, "Sets up the app.")));
        cards
    }
}

impl fmt::Debug for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Setup")
    }
}

#[cfg(test)]
mod tests {
    use super::Setup;
    use crate::call::Call;
    use crate::card::Card;
    use crate::error::Failed;

    fn called(setup: Option<Setup>, name: &str) -> Result<Vec<u8>, String> {
        let call = Call::__new(name.to_owned(), Vec::new(), vec![b"JPY".to_vec()]);
        let procedures = |other: Call| Ok(other.name().as_bytes().to_vec());
        let ended = Setup::__call(setup, call, procedures);
        ended.map_err(|failed| String::from_utf8(failed.into_bytes()).unwrap())
    }

    #[test]
    fn the_database_calls_a_setup_with_its_config_and_nothing_else_does() {
        let setup = Setup::new(|_update, config| Err(Failed::with(format!("{config:?}"))));
        let failed = Err(format!("{:?}", b"JPY"));
        assert_eq!(called(Some(setup), "oleaph:setup"), failed);
        assert_eq!(called(Some(setup), "buy"), Ok(b"buy".to_vec()));
        let ends = Setup::new(|_update, _config| Ok(()));
        assert_eq!(called(Some(ends), "oleaph:setup"), Ok(Vec::new()));
        assert_eq!(called(None, "oleaph:setup"), Ok(b"oleaph:setup".to_vec()));
        assert_eq!(format!("{setup:?}"), "Setup");
    }

    #[test]
    fn an_app_says_that_it_has_one_beside_its_cards() {
        let named = |setup| {
            let cards = Setup::__cards(setup, vec![Card::query("stock", "Says the stock.")]);
            let names = cards.into_iter().map(|card| card.__into_inner().name);
            names.collect::<Vec<_>>()
        };
        assert_eq!(named(None), ["stock"]);
        let setup = Setup::new(|_update, _config| Ok(()));
        assert_eq!(named(Some(setup)), ["stock", "oleaph:setup"]);
    }
}
