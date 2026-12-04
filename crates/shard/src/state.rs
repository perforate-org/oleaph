//! The state of one shard: its keys, and what it is.

use std::convert::Infallible;
use std::io;
use std::ops::DerefMut;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{
    Command, Cut, Freezing, Held, KvStateOn, Medium, Memory, Noted, Outcome, PagesError, Sure as _,
    Uncut, Version,
};

use crate::shard::{Halves, Shard, Split};

/// What applying an entry to a shard did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// A command applied, or aborted, as [`oleaph_storage::KvState::apply`] decided.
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

/// Why a state was not cut while entries went on applying: see
/// [`ShardStateOn::cut`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unheld {
    /// A key, value or lock is too long for its prefix.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The pages the keys are kept in were not checkpointed.
    #[error(transparent)]
    Pages(#[from] PagesError),
}

/// Why a state was not opened from its keys: see [`ShardStateOn::open`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened<E> {
    /// The medium failed.
    #[error("the medium failed")]
    Medium(#[source] E),
    /// The checkpoint of the keys does not decode.
    #[error(transparent)]
    Damaged(#[from] DecodeError),
}

impl From<Unsplit> for Applied {
    fn from(unsplit: Unsplit) -> Self {
        match unsplit {
            Unsplit::Misfit(shard) => Self::Misrouted(shard),
            Unsplit::Locked => Self::Locked,
        }
    }
}

/// One shard's state: the [`Shard`] it is and the [`KvStateOn`] of its
/// keys.
///
/// Like a key-value state, it changes only by applying entries in order,
/// and every replica that applies the same entries holds the same state.
/// The span is checked as each entry applies, not as it is proposed, so a
/// command that was routed before a split and applies after it is
/// refused alike everywhere.
///
/// It keeps its keys on a [`Medium`]: [`ShardState`] in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardStateOn<M> {
    shard: Shard,
    kv: KvStateOn<M>,
}

/// One shard's state in memory.
pub type ShardState = ShardStateOn<Memory>;

impl<M: Medium + Default> Default for ShardStateOn<M> {
    fn default() -> Self {
        Self::new(Shard::first(), KvStateOn::default())
    }
}

impl<M: Medium> ShardStateOn<M> {
    /// The shard `shard` holding `kv`.
    #[must_use]
    pub const fn new(shard: Shard, kv: KvStateOn<M>) -> Self {
        Self { shard, kv }
    }

    /// What the shard is.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// Its keys.
    #[must_use]
    pub const fn kv(&self) -> &KvStateOn<M> {
        &self.kv
    }

    /// Applies `command` at `version`, which must be above the state's
    /// version, if everything it touches is in the shard's span.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply(&mut self, version: Version, command: Command) -> Result<Applied, M::Error> {
        self.apply_noting(version, command, |_| {})
    }

    /// Applies `command` as [`ShardState::apply`] does, telling `noted` of
    /// every key whose versions it changes, as
    /// [`oleaph_storage::KvState::apply_noting`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::apply`] says.
    pub fn apply_noting(
        &mut self,
        version: Version,
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Applied, M::Error> {
        if !command.fits(self.shard.namespace(), self.shard.span()) {
            return Ok(Applied::Misrouted(self.shard.clone()));
        }
        Ok(Applied::Data(
            self.kv.apply_noting(version, command, noted)?,
        ))
    }

    /// Splits the shard as `split` asks: this state keeps the left half
    /// and the right half comes back, at the same version, on `into`, which
    /// keeps no keys.
    ///
    /// The inner error is when the split does not apply to this shard as it
    /// is now, see [`Shard::split`], or a transaction across shards is
    /// prepared here; nothing changes.
    ///
    /// # Errors
    ///
    /// When the medium fails, as [`KvStateOn::split_off`] says.
    pub fn split(
        &mut self,
        split: &Split,
        into: M,
    ) -> Result<Result<(Halves, Self), Unsplit>, M::Error> {
        let Some(halves) = self.shard.split(split) else {
            return Ok(Err(Unsplit::Misfit(self.shard.clone())));
        };
        if self.kv.is_locked() {
            return Ok(Err(Unsplit::Locked));
        }
        let right = self.kv.split_off(split.at(), into)?;
        self.shard = halves.left().clone();
        let right = Self::new(halves.right().clone(), right);
        Ok(Ok((halves, right)))
    }

    /// The state in chunks: first its head, `shard | kv head` as
    /// [`Shard::encode`] and [`oleaph_storage::KvState::encode_head`] write them, then its
    /// keys as [`oleaph_storage::KvState::chunks`] cuts them by [`Cut::DEFAULT`]. A key
    /// range that does not change keeps its chunk, so a replica that holds
    /// an older state fetches only the chunks it lacks.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix, or the
    /// medium fails.
    pub fn chunks(&self) -> io::Result<Vec<Vec<u8>>> {
        let mut chunks = vec![self.head()?];
        for chunk in self.kv.chunks(Cut::DEFAULT) {
            let chunk = chunk.map_err(io::Error::other)?;
            let mut bytes = Vec::new();
            chunk.encode(&mut bytes)?;
            chunks.push(bytes);
        }
        Ok(chunks)
    }

    /// Cuts the state into the chunks [`ShardState::chunks`] cuts while
    /// entries go on applying: it is held as it is, then cut a chunk at a
    /// time, each under the lock alone that `lock` takes on what keeps it,
    /// so entries apply between chunks. When the shard splits or the state
    /// is replaced meanwhile, it is held and cut again.
    ///
    /// `held` runs under the lock each time the state is held. The first
    /// of what it returns comes back with the chunks; the second begins
    /// the meta of the checkpoint the keys take as of then, when they are
    /// kept in pages, and the head of the chunks ends it, as
    /// [`ShardStateOn::open`] reads it. The checkpoint is written outside
    /// the lock and made the newest before the chunks are cut.
    ///
    /// # Errors
    ///
    /// When a key, a value or a lock is too long for its prefix, or the
    /// pages fail to be checkpointed: one that failed to be written stays
    /// frozen, and no later one counts until the keys are opened again.
    pub fn cut<G, T>(
        mut lock: impl FnMut() -> G,
        mut held: impl FnMut(&G::Target) -> (T, Vec<u8>),
    ) -> Result<(T, Vec<Vec<u8>>), Unheld>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        'held: loop {
            let (kept, mut cursor, freezing) = {
                let mut guard = lock();
                let (kept, meta) = held(&guard);
                let state = guard.as_mut();
                let cursor = state.hold()?;
                let freezing = state.freeze(meta, &cursor)?;
                drop(guard);
                (kept, cursor, freezing)
            };
            if let Some(freezing) = freezing {
                Self::checkpoint(&mut lock, freezing)?;
            }
            let mut chunks = Vec::new();
            loop {
                match cursor.next_chunk(lock().as_mut()) {
                    Ok(Some(chunk)) => chunks.push(chunk),
                    Ok(None) => return Ok((kept, chunks)),
                    Err(Uncut::Moved) => continue 'held,
                    Err(error) => return Err(io::Error::from(error).into()),
                }
            }
        }
    }

    /// Sets the pages of the keys aside, if they are kept in pages, as a
    /// checkpoint whose meta is `meta` then the head `cursor` holds.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when the last checkpoint frozen was never
    /// made the newest.
    fn freeze(&mut self, mut meta: Vec<u8>, cursor: &Cursor) -> Result<Option<Freezing>, Unheld> {
        let Some(mut checkpoints) = self.kv.checkpoints() else {
            return Ok(None);
        };
        meta.extend_from_slice(cursor.head.as_deref().unwrap_or_default());
        let freezing = checkpoints.freeze(meta).ok_or(PagesError::Stale)?;
        Ok(Some(freezing))
    }

    /// Writes `freezing` outside the lock and makes it the newest
    /// checkpoint, durably, under the lock `lock` takes. Folds the pages'
    /// files once enough piled up.
    ///
    /// # Errors
    ///
    /// When the pages cannot be written; the last checkpoint then stays
    /// the newest.
    fn checkpoint<G>(lock: &mut impl FnMut() -> G, freezing: Freezing) -> Result<(), PagesError>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let written = freezing.write()?;
        let mut guard = lock();
        let Some(mut checkpoints) = guard.as_mut().kv.checkpoints() else {
            return Ok(());
        };
        checkpoints.install(written)?;
        let merging = checkpoints.merging();
        drop(guard);
        let Some(merging) = merging else {
            return Ok(());
        };
        let merged = merging.write()?;
        let mut again = lock();
        if let Some(mut folding) = again.as_mut().kv.checkpoints() {
            folding.install_merge(merged)?;
        }
        drop(again);
        Ok(())
    }

    /// The state whose keys are kept in `keys`: as of their checkpoint,
    /// when they have one and `fresh` finds its meta, as `read` reads it,
    /// as new as `start`'s; else `start`, put in them.
    ///
    /// # Errors
    ///
    /// When the checkpoint does not decode, or `keys` cannot keep `start`.
    pub fn open<T>(
        keys: M,
        start: (T, ShardState),
        read: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
        fresh: impl FnOnce(&T, &T) -> bool,
    ) -> Result<(T, Self), Unopened<M::Error>> {
        let (meta, state) = start;
        let Some(checkpoint) = keys.checkpointed().map(<[u8]>::to_vec) else {
            return Self::refilled(keys, meta, state);
        };
        let mut head = Reader::new(&checkpoint);
        let kept = read(&mut head)?;
        if !fresh(&kept, &meta) {
            return Self::refilled(keys, meta, state);
        }
        let shard = Shard::decode(&mut head)?;
        let kv = KvStateOn::reopen(&mut head, keys)?;
        head.finish()?;
        Ok((kept, Self::new(shard, kv)))
    }

    /// `state` as of `meta`, its keys kept in `keys`.
    fn refilled<T>(keys: M, meta: T, state: ShardState) -> Result<(T, Self), Unopened<M::Error>> {
        let kv = KvStateOn::on(keys, state.kv.retention());
        let mut kept = Self::new(state.shard.clone(), kv);
        kept.refill(state).map_err(Unopened::Medium)?;
        Ok((meta, kept))
    }

    /// Holds the state as it is now, to be cut a chunk at a time by
    /// [`Cursor::next_chunk`] while entries go on applying: the same chunks
    /// [`ShardState::chunks`] cuts now. The state keeps what a read of
    /// this version sees until the last chunk is cut, the shard splits or
    /// the state is held again.
    ///
    /// # Errors
    ///
    /// When a lock is too long for its prefix.
    fn hold(&mut self) -> io::Result<Cursor> {
        let head = self.head()?;
        Ok(Cursor {
            shard: self.shard.clone(),
            head: Some(head),
            held: self.kv.hold(),
        })
    }

    /// The head chunk: `shard | kv head`.
    fn head(&self) -> io::Result<Vec<u8>> {
        let mut head = Vec::new();
        self.shard.encode(&mut head)?;
        self.kv.encode_head(&mut head)?;
        Ok(head)
    }

    /// Takes what `state` holds in place of what this one does, on this
    /// one's medium: a snapshot's state, into a store; see
    /// [`KvStateOn::refill`].
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn refill(&mut self, state: ShardState) -> Result<(), M::Error> {
        self.kv.refill(state.kv)?;
        self.shard = state.shard;
        Ok(())
    }

    /// Puts a state back together from its chunks in order, as
    /// [`ShardState::chunks`] cut them. Each chunk must be read whole.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when there is no head, as
    /// [`oleaph_storage::KvState::assemble`], and [`DecodeError::Invalid`] when a key, or a
    /// prepared transaction's part, lies outside the span.
    pub fn assemble<'c>(chunks: impl IntoIterator<Item = &'c [u8]>) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        let mut chunks = chunks.into_iter();
        let mut head = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
        let shard = Shard::decode(&mut head)?;
        let kv = KvStateOn::assemble(&mut head, chunks.map(Reader::new))?;
        head.finish()?;
        if !kv.fits(shard.span()).sure() {
            return Err(DecodeError::Invalid);
        }
        Ok(Self::new(shard, kv))
    }
}

/// Where cutting a held state a chunk at a time goes on: see
/// [`ShardStateOn::hold`].
#[derive(Debug)]
struct Cursor {
    shard: Shard,
    /// The head, encoded when the state was held, until it is cut.
    head: Option<Vec<u8>>,
    held: Held,
}

impl Cursor {
    /// The next chunk of the held state, or `None` past the last.
    ///
    /// # Errors
    ///
    /// [`Uncut::Moved`] when the shard split, or its state was replaced or
    /// held again, since: hold it again. [`Uncut::Io`] when a key or value
    /// is too long for its prefix.
    fn next_chunk<M: Medium>(
        &mut self,
        state: &mut ShardStateOn<M>,
    ) -> Result<Option<Vec<u8>>, Uncut> {
        if state.shard != self.shard {
            return Err(Uncut::Moved);
        }
        if let Some(head) = self.head.take() {
            return Ok(Some(head));
        }
        self.held.next_chunk(&mut state.kv, Cut::DEFAULT)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_storage::Sure as _;
    use oleaph_storage::{
        Command, Deadline, Decide, Decision, Draft, End, KvState, Noted, Outcome, Prepare, Primary,
        Span, TxnId, Version, WriteBatch,
    };

    use super::{Applied, Cursor, ShardState, Uncut, Unsplit};
    use crate::id::{Epoch, NamespaceId, ShardId};
    use crate::shard::{Shard, Split};

    fn put(key: &str) -> Command {
        Command::Kv(WriteBatch::new().put(key, "v"))
    }

    /// `state` cut into chunks and put back together.
    fn reassembled(state: &ShardState) -> Result<ShardState, DecodeError> {
        let chunks = state.chunks().map_err(|_| DecodeError::Truncated)?;
        ShardState::assemble(chunks.iter().map(Vec::as_slice))
    }

    /// The chunks of the state `cursor` holds, cut one at a time.
    /// Stops after the head and a chunk a key, so a cutter that never ends
    /// does not fill memory.
    fn cut_held(state: &mut ShardState, cursor: &mut Cursor) -> Result<Vec<Vec<u8>>, Uncut> {
        let most = state.kv().keys().count().saturating_add(2);
        std::iter::from_fn(|| cursor.next_chunk(state).transpose())
            .take(most)
            .collect()
    }

    #[test]
    fn a_held_state_cuts_as_it_was_while_entries_apply() {
        let mut state = ShardState::default();
        for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        let then = state.clone();
        let mut cursor = state.hold().unwrap();
        let mut chunks = then.chunks().unwrap().into_iter();
        assert_eq!(
            cursor.next_chunk(&mut state).unwrap(),
            chunks.next(),
            "the head as it was"
        );
        for (version, key) in (4..).zip(["apple", "date"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        assert_eq!(
            cut_held(&mut state, &mut cursor).unwrap(),
            chunks.collect::<Vec<_>>(),
            "the keys as they were"
        );
        assert_eq!(cursor.next_chunk(&mut state).unwrap(), None, "done");
    }

    #[test]
    fn a_state_held_again_moves_the_first_hold_on() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let mut first = state.hold().unwrap();
        assert!(first.next_chunk(&mut state).unwrap().is_some(), "its head");
        let _later = state.apply(Version::new(2), put("banana")).sure();
        let mut second = state.hold().unwrap();
        assert!(
            matches!(first.next_chunk(&mut state), Err(Uncut::Moved)),
            "the first"
        );
        assert_eq!(
            cut_held(&mut state, &mut second).unwrap(),
            state.chunks().unwrap(),
            "the second cuts"
        );
    }

    #[test]
    fn a_split_or_a_new_state_moves_a_held_state_on() {
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), put("apple")).sure();
        let mut cursor = state.hold().unwrap();
        assert!(cursor.next_chunk(&mut state).unwrap().is_some(), "its head");
        let mut replaced = ShardState::default();
        assert!(
            matches!(cursor.next_chunk(&mut replaced), Err(Uncut::Moved)),
            "replaced"
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        assert!(
            matches!(cursor.next_chunk(&mut state), Err(Uncut::Moved)),
            "split"
        );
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
        let (_halves, _right) = state
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        let mut noted = Vec::new();
        let applied = state
            .apply_noting(Version::new(1), put("apple"), |change| {
                noted.push(change_key(change));
            })
            .sure();
        assert_eq!(
            applied,
            Applied::Data(Outcome::Committed(Version::new(1))),
            "applied"
        );
        assert_eq!(noted, [b"apple".to_vec()], "the key it wrote");
        noted.clear();
        let misrouted = state
            .apply_noting(Version::new(2), put("melon"), |change| {
                noted.push(change_key(change));
            })
            .sure();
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
            let applied = state.apply(Version::new(version), put(key)).sure();
            assert_eq!(
                applied,
                Applied::Data(Outcome::Committed(Version::new(version))),
                "{key}"
            );
        }
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (halves, right) = state
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        assert_eq!(state.shard(), halves.left(), "left");
        assert_eq!(right.shard(), halves.right(), "right");
        assert_eq!(state.kv().iter().count(), 1, "left keys");
        assert_eq!(right.kv().iter().count(), 2, "right keys");
        assert_eq!(right.kv().version(), Version::new(3), "same version");
        assert_eq!(
            state
                .split(&split, oleaph_storage::Memory::default())
                .sure(),
            Err(Unsplit::Misfit(halves.left().clone())),
            "a stale split"
        );
        assert_eq!(
            state.apply(Version::new(4), put("melon")).sure(),
            Applied::Misrouted(halves.left().clone()),
            "a key it gave away"
        );
        assert_eq!(state.kv().version(), Version::new(3), "nothing applied");
        assert_eq!(reassembled(&state), Ok(state.clone()), "left roundtrips");
        assert_eq!(reassembled(&right), Ok(right), "right roundtrips");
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
        let prepared = state.apply(Version::new(1), prepare).sure();
        assert_eq!(
            prepared,
            Applied::Data(Outcome::Prepared(Version::new(1))),
            "prepared"
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        assert_eq!(
            state
                .split(&split, oleaph_storage::Memory::default())
                .sure(),
            Err(Unsplit::Locked),
            "locked"
        );
        assert_eq!(state.shard(), &Shard::first(), "unchanged");
        let decide = Command::Decide(Decide::new(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "zucchini"),
            Deadline::new(0),
            Decision::Commit,
        ));
        let _committed = state.apply(Version::new(2), decide).sure();
        let (_halves, right) = state
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        assert!(
            right.kv().get(b"zucchini").sure().is_some(),
            "split once decided"
        );
        assert_eq!(
            Applied::from(Unsplit::Locked),
            Applied::Locked,
            "an entry that waits"
        );
    }

    #[test]
    fn a_state_with_a_key_outside_its_span_does_not_decode() {
        let mut kv = KvState::default();
        let _outcome = kv.apply(Version::new(1), put("z")).sure();
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let state = ShardState::new(
            Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
            kv,
        );
        assert_eq!(reassembled(&state), Err(DecodeError::Invalid), "outside");
    }

    #[test]
    fn a_state_put_back_together_from_its_chunks_is_the_same() {
        let mut state = ShardState::default();
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_halves, _right) = state
            .split(&split, oleaph_storage::Memory::default())
            .sure()
            .unwrap();
        for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
            let _applied = state.apply(Version::new(version), put(key)).sure();
        }
        assert_eq!(reassembled(&state), Ok(state), "the same");
    }
}
