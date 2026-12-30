//! Types whose values are labels.

use leaph_gql::ast::{Enumeration, ValueType};
use leaph_gql::type_check::Type;
use oleaph_gql::{Catalog, Enumerated as Declared, Name, Value};

use crate::cell::Cell as _;
use crate::home::{Home, Placed, Searched};
use crate::kind::Kind;
use crate::object::Oid;

/// An enumerated type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Enumerated {
    /// What the catalog calls it.
    called: Name,
    placed: Placed,
    /// The same as a statement has it.
    spoken: String,
    /// What it is known by, and what the type of its arrays is.
    ids: (Oid, Oid),
    labels: Vec<String>,
}

/// The type of a column whose values are labels, or arrays of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Labels {
    id: Oid,
    placed: Placed,
    spoken: String,
    /// How long a value is, and how it is aligned and stored, and its category.
    size: i16,
    letters: [char; 3],
}

impl Enumerated {
    /// The one of `catalog` that is called `name`, as `declared`; `None` when there have been
    /// too many changes to tell it from others. Names are looked for where
    /// `searched` says.
    pub(super) fn new(
        (name, declared): (&Name, &Declared),
        (catalog, searched): (&Catalog, &Searched),
    ) -> Option<Self> {
        let since = declared.since();
        let placed = Placed::of(name, catalog);
        Some(Self {
            called: name.clone(),
            spoken: searched.spoken(&placed),
            placed,
            ids: (Oid::since(since)?, Oid::arrays(since)?),
            labels: declared.says().labels().to_vec(),
        })
    }

    /// Whether the catalog calls it `name`.
    pub(crate) fn is_called(&self, name: &Name) -> bool {
        self.called == *name
    }

    /// What it is known by, and what the type of its arrays is.
    pub(crate) const fn ids(&self) -> (Oid, Oid) {
        self.ids
    }

    /// What a value is of, and what an array of those is of.
    pub(crate) fn each(&self) -> [Labels; 2] {
        let spoken = &self.spoken;
        let one = Labels {
            id: self.ids.0,
            placed: self.placed.clone(),
            spoken: spoken.clone(),
            size: 4,
            letters: ['i', 'p', 'E'],
        };
        let many = Labels {
            id: self.ids.1,
            placed: Placed::new(
                self.placed.home().clone(),
                format!("_{}", self.placed.name()),
            ),
            spoken: format!("{spoken}[]"),
            size: -1,
            letters: ['i', 'x', 'A'],
        };
        [one, many]
    }

    /// Its rows of `pg_enum`, whose numbers go on with `next`.
    pub(crate) fn rows(
        &self,
        next: &mut impl Iterator<Item = Oid>,
    ) -> Vec<[(&'static str, Value); 4]> {
        let labels = (1_u16..).zip(&self.labels).zip(next);
        let rows = labels.map(|((nth, label), id)| {
            [
                ("oid", id.cell()),
                ("enumtypid", self.ids.0.cell()),
                ("enumsortorder", Value::Float32(f32::from(nth))),
                ("enumlabel", label.as_str().cell()),
            ]
        });
        rows.collect()
    }
}

impl Labels {
    /// The one that is `declared`, if that is of labels, among `types`.
    pub(super) fn of(declared: &ValueType, types: &[Enumerated]) -> Option<Self> {
        let of = labels(declared)?;
        let mut types = types.iter();
        let [one, many] = types.find(|one| one.called.as_str() == of.name())?.each();
        let is_array = Kind::of(declared).element().is_some();
        Some(if is_array { many } else { one })
    }

    /// The same of what is `known` of a value.
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is of labels")]
    pub(super) fn of_type(known: &Type, types: &[Enumerated]) -> Option<Self> {
        match known {
            Type::Scalar(declared) => Self::of(declared, types),
            Type::TypedList(entry) => {
                let one = Self::of_type(entry, types)?;
                let mut types = types.iter().map(Enumerated::each);
                types.find_map(|[own, many]| (own == one).then_some(many))
            }
            _ => None,
        }
    }

    /// What it is known by.
    pub(crate) const fn oid(&self) -> Oid {
        self.id
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        self.placed.name()
    }

    /// The same as a statement has it.
    pub(crate) fn spoken(&self) -> &str {
        &self.spoken
    }

    /// How many bytes a value takes, -1 where that differs.
    pub(crate) const fn size(&self) -> i16 {
        self.size
    }

    /// How values are aligned and stored, and which category it is of.
    pub(crate) const fn letters(&self) -> [char; 3] {
        self.letters
    }

    /// The schema that it is in.
    pub(crate) const fn home(&self) -> &Home {
        self.placed.home()
    }
}

/// What a value of `declared` is one of, or has some of.
#[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is of labels")]
fn labels(declared: &ValueType) -> Option<&Enumeration> {
    match declared {
        ValueType::List { element_type, .. } => labels(element_type),
        ValueType::Enumerated(of) => Some(of),
        _ => None,
    }
}
