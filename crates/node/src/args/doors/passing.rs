//! The pass that a key's holder hands to a client of `PostgreSQL` or Redis.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use oleaph_crypto::{Chain, KeyPurpose};
use oleaph_join::secret::SecretFile;
use oleaph_meta::SpaceName;
use oleaph_passes::{MOST_AHEAD, Pass};
use oleaph_storage::Deadline;

use crate::args::{UsageError, read};

/// How long a pass is good for unless told.
const USUAL: Duration = Duration::from_secs(60 * 60);

/// The option that says how long it is good for.
const LENGTH: &str = "--for";

/// A pass that is to be signed, with the caller key of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passing {
    dir: PathBuf,
    database: SpaceName,
    length: Duration,
}

impl Passing {
    /// Reads the arguments after `pass`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let dir = args.next().ok_or(UsageError::Missing("pass"))?.into();
        let database = args.next().ok_or(UsageError::Missing("pass <dir>"))?;
        let mut passing = Self {
            dir,
            database: read("pass", &database, |text| text.parse().ok())?,
            length: USUAL,
        };
        while let Some(option) = args.next() {
            if option != LENGTH {
                return Err(UsageError::Option(option));
            }
            let told = args.next().ok_or(UsageError::Missing(LENGTH))?;
            passing.length = read(LENGTH, &told, |text| length(text, MOST_AHEAD))?;
        }
        Ok(passing)
    }

    /// Signs it: the text that a client gives as its password.
    ///
    /// # Errors
    ///
    /// When the secret of the directory cannot be read or written.
    pub fn sign(&self) -> io::Result<String> {
        let (secret, _) = SecretFile::of_node(&self.dir).load_or_create()?;
        let key = secret.signing_key(KeyPurpose::Caller);
        let chain = Chain::direct(key.verifying_key());
        let expiry = Deadline::of(SystemTime::now()).after(self.length);
        Pass::sign((chain, &key), &self.database.to_string(), expiry)?.text()
    }
}

/// A time such as `15m`, `12h` or `7d`, no longer than `most`.
pub(crate) fn length(text: &str, most: Duration) -> Option<Duration> {
    let (count, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let unit = match unit {
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return None,
    };
    let seconds = count.parse::<u64>().ok()?.checked_mul(unit)?;
    let length = Duration::from_secs(seconds);
    (!length.is_zero() && length <= most).then_some(length)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{MOST_AHEAD, Passing, UsageError, length};

    fn parse(line: &str) -> Result<Passing, UsageError> {
        Passing::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn a_pass_is_for_a_database_and_a_while() {
        let minutes = |count: u64| Duration::from_secs(count * 60);
        let usual = parse("dir notes").unwrap();
        assert_eq!(usual, parse("dir notes --for 1h").unwrap());
        assert_eq!(usual.length, minutes(60));
        assert_ne!(usual, parse("dir other").unwrap());
        for (told, long) in [
            ("1m", Some(minutes(1))),
            ("36h", Some(minutes(36 * 60))),
            ("7d", Some(minutes(7 * 24 * 60))),
            ("8d", None),
            ("0m", None),
            ("m", None),
            ("", None),
            ("15", None),
            ("15s", None),
            ("-1h", None),
            ("1\u{6642}", None),
            ("18446744073709551615d", None),
        ] {
            assert_eq!(length(told, MOST_AHEAD), long, "{told}");
        }
    }

    #[test]
    fn what_is_missing_or_too_much_is_told() {
        assert_eq!(parse(""), Err(UsageError::Missing("pass")));
        assert_eq!(parse("dir"), Err(UsageError::Missing("pass <dir>")));
        assert_eq!(parse("dir a --for"), Err(UsageError::Missing("--for")));
        let more = Err(UsageError::Option("b".to_owned()));
        assert_eq!(parse("dir a b"), more);
        for wrong in ["dir /", "dir a --for 1y"] {
            let refused = parse(wrong);
            assert!(matches!(refused, Err(UsageError::Value { .. })), "{wrong}");
        }
    }
}
