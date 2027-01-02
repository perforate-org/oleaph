//! The password that an operator makes for a client of Redis.

use std::io;

use oleaph_meta::SpaceName;
use oleaph_passes::{Password, access};

use crate::args::{UsageError, read};

/// A password that is to be made, and what the line of its digest says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    name: String,
    space: SpaceName,
    /// What it lets one do, in the word of the line.
    may: String,
}

impl Listing {
    /// Reads the arguments after `redis-password`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let mut next = |after| args.next().ok_or(UsageError::Missing(after));
        let name = next("redis-password")?;
        let space = next("redis-password <name>")?;
        let may = next("redis-password <name> <space>")?;
        let whole = |text: &str| {
            let is_word = !text.is_empty() && !text.contains(char::is_whitespace);
            // A line that starts so says nothing.
            (is_word && !text.starts_with('#')).then(|| text.to_owned())
        };
        let listing = Self {
            name: read("redis-password", &name, whole)?,
            space: read("redis-password", &space, |text| text.parse().ok())?,
            may: read("redis-password", &may, |text| {
                access(text).map(|_known| text.to_owned())
            })?,
        };
        args.next()
            .map_or(Ok(listing), |extra| Err(UsageError::Option(extra)))
    }

    /// Makes it: the password, and below it the line for the file of
    /// `--redis-passwords`.
    ///
    /// # Errors
    ///
    /// When the system has no randomness to give.
    pub fn made(&self) -> io::Result<String> {
        let Self { name, space, may } = self;
        let password = Password::random()?;
        let text = password.text().unwrap_or_default();
        Ok(format!(
            "{text}\n{name} {space} {may} {}",
            password.digest()
        ))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_passes::{Password, Passwords};

    use crate::args::{Invocation, UsageError, parse};

    fn told(line: &str) -> Result<Invocation, UsageError> {
        parse(line.split(' ').map(str::to_owned))
    }

    #[test]
    fn a_password_is_made_with_the_line_that_lets_it_in() {
        let Ok(Invocation::RedisPassword(listing)) = told("redis-password shop notes read") else {
            panic!("parses");
        };
        let made = listing.made().unwrap();
        let (text, line) = made.split_once('\n').unwrap();
        assert_eq!(text.len(), 43);
        let digest = Password::from(text.as_bytes().to_vec()).digest();
        assert_eq!(line, format!("shop notes read {digest}"));
        let passwords: Passwords = line.parse().unwrap();
        assert!(passwords.is_of(&digest, "shop"));
        assert_ne!(listing.made().unwrap(), made);
    }

    #[test]
    fn what_would_make_no_line_is_refused() {
        for (line, missing) in [
            ("redis-password", "redis-password"),
            ("redis-password a", "redis-password <name>"),
            ("redis-password a b", "redis-password <name> <space>"),
        ] {
            assert_eq!(told(line), Err(UsageError::Missing(missing)));
        }
        for wrong in [
            "a b all",
            "#a b read",
            "a\tb b read",
            " b read",
            "a B! read",
        ] {
            let refused = told(&format!("redis-password {wrong}"));
            assert!(matches!(refused, Err(UsageError::Value { .. })), "{wrong}");
        }
        let extra = Err(UsageError::Option("c".to_owned()));
        assert_eq!(told("redis-password a b read c"), extra);
    }
}
