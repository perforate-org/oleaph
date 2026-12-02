//! The state of one shard: its keys, and what it is.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Command, KvState, Noted, Outcome, Version};

use crate::shard::{Halves, Shard, Split};

/// What applying an entry to a shard did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// A command applied, or aborted, as [`KvState::apply`] decided.
    Data(Outcome),
    /// The shard split: it is now the left half, and the right half is a
    /// new shard.
    Split(Halves),
    /// The entry does not fit the shard as it is now: a command touches a
    /// key outside its span, or a split names another epoch or a key not
    /// strictly inside it. Nothing changed; this is the shard as it is, for
    /// the sender to route again.
    Misrouted(Shard),
    /// A split found a transaction across shards prepared and not decided
    /// yet, whose keys could straddle the halves. Nothing changed; the
    /// split may apply once the transaction is decided.
    Locked,
}

/// Why a split did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsplit {
    /// It does not fit the shard as it is now, see [`Shard::split`].
    Misfit(Shard),
    /// A transaction across shards is prepared and not decided yet.
    Locked,
}

impl From<Unsplit> for Applied {
    fn from(unsplit: Unsplit) -> Self {
        match unsplit {
            Unsplit::Misfit(shard) => Self::Misrouted(shard),
            Unsplit::Locked => Self::Locked,
        }
    }
}

/// One shard's state: the [`Shard`] it is and the [`KvState`] of its
/// keys.
///
/// Like a key-value state, it changes only by applying entries in order,
/// and every replica that applies the same entries holds the same state.
/// The span is checked as each entry applies, not as it is proposed, so a
/// command that was routed before a split and applies after it is
/// refused alike everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardState {
    shard: Shard,
    kv: KvState,
}

impl Default for ShardState {
    fn default() -> Self {
        Self::new(Shard::first(), KvState::default())
    }
}

impl ShardState {
    /// The shard `shard` holding `kv`.
    #[must_use]
    pub const fn new(shard: Shard, kv: KvState) -> Self {
        Self { shard, kv }
    }

    /// What the shard is.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// Its keys.
    #[must_use]
    pub const fn kv(&self) -> &KvState {
        &self.kv
    }

    /// Applies `command` at `version`, which must be above the state's
    /// version, if everything it touches is in the shard's span.
    pub fn apply(&mut self, version: Version, command: Command) -> Applied {
        self.apply_noting(version, command, |_| {})
    }

    /// Applies `command` as [`ShardState::apply`] does, telling `noted` of
    /// every key whose versions it changes, as
    /// [`KvState::apply_noting`] does.
    pub fn apply_noting(
        &mut self,
        version: Version,
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Applied {
        if !command.fits(self.shard.namespace(), self.shard.span()) {
            return Applied::Misrouted(self.shard.clone());
        }
        Applied::Data(self.kv.apply_noting(version, command, noted))
    }

    /// Splits the shard as `split` asks: this state keeps the left half
    /// and the right half comes back, at the same version.
    ///
    /// # Errors
    ///
    /// When the split does not apply to this shard as it is now, see
    /// [`Shard::split`], or a transaction across shards is prepared here.
    /// Nothing changes.
    pub fn split(&mut self, split: &Split) -> Result<(Halves, Self), Unsplit> {
        let Some(halves) = self.shard.split(split) else {
            return Err(Unsplit::Misfit(self.shard.clone()));
        };
        if self.kv.is_locked() {
            return Err(Unsplit::Locked);
        }
        let right = self.kv.split_off(split.at());
        self.shard = halves.left().clone();
        let right = Self::new(halves.right().clone(), right);
        Ok((halves, right))
    }

    /// Writes the state as `shard | kv`, as [`Shard::encode`] and
    /// [`KvState::encode`] write them.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.shard.encode(out)?;
        self.kv.encode(out)
    }

    /// Reads a state written by [`ShardState::encode`] off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// As [`Shard::decode`] and [`KvState::decode`], and
    /// [`DecodeError::Invalid`] when a key, or a prepared transaction's
    /// part, lies outside the span.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = Shard::decode(reader)?;
        let kv = KvState::decode(reader)?;
        if !kv.fits(shard.span()) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self::new(shard, kv))
    }

    /// Writes all of the state but its keys: `shard | kv head`, as
    /// [`Shard::encode`] and [`KvState::encode_head`] write them. The keys
    /// go in [`KvState::chunks`] of [`ShardState::kv`].
    ///
    /// # Errors
    ///
    /// When `out` fails or a lock is too long for its prefix.
    pub fn encode_head(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.shard.encode(out)?;
        self.kv.encode_head(out)
    }

    /// Puts a state back together from its head, as
    /// [`ShardState::encode_head`] wrote it, and its chunks in order, as
    /// [`KvState::assemble`] takes them.
    ///
    /// # Errors
    ///
    /// As [`KvState::assemble`], and [`DecodeError::Invalid`] when a key,
    /// or a prepared transaction's part, lies outside the span.
    pub fn assemble<'r>(
        head: &mut Reader<'_>,
        chunks: impl IntoIterator<Item = Reader<'r>>,
    ) -> Result<Self, DecodeError> {
        let shard = Shard::decode(head)?;
        let kv = KvState::assemble(head, chunks)?;
        if !kv.fits(shard.span()) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self::new(shard, kv))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_storage::{
        Command, Cut, Deadline, Decide, Decision, Draft, End, KvState, Noted, Outcome, Prepare,
        Primary, Span, TxnId, Version, WriteBatch,
    };

    use super::{Applied, ShardState, Unsplit};
    use crate::id::{Epoch, NamespaceId, ShardId};
    use crate::shard::{Shard, Split};

    fn put(key: &str) -> Command {
        Command::Kv(WriteBatch::new().put(key, "v"))
    }

    fn roundtrip(state: &ShardState) -> Result<ShardState, DecodeError> {
        let mut out = Vec::new();
        state.encode(&mut out).map_err(|_| DecodeError::Truncated)?;
        let mut reader = Reader::new(&out);
        let decoded = ShardState::decode(&mut reader)?;
        reader.finish()?;
        Ok(decoded)
    }

    /// The key `change` noted.
    fn change_key(change: Noted<'_>) -> Vec<u8> {
        match change {
            Noted::Key(key) => key.to_vec(),
            other @ (Noted::Txn(_) | _) => panic!("a key: {other:?}"),
        }
    }

    #[test]
    fn applying_notes_the_keys_it_writes_and_no_others() {
        let mut state = ShardState::default();
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state.split(&split).unwrap();
        let mut noted = Vec::new();
        let applied = state.apply_noting(Version::new(1), put("apple"), |change| {
            noted.push(change_key(change));
        });
        assert_eq!(
            applied,
            Applied::Data(Outcome::Committed(Version::new(1))),
            "applied"
        );
        assert_eq!(noted, [b"apple".to_vec()], "the key it wrote");
        noted.clear();
        let misrouted = state.apply_noting(Version::new(2), put("melon"), |change| {
            noted.push(change_key(change));
        });
        assert!(
            matches!(misrouted, Applied::Misrouted(_)),
            "outside the span"
        );
        assert!(noted.is_empty(), "nothing written, nothing noted");
    }

    #[test]
    fn a_split_hands_the_right_half_over() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(["apple", "melon", "zucchini"]) {
            let applied = state.apply(Version::new(version), put(key));
            assert_eq!(
                applied,
                Applied::Data(Outcome::Committed(Version::new(version))),
                "{key}"
            );
        }
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (halves, right) = state.split(&split).unwrap();
        assert_eq!(state.shard(), halves.left(), "left");
        assert_eq!(right.shard(), halves.right(), "right");
        assert_eq!(state.kv().iter().count(), 1, "left keys");
        assert_eq!(right.kv().iter().count(), 2, "right keys");
        assert_eq!(right.kv().version(), Version::new(3), "same version");
        assert_eq!(
            state.split(&split),
            Err(Unsplit::Misfit(halves.left().clone())),
            "a stale split"
        );
        assert_eq!(
            state.apply(Version::new(4), put("melon")),
            Applied::Misrouted(halves.left().clone()),
            "a key it gave away"
        );
        assert_eq!(state.kv().version(), Version::new(3), "nothing applied");
        assert_eq!(roundtrip(&state), Ok(state.clone()), "left roundtrips");
        assert_eq!(roundtrip(&right), Ok(right), "right roundtrips");
    }

    #[test]
    fn a_split_waits_for_a_prepared_transaction() {
        let mut state = ShardState::default();
        let mut draft = Draft::new(state.kv().version());
        draft.put("zucchini", "v");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "zucchini"),
            Deadline::new(0),
            draft.into_part(NamespaceId::DEFAULT),
        );
        let prepare = Command::Prepare(prepare.unwrap());
        let prepared = state.apply(Version::new(1), prepare);
        assert_eq!(
            prepared,
            Applied::Data(Outcome::Prepared(Version::new(1))),
            "prepared"
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        assert_eq!(state.split(&split), Err(Unsplit::Locked), "locked");
        assert_eq!(state.shard(), &Shard::first(), "unchanged");
        let decide = Command::Decide(Decide::new(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "zucchini"),
            Deadline::new(0),
            Decision::Commit,
        ));
        let _committed = state.apply(Version::new(2), decide);
        let (_halves, right) = state.split(&split).unwrap();
        assert!(right.kv().get(b"zucchini").is_some(), "split once decided");
        assert_eq!(
            Applied::from(Unsplit::Locked),
            Applied::Locked,
            "an entry that waits"
        );
    }

    #[test]
    fn a_state_with_a_key_outside_its_span_does_not_decode() {
        let mut kv = KvState::default();
        let _outcome = kv.apply(Version::new(1), put("z"));
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let state = ShardState::new(
            Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
            kv,
        );
        assert_eq!(roundtrip(&state), Err(DecodeError::Invalid), "outside");
        assert_eq!(reassembled(&state), Err(DecodeError::Invalid), "in chunks");
    }

    /// `state` written as its head and chunks and put back together.
    fn reassembled(state: &ShardState) -> Result<ShardState, DecodeError> {
        let mut head = Vec::new();
        state
            .encode_head(&mut head)
            .map_err(|_| DecodeError::Truncated)?;
        let mut chunks = Vec::new();
        for chunk in state.kv().chunks(Cut::DEFAULT) {
            let mut out = Vec::new();
            chunk.encode(&mut out).map_err(|_| DecodeError::Truncated)?;
            chunks.push(out);
        }
        let mut reader = Reader::new(&head);
        let assembled = ShardState::assemble(&mut reader, chunks.iter().map(|c| Reader::new(c)))?;
        reader.finish()?;
        Ok(assembled)
    }

    #[test]
    fn a_state_put_back_together_from_its_chunks_is_the_same() {
        let mut state = ShardState::default();
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state.split(&split).unwrap();
        for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
            let _applied = state.apply(Version::new(version), put(key));
        }
        assert_eq!(reassembled(&state), Ok(state.clone()), "the same");
        assert_eq!(roundtrip(&state), Ok(state), "as encoded whole");
    }
}
