//! What is asked of a space's publishers, as a line of the console or a
//! command line names it.

use std::io;

use oleaph_jobs::PublisherId;
use oleaph_meta::{Enrolling, Enrolment};

/// What is asked of a space's publishers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Publishing {
    /// Who they are.
    List,
    /// One more, which is to get a number.
    Add(Enrolment),
    /// That the one with this number is one no more.
    Remove(PublisherId),
}

impl Publishing {
    /// What `words` ask: nothing to list them, `add <app> <publisher>` or
    /// `remove <number>`.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        match words {
            [] => Some(Self::List),
            ["add", enrolment @ ..] => enrolment.join(" ").parse().ok().map(Self::Add),
            ["remove", id] => id.parse().ok().map(Self::Remove),
            _ => None,
        }
    }

    /// This, for the meta shard to do, with a number drawn at random for one
    /// more.
    ///
    /// # Errors
    ///
    /// When the machine has no random bytes.
    pub fn numbered(self) -> io::Result<Enrolling> {
        Ok(match self {
            Self::List => Enrolling::List,
            Self::Add(enrolment) => {
                let mut id = [0; 16];
                getrandom::fill(&mut id).map_err(io::Error::other)?;
                Enrolling::Add(PublisherId::new(id), enrolment)
            }
            Self::Remove(id) => Enrolling::Remove(id),
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_meta::Enrolling;

    use super::Publishing;

    /// What `line` asks.
    fn asked(line: &str) -> Option<Publishing> {
        Publishing::parse(&line.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn a_line_lists_adds_and_removes_publishers() {
        let shop = "shop github https://token.actions.githubusercontent.com 1 2 a.yml live tags";
        assert_eq!(asked(""), Some(Publishing::List));
        assert_eq!(
            asked(&format!("add {shop}")),
            Some(Publishing::Add(shop.parse().unwrap()))
        );
        let id = "0123456789abcdef".repeat(2);
        assert_eq!(
            asked(&format!("remove {id}")),
            Some(Publishing::Remove(id.parse().unwrap()))
        );
        for wrong in ["add", "add shop", "remove", "remove 1", "list"] {
            assert_eq!(asked(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn each_publisher_gets_a_number_of_its_own() {
        let shop = "shop github https://token.actions.githubusercontent.com 1 2 a.yml live tags";
        let number = || {
            let added = Publishing::Add(shop.parse().unwrap()).numbered().unwrap();
            let Enrolling::Add(id, enrolment) = added else {
                panic!("{added:?}");
            };
            assert_eq!(enrolment.to_string(), shop);
            id
        };
        assert_ne!(number(), number());
    }
}
