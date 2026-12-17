//! What a component says of its procedures, so that a question asked in
//! words can be answered by calling one: the database picks a procedure
//! by its [`Card`] and fills its arguments from the question.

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

/// Whether a call must give an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Given {
    Always,
    Maybe,
}

#[cfg(test)]
mod tests {
    use oleaph_data::Map;

    use super::{Card, Kind, cards};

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
