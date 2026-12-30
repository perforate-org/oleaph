//! The columns of a table.

use leaph_gql::ast::Expr;
use leaph_sql::schema::Steps;
use oleaph_gql::{Need, Value};

use super::enumerated::Labels;
use crate::cell::{Cell as _, NO, YES};
use crate::home::{Home, Placed};
use crate::kind::Kind;
use crate::object::Oid;
use crate::said::{self, labelled};
use crate::scalar::Scalar;

/// A column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column {
    /// Which it is, from 1 on.
    number: i16,
    name: String,
    kind: Kind,
    /// The type of its values, where they are labels.
    labels: Option<Labels>,
    need: Need,
    filling: Option<Filling>,
}

/// What a row has in a column that it says nothing of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Filling {
    /// What an expression comes to, which is an object by itself.
    Default(Oid, String),
    /// The next number of the sequence that is there, which is an expression too.
    Next(Oid, String, Placed),
    /// The next number, by these steps.
    Identity(Identity, Steps),
    /// What an expression of its other columns comes to, whatever the row says.
    Computed(Oid, String),
}

/// Whose numbers an identity has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Identity {
    /// Always its own.
    Always,
    /// Its own where a row says none.
    Default,
}

impl Identity {
    /// Its letter in `pg_attribute`.
    const fn letter(self) -> &'static str {
        match self {
            Self::Always => "a",
            Self::Default => "d",
        }
    }

    /// What a statement says that declares it.
    const fn says(self) -> &'static str {
        match self {
            Self::Always => "ALWAYS",
            Self::Default => "BY DEFAULT",
        }
    }
}

impl Column {
    /// One that a row may leave out.
    pub(crate) const fn new(number: i16, name: String, kind: Kind) -> Self {
        Self {
            number,
            name,
            kind,
            labels: None,
            need: Need::Optional,
            filling: None,
        }
    }

    /// It, which a row has to have as `need` says.
    pub(crate) fn needed(self, need: Need) -> Self {
        Self { need, ..self }
    }

    /// It, where a row has `filling` that says nothing of it.
    pub(crate) fn filled(self, filling: Option<Filling>) -> Self {
        Self { filling, ..self }
    }

    /// It, whose values are of `labels` if there are any.
    pub(crate) fn labelled(self, labels: Option<Labels>) -> Self {
        Self { labels, ..self }
    }

    /// Which it is, from 1 on.
    pub(crate) const fn number(&self) -> i16 {
        self.number
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The type of its values: that of texts where they are labels.
    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    /// It, as the column of this number and name of something else.
    pub(crate) fn elsewhere(&self, number: i16, name: String) -> Self {
        let labels = self.labels.clone();
        Self::new(number, name, self.kind).labelled(labels)
    }

    /// What `expression`, `written` so, is that a row has here which says
    /// nothing; `None` when there is no saying it.
    pub(crate) fn said(&self, expression: &Expr, written: &str) -> Option<String> {
        self.labels().map_or_else(
            || Some(said::default(expression, written, self.kind)),
            |labels| labelled(expression, labels.spoken()),
        )
    }

    /// The type of its values, where they are labels.
    const fn labels(&self) -> Option<&Labels> {
        self.labels.as_ref()
    }

    /// What the type of its values is known by.
    fn type_id(&self) -> Oid {
        self.labels().map_or_else(|| self.kind.oid(), Labels::oid)
    }

    /// Whether each row has a value.
    pub(crate) const fn need(&self) -> Need {
        self.need
    }

    /// Its row of `pg_attribute`, as one of `relation`.
    pub(crate) fn attribute(&self, relation: Oid) -> [(&'static str, Value); 21] {
        let labels = self.labels();
        let letters = labels.map_or_else(|| self.kind.letters(), Labels::letters);
        let [align, storage, category] = letters;
        let size = labels.map_or_else(|| self.kind.size(), Labels::size);
        let identity = self
            .identity()
            .map_or("", |(identity, _)| identity.letter());
        [
            ("attrelid", relation.cell()),
            ("attname", self.name.as_str().cell()),
            ("atttypid", self.type_id().cell()),
            ("attlen", size.cell()),
            ("attnum", self.number.cell()),
            ("attcacheoff", (-1_i32).cell()),
            ("atttypmod", self.kind.modifier().cell()),
            ("attndims", i16::from(category == 'A').cell()),
            ("attbyval", matches!(size, 1 | 2 | 4 | 8).cell()),
            ("attalign", align.cell()),
            ("attstorage", storage.cell()),
            ("attcompression", "".cell()),
            ("attnotnull", (self.need == Need::Required).cell()),
            ("atthasdef", self.default().is_some().cell()),
            ("atthasmissing", false.cell()),
            ("attidentity", identity.cell()),
            ("attgenerated", self.computed().map_or("", |_| "s").cell()),
            ("attisdropped", false.cell()),
            ("attislocal", true.cell()),
            ("attinhcount", 0_i16.cell()),
            ("attstattarget", (-1_i16).cell()),
        ]
    }

    /// How its values are compared, which `pg_attribute` has too.
    pub(crate) fn collation(&self) -> (&'static str, Value) {
        let of = self.labels().map(|_| Oid::NONE);
        let of = of.unwrap_or_else(|| self.kind.scalar().collation());
        ("attcollation", of.cell())
    }

    /// What an expression gives a row that says nothing of it.
    fn default(&self) -> Option<(Oid, &str)> {
        match &self.filling {
            Some(
                Filling::Default(id, says)
                | Filling::Next(id, says, _)
                | Filling::Computed(id, says),
            ) => Some((*id, says)),
            Some(Filling::Identity(..)) | None => None,
        }
    }

    /// The expression that all its values are of, if they are.
    fn computed(&self) -> Option<&str> {
        match &self.filling {
            Some(Filling::Computed(_, says)) => Some(says),
            Some(Filling::Default(..) | Filling::Next(..) | Filling::Identity(..)) | None => None,
        }
    }

    /// How it numbers its rows, if it is an identity.
    const fn identity(&self) -> Option<(Identity, Steps)> {
        match self.filling {
            Some(Filling::Identity(identity, steps)) => Some((identity, steps)),
            Some(Filling::Default(..) | Filling::Next(..) | Filling::Computed(..)) | None => None,
        }
    }

    /// What an expression that gives a row what it says nothing of is known by,
    /// and the name of the sequence whose numbers it gives, if it does.
    pub(crate) fn drawing(&self) -> Option<(Oid, Option<&Placed>)> {
        match self.filling.as_ref()? {
            Filling::Default(id, _) | Filling::Computed(id, _) => Some((*id, None)),
            Filling::Next(id, _, sequence) => Some((*id, Some(sequence))),
            Filling::Identity(..) => None,
        }
    }

    /// Its row of `pg_attrdef`, as one of `relation`.
    pub(crate) fn filling(&self, relation: Oid) -> Option<[(&'static str, Value); 4]> {
        let (id, says) = self.default()?;
        Some([
            ("oid", id.cell()),
            ("adrelid", relation.cell()),
            ("adnum", self.number.cell()),
            // `pg_get_expr` shows it as it is.
            ("adbin", says.cell()),
        ])
    }

    /// Its row of `information_schema.columns`, but for what it says of its
    /// table.
    pub(crate) fn information(&self, database: &str) -> [(&'static str, Value); 27] {
        let kind = self.kind;
        let identity = self.identity();
        let numbered =
            |of: fn(&Steps) -> i64| identity.map(|(_, steps)| of(&steps).to_string()).cell();
        let is_array = kind.element().is_some();
        let precise = Precision::of(kind);
        let longest = kind.longest();
        // A letter takes up to four bytes in UTF-8.
        let bytes = longest.map(|longest| longest.saturating_mul(4));
        let is_text = kind == Kind::one(Scalar::Text) && self.labels.is_none();
        let bytes = bytes.or_else(|| is_text.then_some(1 << 30));
        let labels = self.labels();
        let home = labels.map_or(&Home::System, Labels::home);
        let udt = labels.map_or_else(|| kind.name(), |labels| labels.name().to_owned());
        [
            ("column_name", self.name.as_str().cell()),
            ("ordinal_position", i32::from(self.number).cell()),
            (
                "column_default",
                self.default()
                    .filter(|_| self.computed().is_none())
                    .map(|(_, says)| says)
                    .cell(),
            ),
            (
                "is_nullable",
                if self.need == Need::Optional { YES } else { NO }.cell(),
            ),
            (
                "data_type",
                if is_array {
                    "ARRAY".cell()
                } else if labels.is_some() {
                    "USER-DEFINED".cell()
                } else {
                    kind.spoken().cell()
                },
            ),
            ("character_maximum_length", longest.cell()),
            ("character_octet_length", bytes.cell()),
            ("numeric_precision", precise.digits.cell()),
            ("numeric_precision_radix", precise.radix.cell()),
            ("numeric_scale", precise.after.cell()),
            ("datetime_precision", precise.of_time.cell()),
            ("udt_catalog", database.cell()),
            ("udt_schema", home.name().cell()),
            ("udt_name", udt.cell()),
            ("dtd_identifier", self.number.to_string().cell()),
            ("is_self_referencing", NO.cell()),
            ("is_identity", identity.map_or(NO, |_| YES).cell()),
            (
                "identity_generation",
                identity.map(|(identity, _)| identity.says()).cell(),
            ),
            ("identity_start", numbered(Steps::start)),
            ("identity_increment", numbered(Steps::by)),
            ("identity_maximum", numbered(Steps::most)),
            ("identity_minimum", numbered(Steps::least)),
            ("identity_cycle", NO.cell()),
            (
                "is_generated",
                self.computed().map_or("NEVER", |_| "ALWAYS").cell(),
            ),
            ("domain_name", Value::Null),
            ("collation_name", Value::Null),
            ("generation_expression", self.computed().cell()),
        ]
    }
}

/// How precise the values of a type are, as `information_schema` has it.
#[derive(Debug, Default)]
struct Precision {
    digits: Option<i32>,
    radix: Option<i32>,
    after: Option<i32>,
    of_time: Option<i32>,
}

impl Precision {
    fn of(kind: Kind) -> Self {
        let binary = |digits, after| Self {
            digits: Some(digits),
            radix: Some(2),
            after,
            of_time: None,
        };
        let timed = |of_time| Self {
            of_time: Some(of_time),
            ..Self::default()
        };
        if kind.element().is_some() {
            return Self::default();
        }
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "nothing else is more or less precise"
        )]
        match kind.scalar() {
            Scalar::Int2 => binary(16, Some(0)),
            Scalar::Int4 => binary(32, Some(0)),
            Scalar::Int8 => binary(64, Some(0)),
            Scalar::Float4 => binary(24, None),
            Scalar::Float8 => binary(53, None),
            Scalar::Numeric => Self {
                digits: kind.digits().map(|(digits, _)| digits),
                radix: Some(10),
                after: kind.digits().map(|(_, after)| after),
                of_time: None,
            },
            Scalar::Date => timed(0),
            Scalar::Time
            | Scalar::TimeTz
            | Scalar::Timestamp
            | Scalar::TimestampTz
            | Scalar::Interval => timed(kind.seconds().unwrap_or(6)),
            _ => Self::default(),
        }
    }
}
