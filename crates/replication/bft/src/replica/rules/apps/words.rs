//! The words of apps on whom a key speaks for, as a shard heard them.
//!
//! An app that signs people in gives its [`Word`] that a session key speaks
//! for someone by writing so among its keys. Anyone brings a shard the proof
//! of that, once, and the shard keeps the word's digest until the word ends:
//! the requests that the key signs carry the word, and not the proof, which is
//! many times as long.
//!
//! A shard keeps a word only if the space that it is for, one whose apps are
//! here, takes the sign-ins of the app that gave it; and it asks that again of
//! each request, so that a space which takes them no longer is rid of them at
//! once. An app speaks for nobody but its own people, as their principals are
//! made of its name.
//!
//! Whoever holds the key of a word that the shard keeps may say that it speaks no
//! more, and so may the app, in the leaf that says it gave the word. A shard that
//! heard so hears nothing else of that word until it ends (`specs/signin/signin.qnt`).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::{Id, Lasting, Lasts};
use oleaph_crypto::{Broken, Root, Signature, Trust, Word};
use oleaph_shard::Shard;
use oleaph_storage::{
    Call, Deadline, FieldedState, Given, SignInApp, SignIns, SpaceId, Whereabouts,
};

use crate::replica::certified::{Certified, Keys};
use crate::replica::imports::moment;
use crate::replica::rules::{Disallowed, grounds};
use crate::replica::terms::Terms;
use crate::wire::{put_count, read_count};

/// How old a proof of what an app said may be: a word it took back since is taken
/// for no longer.
const FRESH: Duration = Duration::from_secs(10 * 60);

/// How many words a shard keeps: past that, the one that ends the soonest goes,
/// and whoever uses it brings its proof again.
const MOST: usize = 262_144;

/// How many it keeps for one space while it keeps some for others: no space that
/// shares the shard leaves the others no room.
const MOST_OF_ONE: usize = MOST >> 4;

/// How many of those that end the soonest are looked at for one to go: none that
/// was taken back does, or its key could speak again.
const SOONEST: usize = 1_024;

/// Why a word is not taken whose app signs nobody in here.
const NOT_TAKEN: &str = "no space here takes that app's sign-ins";

/// What tells a word from every other, [`Word::digest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WordId([u8; 32]);

impl Id for WordId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(key.try_into().ok()?))
    }
}

/// Domain separation for [`PlaceId`].
const PLACE_CONTEXT: &str = "oleaph 2027-01 space a word is for";

/// What tells the space a word is for from every other: the start of a hash of
/// how the word names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlaceId([u8; 16]);

impl PlaceId {
    fn of_word(word: &Word) -> Self {
        let mut start = [0; 16];
        let mut hasher = blake3::Hasher::new_derive_key(PLACE_CONTEXT);
        hasher
            .update(word.audience())
            .finalize_xof()
            .fill(&mut start);
        Self(start)
    }
}

impl Id for PlaceId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(key.try_into().ok()?))
    }
}

/// What a shard heard last of a word, which it keeps until the word ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Heard {
    to: PlaceId,
    word: WordId,
    until: u64,
    given: Given,
}

impl Heard {
    /// That `word` is `given`.
    pub(super) fn new(word: &Word, given: Given) -> Self {
        Self {
            to: PlaceId::of_word(word),
            word: WordId(word.digest()),
            until: word.delegation().expiration(),
            given,
        }
    }

    /// That its session key says with `signature` that `word` lets it speak no
    /// more.
    ///
    /// # Errors
    ///
    /// When another key signed, or for something else.
    pub(super) fn farewell(word: &Word, signature: &Signature) -> Result<Self, Disallowed> {
        let key = word.delegation().key();
        if key.verify(&word.farewell(), signature) {
            Ok(Self::new(word, Given::Withdrawn))
        } else {
            Err(Disallowed::new("the word's key did not sign that"))
        }
    }
}

impl Lasts for Heard {
    fn until(&self) -> u64 {
        self.until
    }
}

/// What each of `words` is, as `certified`, a proof of the leaves of them all
/// from the shard that holds them, shows at `now` one that the `terms` believe.
///
/// # Errors
///
/// When it shows nothing of them, or is too old.
pub(super) fn given_there(
    words: &[Word],
    certified: &Certified,
    (terms, now): (&Terms, Deadline),
) -> Result<Vec<Option<Given>>, Disallowed> {
    let unproved = || Disallowed::new("no peer's committee certified it");
    let peers = terms.witnesses();
    let vouched = grounds::open(peers, certified).ok_or_else(unproved)?;
    if moment(vouched.time()).after(FRESH).has_passed(now) {
        return Err(Disallowed::new("the proof is too old"));
    }
    // Whose keys the shard holds is for the registry to say.
    let space = peers.space_of(certified.claimed()).ok_or_else(unproved)?;
    let leaves = leaves(words, space);
    let wanted: BTreeSet<Vec<u8>> = leaves.iter().flatten().cloned().collect();
    let Ok(Keys::Read(held)) = vouched.newest(&wanted) else {
        return Err(unproved());
    };
    let held: BTreeMap<Vec<u8>, Vec<u8>> = held.into_iter().collect();
    let given = leaves
        .iter()
        .map(|leaf| Given::read(held.get(leaf.as_ref()?)?));
    Ok(given.collect())
}

/// What each of `words` is, as the keys of `kv` say, which `here` holds.
///
/// # Errors
///
/// When a key cannot be read.
pub(super) fn given_here(
    words: &[Word],
    (here, kv): (&Shard, &FieldedState),
) -> Result<Vec<Option<Given>>, Disallowed> {
    let leaves = leaves(words, here.space()).into_iter();
    let given = leaves.map(|leaf| {
        let Some(leaf) = leaf else {
            return Ok(None);
        };
        let value = kv.get(&leaf).map_err(Disallowed::new)?;
        Ok(value.and_then(|value| Given::read(&value)))
    });
    given.collect()
}

/// The key that says what `word` is, if an app of `space` gave it.
pub(crate) fn leaf(word: &Word, space: SpaceId) -> Option<Vec<u8>> {
    let app = SignInApp::read(word.issuer())?;
    (app.place().space() == space).then(|| app.leaf(&word.digest()))
}

/// The key that says what each of `words` is, of those of the apps of `space`.
fn leaves(words: &[Word], space: SpaceId) -> Vec<Option<Vec<u8>>> {
    words.iter().map(|word| leaf(word, space)).collect()
}

/// Checks that the apps of `kv`, which `here` holds, take `word` at `now`.
///
/// # Errors
///
/// Why they do not.
pub(super) fn is_for(
    word: &Word,
    (here, kv): (&Shard, &FieldedState),
    now: Deadline,
) -> Result<(), Disallowed> {
    let until = Deadline::from_nanos(word.delegation().expiration());
    if until.has_passed(now) {
        return Err(Disallowed::new("the word has ended"));
    }
    if until > now.after(SignIns::LONGEST) {
        return Err(Disallowed::new("a word lasts two days at most"));
    }
    if is_admitted(word, (here, kv)) {
        Ok(())
    } else {
        Err(Disallowed::new(NOT_TAKEN))
    }
}

/// Whether `word` is for a space whose apps are in `kv`, which `here` holds, and
/// that takes the sign-ins of the app whose word it is.
fn is_admitted(word: &Word, (here, kv): (&Shard, &FieldedState)) -> bool {
    let to = Whereabouts::read(word.audience());
    let to = to.filter(|to| to.space() == here.space());
    let (Some(to), Some(issuer)) = (to, SignInApp::read(word.issuer())) else {
        return false;
    };
    let own = || kv.sign_ins().admit(&issuer);
    to.area().map_or_else(own, |area| {
        let installed = kv.installed(area);
        installed.is_ok_and(|apps| apps.sign_ins().admit(&issuer))
    })
}

/// The words a shard keeps for one space: some.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Kept(Lasting<WordId, Heard>);

impl Kept {
    /// Forgets the one that ends the soonest, of those not taken back. Whether
    /// one was there to go.
    fn make_room(&mut self) -> bool {
        let goes = {
            let mut soonest = self.0.by_moment().take(SOONEST);
            soonest.find_map(|(id, known)| (known.given == Given::Stands).then_some(id))
        };
        goes.and_then(|goes| self.0.remove(&goes)).is_some()
    }
}

/// Until the first of them ends.
impl Lasts for Kept {
    fn until(&self) -> u64 {
        let mut words = self.0.by_moment();
        words.next().map_or(0, |(_, heard)| heard.until)
    }
}

/// The words a shard keeps, by the space each is for: a copy of the ledger
/// shares them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Words {
    spaces: Lasting<PlaceId, Kept>,
    /// How many there are, for all the spaces.
    count: usize,
}

impl Words {
    /// What was heard last of the word that `heard` is about.
    fn known(&self, (to, word): (&PlaceId, &WordId)) -> Option<&Heard> {
        self.spaces.get(to)?.0.get(word)
    }

    /// Changes what is kept for the space `to` as `change` does.
    fn change<T>(&mut self, to: &PlaceId, change: impl FnOnce(&mut Kept) -> T) -> T {
        let mut kept = self.spaces.remove(to).unwrap_or_default();
        let before = kept.0.len();
        let done = change(&mut kept);
        let after = kept.0.len();
        self.count = self.count.saturating_sub(before).saturating_add(after);
        if !kept.0.is_empty() {
            self.spaces.insert(to, kept);
        }
        done
    }

    /// Forgets those that ended by `now`.
    pub(super) fn advance(&mut self, now: Deadline) {
        let passed = |until| Deadline::from_nanos(until).has_passed(now);
        loop {
            let first = self.spaces.by_moment().next();
            let due = first.filter(|(_, kept)| passed(kept.until()));
            let Some(to) = due.map(|(to, _)| to) else {
                return;
            };
            self.change(&to, |kept| kept.0.forget(passed, |_| {}));
        }
    }

    /// Keeps those of `other` too: one taken back there is so here.
    pub(super) fn join(&mut self, other: &Self) {
        for (_, kept) in other.spaces.iter() {
            for (_, heard) in kept.0.iter() {
                let _room = self.hear(*heard);
            }
        }
    }

    /// Whether [`Words::hear`] would change anything.
    pub(super) fn is_news(&self, heard: Heard) -> bool {
        let known = self.known((&heard.to, &heard.word));
        let known = known.map(|known| known.given);
        known != Some(heard.given) && known != Some(Given::Withdrawn)
    }

    /// Whether `word` was heard, whatever became of it.
    pub(super) fn knows(&self, word: &Word) -> bool {
        let named = (&PlaceId::of_word(word), &WordId(word.digest()));
        self.known(named).is_some()
    }

    /// Keeps what was `heard` of a word, unless the word was taken back. Whether
    /// there was room for it.
    pub(super) fn hear(&mut self, heard: Heard) -> bool {
        if !self.is_news(heard) {
            return true;
        }
        let is_known = self.known((&heard.to, &heard.word)).is_some();
        if !is_known && !self.make_room(&heard.to) {
            return false;
        }
        self.change(&heard.to, |kept| kept.0.insert(&heard.word, heard));
        true
    }

    /// Sees to it that there is room for one more word for the space `to`: one of
    /// its own goes if it has its share, and one of any space if there are too
    /// many of them all. Whether there is.
    fn make_room(&mut self, to: &PlaceId) -> bool {
        let own = self.spaces.get(to).map_or(0, |kept| kept.0.len());
        let share = if own == self.count { MOST } else { MOST_OF_ONE };
        if own >= share {
            return self.change(to, Kept::make_room);
        }
        if self.count < MOST {
            return true;
        }
        let soonest = self.spaces.by_moment().take(SOONEST);
        let soonest: Vec<PlaceId> = soonest.map(|(space, _)| space).collect();
        soonest
            .iter()
            .any(|space| self.change(space, Kept::make_room))
    }

    /// `trust`, for the request that `call` carries: in the word its chain
    /// starts at too, if that was heard, was not taken back, and is for the space
    /// of `kv`, which `here` holds, whose app the call is of.
    pub(super) fn trusting<'t>(
        &self,
        trust: &'t Trust,
        call: &Call,
        (here, kv): (&Shard, &FieldedState),
    ) -> Cow<'t, Trust> {
        let root = call.proof().map(|request| request.chain().root());
        let Some(Root::Word(word)) = root else {
            return Cow::Borrowed(trust);
        };
        let to = Whereabouts::read(word.audience());
        let is_its = to.is_some_and(|to| to.area() == call.place());
        if is_its && self.stands(word, (here, kv)).is_ok() {
            Cow::Owned(trust.hearing(word.digest()))
        } else {
            Cow::Borrowed(trust)
        }
    }

    /// Checks that `word` was heard and not taken back, and is for a space of
    /// `kv`, which `here` holds, that takes the sign-ins of its app.
    ///
    /// # Errors
    ///
    /// [`Disallowed::unheard`] when it was not heard, or was taken back, and
    /// another when no space there takes it.
    pub(super) fn stands(
        &self,
        word: &Word,
        on: (&Shard, &FieldedState),
    ) -> Result<(), Disallowed> {
        if !is_admitted(word, on) {
            return Err(Disallowed::new(NOT_TAKEN));
        }
        let heard = self.known((&PlaceId::of_word(word), &WordId(word.digest())));
        if heard.is_some_and(|heard| heard.given == Given::Stands) {
            Ok(())
        } else {
            Err(Disallowed::unheard(Broken::Unheard))
        }
    }

    /// Writes `count u32 | (space [16] | digest [32] | until u64 | given)*`, in
    /// the order of the spaces and then of the digests.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.count)?;
        for (_, kept) in self.spaces.iter() {
            for (_, heard) in kept.0.iter() {
                out.extend_from_slice(&heard.to.0);
                out.extend_from_slice(&heard.word.0);
                out.extend_from_slice(&heard.until.to_le_bytes());
                out.extend_from_slice(heard.given.leaf());
            }
        }
        Ok(())
    }

    /// Reads what [`Words::encode`] wrote off `reader`.
    ///
    /// # Errors
    ///
    /// When they are not as it writes them.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut words = Self::default();
        let mut last = None;
        for _ in 0..read_count(reader)? {
            let (to, digest) = (reader.read()?, reader.read()?);
            let named: ([u8; 16], [u8; 32]) = (to, digest);
            if last.replace(named).is_some_and(|last| last >= named) {
                return Err(DecodeError::Invalid);
            }
            let (to, word) = (PlaceId(to), WordId(digest));
            let until = reader.read()?;
            let given = Given::read(reader.take(1)?).ok_or(DecodeError::Invalid)?;
            let heard = Heard {
                to,
                word,
                until,
                given,
            };
            words.change(&to, |kept| kept.0.insert(&word, heard));
        }
        Ok(words)
    }
}

#[cfg(test)]
mod tests;
