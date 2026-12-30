//! What the values of a column are.

use super::enumeration::{Enumerations, label};
use crate::catalog::columns::Fixed;
use crate::catalog::name::Name;
use crate::catalog::source::Source;
use crate::catalog::table::{Undeclared, choice};
use leaph_gql::Value;
use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_eval::store::{NotStored, store};
use oleaph_codec::{DecodeError, Reader, put_bytes};

/// The type of the values of a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One that GQL has words for.
    Spoken(Source<ValueType>),
    /// One that the space enumerates the values of.
    Enumerated(Labelled),
}

/// An enumerated type, or lists of such, with the labels that it has.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Labelled {
    /// What it is called where it is declared.
    name: Name,
    form: Form,
    says: ValueType,
    /// The label that is to go from the rows there are, and what they are to have
    /// for it.
    rewording: Option<[String; 2]>,
}

impl Eq for Labelled {}

/// How many labels a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    One,
    List,
}

const SPOKEN: u8 = 0;
const ONE: u8 = 1;
const LIST: u8 = 2;

impl Labelled {
    /// The one that is `of`, called `name`, by `form`.
    fn new(name: Name, form: Form, of: Enumeration) -> Self {
        let one = ValueType::Enumerated(Box::new(of));
        let says = match form {
            Form::One => one,
            Form::List => ValueType::List {
                keyword: Keyword::new("LIST"),
                element_type: Box::new(one),
                max_length: None,
            },
        };
        Self {
            name,
            form,
            says,
            rewording: None,
        }
    }

    /// The same, as `types` has it.
    fn of(name: &Name, form: Form, types: &Enumerations) -> Result<Self, Undeclared> {
        let (name, of) = types.found(name)?;
        Ok(Self::new(name.clone(), form, of.says().clone()))
    }
}

impl Kind {
    /// That of values of the type `says`; `None` when none can be kept.
    pub(crate) fn new(says: &ValueType) -> Option<Self> {
        let enumerated = |of: &Enumeration, form| {
            let name = Name::new(of.name()).ok()?;
            Some(Self::Enumerated(Labelled::new(name, form, of.clone())))
        };
        if let ValueType::Enumerated(of) = says {
            return enumerated(of, Form::One);
        }
        if let ValueType::List { element_type, .. } = says
            && let ValueType::Enumerated(of) = element_type.as_ref()
        {
            return enumerated(of, Form::List);
        }
        Source::new(says).map(Self::Spoken)
    }

    /// The type.
    pub(crate) fn says(&self) -> &ValueType {
        match self {
            Self::Spoken(source) => source,
            Self::Enumerated(labelled) => &labelled.says,
        }
    }

    /// The enumerated type that it goes by, if it does.
    pub(crate) const fn enumerated(&self) -> Option<&Name> {
        match self {
            Self::Spoken(_) => None,
            Self::Enumerated(labelled) => Some(&labelled.name),
        }
    }

    /// The same, where rows that have the first of `labels` are to have the
    /// second instead.
    pub(crate) fn reworded(mut self, labels: [String; 2]) -> Self {
        if let Self::Enumerated(labelled) = &mut self {
            labelled.rewording = Some(labels);
        }
        self
    }

    /// The same, as `types` has it now.
    pub(in crate::catalog::table) fn by(&self, types: &Enumerations) -> Result<Self, Undeclared> {
        match self {
            Self::Spoken(_) => Ok(self.clone()),
            Self::Enumerated(old) => {
                let now = Labelled::of(&old.name, old.form, types)?;
                Ok(Self::Enumerated(Labelled {
                    rewording: old.rewording.clone(),
                    ..now
                }))
            }
        }
    }

    /// As [`Self::by`], where no row has anything else any more.
    pub(in crate::catalog::table) fn settled(
        &self,
        types: &Enumerations,
    ) -> Result<Self, Undeclared> {
        self.renamed_of(|name| name, types)
    }

    /// The same, where the type called `name` is called `now` and is as `types`
    /// has it.
    pub(in crate::catalog::table) fn renamed(
        &self,
        (name, now): (&Name, &Name),
        types: &Enumerations,
    ) -> Result<Self, Undeclared> {
        self.renamed_of(|own| if own == name { now } else { own }, types)
    }

    fn renamed_of<'n>(
        &'n self,
        name: impl FnOnce(&'n Name) -> &'n Name,
        types: &Enumerations,
    ) -> Result<Self, Undeclared> {
        match self {
            Self::Spoken(_) => Ok(self.clone()),
            Self::Enumerated(old) => {
                Labelled::of(name(&old.name), old.form, types).map(Self::Enumerated)
            }
        }
    }

    /// What is kept of `value` where this is the type.
    pub(in crate::catalog::table) fn stored(&self, value: Value) -> Result<Value, NotStored> {
        store(value, self.says())
    }

    /// What is kept of `value` once this is the type, which it was not when that
    /// was written: as `CAST` has it where it could not be written so.
    pub(in crate::catalog::table) fn converted(&self, value: Value) -> Result<Value, NotStored> {
        if let Self::Enumerated(Labelled {
            rewording: Some(labels),
            ..
        }) = self
        {
            return self.stored(reworded(value, labels));
        }
        self.stored(value.clone()).or_else(|why| {
            let cast = eval_cast_expr(value, self.says()).map_err(|_| why)?;
            self.stored(cast)
        })
    }

    /// How many bytes its values take, if it is as many for each.
    pub(in crate::catalog::table) fn fixed(&self) -> Option<Fixed> {
        Fixed::of(self.says())
    }

    /// Appends `0 | text`, or how many labels a value is, the name of the type,
    /// and `is_reworded u8 (label | label)?`.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Spoken(source) => {
                out.push(SPOKEN);
                source.encode(out)
            }
            Self::Enumerated(labelled) => {
                out.push(match labelled.form {
                    Form::One => ONE,
                    Form::List => LIST,
                });
                labelled.name.encode(out)?;
                out.push(u8::from(labelled.rewording.is_some()));
                let mut labels = labelled.rewording.iter().flatten();
                labels.try_for_each(|label| put_bytes(out, label.as_bytes()))
            }
        }
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where
    /// `types` are the enumerated ones that there are.
    pub(in crate::catalog::table) fn decode(
        reader: &mut Reader<'_>,
        types: &Enumerations,
    ) -> Result<Self, DecodeError> {
        let form = match reader.read::<u8>()? {
            SPOKEN => return Source::decode(reader).map(Self::Spoken),
            ONE => Form::One,
            LIST => Form::List,
            other => return Err(DecodeError::Tag(other)),
        };
        let name = Name::decode(reader)?;
        let labelled = Labelled::of(&name, form, types).map_err(|_| DecodeError::Invalid)?;
        let rewording = if choice(reader, [false, true])? {
            Some([label(reader)?, label(reader)?])
        } else {
            None
        };
        Ok(Self::Enumerated(Labelled {
            rewording,
            ..labelled
        }))
    }
}

/// `value`, a label or a list of such, with the second of `labels` for the first.
pub(crate) fn reworded(value: Value, labels: &[String; 2]) -> Value {
    let [before, now] = labels;
    if let Value::List(each) = value {
        let each = each.into_iter().map(|one| reworded(one, labels));
        return Value::List(each.collect());
    }
    if matches!(&value, Value::Text(label) if label == before) {
        return Value::Text(now.clone());
    }
    value
}
