//! How indexes sort values, which `PostgreSQL` calls a class of operators.

use crate::cell::Cell as _;
use crate::home::Home;
use crate::kind::Kind;
use crate::object::Oid;
use crate::scalar::Scalar;
use oleaph_data::{Likeness, Reading};
use oleaph_gql::{Contents, Finds, Sheet, Value};

/// A class.
#[derive(Debug, Clone, Copy)]
struct Class {
    id: Oid,
    name: &'static str,
    /// The family that it is of, and the type of the values.
    of: (Oid, Oid),
}

/// The class of what is sorted as `family` does.
const fn class(id: u32, name: &'static str, family: u32, sorts: u32) -> Class {
    Class {
        id: Oid::new(id),
        name,
        of: (Oid::new(family), Oid::new(sorts)),
    }
}

/// The one of arrays.
const OF_ARRAYS: Class = class(10000, "array_ops", 397, 2277);

/// The one of texts.
const OF_TEXTS: Class = class(3126, "text_ops", 1994, 25);

/// The one of addresses, by which networks are sorted as well.
const OF_ADDRESSES: Class = class(10015, "inet_ops", 1974, 869);

/// All of them but those.
const CLASSES: [Class; 18] = [
    class(10003, "bool_ops", 424, 16),
    class(10006, "bytea_ops", 428, 17),
    class(10028, "name_ops", 1994, 19),
    class(3124, "int8_ops", 1976, 20),
    class(1979, "int2_ops", 1976, 21),
    class(1978, "int4_ops", 1976, 23),
    class(1981, "oid_ops", 1989, 26),
    class(10012, "float4_ops", 1970, 700),
    class(3123, "float8_ops", 1970, 701),
    class(10004, "bpchar_ops", 426, 1042),
    class(3122, "date_ops", 434, 1082),
    class(10038, "time_ops", 1996, 1083),
    class(3128, "timestamp_ops", 434, 1114),
    class(3127, "timestamptz_ops", 434, 1184),
    class(10022, "interval_ops", 1982, 1186),
    class(10041, "timetz_ops", 2000, 1266),
    class(3125, "numeric_ops", 1988, 1700),
    class(10065, "uuid_ops", 2968, 2950),
];

/// JSON documents have one, too, though JSON as a text has none.
const OF_DOCUMENTS: Class = class(10088, "jsonb_ops", 4033, 3802);

/// The ones of indexes of what is in arrays and documents. The first of those of documents is
/// what goes without saying.
const OF_ENTRIES: Class = class(10064, "array_ops", 2745, 2277);
const OF_KEYS: Class = class(10090, "jsonb_ops", 4036, 3802);
const OF_PATHS: Class = class(10091, "jsonb_path_ops", 4037, 3802);

/// The ones of what of a text is searched: sorted, and by its words.
const OF_VECTORS: Class = class(10071, "tsvector_ops", 3626, 3614);
const OF_WORDS: Class = class(10073, "tsvector_ops", 3659, 3614);

/// The ones of indexes of vectors, by what these are near. The first is what goes without
/// saying.
const BY_FAR: Class = class(16_370, "vector_l2_ops", 16_373, 16_376);
const BY_PRODUCT: Class = class(16_371, "vector_ip_ops", 16_374, 16_376);
const BY_ANGLE: Class = class(16_372, "vector_cosine_ops", 16_375, 16_376);

/// The class of an index of vectors that are near by such a `likeness`.
const fn near(likeness: Likeness) -> Class {
    match likeness {
        Likeness::Euclidean => BY_FAR,
        Likeness::Dot => BY_PRODUCT,
        Likeness::Cosine => BY_ANGLE,
    }
}

/// The class of an index of such `contents` of values of `kind`.
fn holding(kind: Kind, contents: Contents) -> Class {
    match (kind.scalar(), kind.element(), contents) {
        (Scalar::Jsonb, None, Contents::Keyed) => OF_KEYS,
        (Scalar::Jsonb, None, Contents::Valued) => OF_PATHS,
        (Scalar::TsVector, None, _) => OF_WORDS,
        (_, None | Some(_), Contents::Keyed | Contents::Valued) => OF_ENTRIES,
    }
}

/// The class of an index that `finds` values of `kind`.
pub(super) fn by(kind: Kind, finds: Finds) -> Oid {
    match finds {
        Finds::Contents(contents) => holding(kind, contents).id,
        Finds::Read(Reading::Vector(shape)) => near(shape.likeness()).id,
        Finds::Read(Reading::Words | Reading::Meaning) | Finds::Values(_) => of(kind),
    }
}

/// What a statement has to say after a column of `kind` for an index that `finds` it so.
pub(super) fn said(kind: Kind, finds: Finds) -> Option<&'static str> {
    let by = by(kind, finds);
    let all = [OF_PATHS, BY_PRODUCT, BY_ANGLE];
    all.iter()
        .find(|class| class.id == by)
        .map(|class| class.name)
}

/// The class of an index of values of `kind`.
fn of(kind: Kind) -> Oid {
    if kind.element().is_some() {
        return OF_ARRAYS.id;
    }
    if kind.scalar() == Scalar::Jsonb {
        return OF_DOCUMENTS.id;
    }
    if kind.scalar() == Scalar::TsVector {
        return OF_VECTORS.id;
    }
    if matches!(kind.scalar(), Scalar::Inet | Scalar::Cidr) {
        return OF_ADDRESSES.id;
    }
    let mut classes = CLASSES.iter();
    let own = classes.find(|class| class.of.1 == kind.oid());
    own.unwrap_or(&OF_TEXTS).id
}

/// Whether an index has `class` where nothing says which.
fn is_first(class: Class) -> bool {
    let others = [OF_PATHS, BY_PRODUCT, BY_ANGLE];
    !others.iter().any(|other| other.id == class.id)
}

/// The rows of `pg_opclass`: each is what an index has that says nothing.
pub(crate) fn rows(owner: Oid) -> Sheet {
    let classes = CLASSES.into_iter();
    let classes = classes.chain([OF_ADDRESSES, OF_ARRAYS, OF_TEXTS, OF_DOCUMENTS, OF_VECTORS]);
    let sorted = classes.map(|class| (class, super::Method::Btree, Oid::NONE));
    // What they keep: any element, a text, or the number that one is hashed to.
    let opened = [
        (OF_ENTRIES, 2283),
        (OF_KEYS, 25),
        (OF_PATHS, 23),
        (OF_WORDS, 25),
    ];
    let opened = opened.map(|(class, keeps)| (class, super::Method::Gin, Oid::new(keeps)));
    let near = [BY_FAR, BY_PRODUCT, BY_ANGLE];
    let near = near.map(|class| (class, super::Method::Nearest, Oid::NONE));
    let row = |(class, method, keeps): (Class, super::Method, Oid)| -> [(&'static str, Value); 9] {
        [
            ("oid", class.id.cell()),
            ("opcmethod", method.oid().cell()),
            ("opcname", class.name.cell()),
            ("opcnamespace", Home::System.oid().cell()),
            ("opcowner", owner.cell()),
            ("opcfamily", class.of.0.cell()),
            ("opcintype", class.of.1.cell()),
            ("opcdefault", is_first(class).cell()),
            ("opckeytype", keeps.cell()),
        ]
    };
    sorted.chain(opened).chain(near).map(row).collect()
}
