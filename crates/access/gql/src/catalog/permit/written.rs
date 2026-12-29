//! Permits in the words of the statements that grant them.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind};
use leaph_gql::format::{FormatOptions, format_expr};

use super::condition::{Heading, Proviso, Test, Tip, Trail};
use super::{Extent, Permit, Right, Selected};
use crate::catalog::name::Name;

/// What a statement calls the vertex or the edge that a permit is of, and the
/// vertices beside it.
const ROW: &str = "x";
const FROM: &str = "a";
const TO: &str = "b";
const MIDDLE: &str = "z";
const LAST: &str = "y";

/// One of the things that have to be so for a permit to be of something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    says: String,
    property: Option<Name>,
    permit: Permit,
}

impl Requirement {
    /// Each thing that has to be so for `permit` to be of something, if it lets one
    /// see or read.
    #[must_use]
    pub fn of(permit: &Permit) -> Vec<Self> {
        let Some(condition) = &permit.when else {
            return Vec::new();
        };
        let is_read = matches!(permit.right, Right::See | Right::Read(_) | Right::Select(_));
        let own = condition.own().iter().map(|test| {
            let alone = Proviso::new(vec![test.clone()], None);
            (compared(ROW, test), Some(test.property().clone()), alone)
        });
        let led = condition.trail().map(|trail| {
            let alone = Proviso::new(Vec::new(), Some(trail.clone()));
            (led(trail), None, alone)
        });
        let all = own.chain(led).filter(|_| is_read);
        all.filter_map(|(says, property, alone)| {
            let see = Permit::new(permit.of.clone(), Right::See);
            Some(Self {
                says,
                property,
                permit: see.when(alone.ok()?).ok()?,
            })
        })
        .collect()
    }

    /// What it says, where `x` is what the permit is to be of.
    #[must_use]
    pub fn says(&self) -> &str {
        &self.says
    }

    /// How it is told that it is not so of something that has `found` for the
    /// [property](Self::property) that it is about.
    #[must_use]
    pub fn unmet(&self, found: Option<&Value>) -> String {
        let says = &self.says;
        let Some(property) = &self.property else {
            return format!("{says} is not so");
        };
        let found = found.map_or_else(|| "missing".to_owned(), |found| literal(found.clone()));
        format!("{says} is not so, as {ROW}.{} is {found}", name(property))
    }

    /// The property of `x` that it says something about, if it is about one.
    #[must_use]
    pub const fn property(&self) -> Option<&Name> {
        self.property.as_ref()
    }

    /// The permit to see all that it is true of.
    #[must_use]
    pub const fn permit(&self) -> &Permit {
        &self.permit
    }
}

/// `permit` as GQL has it in a `GRANT`, between that word and whom it is for;
/// `None` for one that SQL alone grants.
#[must_use]
pub fn wording(permit: &Permit) -> Option<String> {
    let is_node = matches!(permit.of, Selected::Nodes(_) | Selected::AllNodes);
    let (right, extent) = match &permit.right {
        Right::See if is_node => ("MATCH", None),
        Right::See => ("TRAVERSE", None),
        Right::Read(extent) => ("READ", Some(extent)),
        Right::Create(extent) => ("CREATE", Some(extent)),
        Right::Update(extent) => ("UPDATE", Some(extent)),
        Right::Delete => ("DELETE", None),
        Right::Select(_) => return None,
    };
    let kind = if is_node { "NODES" } else { "EDGES" };
    let of = match &permit.of {
        Selected::AllNodes | Selected::AllEdges => "*".to_owned(),
        Selected::Nodes(label) | Selected::Edges(label) => name(label),
    };
    let properties = match extent {
        Some(Extent::Property(property)) => format!(" {{{}}}", name(property)),
        Some(Extent::All) | None => String::new(),
    };
    let when = permit.when.as_ref();
    let when = when.map_or_else(String::new, |when| {
        let row = format!("{ROW}:{of}");
        let pattern = if is_node {
            format!("({row})")
        } else {
            let [from, to] = when.ends();
            let [from, to] = [end(FROM, from.as_ref()), end(TO, to.as_ref())];
            format!("{from}-[{row}]->{to}")
        };
        format!(" FOR {pattern} WHERE {}", asked(when))
    });
    Some(format!(
        "{right} ON GRAPH CURRENT_GRAPH {kind} {of}{properties}{when}"
    ))
}

/// `name` as GQL writes it.
fn name(name: &Name) -> String {
    let variable = Expr::new(ExprKind::Variable(name.as_str().to_owned()));
    written(&variable).unwrap_or_else(|| name.to_string())
}

/// `value` as GQL writes it.
fn literal(value: Value) -> String {
    let shown = format!("{value:?}");
    written(&Expr::new(ExprKind::Literal(value))).unwrap_or(shown)
}

fn written(expr: &Expr) -> Option<String> {
    format_expr(expr, &FormatOptions::default()).ok()
}

/// The vertex at an end of an edge.
fn end(called: &str, tip: Option<&Tip>) -> String {
    let tip = tip.map(|tip| format!("{called}:{}", name(&tip.label)));
    format!("({})", tip.unwrap_or_default())
}

/// All that `when` asks.
fn asked(when: &Proviso) -> String {
    let own = when.own().iter().map(|test| compared(ROW, test));
    let ends = [FROM, TO].into_iter().zip(when.ends());
    let ends = ends.flat_map(|(called, tip)| {
        let tests = tip.iter().flat_map(|tip| &tip.tests);
        tests.map(move |test| compared(called, test))
    });
    let trail = when.trail().map(led);
    let all: Vec<_> = own.chain(ends).chain(trail).collect();
    all.join(" AND ")
}

/// What `test` says of what is `called` so.
fn compared(called: &str, test: &Test) -> String {
    let property = format!("{called}.{}", name(test.property()));
    let sign = test.comparison().sign();
    let Some(values) = test.values() else {
        return format!("{property} {sign} MSG_CALLER()");
    };
    let values: Vec<_> = values.into_iter().map(literal).collect();
    match values.as_slice() {
        [value] => format!("{property} {sign} {value}"),
        values => format!("{property} IN [{}]", values.join(", ")),
    }
}

/// Where `trail` leads.
fn led(trail: &Trail) -> String {
    let legs = trail.legs();
    let written = legs.iter().enumerate().map(|(nth, leg)| {
        let [edge, to] = [&leg.edge, &leg.to].map(name);
        let edge = match leg.heading {
            Heading::Onward => format!("-[:{edge}]->"),
            Heading::Backward => format!("<-[:{edge}]-"),
            Heading::Either => format!("-[:{edge}]-"),
        };
        let is_last = nth.saturating_add(1) == legs.len();
        format!("{edge}({}:{to})", if is_last { LAST } else { MIDDLE })
    });
    let written: String = written.collect();
    let tests = trail.last().iter().map(|test| compared(LAST, test));
    let tests: Vec<_> = tests.collect();
    format!(
        "EXISTS {{ ({ROW}){written} WHERE {} }}",
        tests.join(" AND ")
    )
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::{Requirement, wording};
    use crate::catalog::permit::{Extent, Permit, Right, Selected};
    use crate::parsed::permitting::granting::Granting;
    use crate::parsed::text::Text;
    use crate::parsed::{Parsed, Unfit};

    /// What `text`, a `GRANT` to everyone without its first and last words, gives.
    fn permits(text: &str) -> Vec<Permit> {
        let text = format!("GRANT {text} TO PUBLIC");
        let permitting = match Parsed::of(&Text::gql(&text)) {
            Err(Unfit::Granting(permitting)) => permitting,
            other => panic!("{text}: {other:?}"),
        };
        let permission = crate::Permission::of(&permitting, &crate::Catalog::default());
        let permission = permission.unwrap();
        let given = permission.iter().flat_map(|granting| match granting {
            Granting::Grant { permits, .. } => permits.clone(),
            other @ (Granting::Revoke { .. } | Granting::Clear { .. }) => panic!("{other:?}"),
        });
        given.collect()
    }

    #[test]
    fn a_permit_is_written_as_the_statement_that_gives_it() {
        for text in [
            "MATCH ON GRAPH CURRENT_GRAPH NODES *",
            "MATCH ON GRAPH CURRENT_GRAPH NODES `odd name`",
            "TRAVERSE ON GRAPH CURRENT_GRAPH EDGES *",
            "READ ON GRAPH CURRENT_GRAPH EDGES KNOWS",
            "READ ON GRAPH CURRENT_GRAPH NODES Post {title}",
            "CREATE ON GRAPH CURRENT_GRAPH NODES Post {title}",
            "UPDATE ON GRAPH CURRENT_GRAPH EDGES KNOWS",
            "DELETE ON GRAPH CURRENT_GRAPH NODES Post",
            "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (x:Post) \
             WHERE x.likes >= 3 AND x.title <> 'it''s' AND x.owner = MSG_CALLER()",
            "READ ON GRAPH CURRENT_GRAPH NODES Post {title} FOR (x:Post) \
             WHERE x.open = TRUE AND x.kind <= 2.5",
            "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (x:Post) \
             WHERE x.likes < 3 AND EXISTS { (x)-[:HAS]->(z:Room)<-[:OWNS]-(y:Team) \
             WHERE y.size > 1 AND y.owner = MSG_CALLER() }",
            "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (x:Post) \
             WHERE EXISTS { (x)-[:HAS]-(y:Room) WHERE y.size = 1 }",
            "TRAVERSE ON GRAPH CURRENT_GRAPH EDGES KNOWS FOR ()-[x:KNOWS]->() WHERE x.since > 5",
            "DELETE ON GRAPH CURRENT_GRAPH EDGES KNOWS FOR (a:User)-[x:KNOWS]->(b:Bot) \
             WHERE x.since > 5 AND a.id = MSG_CALLER() AND b.age = 1",
        ] {
            let given = permits(text);
            let [permit] = given.as_slice() else {
                panic!("{text}");
            };
            let written = wording(permit).unwrap();
            assert_eq!(permits(&written), given, "{text}: {written}");
            // `MATCH` and `TRAVERSE` are read alike, so what is read does not tell.
            let [says, said] = [&written, text].map(|text| text.split(' ').next());
            assert_eq!(says, said, "{text}: {written}");
        }
        let sql = Permit::new(Selected::AllNodes, Right::Select(Extent::All));
        assert_eq!(wording(&sql), None);
    }

    #[test]
    fn each_thing_that_a_condition_asks_can_be_asked_alone() {
        let text = |right: &str, says: &str| {
            format!("{right} ON GRAPH CURRENT_GRAPH NODES P FOR (x:P) WHERE {says}")
        };
        let asked = [
            "x.a = 'b'",
            "x.c = MSG_CALLER()",
            "EXISTS { (x)-[:HAS]->(y:Q) WHERE y.d = 1 }",
        ];
        let whole = permits(&text("READ", &asked.join(" AND ")));
        let each = Requirement::of(&whole[0]);
        let says: Vec<_> = each.iter().map(Requirement::says).collect();
        assert_eq!(says, asked);
        for one in &each {
            assert_eq!(
                std::slice::from_ref(one.permit()),
                permits(&text("MATCH", one.says()))
            );
        }
        let [first, second, last] = &each[..] else {
            panic!("{each:?}");
        };
        let found = Value::Text("d".to_owned());
        assert_eq!(
            first.unmet(Some(&found)),
            "x.a = 'b' is not so, as x.a is 'd'"
        );
        let unmet = "x.c = MSG_CALLER() is not so, as x.c is missing";
        assert_eq!(second.unmet(None), unmet);
        assert_eq!(second.property().map(crate::Name::as_str), Some("c"));
        assert_eq!(last.property(), None);
        assert_eq!(last.unmet(None), format!("{} is not so", asked[2]));
        // What it takes to change something is not told by what is seen.
        assert_eq!(Requirement::of(&permits(&text("UPDATE", "x.a = 1"))[0]), []);
        let plain = permits("MATCH ON GRAPH CURRENT_GRAPH NODES P");
        assert_eq!(Requirement::of(&plain[0]), []);
    }
}
