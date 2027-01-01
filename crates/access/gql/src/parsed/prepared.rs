//! A query's plan before anyone says what its parameters are.
//!
//! An application asks the same text again and again, each time with other values. A
//! plan names its parameters, so that it does for all of them, and is made once:
//! for a short query, making it takes longer than carrying it out. The few values that a
//! plan is made by all the same, such as that of a `LIMIT`, are noted, and
//! the plan is for those values alone.

pub(crate) mod handed;
pub(super) mod plans;
pub(super) mod returned;

use std::collections::BTreeMap;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::type_check::types::{Type, infer_literal};

use self::handed::Handed;
use crate::plan::column::ResultColumn;
use crate::plan::given::NOW;
use crate::plan::lower::{Lowered, Purpose};

/// A query, planned by the names in one catalog.
#[derive(Debug)]
pub(crate) struct Prepared {
    /// What it was planned for.
    pub purpose: Purpose,
    /// Its plan.
    pub lowered: Lowered,
    /// The columns of its answer.
    pub columns: Vec<ResultColumn>,
    /// What the catalog says of the names in it, for whoever is to come to the same plan.
    pub names: Arc<Handed>,
    /// What its parameters are.
    pub kinds: BTreeMap<String, Type>,
}

impl Prepared {
    /// The query that `lowered`, which returns `columns`, is for `purpose` and
    /// `parameters` such as these, by the `names` in it.
    pub(super) fn new(
        (purpose, (lowered, columns)): (Purpose, (Lowered, Vec<ResultColumn>)),
        names: Handed,
        parameters: &BTreeMap<String, Value>,
    ) -> Self {
        let kinds = parameters.iter();
        let kinds = kinds.map(|(name, value)| (name.clone(), infer_literal(value)));
        Self {
            purpose,
            lowered,
            columns,
            names: Arc::new(names),
            kinds: kinds.collect(),
        }
    }

    /// Whether it is the plan for `purpose` and `parameters` too.
    pub(super) fn fits(&self, purpose: Purpose, parameters: &BTreeMap<String, Value>) -> bool {
        let mut kinds = self.kinds.iter().zip(parameters);
        let mut settled = self.lowered.settled.iter();
        self.purpose == purpose
            && self.kinds.len() == parameters.len()
            && settled.all(|(name, value)| parameters.get(name) == value.as_ref())
            && kinds.all(|((name, kind), (given, value))| {
                name == given && *kind == infer_literal(value)
            })
    }

    /// Whether anyone may ask for it again: not one that says what time it is.
    pub(super) fn lasts(&self) -> bool {
        !self.lowered.settled.contains_key(NOW)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use leaph_gql::Value;

    use super::Prepared;
    use crate::catalog::name::Name;
    use crate::catalog::{Catalog, Named};
    use crate::parsed::Parsed;
    use crate::plan::given::{NOW, USER, ZONE};
    use crate::plan::lower::Purpose;

    /// The plan of `text`, in GQL, for the parameters `given`.
    fn plan(text: &str, given: &[(&str, Value)]) -> Arc<Prepared> {
        let given = given.iter();
        let given = given.map(|(name, value)| ((*name).to_owned(), value.clone()));
        let parsed = Parsed::gql(text).unwrap();
        let given: BTreeMap<_, _> = given.collect();
        parsed.prepared(&Catalog::default(), &given).unwrap()
    }

    /// Whether `text` has one plan for the parameters `one` and `other`, and each
    /// has its own again when it is asked for again.
    fn shares(text: &str, one: &[(&str, Value)], other: &[(&str, Value)]) -> bool {
        let [first, second] = [one, other].map(|given| plan(text, given));
        assert!(Arc::ptr_eq(&first, &plan(text, one)), "{text}");
        assert!(Arc::ptr_eq(&second, &plan(text, other)), "{text}");
        Arc::ptr_eq(&first, &second)
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn a_plan_is_for_all_values_of_a_kind() {
        let asked = "MATCH (kept) WHERE kept.x = $x RETURN $y AS y";
        let given = |x, y| [("x", x), ("y", y)];
        let one = given(Value::Int64(1), Value::Null);
        assert!(shares(asked, &one, &given(Value::Int64(2), Value::Null)));
        assert!(!shares(asked, &one, &given(text("a"), Value::Null)));
        assert!(!shares(asked, &one, &given(Value::Int64(1), text("a"))));
        let [x, y] = one.clone();
        let more = [x, y, ("z", Value::Null)];
        assert!(!shares(asked, &one, &more), "another is given");
        let who = "RETURN SESSION_USER AS kept";
        assert!(shares(who, &[(USER, text("a"))], &[(USER, text("b"))]));
    }

    #[test]
    fn a_plan_that_goes_by_a_value_is_for_that_one() {
        let most = |most| [("most", Value::Int64(most))];
        let first = "MATCH (kept) RETURN kept LIMIT $most";
        assert!(!shares(first, &most(1), &most(2)));
        let skipped = "MATCH (kept) RETURN kept OFFSET $most";
        assert!(!shares(skipped, &most(1), &most(2)));
        let zone = |zone| [(ZONE, text(zone))];
        let kept = "RETURN 1 AS kept";
        assert!(!shares(kept, &zone("Asia/Tokyo"), &zone("Europe/Paris")));
    }

    #[test]
    fn a_plan_that_says_what_time_it_is_is_made_each_time() {
        let now = [(NOW, Value::ZonedDateTime(0, 0, 0))];
        let day = "RETURN CURRENT_DATE AS kept";
        assert!(!Arc::ptr_eq(&plan(day, &now), &plan(day, &now)));
        let moment = "RETURN CURRENT_TIMESTAMP AS kept";
        assert!(shares(
            moment,
            &now,
            &[(NOW, Value::ZonedDateTime(1, 0, 0))]
        ));
    }

    /// The plan of the change `text`, in GQL, for the parameters `given`.
    fn change(text: &str, catalog: &Catalog, given: &[(&str, Value)]) -> Arc<Prepared> {
        let given = given.iter();
        let given: BTreeMap<_, _> = given
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        let parsed = Parsed::gql(text).unwrap();
        let purpose = Purpose::Change(parsed.ending());
        parsed.prepared_for(purpose, catalog, &given).unwrap()
    }

    #[test]
    fn the_plan_of_a_change_is_for_all_values_of_a_kind() {
        let catalog = Catalog::default();
        let text = "MATCH (kept) WHERE kept.x = $x REMOVE kept.y";
        let one = change(text, &catalog, &[("x", Value::Int64(1))]);
        let other = change(text, &catalog, &[("x", Value::Int64(2))]);
        assert!(Arc::ptr_eq(&one, &other));
    }

    #[test]
    fn the_plan_of_a_change_goes_by_the_names_in_a_map_and_by_no_other_value() {
        let known = ["x", "y", "z"].map(|name| Named::Property(Name::new(name).unwrap()));
        let catalog = Catalog::default().learn(&known).unwrap();
        let asked = "CYPHER UNWIND $maps AS map MATCH (kept) WHERE kept.x = $x SET kept = map";
        let set = |x, names: &[&str]| {
            let map = |name: &&str| Value::Record(vec![((*name).to_owned(), Value::Int64(1))]);
            let maps = Value::List(names.iter().map(map).collect());
            change(asked, &catalog, &[("maps", maps), ("x", Value::Int64(x))])
        };
        let one = set(1, &["y"]);
        assert!(Arc::ptr_eq(&one, &set(2, &["y"])), "another value of x");
        assert!(!Arc::ptr_eq(&one, &set(1, &["z"])), "another name");
        assert!(!Arc::ptr_eq(&set(1, &[]), &set(1, &["z"])), "no name");
    }

    #[test]
    fn a_query_that_only_reads_has_another_plan_among_changes() {
        let asked = "MATCH (kept) RETURN kept.purpose";
        let read = plan(asked, &[]);
        let change = change(asked, &Catalog::default(), &[]);
        assert!(!Arc::ptr_eq(&read, &change));
        assert!(Arc::ptr_eq(&read, &plan(asked, &[])));
    }
}
