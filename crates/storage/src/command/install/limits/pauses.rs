//! What nobody may ask an app for a while.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_rates::{Asked, Target};

use crate::across::Deadline;
use crate::error::{Error, Result};

/// What nobody may ask an app, and until when: a path of it, after a method
/// if only that one counts, as in the limits that an app sets itself.
///
/// It ends by itself, so that no app stays paused as nobody thought of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pause {
    asked: Asked,
    until: Deadline,
}

impl Pause {
    /// That nobody may ask for what `asked` says until `until`, to the
    /// millisecond.
    #[must_use]
    pub const fn new(asked: Asked, until: Deadline) -> Self {
        Self {
            asked,
            until: Deadline::from_millis(until.millis()),
        }
    }

    /// What nobody may ask for.
    #[must_use]
    pub const fn asked(&self) -> &Asked {
        &self.asked
    }

    /// When it ends.
    #[must_use]
    pub const fn until(&self) -> Deadline {
        self.until
    }
}

/// `<path>@<milliseconds>`, with a method and a `+` before the path if only
/// that one counts, such as `POST+/login@1767225600000`: no space in it.
impl fmt::Display for Pause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", in_a_word(&self.asked), self.until.millis())
    }
}

impl FromStr for Pause {
    type Err = BadPauses;

    fn from_str(text: &str) -> Result<Self, BadPauses> {
        let (asked, until) = text.rsplit_once('@').ok_or(BadPauses)?;
        let until = until.parse().map_err(|_| BadPauses)?;
        Ok(Self::new(of_a_word(asked)?, Deadline::from_millis(until)))
    }
}

/// Text that is not [`Pauses`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("pauses are `<path>@<milliseconds>`, with commas between them, or `none`")]
pub struct BadPauses;

/// All that nobody may ask an app for a while: the default is nothing.
///
/// Written as [`Pause`]s with commas between them, or `none`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Pauses(BTreeMap<Asked, Deadline>);

/// What stands for no pauses in text.
const NONE: &str = "none";

impl Pauses {
    /// No pauses: the default.
    pub const NONE: Self = Self(BTreeMap::new());

    /// The most there are of one app: with one more, the one that would end
    /// first ends.
    pub const MOST: usize = 64;

    /// The last moment at which one of them ends that is about a request of
    /// `method` for `target`, a path of the app and a query, if one is at
    /// `now`.
    #[must_use]
    pub fn until(&self, (method, target): (&str, &str), now: Deadline) -> Option<Deadline> {
        // Most apps have none, and then nothing is to be read.
        let _any = self.0.first_key_value()?;
        let target = Target::of(method, target);
        let about = self.at(now).filter(|(asked, _)| asked.has(&target));
        about.map(|(_, until)| until).max()
    }

    /// Those that have not ended at `now`.
    pub fn at(&self, now: Deadline) -> impl Iterator<Item = (&Asked, Deadline)> {
        let each = self.0.iter().map(|(asked, until)| (asked, *until));
        each.filter(move |(_, until)| now < *until)
    }

    /// Makes the change `pausing` says.
    pub fn change(&mut self, pausing: Pausing) {
        match pausing {
            Pausing::Also(Pause { asked, until }) => {
                let _before = self.0.insert(asked, until);
                self.trim();
            }
            Pausing::Lift(asked) => {
                let _ended = self.0.remove(&asked);
            }
            Pausing::Only(pauses) => *self = pauses,
        }
    }

    /// Ends the one that would end first, if they are one too many.
    fn trim(&mut self) {
        if self.0.len() <= Self::MOST {
            return;
        }
        let first = self.0.iter().min_by_key(|(_, until)| **until);
        let first = first.map(|(asked, _)| asked.clone());
        let _ended = first.and_then(|asked| self.0.remove(&asked));
    }
}

impl fmt::Display for Pauses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str(NONE);
        }
        let mut between = "";
        for (asked, until) in &self.0 {
            write!(f, "{between}{}", Pause::new(asked.clone(), *until))?;
            between = ",";
        }
        Ok(())
    }
}

impl FromStr for Pauses {
    type Err = BadPauses;

    fn from_str(text: &str) -> Result<Self, BadPauses> {
        if text == NONE {
            return Ok(Self::NONE);
        }
        let mut pauses = Self::NONE;
        for pause in text.split(',') {
            let Pause { asked, until } = pause.parse()?;
            if pauses.0.len() >= Self::MOST || pauses.0.insert(asked, until).is_some() {
                return Err(BadPauses);
            }
        }
        Ok(pauses)
    }
}

/// How what nobody may ask an app changes.
///
/// Written `paused:` and a [`Pause`], `unpaused:` and what is to be asked
/// again, or `pauses:` and [`Pauses`]: no space in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Pausing {
    /// This too, in place of a pause of the same.
    Also(Pause),
    /// It may be asked for this again. A pause of something else that is about
    /// it too goes on.
    Lift(Asked),
    /// These alone.
    Only(Pauses),
}

const ALSO: &str = "paused";
const LIFT: &str = "unpaused";
const ONLY: &str = "pauses";

impl fmt::Display for Pausing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Also(pause) => write!(f, "{ALSO}:{pause}"),
            Self::Lift(asked) => write!(f, "{LIFT}:{}", in_a_word(asked)),
            Self::Only(pauses) => write!(f, "{ONLY}:{pauses}"),
        }
    }
}

impl FromStr for Pausing {
    type Err = BadPauses;

    fn from_str(text: &str) -> Result<Self, BadPauses> {
        match text.split_once(':') {
            Some((ALSO, pause)) => pause.parse().map(Self::Also),
            Some((LIFT, asked)) => of_a_word(asked).map(Self::Lift),
            Some((ONLY, pauses)) => pauses.parse().map(Self::Only),
            Some(_) | None => Err(BadPauses),
        }
    }
}

impl Pausing {
    /// Appends its text, length prefixed.
    pub(in crate::command::install) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, self.to_string().as_bytes()).map_err(Error::too_large)
    }

    /// Reads what [`Pausing::encode`] wrote off the front of `reader`.
    pub(in crate::command::install) fn decode(
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        let text = crate::command::install::text(reader)?;
        text.parse().map_err(|_| DecodeError::Invalid)
    }
}

/// `asked` without a space.
fn in_a_word(asked: &Asked) -> String {
    asked.to_string().replace(' ', "+")
}

/// What [`in_a_word`] wrote.
fn of_a_word(word: &str) -> Result<Asked, BadPauses> {
    word.replace('+', " ").parse().map_err(|_| BadPauses)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadPauses, Deadline, Pause, Pauses, Pausing};

    fn at(millis: u64) -> Deadline {
        Deadline::from_millis(millis)
    }

    fn also(asked: &str, until: u64) -> Pausing {
        Pausing::Also(Pause::new(asked.parse().unwrap(), at(until)))
    }

    //= docs/apps.md#pause-an-app
    //# A pause ends by itself.
    #[test]
    fn one_ends_by_itself_and_of_two_about_the_same_the_last_counts() {
        let mut pauses = Pauses::default();
        let login = ("POST", "/login?next=/");
        assert_eq!(pauses.until(login, at(0)), None);
        pauses.change(also("POST /login", 100));
        assert_eq!(pauses.until(login, at(0)), Some(at(100)));
        assert_eq!(pauses.until(login, at(100).before()), Some(at(100)));
        assert_eq!(pauses.until(login, at(100)), None, "over");
        assert_eq!(pauses.until(("GET", "/login"), at(0)), None);
        pauses.change(also("/*", 50));
        assert_eq!(pauses.until(("GET", "/login"), at(0)), Some(at(50)));
        assert_eq!(pauses.until(("GET", "/"), at(0)), Some(at(50)));
        assert_eq!(pauses.until(login, at(0)), Some(at(100)));
        assert_eq!(pauses.at(at(50)).count(), 1);
    }

    #[test]
    fn the_same_is_paused_anew_and_lifted() {
        let mut pauses = Pauses::default();
        for until in [100, 70] {
            pauses.change(also("/a", until));
        }
        pauses.change(also("/b", 80));
        assert_eq!(pauses.to_string(), "/a@70,/b@80");
        pauses.change(Pausing::Lift("/c".parse().unwrap()));
        pauses.change(Pausing::Lift("/a".parse().unwrap()));
        assert_eq!(pauses.to_string(), "/b@80");
        pauses.change(Pausing::Only("POST+/c@5".parse().unwrap()));
        assert_eq!(pauses.to_string(), "POST+/c@5");
        pauses.change(Pausing::Only(Pauses::NONE));
        assert_eq!(pauses, Pauses::default());
    }

    //= docs/apps.md#pause-an-app
    //# With one more, the one that would end first ends.
    #[test]
    fn with_one_too_many_the_one_that_would_end_first_ends() {
        let most = u64::try_from(Pauses::MOST).unwrap();
        let mut pauses = Pauses::default();
        for number in 0..most {
            pauses.change(also(&format!("/{number}"), 1_000 - number));
        }
        assert_eq!(pauses.at(at(0)).count(), Pauses::MOST);
        let full = pauses.to_string();
        assert_eq!(full.parse(), Ok(pauses.clone()));
        assert_eq!(format!("{full},/more@9").parse::<Pauses>(), Err(BadPauses));
        pauses.change(also("/more", 5_000));
        assert_eq!(pauses.at(at(0)).count(), Pauses::MOST);
        let last = format!("/{}", most - 1);
        assert_eq!(pauses.until(("GET", &last), at(0)), None);
        assert_eq!(pauses.until(("GET", "/more"), at(0)), Some(at(5_000)));
    }

    #[test]
    fn they_read_as_they_show() {
        for text in ["none", "/*@7", "/a%2C%40%2B/:any/*@8,POST+/login@7"] {
            let pauses: Result<Pauses, _> = text.parse();
            assert_eq!(pauses.map(|read| read.to_string()), Ok(text.to_owned()));
        }
        for bad in ["", "/a", "/a@", "a@7", "/a@7,", "/a@7,/a@8", "/a@7 "] {
            assert_eq!(bad.parse::<Pauses>(), Err(BadPauses), "{bad:?}");
        }
    }

    #[test]
    fn a_change_reads_as_it_shows() {
        for text in ["paused:POST+/login@7", "unpaused:/*", "pauses:none"] {
            let pausing: Result<Pausing, _> = text.parse();
            assert_eq!(pausing.map(|read| read.to_string()), Ok(text.to_owned()));
        }
        for bad in [
            "",
            "paused",
            "paused:/a",
            "unpaused:a",
            "pauses:",
            "live:/a@7",
        ] {
            assert_eq!(bad.parse::<Pausing>(), Err(BadPauses), "{bad:?}");
        }
        let garbled = [1, 0, 0, 0, b'x'];
        assert!(Pausing::decode(&mut Reader::new(&garbled)).is_err());
    }
}
