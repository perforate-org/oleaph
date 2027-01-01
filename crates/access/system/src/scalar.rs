//! The types that `PostgreSQL` has of itself.

use leaph_gql::ast::ValueType;

use crate::object::Oid;

/// A type whose values are no arrays, but for the two that catalogs alone
/// have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever writes values has to know them all"
)]
pub enum Scalar {
    /// `boolean`
    Bool,
    /// `bytea`
    Bytes,
    /// `"char"`: one letter
    Letter,
    /// `name`: what an object is called
    Name,
    /// `bigint`
    Int8,
    /// `smallint`
    Int2,
    /// `int2vector`: an array from 0 on
    Int2Vector,
    /// `integer`
    Int4,
    /// `regproc`: a function, by its number
    Function,
    /// `text`
    Text,
    /// `oid`: an object, by its number
    Object,
    /// `oidvector`: an array from 0 on
    ObjectVector,
    /// `json`
    Json,
    /// `cidr`: a network
    Cidr,
    /// `real`
    Float4,
    /// `double precision`
    Float8,
    /// `inet`: an address in a network
    Inet,
    /// `character`
    Char,
    /// `character varying`
    Varchar,
    /// `date`
    Date,
    /// `time`
    Time,
    /// `timestamp`
    Timestamp,
    /// `timestamptz`
    TimestampTz,
    /// `interval`
    Interval,
    /// `timetz`
    TimeTz,
    /// `numeric`
    Numeric,
    /// `regclass`: a table, by its number
    Class,
    /// `regtype`: a type, by its number
    Type,
    /// `uuid`
    Uuid,
    /// `tsvector`: what of a text is searched
    TsVector,
    /// `tsquery`: what a text is searched for
    TsQuery,
    /// `jsonb`
    Jsonb,
    /// `regnamespace`: a schema, by its number
    Namespace,
    /// `vector`, as `pgvector` has it: some `real`s
    Vector,
}

/// What `PostgreSQL` says of a type.
#[derive(Debug)]
struct Facts {
    scalar: Scalar,
    /// Its name in the catalog, and the one that SQL has for it.
    names: (&'static str, &'static str),
    /// Its number, and that of its arrays.
    numbers: (u32, u32),
    /// How many bytes a value takes in binary, -1 where that differs.
    size: i16,
    /// How values are aligned and stored, and which category it is of.
    letters: [char; 3],
    /// The function that reads a value, and its number.
    input: (&'static str, u32),
}

/// The comparison of names, where it is not the one of the database.
const BY_BYTE: Oid = Oid::new(950);

/// The comparison of the database.
const BY_DEFAULT: Oid = Oid::new(100);

impl Scalar {
    const ALL: [Facts; 34] = [
        Facts {
            scalar: Self::Bool,
            names: ("bool", "boolean"),
            numbers: (16, 1_000),
            size: 1,
            letters: ['c', 'p', 'B'],
            input: ("boolin", 1_242),
        },
        Facts {
            scalar: Self::Bytes,
            names: ("bytea", "bytea"),
            numbers: (17, 1_001),
            size: -1,
            letters: ['i', 'x', 'U'],
            input: ("byteain", 1_244),
        },
        Facts {
            scalar: Self::Letter,
            names: ("char", "\"char\""),
            numbers: (18, 1_002),
            size: 1,
            letters: ['c', 'p', 'Z'],
            input: ("charin", 1_245),
        },
        Facts {
            scalar: Self::Name,
            names: ("name", "name"),
            numbers: (19, 1_003),
            size: 64,
            letters: ['c', 'p', 'S'],
            input: ("namein", 34),
        },
        Facts {
            scalar: Self::Int8,
            names: ("int8", "bigint"),
            numbers: (20, 1_016),
            size: 8,
            letters: ['d', 'p', 'N'],
            input: ("int8in", 460),
        },
        Facts {
            scalar: Self::Int2,
            names: ("int2", "smallint"),
            numbers: (21, 1_005),
            size: 2,
            letters: ['s', 'p', 'N'],
            input: ("int2in", 38),
        },
        Facts {
            scalar: Self::Int2Vector,
            names: ("int2vector", "int2vector"),
            numbers: (22, 1_006),
            size: -1,
            letters: ['i', 'p', 'A'],
            input: ("int2vectorin", 40),
        },
        Facts {
            scalar: Self::Int4,
            names: ("int4", "integer"),
            numbers: (23, 1_007),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("int4in", 42),
        },
        Facts {
            scalar: Self::Function,
            names: ("regproc", "regproc"),
            numbers: (24, 1_008),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("regprocin", 44),
        },
        Facts {
            scalar: Self::Text,
            names: ("text", "text"),
            numbers: (25, 1_009),
            size: -1,
            letters: ['i', 'x', 'S'],
            input: ("textin", 46),
        },
        Facts {
            scalar: Self::Object,
            names: ("oid", "oid"),
            numbers: (26, 1_028),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("oidin", 1_798),
        },
        Facts {
            scalar: Self::ObjectVector,
            names: ("oidvector", "oidvector"),
            numbers: (30, 1_013),
            size: -1,
            letters: ['i', 'p', 'A'],
            input: ("oidvectorin", 54),
        },
        Facts {
            scalar: Self::Json,
            names: ("json", "json"),
            numbers: (114, 199),
            size: -1,
            letters: ['i', 'x', 'U'],
            input: ("json_in", 321),
        },
        Facts {
            scalar: Self::Cidr,
            names: ("cidr", "cidr"),
            numbers: (650, 651),
            size: -1,
            letters: ['i', 'm', 'I'],
            input: ("cidr_in", 1_267),
        },
        Facts {
            scalar: Self::Float4,
            names: ("float4", "real"),
            numbers: (700, 1_021),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("float4in", 200),
        },
        Facts {
            scalar: Self::Float8,
            names: ("float8", "double precision"),
            numbers: (701, 1_022),
            size: 8,
            letters: ['d', 'p', 'N'],
            input: ("float8in", 214),
        },
        Facts {
            scalar: Self::Inet,
            names: ("inet", "inet"),
            numbers: (869, 1_041),
            size: -1,
            letters: ['i', 'm', 'I'],
            input: ("inet_in", 910),
        },
        Facts {
            scalar: Self::Char,
            names: ("bpchar", "character"),
            numbers: (1042, 1_014),
            size: -1,
            letters: ['i', 'x', 'S'],
            input: ("bpcharin", 1_044),
        },
        Facts {
            scalar: Self::Varchar,
            names: ("varchar", "character varying"),
            numbers: (1043, 1_015),
            size: -1,
            letters: ['i', 'x', 'S'],
            input: ("varcharin", 1_046),
        },
        Facts {
            scalar: Self::Date,
            names: ("date", "date"),
            numbers: (1082, 1_182),
            size: 4,
            letters: ['i', 'p', 'D'],
            input: ("date_in", 1_084),
        },
        Facts {
            scalar: Self::Time,
            names: ("time", "time without time zone"),
            numbers: (1083, 1_183),
            size: 8,
            letters: ['d', 'p', 'D'],
            input: ("time_in", 1_143),
        },
        Facts {
            scalar: Self::Timestamp,
            names: ("timestamp", "timestamp without time zone"),
            numbers: (1114, 1_115),
            size: 8,
            letters: ['d', 'p', 'D'],
            input: ("timestamp_in", 1_312),
        },
        Facts {
            scalar: Self::TimestampTz,
            names: ("timestamptz", "timestamp with time zone"),
            numbers: (1184, 1_185),
            size: 8,
            letters: ['d', 'p', 'D'],
            input: ("timestamptz_in", 1_150),
        },
        Facts {
            scalar: Self::Interval,
            names: ("interval", "interval"),
            numbers: (1186, 1_187),
            size: 16,
            letters: ['d', 'p', 'T'],
            input: ("interval_in", 1_160),
        },
        Facts {
            scalar: Self::TimeTz,
            names: ("timetz", "time with time zone"),
            numbers: (1266, 1_270),
            size: 12,
            letters: ['d', 'p', 'D'],
            input: ("timetz_in", 1_350),
        },
        Facts {
            scalar: Self::Numeric,
            names: ("numeric", "numeric"),
            numbers: (1700, 1_231),
            size: -1,
            letters: ['i', 'm', 'N'],
            input: ("numeric_in", 1_701),
        },
        Facts {
            scalar: Self::Class,
            names: ("regclass", "regclass"),
            numbers: (2205, 2_210),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("regclassin", 2_218),
        },
        Facts {
            scalar: Self::Type,
            names: ("regtype", "regtype"),
            numbers: (2206, 2_211),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("regtypein", 2_220),
        },
        Facts {
            scalar: Self::Uuid,
            names: ("uuid", "uuid"),
            numbers: (2950, 2_951),
            size: 16,
            letters: ['c', 'p', 'U'],
            input: ("uuid_in", 2_952),
        },
        Facts {
            scalar: Self::TsVector,
            names: ("tsvector", "tsvector"),
            numbers: (3614, 3_643),
            size: -1,
            letters: ['i', 'x', 'U'],
            input: ("tsvectorin", 3_610),
        },
        Facts {
            scalar: Self::TsQuery,
            names: ("tsquery", "tsquery"),
            numbers: (3615, 3_645),
            size: -1,
            letters: ['i', 'p', 'U'],
            input: ("tsqueryin", 3_612),
        },
        Facts {
            scalar: Self::Jsonb,
            names: ("jsonb", "jsonb"),
            numbers: (3802, 3_807),
            size: -1,
            letters: ['i', 'x', 'U'],
            input: ("jsonb_in", 3_806),
        },
        Facts {
            scalar: Self::Namespace,
            names: ("regnamespace", "regnamespace"),
            numbers: (4089, 4_090),
            size: 4,
            letters: ['i', 'p', 'N'],
            input: ("regnamespacein", 4_084),
        },
        Facts {
            scalar: Self::Vector,
            names: ("vector", "vector"),
            // One that comes with an extension has whichever are free. PostgreSQL keeps
            // these for itself, and has nothing there.
            numbers: (16_376, 16_377),
            size: -1,
            letters: ['i', 'e', 'U'],
            input: ("vector_in", 16_378),
        },
    ];

    /// What there is to say of it.
    fn facts(self) -> &'static Facts {
        const NONE: &Facts = &Facts {
            scalar: Scalar::Text,
            names: ("", ""),
            numbers: (0, 0),
            size: 0,
            letters: ['i', 'x', 'S'],
            input: ("", 0),
        };
        let mut all = Self::ALL.iter();
        // Each is among them, as a test says.
        all.find(|facts| facts.scalar == self).unwrap_or(NONE)
    }

    /// All of them.
    pub fn all() -> impl Iterator<Item = Self> {
        Self::ALL.iter().map(|facts| facts.scalar)
    }

    /// Its number in `PostgreSQL`, and that of its arrays.
    #[must_use]
    pub fn numbers(self) -> (u32, u32) {
        self.facts().numbers
    }

    /// How many bytes a value takes in binary, -1 where that differs.
    #[must_use]
    pub fn size(self) -> i16 {
        self.facts().size
    }

    /// Its name in the catalog, and the one that SQL has for it.
    #[must_use]
    pub fn names(self) -> (&'static str, &'static str) {
        self.facts().names
    }

    /// How values are aligned and stored, and which category it is of.
    pub(crate) fn letters(self) -> [char; 3] {
        self.facts().letters
    }

    /// Whether a value of another type of its category is best made one of it.
    pub(crate) const fn is_preferred(self) -> bool {
        matches!(
            self,
            Self::Bool
                | Self::Text
                | Self::Object
                | Self::Float8
                | Self::TimestampTz
                | Self::Interval
                | Self::Inet
        )
    }

    /// The function that reads a value, and its number.
    pub(crate) fn input(self) -> (&'static str, Oid) {
        let (name, number) = self.facts().input;
        (name, Oid::new(number))
    }

    /// How values are compared; [`Oid::NONE`] of what is no text.
    pub(crate) fn collation(self) -> Oid {
        if self == Self::Name {
            BY_BYTE
        } else if self.letters().contains(&'S') {
            BY_DEFAULT
        } else {
            Oid::NONE
        }
    }

    /// The one whose values are written as those of `declared`.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "what there is no type for is written as JSON"
    )]
    #[must_use]
    pub const fn of_type(declared: &ValueType) -> Self {
        match declared {
            ValueType::NotNull(inner) => Self::of_type(inner),
            ValueType::Bool { .. } => Self::Bool,
            ValueType::Bytes { .. } | ValueType::Binary { .. } | ValueType::Varbinary { .. } => {
                Self::Bytes
            }
            ValueType::Int8 { .. } | ValueType::Int16 { .. } | ValueType::Uint8 { .. } => {
                Self::Int2
            }
            ValueType::Int32 { .. } | ValueType::Uint16 { .. } => Self::Int4,
            ValueType::Int64 { .. } => Self::Int8,
            ValueType::Uint32 { .. } => Self::Object,
            ValueType::Float16 { .. } | ValueType::Float32 { .. } => Self::Float4,
            ValueType::Float64 { .. } | ValueType::FloatPrecision { .. } => Self::Float8,
            ValueType::IntPrecision { .. }
            | ValueType::UintPrecision { .. }
            | ValueType::Int128 { .. }
            | ValueType::Int256 { .. }
            | ValueType::Uint64 { .. }
            | ValueType::Uint128 { .. }
            | ValueType::Uint256 { .. }
            | ValueType::Decimal { .. } => Self::Numeric,
            ValueType::String { .. } | ValueType::Null | ValueType::Enumerated(_) => Self::Text,
            ValueType::Char { .. } => Self::Char,
            ValueType::Varchar { .. } => Self::Varchar,
            ValueType::Uuid => Self::Uuid,
            ValueType::Inet => Self::Inet,
            ValueType::Cidr => Self::Cidr,
            ValueType::TsVector => Self::TsVector,
            ValueType::TsQuery => Self::TsQuery,
            ValueType::Vector { .. } => Self::Vector,
            ValueType::Json => Self::Jsonb,
            ValueType::Date => Self::Date,
            ValueType::Time | ValueType::LocalTime { .. } => Self::Time,
            ValueType::ZonedTime { .. } => Self::TimeTz,
            ValueType::LocalDateTime { .. } | ValueType::Timestamp => Self::Timestamp,
            ValueType::DateTime | ValueType::ZonedDateTime { .. } => Self::TimestampTz,
            ValueType::Duration
            | ValueType::DurationYearToMonth
            | ValueType::DurationDayToSecond => Self::Interval,
            _ => Self::Json,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use leaph_gql::parser::parse_value_type;

    use super::Scalar;

    #[test]
    fn values_are_written_as_those_of_a_type_that_postgresql_has() {
        for (declared, scalar) in [
            ("BOOL NOT NULL", Scalar::Bool),
            ("BYTES", Scalar::Bytes),
            ("BINARY(3)", Scalar::Bytes),
            ("INT8", Scalar::Int2),
            ("UINT16", Scalar::Int4),
            ("UINT32", Scalar::Object),
            ("UINT64", Scalar::Numeric),
            ("FLOAT32", Scalar::Float4),
            ("CHAR(3)", Scalar::Char),
            ("LOCAL TIME", Scalar::Time),
            ("ZONED TIME", Scalar::TimeTz),
            ("LOCAL DATETIME", Scalar::Timestamp),
            ("ZONED DATETIME", Scalar::TimestampTz),
            ("DURATION(YEAR TO MONTH)", Scalar::Interval),
            ("DURATION(DAY TO SECOND)", Scalar::Interval),
            ("INET", Scalar::Inet),
            ("CIDR NOT NULL", Scalar::Cidr),
            ("TSVECTOR", Scalar::TsVector),
            ("TSQUERY", Scalar::TsQuery),
            ("VECTOR(3)", Scalar::Vector),
        ] {
            let parsed = parse_value_type(declared).unwrap();
            assert_eq!(Scalar::of_type(&parsed), scalar, "{declared}");
        }
    }

    #[test]
    fn each_type_has_numbers_of_its_own() {
        let all: BTreeSet<_> = Scalar::all()
            .flat_map(|scalar| <[u32; 2]>::from(scalar.numbers()))
            .collect();
        assert_eq!(all.len(), Scalar::ALL.len() * 2);
        for scalar in Scalar::all() {
            assert_eq!(scalar.facts().scalar, scalar);
        }
    }
}
