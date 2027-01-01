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
use oleaph_crypto::{Broken, Signature, Trust, Word};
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
const FRESH: Duration = Duration::from_secs(600);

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
        if word.is_ended_by(signature) {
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
    (app.space() == space).then(|| app.leaf(word.said()))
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
        let soonest = self.spaces.by_moment();
        let due = soonest.take_while(|(_, kept)| passed(kept.until()));
        let due: Vec<PlaceId> = due.map(|(to, _)| to).collect();
        for to in &due {
            self.change(to, |kept| kept.0.forget(passed, |_| {}));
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
        trust.hearing(call.word().filter(|word| {
            let to = Whereabouts::read(word.audience());
            to.is_some_and(|to| to.area() == call.place()) && self.stands(word, (here, kv)).is_ok()
        }))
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
mod tests {
    //! What a shard makes of the words of an app that signs people in, on a shard of
    //! another space or its own.

    use std::slice;
    use std::time::Duration;

    use oleaph_codec::Reader;
    use oleaph_cow::{Id as _, Lasts as _};
    use oleaph_crypto::{
        Algorithm, Chain, Delegation, Principal, Root, Said, SigningKey, Word, to_hex,
    };
    use oleaph_shard::{Applied, Epoch, Shard, ShardId, ShardState};
    use oleaph_storage::{
        Abort, Barred, Call, Caller, Command, Deadline, End, Face, Given, Install, KvState,
        Outcome, RequestHead, SignInApp, SpaceId, Span, Whereabouts,
    };

    use super::{Heard, MOST, MOST_OF_ONE, PlaceId, SOONEST, WordId, Words};
    use crate::fixture::{Tick, vouchers};
    use crate::order::{Asked, Order};
    use crate::replica::Parted;
    use crate::replica::certified::Claim;
    use crate::replica::ledger::{Ledger, Settled};
    use crate::replica::rules::apps::letters::{Carried, Letter};
    use crate::replica::rules::fixture::{
        apply, controlling, install, peer, shop, signed_for, vouched,
    };
    use crate::replica::terms::{Setting, Terms};
    use crate::view::Time;

    /// The space of the app that signs people in, which shard 3 holds.
    const SIGNING: SpaceId = SpaceId::new(7);

    const PERSON: [u8; 32] = [5; 32];

    /// When the words of the tests end.
    const END: Duration = Duration::from_secs(3_600);

    fn at(since: Duration) -> Deadline {
        Deadline::ZERO.after(since)
    }

    /// The shard that holds the whole of `space`.
    fn whole(space: SpaceId, id: u64) -> Shard {
        Shard::new(
            space,
            ShardId::new(id),
            Span::new("", End::Unbounded).unwrap(),
            Epoch::ZERO,
        )
    }

    /// A ledger of `shard` with the app on it, which believes the committee of
    /// shard 3.
    fn ledger(shard: &Shard) -> Ledger {
        let terms = Terms::first().with(Setting::Peer(ShardId::new(3), SIGNING, peer(3)));
        let state = ShardState::new(shard.clone(), KvState::default());
        let mut ledger = Ledger::new(state).on(controlling(terms)).named("games");
        does(&mut ledger, shard, 1, &install());
        ledger
    }

    /// Has the ledger of `shard` take `command`, from its controller.
    fn does(ledger: &mut Ledger, shard: &Shard, nonce: u8, command: &Command) {
        let order = Order::Command(signed_for(shard, command, nonce)).encode();
        let settled = apply(ledger, order);
        assert!(
            matches!(settled, Settled::Applied(Applied::Data(_))),
            "{settled:?}"
        );
    }

    /// The app on shard 3 that signs people in.
    fn issuer() -> SignInApp {
        SignInApp::new(Whereabouts::new(SIGNING, None), shop())
    }

    /// The space whose apps take its sign-ins, which shard 1 holds.
    fn games() -> Whereabouts {
        Whereabouts::new(SpaceId::DEFAULT, None)
    }

    fn session() -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [3; 32])
    }

    /// The word of `issuer` to the space at `to` that the session key speaks for the
    /// person until `until`.
    fn word(issuer: &SignInApp, to: &Whereabouts, until: Duration) -> Word {
        let lasts = Delegation::new(session().verifying_key(), at(until).nanos());
        Said::new(to.bytes().unwrap(), PERSON, lasts).by(issuer.bytes().unwrap())
    }

    /// Has the app on the ledger of `shard` say that `word` is `given`.
    fn gives(ledger: &mut Ledger, shard: &Shard, nonce: u8, (word, given): (&Word, Given)) {
        let area = shop().area();
        let leaf = issuer().leaf(word.said());
        let args = vec![
            leaf.strip_prefix(area.as_slice()).unwrap().to_vec(),
            given.leaf().to_vec(),
        ];
        let call = Call::app(shop(), b"keeps".to_vec(), Vec::new(), args);
        does(ledger, shard, nonce, &Command::Call(call));
    }

    /// Two ledgers: of the space that takes the sign-ins of the other's app, and of
    /// that one, where the app gave `word`.
    fn given(word: &Word) -> (Ledger, Ledger) {
        let here = whole(SpaceId::DEFAULT, 1);
        let mut games = ledger(&here);
        let listed = issuer().to_string().parse().unwrap();
        does(
            &mut games,
            &here,
            2,
            &Command::Install(Install::SignIns(listed)),
        );
        let there = whole(SIGNING, 3);
        let mut signing = ledger(&there);
        gives(&mut signing, &there, 2, (word, Given::Stands));
        (games, signing)
    }

    /// The proof from `signing` of what it says of `words`.
    fn proof(signing: &Ledger, words: &[Word]) -> Carried {
        let leaves = words.iter().map(|word| issuer().leaf(word.said()));
        let proof = signing.prove(&Claim::Newest(leaves.collect())).unwrap();
        Carried::Words(words.to_vec(), vouched(signing, 3, proof))
    }

    /// What became of `carried` alone in the next block of `ledger`, whose state
    /// another member reads as it is.
    fn carry(ledger: &mut Ledger, carried: &Carried) -> Settled {
        let bytes = carried.encode().unwrap();
        assert_eq!(Carried::decode(&bytes).as_ref(), Ok(carried));
        let foretold = ledger.takes(&bytes);
        let settled = apply(ledger, Order::Carry(bytes).encode());
        if let Err(why) = foretold {
            assert_eq!(settled, Settled::Disallowed(why.told()));
        }
        assert_eq!(ledger.attested(), ledger.afresh());
        settled
    }

    /// Why `carried` brought `ledger` nothing.
    fn refused(ledger: &mut Ledger, carried: &Carried) -> String {
        let settled = carry(ledger, carried);
        let Settled::Disallowed(why) = settled else {
            panic!("taken: {settled:?}");
        };
        why.to_string()
    }

    /// A call of the app that the session key signed, by what `word` says.
    fn asked(word: &Word) -> Call {
        let root = Root::Word(Box::new(word.clone()));
        let request = RequestHead::new(
            ("GET", "node", "/games/shop/tells?arg=1"),
            Vec::new(),
            Deadline::from_millis(60_000),
        )
        .sign(b"", Chain::from_root(root, Vec::new()), &session())
        .unwrap();
        oleaph_web::proven(request, b"", ("games", &shop().into()), Face::Procedures).unwrap()
    }

    /// Whether the shard of `ledger` takes what the session key signs.
    fn lets_in(ledger: &Ledger, word: &Word) -> bool {
        let asks = Asked::default();
        let credence = ledger.credence(&asks);
        credence
            .vouches(ledger.kv(), &asked(word), Deadline::ZERO)
            .is_ok()
    }

    #[test]
    fn a_shard_takes_a_key_once_it_heard_the_app_s_word_on_it() {
        let word = word(&issuer(), &games(), END);
        let (mut games, signing) = given(&word);
        assert!(!lets_in(&games, &word), "unheard");
        let why = (games.credence(&Asked::default()))
            .vouches(games.kv(), &asked(&word), Deadline::ZERO)
            .unwrap_err();
        let unheard = Outcome::Aborted(Abort::Barred(Barred::Unheard));
        assert_eq!(why.outcome(), unheard, "whoever asked brings the proof");
        assert_eq!(
            carry(&mut games, &proof(&signing, slice::from_ref(&word))),
            Settled::Carried
        );
        assert!(lets_in(&games, &word));
        let person = Principal::of_person(&issuer().bytes().unwrap(), &PERSON);
        assert_eq!(asked(&word).caller(), Caller::Principal(person));
    }

    #[test]
    fn a_word_holds_only_where_and_while_the_space_takes_the_app() {
        let heard = word(&issuer(), &games(), END);
        let (mut games, mut signing) = given(&heard);
        let here = whole(SpaceId::DEFAULT, 1);
        // For another space.
        let elsewhere = word(&issuer(), &Whereabouts::new(SpaceId::new(8), None), END);
        gives(
            &mut signing,
            &whole(SIGNING, 3),
            3,
            (&elsewhere, Given::Stands),
        );
        let why = refused(&mut games, &proof(&signing, &[elsewhere]));
        assert!(why.contains("no space here"), "{why}");
        assert_eq!(
            carry(&mut games, &proof(&signing, slice::from_ref(&heard))),
            Settled::Carried
        );
        let none = Command::Install(Install::SignIns("none".parse().unwrap()));
        does(&mut games, &here, 3, &none);
        assert!(!lets_in(&games, &heard), "taken no longer");
        assert!(refused(&mut games, &proof(&signing, &[heard])).contains("no space here"));
    }

    #[test]
    fn nothing_but_a_fresh_proof_of_the_app_s_own_shard_tells_its_word() {
        let unsaid = word(&issuer(), &games(), END / 2);
        let word = word(&issuer(), &games(), END);
        let (mut games, signing) = given(&word);
        // An app of the same name elsewhere says so.
        let proof = proof(&signing, slice::from_ref(&word));
        let mut other = games
            .clone()
            .on(controlling(Terms::first()).with(Setting::Peer(
                ShardId::new(3),
                SpaceId::new(8),
                peer(3),
            )));
        assert!(refused(&mut other, &proof).contains("no app gave"));
        // A committee that no one here knows.
        let mut alone = games.clone().on(controlling(Terms::first()));
        assert!(refused(&mut alone, &proof).contains("no peer"));
        // The app says it of another word.
        let of_other = signing.prove(&Claim::Newest([issuer().leaf(word.said())].into()));
        let forged = Carried::Words(vec![unsaid], vouched(&signing, 3, of_other.unwrap()));
        assert!(!lets_in(&games, &word));
        let _why = refused(&mut games, &forged);
        // Too old.
        let later = Time::at(at(Duration::from_secs(11 * 60)));
        let _none = games.apply(&Tick::at(later, Vec::new()), &vouchers());
        let again = Tick::at(later, vec![Order::Carry(proof.encode().unwrap()).encode()]);
        let settled = games.apply(&again, &vouchers()).remove(0);
        let Settled::Disallowed(why) = settled else {
            panic!("taken: {settled:?}");
        };
        assert!(why.to_string().contains("too old"), "{why}");
    }

    #[test]
    fn a_word_lasts_no_longer_than_it_may() {
        let now = Duration::from_secs(10);
        let longest = now + oleaph_storage::SignIns::LONGEST;
        let taken = |until| {
            let word = word(&issuer(), &games(), until);
            let (mut games, signing) = given(&word);
            let proof = proof(&signing, &[word]).encode().unwrap();
            let tick = Tick::at(Time::at(at(now)), vec![Order::Carry(proof).encode()]);
            games.apply(&tick, &vouchers()).remove(0)
        };
        assert_eq!(taken(longest), Settled::Carried);
        let Settled::Disallowed(why) = taken(longest + Duration::from_nanos(1)) else {
            panic!("taken");
        };
        assert!(why.to_string().contains("two days"), "{why}");
    }

    #[test]
    fn a_word_ends() {
        let short = word(&issuer(), &games(), Duration::from_secs(60));
        let (mut games, signing) = given(&short);
        assert_eq!(
            carry(&mut games, &proof(&signing, slice::from_ref(&short))),
            Settled::Carried
        );
        let kept = games.attested();
        let mut passes = |seconds| {
            let later = Time::at(at(Duration::from_secs(seconds)));
            let _none = games.apply(&Tick::at(later, Vec::new()), &vouchers());
            lets_in(&games, &short)
        };
        assert!(passes(59), "not yet");
        assert!(!passes(61), "forgotten");
        assert_ne!(games.attested(), kept);
    }

    #[test]
    fn the_key_or_the_app_ends_a_word_for_good() {
        let word = word(&issuer(), &games(), END);
        let (games, mut signing) = given(&word);
        let stood = proof(&signing, slice::from_ref(&word));
        let signature = |key: &SigningKey| key.sign(&word.farewell());
        let farewell = |key: &SigningKey| Carried::Farewell(Box::new(word.clone()), signature(key));

        let mut unheard = games.clone();
        let why = refused(&mut unheard, &farewell(&session()));
        assert!(why.contains("not heard"), "{why}");
        let mut by_key = games.clone();
        assert_eq!(carry(&mut by_key, &stood), Settled::Carried);
        let other = SigningKey::from_seed(Algorithm::MlDsa65, [4; 32]);
        assert!(refused(&mut by_key, &farewell(&other)).contains("did not sign"));
        assert!(lets_in(&by_key, &word));
        assert_eq!(carry(&mut by_key, &farewell(&session())), Settled::Carried);
        assert!(!lets_in(&by_key, &word));
        // The proof that it stood says nothing now.
        assert!(refused(&mut by_key, &stood).contains("heard so before"));
        assert!(!lets_in(&by_key, &word));

        gives(
            &mut signing,
            &whole(SIGNING, 3),
            3,
            (&word, Given::Withdrawn),
        );
        let withdrawn = proof(&signing, slice::from_ref(&word));
        for mut by_app in [games.clone(), {
            let mut heard = games;
            assert_eq!(carry(&mut heard, &stood), Settled::Carried);
            heard
        }] {
            assert_eq!(carry(&mut by_app, &withdrawn), Settled::Carried);
            assert!(refused(&mut by_app, &stood).contains("heard so before"));
            assert!(!lets_in(&by_app, &word));
        }
    }

    #[test]
    fn one_order_brings_as_many_words_as_it_may() {
        let own = |count| Carried::Own(vec![word(&issuer(), &games(), END); count]);
        let read = |carried: &Carried| Carried::decode(&carried.encode().unwrap());
        for count in [1, Letter::MOST] {
            assert_eq!(read(&own(count)), Ok(own(count)));
        }
        let more = Letter::MOST.checked_add(1).unwrap();
        assert!(read(&own(more)).is_err());
    }

    #[test]
    fn a_shard_split_off_knows_what_its_other_half_heard() {
        let (stood, ended) = (
            word(&issuer(), &games(), END),
            word(&issuer(), &games(), END / 2),
        );
        let (mut here, mut signing) = given(&stood);
        let gone = (&ended, Given::Withdrawn);
        gives(&mut signing, &whole(SIGNING, 3), 3, gone);
        let words = [stood.clone(), ended.clone()];
        assert_eq!(carry(&mut here, &proof(&signing, &words)), Settled::Carried);
        let terms = Terms::first().with(Setting::Peer(ShardId::new(3), SIGNING, peer(3)));
        let parted = Parted::new(here.state().clone(), controlling(terms));
        let born = Ledger::born(parted.with(here.apps().split_off()));
        let mut born = born.unwrap().named("games");
        assert!(lets_in(&born, &stood) && !lets_in(&born, &ended));
        let farewell =
            Carried::Farewell(Box::new(stood.clone()), session().sign(&stood.farewell()));
        assert_eq!(carry(&mut born, &farewell), Settled::Carried);
        assert!(!lets_in(&born, &stood));
    }

    #[test]
    fn a_shard_reads_the_words_of_its_own_apps() {
        let here = whole(SIGNING, 3);
        let mut signing = ledger(&here);
        let word = word(&issuer(), &Whereabouts::new(SIGNING, None), END);
        let own = Carried::Own(vec![word.clone()]);
        assert!(refused(&mut signing, &own).contains("no app gave"));
        gives(&mut signing, &here, 2, (&word, Given::Stands));
        assert!(refused(&mut signing, &own).contains("no space here"));
        let listed = issuer().to_string().parse().unwrap();
        does(
            &mut signing,
            &here,
            3,
            &Command::Install(Install::SignIns(listed)),
        );
        assert_eq!(carry(&mut signing, &own), Settled::Carried);
        assert!(lets_in(&signing, &word));
    }

    /// What was heard of the word `nth` for the space `to`, which ends at `until`.
    fn heard(to: u8, nth: usize, until: u64, given: Given) -> Heard {
        let mut word = [0; 32];
        word[..8].copy_from_slice(&nth.to_be_bytes());
        Heard {
            to: PlaceId([to; 16]),
            word: WordId(word),
            until,
            given,
        }
    }

    /// When the word `nth` ends: after those before it.
    fn ends(nth: usize) -> u64 {
        u64::try_from(nth).unwrap().saturating_add(10)
    }

    fn holds(words: &Words, heard: &Heard) -> bool {
        words.known((&heard.to, &heard.word)) == Some(heard)
    }

    #[test]
    fn a_space_leaves_the_others_room_and_loses_its_own_that_end_first() {
        let mut words = Words::default();
        let of = |to, nth: usize| heard(to, nth, ends(nth), Given::Stands);
        assert!(words.hear(of(1, 0)));
        for nth in 0..MOST_OF_ONE {
            assert!(words.hear(of(2, nth)));
        }
        assert_eq!(words.count, MOST_OF_ONE + 1);
        assert!(words.hear(of(2, MOST_OF_ONE)));
        assert_eq!(words.count, MOST_OF_ONE + 1);
        assert!(holds(&words, &of(1, 0)), "the other's stays");
        assert!(!holds(&words, &of(2, 0)) && holds(&words, &of(2, 1)));
        // None that was taken back goes, or it could come back.
        for nth in 1..=SOONEST {
            assert!(words.hear(heard(2, nth, ends(nth), Given::Withdrawn)));
        }
        assert!(!words.hear(of(2, MOST_OF_ONE + 1)), "no room");
    }

    #[test]
    fn a_shard_keeps_so_many_words() {
        let mut words = Words::default();
        let of = |nth: usize| heard(1, nth, ends(nth), Given::Stands);
        for nth in 0..=MOST {
            assert!(words.hear(of(nth)));
        }
        assert_eq!(words.count, MOST);
        assert!(!holds(&words, &of(0)) && holds(&words, &of(1)));
        // One for a space that has none here yet.
        assert!(words.hear(heard(2, 0, 5, Given::Stands)));
        assert_eq!(words.count, MOST);
        assert!(!holds(&words, &of(1)) && holds(&words, &of(2)));
    }

    #[test]
    fn a_space_keeps_the_words_that_last_as_others_end() {
        let mut words = Words::default();
        // The one that ends last is not the last by its name.
        let (long, short) = (
            heard(1, 1, 20, Given::Stands),
            heard(1, 2, 10, Given::Stands),
        );
        assert!(words.hear(long) && words.hear(short));
        words.advance(Deadline::from_nanos(11));
        assert!(holds(&words, &long) && !holds(&words, &short));
        assert_eq!(words.count, 1);
    }

    #[test]
    fn what_either_half_heard_was_taken_back_is_so_in_both() {
        let (stands, gone) = (
            heard(1, 1, 10, Given::Stands),
            heard(1, 1, 10, Given::Withdrawn),
        );
        for (one, other) in [(stands, gone), (gone, stands)] {
            let (mut words, mut joined) = (Words::default(), Words::default());
            assert!(words.hear(one) && joined.hear(other));
            assert!(joined.hear(heard(2, 2, 11, Given::Stands)));
            words.join(&joined);
            assert!(holds(&words, &gone));
            assert_eq!(words.count, 2);
            words.advance(Deadline::from_nanos(11));
            assert_eq!(words.count, 1);
            assert_eq!(
                words.spaces.iter().map(|(_, kept)| kept.until()).min(),
                Some(11)
            );
        }
    }

    #[test]
    fn words_decode_as_they_encode_and_in_order_alone() {
        let mut words = Words::default();
        let all = [
            heard(2, 1, 10, Given::Stands),
            heard(1, 7, 12, Given::Withdrawn),
            heard(1, 3, 11, Given::Stands),
        ];
        for heard in all {
            assert!(words.hear(heard));
        }
        let mut bytes = Vec::new();
        words.encode(&mut bytes).unwrap();
        let decoded = |written: &[u8]| Words::decode(&mut Reader::new(written));
        assert_eq!(decoded(&bytes), Ok(words));
        let (head, entries) = bytes.split_at(4);
        let mut listed: Vec<&[u8]> = entries.chunks(16 + 32 + 8 + 1).collect();
        listed.swap(0, 1);
        assert!(decoded(&[head, &listed.concat()].concat()).is_err());
        assert_eq!(PlaceId::of(&[1; 16]), Some(PlaceId([1; 16])));
        assert_eq!(WordId::of(&[1; 31]), None, "{}", to_hex(&[1]));
    }
}
