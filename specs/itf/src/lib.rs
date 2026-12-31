//! Reads runs of the Quint models in `specs/`, as `quint run --mbt` writes
//! them in the Informal Trace Format (ITF), so that a test can replay each
//! run against the code and find where the two part (trace validation).
//!
//! A trace is JSON: a list of states, each a record of the model's state
//! variables, keyed by their module path (`two::txn::shards`), plus the
//! action that led to it (`mbt::actionTaken`) and the nondeterministic
//! choices that action made (`mbt::nondetPicks`). In a value, an integer is
//! `{"#bigint": ".."}`, a set `{"#set": [..]}`, a map
//! `{"#map": [[key, value], ..]}`, a tuple `{"#tup": [..]}`, a record a
//! JSON object and a sum type `{"tag": .., "value": ..}`.
//!
//! The reader is a [`Trace`] of [`Step`]s, whose variables and choices are
//! [`Term`]s. Every accessor says what it expects and fails with an
//! [`Error`] naming what it found, so a replay that misreads the model
//! fails with the model's own value in view.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Result of reading a trace.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a trace could not be read as the replay expects.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A trace, or the directory of traces, could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// What could not be read.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// A trace is not JSON.
    #[error("not JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A value is not of the shape the replay expects.
    #[error("expected {expected}, found {found}")]
    Shape {
        /// What the replay expects.
        expected: Shape,
        /// The start of what the trace holds.
        found: String,
    },
    /// A state has no variable of this name.
    #[error("no variable {0}")]
    NoVariable(String),
    /// A record has no field of this name.
    #[error("no field {0}")]
    NoField(String),
    /// A value of a sum type has a tag the replay does not know.
    #[error("no case {0}")]
    UnknownTag(String),
    /// The action that led to a state made no choice of this name.
    #[error("{action} picked no {name}")]
    NotPicked {
        /// The action.
        action: String,
        /// The choice it did not make.
        name: String,
    },
}

/// The shapes a value of the model takes in a trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// A whole trace, with its list of states.
    Trace,
    /// A state, a record of variables.
    State,
    /// An integer, `{"#bigint": ".."}`, in range.
    Integer,
    /// A string.
    String,
    /// A boolean.
    Boolean,
    /// A list.
    List,
    /// A set, `{"#set": [..]}`.
    Set,
    /// A map, `{"#map": [[key, value], ..]}`.
    Map,
    /// A tuple, `{"#tup": [..]}`.
    Tuple,
    /// A record.
    Record,
    /// A value of a sum type, `{"tag": .., "value": ..}`.
    Variant,
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Trace => "a trace",
            Self::State => "a state",
            Self::Integer => "an integer",
            Self::String => "a string",
            Self::Boolean => "a boolean",
            Self::List => "a list",
            Self::Set => "a set",
            Self::Map => "a map",
            Self::Tuple => "a tuple",
            Self::Record => "a record",
            Self::Variant => "a value of a sum type",
        })
    }
}

/// How much of a value an error shows.
const SHOWN: usize = 120;

fn unexpected(expected: Shape, found: &Value) -> Error {
    Error::Shape {
        expected,
        found: found.to_string().chars().take(SHOWN).collect(),
    }
}

/// One run of a model: every state it went through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    states: Vec<Value>,
}

impl Trace {
    /// Reads the trace in the file `path`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or holds no trace.
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Reads the trace `text` holds.
    ///
    /// # Errors
    ///
    /// When `text` is not JSON, or not a trace.
    pub fn parse(text: &str) -> Result<Self> {
        let mut trace: Value = serde_json::from_str(text)?;
        let Some(Value::Array(states)) = trace.get_mut("states").map(Value::take) else {
            return Err(unexpected(Shape::Trace, &trace));
        };
        states
            .iter()
            .find(|state| !state.is_object())
            .map_or(Ok(()), |state| Err(unexpected(Shape::State, state)))?;
        Ok(Self { states })
    }

    /// Its states, the initial one first.
    pub fn steps(&self) -> impl Iterator<Item = Step<'_>> {
        self.states.iter().map(Step)
    }
}

/// One state of a run, with the action that led to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step<'trace>(&'trace Value);

impl<'trace> Step<'trace> {
    /// The state variable `name`, whatever module path the trace gives it.
    ///
    /// # Errors
    ///
    /// When the state has no such variable.
    pub fn var(self, name: &str) -> Result<Term<'trace>> {
        let suffix = format!("::{name}");
        self.0
            .as_object()
            .and_then(|vars| {
                vars.iter()
                    .find(|(key, _)| key.ends_with(&suffix) || *key == name)
            })
            .map(|(_, value)| Term(value))
            .ok_or_else(|| Error::NoVariable(name.to_owned()))
    }

    /// The action that led to this state: `init` for the first.
    ///
    /// # Errors
    ///
    /// When the trace was made without `--mbt`, which records it.
    pub fn action(self) -> Result<&'trace str> {
        self.var("mbt::actionTaken")?.text()
    }

    /// The choice `name` that the action made.
    ///
    /// # Errors
    ///
    /// When the action made no such choice, or the trace was made without
    /// `--mbt`, which records them.
    pub fn pick(self, name: &str) -> Result<Term<'trace>> {
        let picked = self.var("mbt::nondetPicks")?.field(name).ok();
        match picked.map(Term::variant).transpose()? {
            Some(("Some", value)) => Ok(value),
            Some(_) | None => Err(Error::NotPicked {
                action: self.action()?.to_owned(),
                name: name.to_owned(),
            }),
        }
    }
}

/// A value of the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Term<'trace>(&'trace Value);

impl<'trace> Term<'trace> {
    /// An integer.
    ///
    /// # Errors
    ///
    /// When it is not one, or out of the range of `i64`.
    pub fn int(self) -> Result<i64> {
        self.0
            .get("#bigint")
            .and_then(Value::as_str)
            .and_then(|digits| digits.parse().ok())
            .or_else(|| self.0.as_i64())
            .ok_or_else(|| unexpected(Shape::Integer, self.0))
    }

    /// An integer that is not negative.
    ///
    /// # Errors
    ///
    /// When it is not one, or out of the range of `u64`.
    pub fn nat(self) -> Result<u64> {
        self.0
            .get("#bigint")
            .and_then(Value::as_str)
            .and_then(|digits| digits.parse().ok())
            .or_else(|| self.0.as_u64())
            .ok_or_else(|| unexpected(Shape::Integer, self.0))
    }

    /// A boolean.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn boolean(self) -> Result<bool> {
        self.0
            .as_bool()
            .ok_or_else(|| unexpected(Shape::Boolean, self.0))
    }

    /// A string.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn text(self) -> Result<&'trace str> {
        self.0
            .as_str()
            .ok_or_else(|| unexpected(Shape::String, self.0))
    }

    /// The field `name` of a record.
    ///
    /// # Errors
    ///
    /// When it is not a record, or has no such field.
    pub fn field(self, name: &str) -> Result<Self> {
        let record = self
            .0
            .as_object()
            .ok_or_else(|| unexpected(Shape::Record, self.0))?;
        record
            .get(name)
            .map(Term)
            .ok_or_else(|| Error::NoField(name.to_owned()))
    }

    /// The elements of a list.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn list(self) -> Result<impl Iterator<Item = Self>> {
        elements(self.0, Shape::List)
    }

    /// The elements of a set.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn set(self) -> Result<impl Iterator<Item = Self>> {
        tagged(self.0, "#set", Shape::Set)
    }

    /// The elements of a tuple.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn tuple(self) -> Result<impl Iterator<Item = Self>> {
        tagged(self.0, "#tup", Shape::Tuple)
    }

    /// The elements of a tuple of two.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn pair(self) -> Result<(Self, Self)> {
        let mut parts = self.tuple()?;
        match (parts.next(), parts.next(), parts.next()) {
            (Some(first), Some(second), None) => Ok((first, second)),
            _ => Err(unexpected(Shape::Tuple, self.0)),
        }
    }

    /// The entries of a map, each a key and its value.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn map(self) -> Result<impl Iterator<Item = (Self, Self)>> {
        let entries = self
            .0
            .get("#map")
            .and_then(Value::as_array)
            .ok_or_else(|| unexpected(Shape::Map, self.0))?;
        let pairs = entries
            .iter()
            .map(|entry| match entry.as_array().map(Vec::as_slice) {
                Some([key, value]) => Ok((Term(key), Term(value))),
                Some(_) | None => Err(unexpected(Shape::Map, self.0)),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(pairs.into_iter())
    }

    /// The tag of a value of a sum type, and what it carries.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn variant(self) -> Result<(&'trace str, Self)> {
        let tag = self.0.get("tag").and_then(Value::as_str);
        let value = self.0.get("value");
        tag.zip(value)
            .map(|(tag, value)| (tag, Term(value)))
            .ok_or_else(|| unexpected(Shape::Variant, self.0))
    }
}

fn elements(value: &Value, shape: Shape) -> Result<impl Iterator<Item = Term<'_>>> {
    value
        .as_array()
        .map(|elements| elements.iter().map(Term))
        .ok_or_else(|| unexpected(shape, value))
}

fn tagged<'trace>(
    value: &'trace Value,
    tag: &str,
    shape: Shape,
) -> Result<impl Iterator<Item = Term<'trace>>> {
    value.get(tag).map_or_else(
        || Err(unexpected(shape, value)),
        |inner| elements(inner, shape),
    )
}

/// The traces to replay: the files ending in `.itf.json` in the directory
/// the environment variable `var` names, or else in `default`, in name
/// order.
///
/// # Errors
///
/// When the directory cannot be read.
pub fn traces(var: &str, default: &Path) -> Result<Vec<PathBuf>> {
    let dir = std::env::var_os(var).map_or_else(|| default.to_owned(), PathBuf::from);
    let entries = fs::read_dir(&dir).map_err(|source| Error::Io {
        path: dir.clone(),
        source,
    })?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.to_string_lossy().ends_with(".itf.json"))
        .collect();
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{Error, Shape, Trace, traces};

    const TRACE: &str = r##"{
        "vars": ["m::n", "m::s"],
        "states": [
            {
                "m::n": {"#bigint": "-1"},
                "m::s": {"#set": ["a", "b"]},
                "m::r": {"x": {"#map": [["k", {"#tup": [{"#bigint": "7"}, "v"]}]]}},
                "mbt::actionTaken": "init",
                "mbt::nondetPicks": {}
            },
            {
                "m::n": {"#bigint": "2"},
                "m::s": {"#set": []},
                "m::r": {"x": {"#map": []}},
                "mbt::actionTaken": "go",
                "mbt::nondetPicks": {
                    "t": {"tag": "Some", "value": "a"},
                    "u": {"tag": "None", "value": {"#tup": []}}
                }
            }
        ]
    }"##;

    #[test]
    fn reads_every_shape() {
        let trace = Trace::parse(TRACE).unwrap();
        let steps: Vec<_> = trace.steps().collect();
        let [first, second] = steps.as_slice() else {
            panic!("two states, not {}", steps.len());
        };
        assert_eq!(first.var("n").unwrap().int().unwrap(), -1, "a bigint");
        assert!(first.var("n").unwrap().nat().is_err(), "not a natural");
        let set: Vec<&str> = first
            .var("s")
            .unwrap()
            .set()
            .unwrap()
            .map(|term| term.text().unwrap())
            .collect();
        assert_eq!(set, ["a", "b"], "a set");
        let (key, value) = first
            .var("r")
            .unwrap()
            .field("x")
            .unwrap()
            .map()
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(key.text().unwrap(), "k", "a map's key");
        let tuple: Vec<_> = value.tuple().unwrap().collect();
        assert_eq!(tuple[0].nat().unwrap(), 7, "a tuple");
        let (seven, v) = value.pair().unwrap();
        assert_eq!((seven.nat().unwrap(), v.text().unwrap()), (7, "v"));
        assert_eq!(first.action().unwrap(), "init", "the action");
        assert_eq!(second.action().unwrap(), "go", "the next action");
        assert_eq!(second.pick("t").unwrap().text().unwrap(), "a", "a pick");
        assert!(
            matches!(second.pick("u"), Err(Error::NotPicked { .. })),
            "a choice not made"
        );
        assert!(
            matches!(second.pick("w"), Err(Error::NotPicked { .. })),
            "a choice not there"
        );
    }

    #[test]
    fn names_what_it_found() {
        let trace = Trace::parse(TRACE).unwrap();
        let first = trace.steps().next().unwrap();
        let error = first.var("s").unwrap().map().err().unwrap();
        assert!(
            matches!(&error, Error::Shape { expected: Shape::Map, found } if found.contains("#set")),
            "{error}"
        );
        assert!(
            matches!(first.var("q"), Err(Error::NoVariable(name)) if name == "q"),
            "no such variable"
        );
        assert!(
            matches!(
                Trace::parse("{}"),
                Err(Error::Shape {
                    expected: Shape::Trace,
                    ..
                })
            ),
            "not a trace"
        );
        assert!(
            matches!(
                Trace::parse(r#"{"states": [1]}"#),
                Err(Error::Shape {
                    expected: Shape::State,
                    ..
                })
            ),
            "a state that is no record"
        );
    }

    #[test]
    fn says_what_it_expected() {
        let trace = Trace::parse(TRACE).unwrap();
        let first = trace.steps().next().unwrap();
        let set = first.var("s").unwrap();
        let shown = [
            (set.int().err().unwrap(), "an integer"),
            (set.text().err().unwrap(), "a string"),
            (set.list().err().unwrap(), "a list"),
            (set.map().err().unwrap(), "a map"),
            (set.tuple().err().unwrap(), "a tuple"),
            (set.pair().err().unwrap(), "a tuple"),
            (set.variant().err().unwrap(), "a value of a sum type"),
            (first.var("n").unwrap().set().err().unwrap(), "a set"),
            (
                set.set().unwrap().next().unwrap().field("x").err().unwrap(),
                "a record",
            ),
            (Trace::parse("{}").err().unwrap(), "a trace"),
            (Trace::parse(r#"{"states": [1]}"#).err().unwrap(), "a state"),
        ];
        for (error, expected) in shown {
            assert!(
                error
                    .to_string()
                    .starts_with(&format!("expected {expected}, found ")),
                "{error}"
            );
        }
        let long = format!(r#"{{"states": ["{}"]}}"#, "x".repeat(500));
        let Err(Error::Shape { found, .. }) = Trace::parse(&long) else {
            panic!("a state that is a string");
        };
        assert_eq!(found.chars().count(), 120, "shows the start only");
    }

    #[test]
    fn reads_plain_numbers_and_unprefixed_names() {
        let trace = Trace::parse(
            r##"{"states": [{"n": 5, "m": -5, "big": {"#bigint": "99999999999999999999"}}]}"##,
        )
        .unwrap();
        let step = trace.steps().next().unwrap();
        assert_eq!(step.var("n").unwrap().int().unwrap(), 5, "an integer");
        assert_eq!(step.var("n").unwrap().nat().unwrap(), 5, "a natural");
        assert_eq!(step.var("m").unwrap().int().unwrap(), -5, "a negative one");
        assert!(step.var("m").unwrap().nat().is_err(), "not a natural");
        assert!(step.var("big").unwrap().int().is_err(), "out of range");
        assert!(step.var("big").unwrap().nat().is_err(), "out of range too");
        assert!(
            matches!(step.action(), Err(Error::NoVariable(_))),
            "no action without --mbt"
        );
        let pair = Trace::parse(r##"{"states": [{"m": {"#map": [["k"]]}}]}"##).unwrap();
        let map = pair.steps().next().unwrap().var("m").unwrap();
        assert!(map.map().is_err(), "a pair that is not one");
    }

    #[test]
    fn lists_the_traces_in_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.itf.json", "a.itf.json", "c.json", "d.itf"] {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        let found = traces("OLEAPH_ITF_NO_SUCH_VARIABLE", dir.path()).unwrap();
        let names: Vec<_> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.itf.json", "b.itf.json"], "only traces, in order");
        // Cargo sets this one for tests: the crate's directory, which holds
        // no traces, is read in place of the default.
        let elsewhere = traces("CARGO_MANIFEST_DIR", Path::new("/no/such/dir")).unwrap();
        assert!(elsewhere.is_empty(), "the directory the variable names");
        let missing = traces("OLEAPH_ITF_NO_SUCH_VARIABLE", Path::new("/no/such/dir"));
        assert!(matches!(missing, Err(Error::Io { .. })), "no directory");
        let unread = Trace::read(&dir.path().join("none.itf.json"));
        assert!(matches!(unread, Err(Error::Io { .. })), "no file");
        let read = Trace::read(&dir.path().join("a.itf.json"));
        assert!(matches!(read, Err(Error::Shape { .. })), "not a trace");
    }
}
