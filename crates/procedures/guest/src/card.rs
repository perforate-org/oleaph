//! What a component says of its procedures, so that a question asked in
//! words can be answered by calling one: the database picks a procedure
//! by its [`Card`] and fills its arguments from the question. And how often
//! each may ask it for something.

use std::time::Duration;

use oleaph_data::{Key, Map, Value};

use crate::__bindings::oleaph::db::cards;

/// What an argument holds, as its bytes spell it.
pub use cards::Kind;

/// One procedure, as a reader picks it: what it does, the maps it
/// reaches and the arguments it takes.
#[derive(Debug, Clone)]
pub struct Card(cards::Card);

impl Card {
    /// The procedure `name`, which only reads, does what `description`
    /// says: a question may call it.
    #[must_use]
    pub fn query(name: &str, description: &str) -> Self {
        Self::new(name, description, cards::Access::Query)
    }

    /// The procedure `name`, which writes, does what `description` says:
    /// only a call that means to may call it.
    #[must_use]
    pub fn update(name: &str, description: &str) -> Self {
        Self::new(name, description, cards::Access::Update)
    }

    fn new(name: &str, description: &str, access: cards::Access) -> Self {
        Self(cards::Card {
            name: name.to_owned(),
            description: description.to_owned(),
            access,
            prefixes: Vec::new(),
            parameters: Vec::new(),
            results: Vec::new(),
        })
    }

    /// Reaching the keys of `map` too: a call of it declares its prefix.
    #[must_use]
    pub fn reads<K: Key, V: Value>(mut self, map: &Map<K, V>) -> Self {
        self.0.prefixes.push(map.prefix().to_vec());
        self
    }

    /// Taking next the argument `name`, which holds a `kind` and means
    /// what `description` says, and which a call must give.
    #[must_use]
    pub fn takes(self, name: &str, kind: Kind, description: &str) -> Self {
        self.parameter(name, kind, description, Given::Always)
    }

    /// Taking next the argument `name`, as [`Card::takes`] does, which a
    /// call may leave out, as it may every argument after it.
    #[must_use]
    pub fn may_take(self, name: &str, kind: Kind, description: &str) -> Self {
        self.parameter(name, kind, description, Given::Maybe)
    }

    fn parameter(mut self, name: &str, kind: Kind, description: &str, given: Given) -> Self {
        let required =
            given == Given::Always && self.0.parameters.iter().all(|parameter| parameter.required);
        self.0.parameters.push(cards::Parameter {
            name: name.to_owned(),
            description: description.to_owned(),
            kind,
            required,
        });
        self
    }

    /// Its reply holding what `names` name.
    #[must_use]
    pub fn answers(mut self, names: &[&str]) -> Self {
        self.0
            .results
            .extend(names.iter().map(|name| (*name).to_owned()));
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn __into_inner(self) -> cards::Card {
        self.0
    }
}

/// The card that says the [`RequestLimit`]s: `oleaph-rates` says how.
const LIMITS: &str = "oleaph:limits";

/// How often each may ask the app for something over HTTP, or how much fuel the
/// answers may burn. Whoever asks for more is answered `429`, and the app does
/// not run for it.
///
/// Each node counts by itself, in memory, what comes to it. So this keeps those
/// who hammer an app from costing it much. For what must hold to the last
/// count, there is [`Limit`](crate::Limit).
///
/// What is asked for is a path of the app, after a method if only that counts:
/// `POST /login`. A part that begins with `:` is any (`/posts/:id`), and a last
/// one of `*` is all that follow (`/api/*`).
///
/// ```no_run
/// use std::time::Duration;
///
/// use oleaph_procedure::{Call, Failed, Procedures, RequestLimit};
///
/// struct Shop;
///
/// impl Procedures for Shop {
///     fn limits() -> Vec<RequestLimit> {
///         let minute = Duration::from_secs(60);
///         vec![
///             RequestLimit::per_address("/*", 600, minute),
///             RequestLimit::per_caller("POST /buy", 5, minute),
///             RequestLimit::fuel_per_address("/*", 20_000_000_000, 60 * 24 * minute),
///         ]
///     }
///
///     fn call(_call: Call) -> Result<Vec<u8>, Failed> {
///         Err(Failed::with("no such procedure"))
///     }
/// }
///
/// oleaph_procedure::procedures!(Shop);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLimit(String);

impl RequestLimit {
    /// Each address, or IPv6 network (`/64`), may ask for `what` `times` at
    /// once, and as many in each `per` after that. An app with a limit that
    /// makes no sense, or that is for more than a day, is not installed.
    #[must_use]
    pub fn per_address(what: &str, times: u32, per: Duration) -> Self {
        Self::new("address", what, (&times.to_string(), per))
    }

    /// Each caller, who signed the request, may, as
    /// [`per_address`](Self::per_address) says. Where nobody signed it, its
    /// address counts. Whoever wants to can make a new key for each request, so
    /// set a limit for addresses too.
    #[must_use]
    pub fn per_caller(what: &str, times: u32, per: Duration) -> Self {
        Self::new("caller", what, (&times.to_string(), per))
    }

    /// Each address may ask for `what` while the answers to it burned less than
    /// `fuel`, which comes back little by little, all of it in `per`. Whom it
    /// counts is as [`per_address`](Self::per_address) says.
    ///
    /// What a call burned is known once it ends. So the last ones may burn
    /// more, which is then waited for.
    #[must_use]
    pub fn fuel_per_address(what: &str, fuel: u64, per: Duration) -> Self {
        Self::new("address", what, (&format!("{fuel}fuel"), per))
    }

    /// Each caller may, as [`fuel_per_address`](Self::fuel_per_address) says.
    /// Whom it counts is as [`per_caller`](Self::per_caller) says.
    #[must_use]
    pub fn fuel_per_caller(what: &str, fuel: u64, per: Duration) -> Self {
        Self::new("caller", what, (&format!("{fuel}fuel"), per))
    }

    fn new(each: &str, what: &str, (most, per): (&str, Duration)) -> Self {
        Self(format!("{most} {} {each} {what}", per.as_millis()))
    }

    /// `cards`, and the one that says `limits`, if there are any.
    #[doc(hidden)]
    #[must_use]
    pub fn __cards(limits: &[Self], mut cards: Vec<Card>) -> Vec<Card> {
        if !limits.is_empty() {
            let limits: Vec<_> = limits.iter().map(|Self(limit)| limit.as_str()).collect();
            cards.push(Card::update(LIMITS, &limits.join("\n")));
        }
        cards
    }
}

/// Whether a call must give an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Given {
    Always,
    Maybe,
}

#[cfg(test)]
mod tests {
    use oleaph_data::Map;

    use super::{Card, Kind, RequestLimit, cards};

    #[test]
    fn an_app_says_its_limits_on_one_card() {
        let minute = std::time::Duration::from_secs(60);
        let limits = [
            RequestLimit::per_address("/*", 5, minute),
            RequestLimit::per_caller("POST /buy", 5, minute),
            RequestLimit::fuel_per_address("/*", 7, minute),
            RequestLimit::fuel_per_caller("/draw", 8, minute),
        ];
        let said = |says: &[RequestLimit]| {
            let cards = RequestLimit::__cards(says, vec![Card::query("stock", "")]);
            let said = cards.into_iter().map(|card| {
                let card = card.__into_inner();
                (card.name, card.description)
            });
            said.collect::<Vec<_>>()
        };
        let stock = ("stock".to_owned(), String::new());
        assert_eq!(said(&[]), std::slice::from_ref(&stock));
        let limits_said = "5 60000 address /*\n5 60000 caller POST /buy\n\
                           7fuel 60000 address /*\n8fuel 60000 caller /draw";
        assert_eq!(
            said(&limits),
            [stock, ("oleaph:limits".to_owned(), limits_said.to_owned())]
        );
    }

    #[test]
    fn a_card_says_what_its_builder_was_told() {
        let players: Map<String, i64> = Map::named("players");
        let card = Card::query("best", "The best players.")
            .reads(&players)
            .takes("count", Kind::Integer, "how many")
            .answers(&["name", "score"])
            .__into_inner();
        assert_eq!(
            (card.name.as_str(), card.description.as_str()),
            ("best", "The best players.")
        );
        assert_eq!(card.access, cards::Access::Query);
        assert_eq!(card.prefixes, [players.prefix().to_vec()]);
        assert_eq!(card.results, ["name", "score"]);
        let count = card.parameters.first().unwrap();
        assert_eq!(
            (count.name.as_str(), count.description.as_str(), count.kind),
            ("count", "how many", Kind::Integer)
        );
        assert_eq!(
            Card::update("spend", "Spends.").__into_inner().access,
            cards::Access::Update
        );
    }

    #[test]
    fn every_argument_after_one_a_call_may_leave_out_may_be_left_out() {
        let card = Card::query("find", "Finds.")
            .takes("first", Kind::Text, "")
            .may_take("second", Kind::Text, "")
            .takes("third", Kind::Boolean, "")
            .__into_inner();
        let required: Vec<bool> = card
            .parameters
            .iter()
            .map(|parameter| parameter.required)
            .collect();
        assert_eq!(required, [true, false, false]);
    }
}
