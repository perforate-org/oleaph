//! What a call across shards was answered by the web.

use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Answers, Deadline, TxnId};

use crate::replica::pieces::{Handed, Piece};
use crate::replica::rules::apps::unfinished::{put_txn, read_txn};

/// How long after an answer nobody lets go of the keys of the call that it is
/// for: whoever runs that has them still, and two that want what the other holds
/// are in each other's way no longer.
pub(super) const GRACE: Duration = Duration::from_secs(10);

/// What a call was answered, and what holds its keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hearing {
    answers: Answers,
    /// Until when it may ask for more.
    until: Deadline,
    /// Until when nobody lets go of its keys.
    held: Deadline,
    txn: Option<TxnId>,
    handed: Handed,
}

impl Hearing {
    /// That a call was answered so by `now`. It may ask for more until `until`, and
    /// `txn` holds its keys, if anything does.
    pub(super) fn new(
        answers: Answers,
        (until, now): (Deadline, Deadline),
        txn: Option<TxnId>,
    ) -> Self {
        Self {
            answers,
            until,
            held: now.after(GRACE),
            txn,
            handed: Handed::default(),
        }
    }

    /// What it was answered.
    pub(super) const fn answers(&self) -> &Answers {
        &self.answers
    }

    /// Until when it may ask for more.
    pub(super) const fn until(&self) -> Deadline {
        self.until
    }

    /// Whether `txn` held its keys as the answer came.
    pub(super) fn is_of(&self, txn: TxnId) -> bool {
        self.txn == Some(txn)
    }

    /// Whether nobody lets go of its keys at `now`.
    pub(super) fn holds_at(&self, now: Deadline) -> bool {
        now < self.held
    }

    /// What held its keys as the answer came, if anything did, and until when nobody
    /// lets go of them.
    pub(super) fn holder(&self) -> Option<(TxnId, Deadline)> {
        Some((self.txn?, self.held))
    }

    /// How many bytes it takes.
    pub(super) fn size(&self) -> usize {
        self.content().len()
    }

    /// Its chunk, for a checkpoint.
    pub(super) fn cut(&mut self) -> Piece {
        let mut handed = self.handed;
        let piece = handed.cut(|| self.content());
        self.handed = handed;
        piece
    }

    /// `until u64 | held u64 | 0, or 1 and the transaction | the answers`.
    fn content(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&self.until.nanos().to_le_bytes());
        bytes.extend_from_slice(&self.held.nanos().to_le_bytes());
        put_txn(&mut bytes, self.txn);
        // None that came to a shard is too long to write.
        let _answers = Answers::put(Some(&self.answers), &mut bytes);
        bytes
    }

    /// Reads what [`Hearing::content`] wrote, all of `content`.
    pub(super) fn read(content: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(content);
        let until = Deadline::from_nanos(reader.read()?);
        let held = Deadline::from_nanos(reader.read()?);
        let txn = read_txn(&mut reader)?;
        let answers = Answers::read(&mut reader)?.ok_or(DecodeError::Invalid)?;
        reader.finish()?;
        Ok(Self {
            answers,
            until,
            held,
            txn,
            handed: Handed::default(),
        })
    }
}
