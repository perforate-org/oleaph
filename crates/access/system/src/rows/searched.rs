//! What `pg_catalog` has of the search of texts, which is the same whatever is declared: the
//! languages, and what makes the words of each.

use leaph_gql::value::search::Language;
use oleaph_gql::Sheet;

use crate::cell::Cell as _;
use crate::home::Home;
use crate::object::Oid;
use crate::schema::roles::OWNER;

/// What makes tokens of a text.
const PARSER: Oid = Oid::new(3722);

/// What makes a word of a token by the rules of a language.
const STEMS: Oid = Oid::new(13085);

/// The numbers of the first language that has such rules, and of what makes its words. Those
/// of the others go on by two, in the order of their names.
const FIRST: [u32; 2] = [13087, 13086];

/// The languages that leave out the words that every text has.
const STOPPING: [&str; 15] = [
    "danish",
    "dutch",
    "english",
    "finnish",
    "french",
    "german",
    "hungarian",
    "italian",
    "nepali",
    "norwegian",
    "portuguese",
    "russian",
    "spanish",
    "swedish",
    "turkish",
];

/// The rows of `table`, if it is one of these.
pub(super) fn rows(table: &str) -> Option<Sheet> {
    Some(match table {
        "pg_ts_config" => languages(),
        "pg_ts_config_map" => mapped(),
        "pg_ts_dict" => dictionaries(),
        "pg_ts_parser" => Sheet::from_iter([[
            ("oid", PARSER.cell()),
            ("prsname", "default".cell()),
            ("prsnamespace", Home::System.oid().cell()),
        ]]),
        "pg_ts_template" => templates(),
        _ => return None,
    })
}
/// The numbers of the kinds of tokens that are made into words, and what of each language makes
/// them so: those of Latin letters alone, those of any, and the rest, which stay as they are.
const LATIN: [i32; 3] = [1, 11, 16];
const LETTERS: [i32; 3] = [2, 10, 17];
const OTHERS: [i32; 13] = [3, 4, 5, 6, 7, 8, 9, 15, 18, 19, 20, 21, 22];

/// The numbers of `language`, and of what makes its words.
fn numbers(language: Language) -> [Oid; 2] {
    if language == Language::Simple {
        return [Oid::new(3748), Oid::new(3765)];
    }
    let before = Language::ALL.iter().take_while(|other| **other != language);
    let others = before.filter(|other| **other != Language::Simple);
    let ahead = others.fold(0_u32, |ahead, _| ahead.saturating_add(2));
    FIRST.map(|first| Oid::new(first.saturating_add(ahead)))
}

fn languages() -> Sheet {
    let rows = Language::ALL.iter().map(|language| {
        let [own, _] = numbers(*language);
        [
            ("oid", own.cell()),
            ("cfgname", language.name().cell()),
            ("cfgnamespace", Home::System.oid().cell()),
            ("cfgowner", OWNER.cell()),
            ("cfgparser", PARSER.cell()),
        ]
    });
    rows.collect()
}

fn dictionaries() -> Sheet {
    let rows = Language::ALL.iter().map(|language| {
        let [_, own] = numbers(*language);
        let name = language.name();
        let is_plain = *language == Language::Simple;
        let stops = if STOPPING.contains(&name) {
            format!(", stopwords = '{name}'")
        } else {
            String::new()
        };
        let told = (!is_plain).then(|| format!("language = '{name}'{stops}"));
        let called = if is_plain {
            name.to_owned()
        } else {
            format!("{name}_stem")
        };
        let of = if is_plain { Oid::new(3727) } else { STEMS };
        [
            ("oid", own.cell()),
            ("dictname", called.as_str().cell()),
            ("dictnamespace", Home::System.oid().cell()),
            ("dictowner", OWNER.cell()),
            ("dicttemplate", of.cell()),
            ("dictinitoption", told.as_deref().cell()),
        ]
    });
    rows.collect()
}

/// By what each kind of token is made a word in each language.
fn mapped() -> Sheet {
    let [_, plain] = numbers(Language::Simple);
    let [_, english] = numbers(Language::English);
    let rows = Language::ALL.iter().flat_map(|language| {
        let [own, words] = numbers(*language);
        // What is in Latin letters is English among the words of these.
        let is_english = matches!(language, Language::Hindi | Language::Russian);
        let latin = if is_english { english } else { words };
        let latin = LATIN.map(|kind| (kind, latin)).into_iter();
        let letters = LETTERS.map(|kind| (kind, words)).into_iter();
        let others = OTHERS.map(|kind| (kind, plain)).into_iter();
        latin.chain(letters).chain(others).map(move |(kind, by)| {
            [
                ("mapcfg", own.cell()),
                ("maptokentype", kind.cell()),
                ("mapseqno", 1_i32.cell()),
                ("mapdict", by.cell()),
            ]
        })
    });
    rows.collect()
}

fn templates() -> Sheet {
    let rows = [(Oid::new(3727), "simple"), (STEMS, "snowball")].map(|(id, name)| {
        [
            ("oid", id.cell()),
            ("tmplname", name.cell()),
            ("tmplnamespace", Home::System.oid().cell()),
        ]
    });
    rows.into_iter().collect()
}
