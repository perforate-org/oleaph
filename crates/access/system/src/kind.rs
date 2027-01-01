//! The type of a column, as `PostgreSQL` has it.

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::spelling::write;
use leaph_gql::type_check::Type;
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_sql::catalog::ColumnType;
use oleaph_gql::Value;

use crate::object::Oid;
use crate::scalar::Scalar;

/// A type, and how long or precise its values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kind {
    element: Scalar,
    form: Form,
    modifier: i32,
}

/// Whether values are arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    One,
    Many,
}

/// How many digits a number may have.
const DIGITS: i32 = 38;

/// The modifier of a type that says no more.
const UNSAID: i32 = -1;

/// What `PostgreSQL` adds to the modifiers of a type that says more.
const SAID: i32 = 4;

/// How long or precise the values of `declared` are, as `PostgreSQL` has it.
#[must_use]
pub fn modifier(declared: &ValueType) -> i32 {
    said(declared).unwrap_or(UNSAID)
}

/// What SQL calls the type of values that are of `known`, with all that says of how long or
/// precise they are; `None` when that says too little. One whose values are texts among
/// some is text.
#[must_use]
pub fn written(known: &Type) -> Option<String> {
    Kind::of_type(known).map(Kind::full)
}

/// The same, if it says.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "no other type says anything that PostgreSQL can"
)]
fn said(declared: &ValueType) -> Option<i32> {
    let modifier = match *declared {
        ValueType::NotNull(ref inner) => return said(inner),
        ValueType::Char { length, .. } => i32::try_from(length.unwrap_or(1)).ok()?,
        ValueType::Varchar { max_length, .. } => i32::try_from(max_length?).ok()?,
        ValueType::Decimal {
            precision, scale, ..
        } => {
            let precision = i32::from(i16::try_from(precision?).ok()?);
            let scale = i32::from(i16::try_from(scale.unwrap_or(0)).ok()?);
            (precision << 16).checked_add(scale)?
        }
        ValueType::LocalTime { precision, .. }
        | ValueType::ZonedTime { precision, .. }
        | ValueType::LocalDateTime { precision, .. }
        | ValueType::ZonedDateTime { precision, .. } => return precision.map(i32::from),
        ValueType::Vector { dimensions } => return i32::try_from(dimensions?).ok(),
        _ => return None,
    };
    modifier.checked_add(SAID)
}

impl Kind {
    /// The one whose values are written as those of `declared`.
    pub(crate) fn of(declared: &ValueType) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the values of no other type are arrays"
        )]
        let (form, element) = match declared {
            ValueType::List { element_type, .. } => (Form::Many, &**element_type),
            _ => (Form::One, declared),
        };
        let one = Scalar::of_type(element);
        if form == Form::Many && one == Scalar::Json {
            // There are no arrays of arrays: they are written as JSON.
            return Self::one(Scalar::Json);
        }
        Self {
            element: one,
            form,
            modifier: modifier(element),
        }
    }

    /// The one that what is known to be a `known` is written as; `None` when that
    /// says too little.
    pub(crate) fn of_type(known: &Type) -> Option<Self> {
        match known {
            Type::NonNull(inner) => Self::of_type(inner),
            Type::Scalar(scalar) => Some(Self::of(scalar).at_most()),
            Type::TypedList(entry) => {
                let one = Self::of_type(entry).filter(|entry| entry.form == Form::One);
                let one = one.filter(|kind| kind.element != Scalar::Json);
                let array = one.and_then(Self::array);
                Some(array.unwrap_or(Self::one(Scalar::Json)))
            }
            Type::Record(_) | Type::Path(_) | Type::Node(_) | Type::Edge(_) => {
                Some(Self::one(Scalar::Json))
            }
            Type::Union(_) | Type::Unknown | Type::Never => None,
        }
    }

    /// It, which says nothing of how many digits a number has that has as many as
    /// any may.
    fn at_most(self) -> Self {
        let is_any = self.digits().is_some_and(|(digits, _)| digits >= DIGITS);
        let modifier = if is_any { UNSAID } else { self.modifier };
        Self { modifier, ..self }
    }

    /// The type `scalar`, which says no more.
    pub(crate) const fn one(scalar: Scalar) -> Self {
        Self {
            element: scalar,
            form: Form::One,
            modifier: UNSAID,
        }
    }

    /// That of arrays of `scalar`.
    pub(crate) const fn many(scalar: Scalar) -> Self {
        Self {
            element: scalar,
            form: Form::Many,
            modifier: UNSAID,
        }
    }

    /// The one with the number `oid`, if there is one, whose values are as
    /// `modifier` says.
    pub(crate) fn of_oid(oid: Oid, modifier: Option<i32>) -> Option<Self> {
        let modifier = modifier.unwrap_or(UNSAID);
        Self::all()
            .find(|kind| kind.oid() == oid)
            .map(|kind| Self { modifier, ..kind })
    }

    /// Every one that `PostgreSQL` has of itself.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        Scalar::all().flat_map(|scalar| [Self::one(scalar), Self::many(scalar)])
    }

    /// The one called `name`, in SQL or in the catalog.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let name = name.strip_prefix("pg_catalog.").unwrap_or(&name);
        // What it says of lengths makes no other type of it.
        let (bare, rest) = name.split_once('(').unwrap_or((name, ""));
        let is_array = name.ends_with("[]");
        let bare = bare.trim_end_matches("[]").trim();
        let after = rest.split_once(')').map_or("", |(_, after)| after);
        let spoken = format!("{bare}{}", after.trim_end_matches("[]"));
        let words = match spoken.as_str() {
            "int" => "integer",
            "decimal" => "numeric",
            "float" => "double precision",
            other => other,
        };
        let found = Self::all().find(|kind| kind.name() == words || kind.spoken() == words)?;
        Some(if is_array {
            Self::many(found.element)
        } else {
            found
        })
    }

    /// That of what has no arrays.
    pub(crate) fn element(self) -> Option<Self> {
        (self.form == Form::Many).then_some(Self::one(self.element))
    }

    /// What it has several of: also the few that are no arrays and yet have
    /// letters or numbers in them.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others are of one piece"
    )]
    pub(crate) fn entry(self) -> Option<Self> {
        let within = || {
            Some(Self::one(match self.element {
                Scalar::Name => Scalar::Letter,
                Scalar::Int2Vector => Scalar::Int2,
                Scalar::ObjectVector => Scalar::Object,
                _ => return None,
            }))
        };
        self.element().or_else(within)
    }

    /// The type of its arrays, of what is none.
    pub(crate) fn array(self) -> Option<Self> {
        (self.form == Form::One).then_some(Self::many(self.element))
    }

    /// Which it is, or which its arrays are of.
    pub(crate) const fn scalar(self) -> Scalar {
        self.element
    }

    /// Its number in `PostgreSQL`.
    pub(crate) fn oid(self) -> Oid {
        let (one, many) = self.element.numbers();
        Oid::new(match self.form {
            Form::One => one,
            Form::Many => many,
        })
    }

    /// What it says of how long or precise values are, as a catalog has it.
    pub(crate) const fn modifier(self) -> i32 {
        self.modifier
    }

    /// How long a text may be.
    pub(crate) fn longest(self) -> Option<i32> {
        let says = matches!(self.element, Scalar::Char | Scalar::Varchar);
        let is_said = says && self.form == Form::One && self.modifier >= SAID;
        is_said.then(|| self.modifier.saturating_sub(SAID))
    }

    /// How many digits a number has, and how many of them are after the point.
    pub(crate) fn digits(self) -> Option<(i32, i32)> {
        let is_said = self.element == Scalar::Numeric && self.modifier >= SAID;
        let digits = self.modifier.saturating_sub(SAID);
        is_said.then_some((digits >> 16, digits & 0xffff))
    }

    /// How many digits of a second a time has, if it says.
    pub(crate) fn seconds(self) -> Option<i32> {
        let is_timed = matches!(
            self.element,
            Scalar::Time | Scalar::TimeTz | Scalar::Timestamp | Scalar::TimestampTz
        );
        (is_timed && self.modifier >= 0).then_some(self.modifier)
    }

    /// How many numbers a vector has, if it says.
    fn dimensions(self) -> Option<i32> {
        (self.element == Scalar::Vector && self.modifier >= 0).then_some(self.modifier)
    }

    /// Its name in the catalog.
    pub(crate) fn name(self) -> String {
        let (name, _) = self.element.names();
        match self.form {
            Form::One => name.to_owned(),
            Form::Many => format!("_{name}"),
        }
    }

    /// The moment, the while, the integer or the truth that `text` says, as is written of it; `None` of
    /// other types, whose texts are all that is known of them.
    pub(crate) fn settled(self, text: &str) -> Option<String> {
        let declared = match (self.form, self.element) {
            (Form::One, Scalar::TimestampTz) => ValueType::ZonedDateTime {
                keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
                precision: None,
            },
            (Form::One, Scalar::Interval) => ValueType::Duration,
            (Form::One, Scalar::Bool) => ValueType::Bool {
                keyword: Keyword::new("BOOLEAN"),
            },
            (Form::One, Scalar::Int2 | Scalar::Int4 | Scalar::Int8) => ValueType::Int64 {
                keyword: Keyword::new("BIGINT"),
            },
            _ => return None,
        };
        write(&eval_cast_expr(Value::Text(text.to_owned()), &declared).ok()?)
    }

    /// Its name in SQL, without what it says of lengths.
    pub(crate) fn spoken(self) -> String {
        let (_, name) = self.element.names();
        match self.form {
            Form::One => name.to_owned(),
            Form::Many => format!("{name}[]"),
        }
    }

    /// All that SQL says of it.
    pub(crate) fn full(self) -> String {
        let (_, name) = self.element.names();
        let digits = self
            .digits()
            .map(|(digits, after)| format!("({digits},{after})"));
        let one = Self {
            form: Form::One,
            ..self
        };
        let says = digits.or_else(|| one.longest().map(|longest| format!("({longest})")));
        let arrays = match self.form {
            Form::One => "",
            Form::Many => "[]",
        };
        let says = says.or_else(|| {
            let number = self.seconds().or_else(|| self.dimensions());
            number.map(|number| format!("({number})"))
        });
        // Whether a time has a zone is said last.
        let zone = name.find(' ').filter(|_| self.seconds().is_some());
        let (first, rest) = name.split_at(zone.unwrap_or(name.len()));
        format!("{first}{}{rest}{arrays}", says.unwrap_or_default())
    }

    /// How many bytes a value takes, -1 where that differs.
    pub(crate) fn size(self) -> i16 {
        match self.form {
            Form::One => self.element.size(),
            Form::Many => -1,
        }
    }

    /// How values are aligned and stored, and which category it is of.
    pub(crate) fn letters(self) -> [char; 3] {
        let letters = self.element.letters();
        match (self.form, letters) {
            (Form::One, letters) => letters,
            (Form::Many, ['d', ..]) => ['d', 'x', 'A'],
            (Form::Many, _) => ['i', 'x', 'A'],
        }
    }
}

impl From<ColumnType> for Kind {
    fn from(column: ColumnType) -> Self {
        let one = match column {
            ColumnType::Objects => return Self::many(Scalar::Object),
            ColumnType::Names => return Self::many(Scalar::Name),
            ColumnType::Texts => return Self::many(Scalar::Text),
            ColumnType::Int2s => return Self::many(Scalar::Int2),
            ColumnType::Float4s => return Self::many(Scalar::Float4),
            ColumnType::Object => Scalar::Object,
            ColumnType::Function => Scalar::Function,
            ColumnType::Type => Scalar::Type,
            ColumnType::ObjectVector => Scalar::ObjectVector,
            ColumnType::Name => Scalar::Name,
            ColumnType::Text => Scalar::Text,
            ColumnType::Letter => Scalar::Letter,
            ColumnType::Truth => Scalar::Bool,
            ColumnType::Int2 => Scalar::Int2,
            ColumnType::Int2Vector => Scalar::Int2Vector,
            ColumnType::Int4 => Scalar::Int4,
            ColumnType::Int8 => Scalar::Int8,
            ColumnType::Float4 => Scalar::Float4,
            ColumnType::Float8 => Scalar::Float8,
            ColumnType::Instant => Scalar::TimestampTz,
            ColumnType::Interval => Scalar::Interval,
            ColumnType::Bytes => Scalar::Bytes,
            ColumnType::Address => Scalar::Inet,
        };
        Self::one(one)
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::parser::parse_value_type;

    use super::Kind;
    use crate::scalar::Scalar;

    fn of(declared: &str) -> Kind {
        Kind::of(&parse_value_type(declared).unwrap())
    }

    #[test]
    fn a_type_is_told_as_postgresql_does() {
        for (declared, full, name, modifier) in [
            ("INT64", "bigint", "int8", -1),
            ("VARCHAR(40)", "character varying(40)", "varchar", 44),
            ("STRING", "text", "text", -1),
            ("DECIMAL(10, 2)", "numeric(10,2)", "numeric", 655_366),
            ("DECIMAL", "numeric", "numeric", -1),
            ("CHAR(4)", "character(4)", "bpchar", 8),
            ("CHAR", "character(1)", "bpchar", 5),
            ("STRING NOT NULL", "text", "text", -1),
            (
                "DECIMAL(10, 2) NOT NULL",
                "numeric(10,2)",
                "numeric",
                655_366,
            ),
            ("LIST<STRING>", "text[]", "_text", -1),
            ("LIST<DECIMAL(5)>", "numeric(5,0)[]", "_numeric", 327_684),
            ("LIST<LIST<STRING>>", "json", "json", -1),
            (
                "TIMESTAMP(3)",
                "timestamp(3) without time zone",
                "timestamp",
                3,
            ),
            (
                "TIMESTAMP(0) WITH TIME ZONE NOT NULL",
                "timestamp(0) with time zone",
                "timestamptz",
                0,
            ),
            (
                "LIST<LOCAL TIME(1)>",
                "time(1) without time zone[]",
                "_time",
                1,
            ),
            ("ZONED TIME(2)", "time(2) with time zone", "timetz", 2),
            ("VECTOR(3)", "vector(3)", "vector", 3),
            ("VECTOR", "vector", "vector", -1),
            ("TIMESTAMP", "timestamp without time zone", "timestamp", -1),
        ] {
            let kind = of(declared);
            assert_eq!(kind.full(), full, "{declared}");
            assert_eq!(kind.name(), name, "{declared}");
            assert_eq!(kind.modifier(), modifier, "{declared}");
            assert_eq!(Kind::of_oid(kind.oid(), Some(modifier)), Some(kind));
        }
        assert_eq!(of("VARCHAR(40)").longest(), Some(40));
        assert_eq!(of("VARCHAR").longest(), None);
        assert_eq!(of("VARCHAR(40)").seconds(), None);
        assert_eq!(of("DECIMAL(10, 2)").digits(), Some((10, 2)));
    }

    #[test]
    fn a_type_goes_by_several_names() {
        for (name, scalar) in [
            ("int4", Scalar::Int4),
            ("INTEGER", Scalar::Int4),
            ("int", Scalar::Int4),
            ("character varying(40)", Scalar::Varchar),
            ("timestamp(3) with time zone", Scalar::TimestampTz),
            ("pg_catalog.timestamptz", Scalar::TimestampTz),
            ("numeric(10,2)", Scalar::Numeric),
        ] {
            assert_eq!(Kind::named(name), Some(Kind::one(scalar)), "{name}");
        }
        for name in ["text[]", "_text"] {
            assert_eq!(Kind::named(name), Some(Kind::many(Scalar::Text)), "{name}");
        }
        assert_eq!(Kind::named("nothing"), None);
    }
}
