//! How often each of those who use an app may ask it for something, and how much
//! fuel the answers may burn, as its author says.
//!
//! An app says its [`Rules`] in text:
//!
//! ```text
//! rules:   rule {"\n" rule}
//! rule:    <most> " " <milliseconds> " " <each> " " <asked>
//! most:    <times> | <fuel> "fuel"
//! each:    "address" | "caller"
//! asked:   [<method> " "] <path>
//! ```
//!
//! ```
//! use oleaph_rates::Rules;
//!
//! let rules = Rules::read("10 60000 address POST /login");
//! assert_eq!(rules.of("POST", "/login?next=/").count(), 1);
//! assert_eq!(rules.of("GET", "/login").count(), 0);
//! ```

mod asked;

use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

pub use asked::{Asked, Target};

/// The rules that an app may have.
const MOST: usize = 64;
/// The bytes that one may be long, and what one is about too.
const LONGEST: usize = 1 << 10;
/// The longest time that one counts for.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Whom a [`Rule`] counts for each by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "whoever counts has to know each")]
pub enum Each {
    /// An address, or a network, that requests come from.
    Address,
    /// Whoever signed a request: its address where nobody did.
    Caller,
}

impl Each {
    const fn name(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Caller => "caller",
        }
    }
}

/// How much a [`Rule`] lets each have in its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "whoever counts has to know each")]
pub enum Most {
    /// So many answers.
    Times(NonZeroU32),
    /// Answers that burn so much fuel. How much one burns is known once it is
    /// there, so each may ask while some is left.
    Fuel(NonZeroU64),
}

/// What says that a [`Most`] is one of fuel.
const FUEL: &str = "fuel";

impl FromStr for Most {
    type Err = Unread;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let most = text.strip_suffix(FUEL).map_or_else(
            || text.parse().map(Self::Times),
            |fuel| fuel.parse().map(Self::Fuel),
        );
        most.map_err(|_| Unread)
    }
}

impl fmt::Display for Most {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Times(times) => write!(f, "{times}"),
            Self::Fuel(fuel) => write!(f, "{fuel}{FUEL}"),
        }
    }
}

/// How often each may ask for something.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rule {
    most: Most,
    per: Duration,
    each: Each,
    asked: Asked,
}

/// Text that says no [`Rule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unread;

impl Rule {
    /// How much: all of it at once after a rest, and as much in
    /// [`Self::per`] for good.
    #[must_use]
    pub const fn most(&self) -> Most {
        self.most
    }

    /// See [`Self::most`].
    #[must_use]
    pub const fn per(&self) -> Duration {
        self.per
    }

    /// Whom it counts for.
    #[must_use]
    pub const fn each(&self) -> Each {
        self.each
    }

    /// Whether it counts a request for `target`.
    fn has(&self, target: &Target) -> bool {
        self.asked.has(target)
    }
}

impl FromStr for Rule {
    type Err = Unread;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() > LONGEST {
            return Err(Unread);
        }
        let mut parts = text.splitn(4, ' ');
        let mut next = || parts.next().ok_or(Unread);
        let most = next()?.parse()?;
        let per = Duration::from_millis(next()?.parse().map_err(|_| Unread)?);
        let each = next()?;
        let each = [Each::Address, Each::Caller]
            .into_iter()
            .find(|one| one.name() == each);
        if per.is_zero() || per > DAY {
            return Err(Unread);
        }
        Ok(Self {
            most,
            per,
            each: each.ok_or(Unread)?,
            asked: next()?.parse()?,
        })
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (most, per, each) = (self.most, self.per.as_millis(), self.each.name());
        write!(f, "{most} {per} {each} {}", self.asked)
    }
}

/// The rules of an app: none unless it says some.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third way")]
pub enum Rules {
    /// These.
    Said(Arc<[Rule]>),
    /// It says some that cannot be read. What it means to keep out must not
    /// come in for that, so nobody does.
    Unreadable,
}

impl Default for Rules {
    fn default() -> Self {
        Self::Said(Arc::default())
    }
}

impl Rules {
    /// Those that `text` says, a line each.
    #[must_use]
    pub fn read(text: &str) -> Self {
        // One more than there may be shows that there are too many.
        let lines = text.lines().take(MOST.saturating_add(1));
        let rules: Result<Arc<[Rule]>, _> = lines.map(str::parse).collect();
        match rules {
            Ok(rules) if rules.len() <= MOST => Self::Said(rules),
            Ok(_) | Err(Unread) => Self::Unreadable,
        }
    }

    /// All of them, if they can be read.
    #[must_use]
    pub fn all(&self) -> Option<&[Rule]> {
        match self {
            Self::Said(rules) => Some(rules),
            Self::Unreadable => None,
        }
    }

    /// Those for a request of `method` for `target`, a path of the app and a
    /// query.
    pub fn of(&self, method: &str, target: &str) -> impl Iterator<Item = &Rule> {
        let rules = self.all().unwrap_or_default();
        // Most apps have none, and then nothing is to be read.
        let target = (!rules.is_empty()).then(|| Target::of(method, target));
        rules.iter().filter(move |rule| {
            let target = target.as_ref();
            target.is_some_and(|target| rule.has(target))
        })
    }
}

impl fmt::Display for Rules {
    /// As [`Rules::read`] reads them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Said(rules) => rules.iter().try_for_each(|rule| writeln!(f, "{rule}")),
            // It is no rule.
            Self::Unreadable => f.write_str("unreadable"),
        }
    }
}

#[cfg(test)]
mod tests;
