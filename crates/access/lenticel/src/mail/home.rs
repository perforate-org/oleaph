//! Where it is told how a mail ended.

use oleaph_storage::{Fetched, MailId, Mailed};
use serde::{Deserialize, Serialize};

/// What the line of a mail in the mailbox is derived from, if the mail comes
/// from another space.
const LINE: &str = "oleaph 2026-12 line of another space's mails";

/// Where it is told how a job ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Home {
    /// To the shard of this key in the mailbox's space: to none, if the key
    /// is empty.
    Here(Vec<u8>),
    /// To another space.
    Abroad(Address),
}

/// Where another space is told how a mail of its apps ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Address {
    space: String,
    /// The mail, as that space numbers it.
    mail: [u8; MailId::LEN],
    /// The key whose shard awaits it.
    key: Vec<u8>,
}

impl Address {
    /// To the shard of `space` that holds `key`, about its mail `id`.
    pub(crate) fn new(space: &str, id: MailId, key: Vec<u8>) -> Self {
        Self {
            space: space.to_owned(),
            mail: id.into(),
            key,
        }
    }

    /// The mail as the mailbox numbers it: other than those of any other
    /// space, whatever numbers its members make up.
    pub(crate) fn number(&self) -> MailId {
        let mut named = self.mail;
        let (line, _number) = named.split_at_mut(16);
        let mut of = line.to_vec();
        of.extend_from_slice(self.space.as_bytes());
        let hash = blake3::derive_key(LINE, &of);
        for (byte, hashed) in line.iter_mut().zip(hash) {
            *byte = hashed;
        }
        MailId::from(named)
    }

    /// That `came` of it, if it goes to `space`.
    pub(crate) fn tells(self, space: &str, came: Fetched) -> Option<Mailed> {
        (self.space == space).then(|| Mailed::new(self.mail.into(), self.key, came))
    }
}

impl Home {
    /// How many bytes it takes.
    pub(crate) const fn size(&self) -> usize {
        match self {
            Self::Here(key) | Self::Abroad(Address { key, .. }) => key.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{MailId, Mailed, Unanswered};

    use super::Address;

    #[test]
    fn mails_of_two_spaces_with_one_number_are_two() {
        let id = |line: u8, number: u64| {
            let mut bytes = [line; MailId::LEN];
            bytes[16..].copy_from_slice(&number.to_be_bytes());
            MailId::from(bytes)
        };
        let numbered = |space, mail| Address::new(space, mail, Vec::new()).number();
        let one = numbered("ledger", id(1, 7));
        assert_eq!(one, numbered("ledger", id(1, 7)));
        assert_eq!(one.number(), 7, "as it is in its line");
        assert_eq!(one.line(), numbered("ledger", id(1, 8)).line());
        for other in [
            id(1, 7),
            numbered("ledgers", id(1, 7)),
            numbered("ledger", id(2, 7)),
        ] {
            assert_ne!(one.line(), other.line());
        }
    }

    #[test]
    fn a_space_is_told_of_its_own_mails_alone() {
        let id = MailId::from([3; MailId::LEN]);
        let to = Address::new("ledger", id, b"k".to_vec());
        let came = || Err(Unanswered::Expired);
        assert_eq!(to.clone().tells("market", came()), None);
        let mailed = Mailed::new(id, b"k".to_vec(), came());
        assert_eq!(to.tells("ledger", came()), Some(mailed));
    }
}
