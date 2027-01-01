//! What one transaction tells, all at once.

use std::collections::BTreeSet;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::run::graph::Notice;

/// The notices of one transaction, and who gave them: what a committee hands
/// on to those who listen, as one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bulletin {
    /// The process, as clients call a connection.
    process: u32,
    notices: Vec<Notice>,
}

impl Bulletin {
    /// That `process` gives `notices`, in their order and the same only once;
    /// none if there are none.
    #[must_use]
    pub fn new(process: u32, mut notices: Vec<Notice>) -> Option<Self> {
        let mut told = BTreeSet::new();
        notices.retain(|notice| told.insert(notice.clone()));
        (!notices.is_empty()).then_some(Self { process, notices })
    }

    /// Who gave them, and what they are.
    #[must_use]
    pub fn into_parts(self) -> (u32, Vec<Notice>) {
        (self.process, self.notices)
    }

    /// It as bytes.
    ///
    /// # Errors
    ///
    /// When it is longer than bytes can say.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut notices = Vec::new();
        for notice in &self.notices {
            notice.encode(&mut notices)?;
        }
        let mut out = self.process.to_le_bytes().to_vec();
        put_bytes(&mut out, &notices)?;
        Ok(out)
    }

    /// What [`Self::encode`] made `bytes` of.
    ///
    /// # Errors
    ///
    /// [`DecodeError`], when nothing did.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let process = reader.read()?;
        let mut rest = Reader::new(reader.bytes()?);
        reader.finish()?;
        let mut notices = Vec::new();
        while rest.remaining() > 0 {
            notices.push(Notice::decode(&mut rest)?);
        }
        let given = notices.len();
        Self::new(process, notices)
            .filter(|read| read.notices.len() == given)
            .ok_or(DecodeError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::{any, proptest};

    use super::{Bulletin, Notice};

    fn notice(payload: &str) -> Notice {
        Notice::new("a".to_owned(), payload.to_owned()).unwrap()
    }

    #[test]
    fn the_same_is_told_once_and_nothing_is_no_bulletin() {
        let all = ["x", "y", "x"].map(notice).to_vec();
        let (process, notices) = Bulletin::new(7, all).unwrap().into_parts();
        assert_eq!((process, notices), (7, vec![notice("x"), notice("y")]));
        assert_eq!(Bulletin::new(7, Vec::new()), None);
    }

    #[test]
    fn what_says_nothing_or_the_same_twice_is_none() {
        let empty = [&7_u32.to_le_bytes()[..], &0_u32.to_le_bytes()].concat();
        assert!(Bulletin::decode(&empty).is_err());
        let twice = Bulletin {
            process: 7,
            notices: vec![notice("x"), notice("x")],
        };
        assert!(Bulletin::decode(&twice.encode().unwrap()).is_err());
    }

    proptest! {
        #[test]
        fn a_bulletin_is_read_as_it_was(process: u32, payloads in vec("[a-c]{0,2}", 1..5)) {
            let notices = payloads.iter().map(|payload| notice(payload)).collect();
            let bulletin = Bulletin::new(process, notices).unwrap();
            let bytes = bulletin.encode().unwrap();
            assert_eq!(Bulletin::decode(&bytes), Ok(bulletin));
            assert!(Bulletin::decode(&[&bytes[..], &[0]].concat()).is_err());
        }

        #[test]
        fn whatever_comes_is_read_or_not(bytes in vec(any::<u8>(), 0..40)) {
            let _read = Bulletin::decode(&bytes);
        }
    }
}
