//! What a job asks for, in full, and how its token says so.

use std::fmt;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_crypto::Derived;

use crate::word::{CANDIDATE, LIVE};

const CONTEXT: &str = "oleaph 2026-12 what a job asks for";
/// What an audience starts with, for whoever reads a token.
const PREFIX: &str = "oleaph:";

/// What a job asks to do with a version of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Right {
    /// Put it in the app's stand-in for the pull request with this number,
    /// which has data of its own.
    PullRequest(u64),
    /// Remove the app's stand-in for the pull request with this number, with
    /// its data. This is of no version.
    Closing(u64),
    /// Put it next to the live one, for a controller to make live.
    Candidate,
    /// Make it live.
    Live,
}

/// What the number of a pull request comes after.
const PULL_REQUEST: &str = "pr-";
const CLOSING: &str = "close-";

/// The text is no right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a right is written `live|candidate|pr-<number>|close-<number>`")]
#[non_exhaustive]
pub struct BadRight;

/// `live`, `candidate`, `pr-12` or `close-12`.
impl fmt::Display for Right {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PullRequest(number) => write!(f, "{PULL_REQUEST}{number}"),
            Self::Closing(number) => write!(f, "{CLOSING}{number}"),
            Self::Candidate => f.write_str(CANDIDATE),
            Self::Live => f.write_str(LIVE),
        }
    }
}

impl FromStr for Right {
    type Err = BadRight;

    fn from_str(text: &str) -> Result<Self, BadRight> {
        let of = |prefix| text.strip_prefix(prefix)?.parse().ok();
        let right = match text {
            CANDIDATE => Self::Candidate,
            LIVE => Self::Live,
            _ => {
                let closing = || of(CLOSING).map(Self::Closing);
                let numbered = of(PULL_REQUEST).map(Self::PullRequest).or_else(closing);
                numbered.ok_or(BadRight)?
            }
        };
        // Each is written in one way: no `pr-+12`.
        if right.to_string() == text {
            Ok(right)
        } else {
            Err(BadRight)
        }
    }
}

/// The number of a publisher, which a controller draws at random when they
/// register it.
///
/// The app and where it runs follow from it: no app has the same one, not
/// even the app of the same name on another cluster, which may have a
/// publisher for the same jobs. So a token given to one cluster is of no use
/// on the other. A job is told it beside its other settings, not by the node
/// it asks, which could name another cluster's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublisherId([u8; 16]);

impl PublisherId {
    /// The one with these bytes.
    #[must_use]
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The text is no publisher's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a publisher's number is 32 digits, 0 to 9 and a to f")]
#[non_exhaustive]
pub struct BadPublisherId;

impl fmt::Display for PublisherId {
    /// Its bytes in lowercase hexadecimal.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for PublisherId {
    type Err = BadPublisherId;

    fn from_str(text: &str) -> Result<Self, BadPublisherId> {
        // `from_str_radix` takes a sign and capitals too.
        u128::from_str_radix(text, 16)
            .map(|number| Self(number.to_be_bytes()))
            .ok()
            .filter(|id| id.to_string() == text)
            .ok_or(BadPublisherId)
    }
}

/// What a version of an app is made of, by its hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Contents {
    body: [u8; 32],
    files: [u8; 32],
}

impl Contents {
    /// The app with the hash `body`, with the files whose list has the hash
    /// `files`.
    #[must_use]
    pub const fn new(body: [u8; 32], files: [u8; 32]) -> Self {
        Self { body, files }
    }

    /// Those of no version, which is what a job names that asks for something
    /// else.
    pub const NONE: Self = Self::new([0; 32], [0; 32]);

    /// The hash of the app.
    #[must_use]
    pub const fn body(&self) -> &[u8; 32] {
        &self.body
    }

    /// The hash of the list of its files.
    #[must_use]
    pub const fn files(&self) -> &[u8; 32] {
        &self.files
    }
}

/// All that a job asks for. Its token's audience is the hash of this, so
/// whoever takes the token can ask for the very same and no more.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ask {
    publisher: PublisherId,
    right: Right,
    contents: Contents,
    turn: u64,
    plan: String,
}

impl Ask {
    /// To do what `right` says with a version of the publisher's app, after
    /// `turn` changes of the live version and no more.
    #[must_use]
    pub const fn new(publisher: PublisherId, right: Right, contents: Contents, turn: u64) -> Self {
        Self {
            publisher,
            right,
            contents,
            turn,
            plan: String::new(),
        }
    }

    /// The same, by steps that `plan` tells: some people get the version before
    /// everybody does.
    #[must_use]
    pub fn by(self, plan: String) -> Self {
        Self { plan, ..self }
    }

    /// The publisher it asks as.
    #[must_use]
    pub const fn publisher(&self) -> PublisherId {
        self.publisher
    }

    /// What it asks to do.
    #[must_use]
    pub const fn right(&self) -> Right {
        self.right
    }

    /// The version it asks it for.
    #[must_use]
    pub const fn contents(&self) -> &Contents {
        &self.contents
    }

    /// After how many changes of the live version it is to come.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// Whether it is to make a version live, and comes too late now that the
    /// live version has changed `turn` times: another came first.
    #[must_use]
    pub fn is_overtaken(&self, turn: u64) -> bool {
        self.right == Right::Live && self.turn != turn
    }

    /// By which steps: none, as text, for a version that everybody gets at
    /// once.
    #[must_use]
    pub fn plan(&self) -> &str {
        &self.plan
    }

    /// The audience that a job has its service put in the token for this.
    #[must_use]
    pub fn audience(&self) -> String {
        let (tag, number) = match self.right {
            Right::PullRequest(number) => (0_u8, number),
            Right::Candidate => (1, 0),
            Right::Live => (2, 0),
            Right::Closing(number) => (3, number),
        };
        // Each part but the last has a length of its own, so no two asks read
        // alike.
        let hash = Derived::from_context(CONTEXT).hash([
            &self.publisher.0,
            &[tag],
            &number.to_le_bytes(),
            &self.contents.body,
            &self.contents.files,
            &self.turn.to_le_bytes(),
            self.plan.as_bytes(),
        ]);
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(hash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_audience_is_of_all_that_is_asked() {
        let (here, there) = (PublisherId::new([1; 16]), PublisherId::new([2; 16]));
        let contents = Contents::new([3; 32], [4; 32]);
        let ask = Ask::new(here, Right::Live, contents, 7);
        assert_eq!((ask.publisher(), ask.right()), (here, Right::Live));
        assert_eq!((ask.contents(), ask.turn()), (&contents, 7));
        let slowly = |plan: &str| ask.clone().by(plan.to_owned());
        assert_eq!((ask.plan(), slowly("5% 1h").plan()), ("", "5% 1h"));
        assert_eq!((contents.body(), contents.files()), (&[3; 32], &[4; 32]));
        assert_eq!(here.as_bytes(), &[1; 16]);

        let asks = [
            slowly("5% 1h"),
            slowly("5% 2h"),
            ask.clone(),
            Ask::new(there, Right::Live, contents, 7),
            Ask::new(here, Right::Candidate, contents, 7),
            Ask::new(here, Right::PullRequest(0), contents, 7),
            Ask::new(here, Right::PullRequest(1), contents, 7),
            Ask::new(here, Right::Closing(1), contents, 7),
            Ask::new(here, Right::Live, Contents::new([5; 32], [4; 32]), 7),
            Ask::new(here, Right::Live, Contents::new([3; 32], [5; 32]), 7),
            Ask::new(here, Right::Live, contents, 8),
        ];
        let audiences: std::collections::BTreeSet<String> =
            asks.iter().map(Ask::audience).collect();
        assert_eq!(audiences.len(), asks.len());
    }

    #[test]
    fn only_a_version_to_make_live_is_overtaken() {
        let of = |right| {
            Ask::new(
                PublisherId::new([1; 16]),
                right,
                Contents::new([3; 32], [4; 32]),
                7,
            )
        };
        assert!(of(Right::Live).is_overtaken(8), "another came first");
        assert!(!of(Right::Live).is_overtaken(7), "none did");
        assert!(!of(Right::Candidate).is_overtaken(8), "it waits anyway");
    }

    #[test]
    fn a_right_reads_as_it_is_written() {
        for (right, text) in [
            (Right::Live, "live"),
            (Right::Candidate, "candidate"),
            (Right::PullRequest(12), "pr-12"),
            (Right::Closing(0), "close-0"),
        ] {
            assert_eq!(right.to_string(), text);
            assert_eq!(text.parse(), Ok(right));
        }
        for bad in ["", "pr", "pr-", "pr-+1", "pr-01", "close-x", "Live"] {
            assert_eq!(bad.parse::<Right>(), Err(BadRight), "{bad}");
        }
    }

    #[test]
    fn a_publishers_number_has_one_spelling() {
        let mut bytes = [0; 16];
        bytes[15] = 0xAB;
        let text = "000000000000000000000000000000ab";
        assert_eq!(PublisherId::new(bytes).to_string(), text);
        assert_eq!(text.parse(), Ok(PublisherId::new(bytes)));
        for bad in [
            "",
            "ab",
            &text.to_uppercase(),
            &text.replacen('0', "", 1),
            &text.replacen('0', "+", 1),
        ] {
            assert_eq!(bad.parse::<PublisherId>(), Err(BadPublisherId), "{bad}");
        }
    }

    /// Tools of other languages make the same one.
    #[test]
    fn an_audience_stays_what_it_is() {
        let contents = Contents::new([3; 32], [4; 32]);
        let ask = Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 7);
        assert_eq!(
            ask.audience(),
            "oleaph:UMRaJztUx8sUR1XeRbNST63xnN_xRm4uo5q8BLMh8R4"
        );
    }
}
