//! What a shard makes of the commands its senders sign: the key-value
//! model's own commands, or what a shard's own [`Rules`] read them as.
//!
//! Most shards hold data that clients write as they please, within the
//! writers a charter names: a command is a [`Command`] as it encodes. A
//! shard that keeps a record others rely on, such as the registry of the
//! global meta shard, takes only the changes its rules allow instead:
//! every replica reads each command alike, against the state as it
//! stands, into the key-value changes it makes, or refuses it.

use crate::rejection::{Fault, Undone};
use crate::view::Time;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::DecodeError;
use oleaph_crypto::{Chain, Principal, Trust};
use oleaph_levels::Level;
use oleaph_storage::{
    Abort, Barred, Call, Collect, Command, Deadline, FieldedState, Hand, Outcome, Part, Prefix,
    Span,
};

pub(crate) use self::credence::Credence;
pub use self::proofs::Proofs;
pub use self::reaps::Reaps;
use self::shared::{Quota, Tenant};
use super::terms::Terms;
use crate::order::Passing;
use crate::order::{Asked, Ingress};
use grounds::Grounds;

pub(crate) mod apps;
pub(crate) mod calls;
mod credence;
#[cfg(test)]
pub(crate) mod fixture;
pub(crate) mod grounds;
pub(crate) mod makeup;
mod proofs;
mod reaps;
pub(crate) mod roster;
pub(crate) mod shared;
pub(in crate::replica) mod spaces;
pub(crate) mod writers;

/// How long past the deadline of its transaction a decision is kept,
/// whoever asks to forget it: that long, whoever runs into a lock of the transaction can still ask how it was decided. An honest
/// collector waits longer, so that its clock may be ahead of the shard's.
const DECISIONS_KEPT: Duration = Duration::from_secs(300);

/// Why a shard does not hand keys over.
const UNRECORDED: &str = "the registry the shard follows records no such handover";

/// What a shard's rules read a command by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sight {
    /// All the shard holds: what one command changes, the next is read by.
    Whole,
    /// What no command of [keys alone](Command::is_of_keys) changes that
    /// they read out of what its sender signed: they read each such command
    /// alike before and after another applied.
    Apart,
}

/// A command as its sender signed it, for a shard's [`Rules`] to read.
#[derive(Debug, Clone, Copy)]
pub struct Payload<'c> {
    level: Level,
    bytes: &'c [u8],
}

impl<'c> Payload<'c> {
    /// `bytes`, sent to a shard that does commands by `level`.
    #[must_use]
    pub const fn new(level: Level, bytes: &'c [u8]) -> Self {
        Self { level, bytes }
    }

    /// The bytes.
    #[must_use]
    pub const fn bytes(self) -> &'c [u8] {
        self.bytes
    }

    /// The command of the key-value model that the bytes encode.
    ///
    /// # Errors
    ///
    /// Those of [`Command::decode`]: of a form that a later level brought, too.
    pub fn command(self) -> Result<Command, DecodeError> {
        Command::decode(self.level, self.bytes)
    }
}

/// How a shard reads the commands its senders sign into changes to its
/// key-value state.
///
/// Every replica of the shard must hold the same rules,
/// and they must read alike on every replica: from the state and the
/// command alone, at the moment of the shard's own clock, with no other, no
/// randomness and no I/O.
pub trait Rules: fmt::Debug + Send + Sync {
    /// What `command` does to `kv`, by who `signed` it and the moment it is by
    /// the shard's clock. Whether a call of an app tells the truth of who makes
    /// it is checked after.
    ///
    /// # Errors
    ///
    /// When the rules do not allow it, for the reason given, or `kv` cannot
    /// be read.
    fn read(
        &self,
        kv: &FieldedState,
        signed: (Principal, Deadline),
        command: Payload<'_>,
    ) -> Result<Command, Undone<Disallowed>>;

    /// What `command`, which came with `proofs` of what other shards hold,
    /// does to `kv`: whoever signed it, since the proofs speak for it.
    ///
    /// # Errors
    ///
    /// As [`Rules::read`], and always for rules that take no proofs, which
    /// do not say otherwise.
    fn shown(
        &self,
        _kv: &FieldedState,
        _proofs: &Proofs<'_>,
        _command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        Err(Disallowed::new("the shard's rules take no proofs").into())
    }

    /// How much the commands of each space may use of the shard in a
    /// second, for rules that let several share it. A command of the keys
    /// of one then counts against it, and past it changes nothing.
    fn quota(&self) -> Option<Quota> {
        None
    }

    /// Whether a guest of the shard's members may read what `kv` holds of
    /// each of `spans`: someone the members' operators do not know, who
    /// speaks for `guest`, if it showed whom.
    ///
    /// # Errors
    ///
    /// When the rules do not let it, for the reason given, or `kv` cannot be
    /// read. It is always so, even of no spans, for rules that do not say
    /// otherwise: a shard takes no guests then.
    fn shows(
        &self,
        _kv: &FieldedState,
        _guest: Option<Principal>,
        _spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        Err(guestless().into())
    }

    /// What they read `command`, which came with no proofs, by. Commands they
    /// read [apart](Sight::Apart) from one another may apply in several
    /// threads at once.
    fn sight(&self, _command: &[u8]) -> Sight {
        Sight::Whole
    }
}

/// Why a shard's rules do not allow a command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{why}")]
pub struct Disallowed {
    why: Arc<str>,
    /// What its sender is told became of the command.
    abort: Abort,
}

impl Disallowed {
    /// Disallowed for `reason`.
    #[must_use]
    pub fn new(reason: impl fmt::Display) -> Self {
        Self {
            why: reason.to_string().into(),
            abort: Abort::Barred(Barred::Unallowed),
        }
    }

    /// Disallowed for `reason`, as its space used its share of the
    /// shard for the second.
    pub(crate) fn spent(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Barred(Barred::Spent),
            ..Self::new(reason)
        }
    }

    /// Disallowed for `reason`, as its space holds as much as it may.
    pub(crate) fn full(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Barred(Barred::Full),
            ..Self::new(reason)
        }
    }

    /// Disallowed for `reason`, as too little is left of what was paid for
    /// its space.
    pub(crate) fn unpaid(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Barred(Barred::Unpaid),
            ..Self::new(reason)
        }
    }

    /// Disallowed for `reason`, as the shard has not heard the app's word that
    /// the caller shows.
    pub(crate) fn unheard(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Barred(Barred::Unheard),
            ..Self::new(reason)
        }
    }

    /// Disallowed for `reason`, as the time to take it passed.
    pub(crate) fn expired(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Expired,
            ..Self::new(reason)
        }
    }

    /// Disallowed for `reason`, as the shard awaits no such thing, or no
    /// more.
    pub(crate) fn unawaited(reason: impl fmt::Display) -> Self {
        Self {
            abort: Abort::Unawaited,
            ..Self::new(reason)
        }
    }

    /// What its sender is told became of the command.
    #[must_use]
    pub fn outcome(&self) -> Outcome {
        Outcome::Aborted(self.abort.clone())
    }
}

/// Why a shard that takes no guests shows one nothing.
fn guestless() -> Disallowed {
    Disallowed::new("the shard takes no guests")
}

/// What a shard reads its commands as.
#[derive(Debug, Clone, Default)]
pub(crate) enum Commands {
    /// The key-value model's own commands, as they encode, but for those
    /// no writer may ask of the shard: see [`ordinary`]. What is installed,
    /// the shard's controllers change.
    #[default]
    KeyValue,
    /// What these rules read them as.
    Ruled(Arc<dyn Rules>),
}

/// Why a command does not apply.
pub(crate) enum Unread {
    /// It is not a command.
    Garbled,
    /// The rules do not allow it.
    Disallowed(Disallowed),
    /// This member could not read the state the rules read.
    Fault(Fault),
}

impl From<Undone<Disallowed>> for Unread {
    fn from(undone: Undone<Disallowed>) -> Self {
        match undone {
            Undone::Refused(why) => Self::Disallowed(why),
            Undone::Fault(fault) => Self::Fault(fault),
        }
    }
}

/// Who signed a command, by what the shard lets it do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asker {
    /// One that controls the shard's apps: it changes what is installed.
    Controller(Principal),
    /// Any other.
    Writer(Principal),
}

impl Asker {
    /// `sender`, by what `terms` let it ask of the shard.
    pub(crate) fn of(sender: Principal, terms: &Terms) -> Self {
        if terms.controls(sender) {
            Self::Controller(sender)
        } else {
            Self::Writer(sender)
        }
    }

    const fn principal(self) -> Principal {
        match self {
            Self::Controller(principal) | Self::Writer(principal) => principal,
        }
    }
}

impl Commands {
    /// How much each space may use of the shard, if several share it.
    pub(crate) fn quota(&self) -> Option<Quota> {
        match self {
            Self::KeyValue => None,
            Self::Ruled(rules) => rules.quota(),
        }
    }

    /// The part of the shard that what `command` has said is of, if the
    /// shard's spaces share it: that whose apps it calls or changes, or where
    /// it tells something.
    pub(crate) fn area(&self, command: &Command) -> Option<Prefix> {
        let told = || {
            let telling = self.quota().and_then(|_| command.tells())?;
            let (tenant, _own) = Tenant::split(telling.home())?;
            Some(tenant.prefix())
        };
        command.place().cloned().or_else(told)
    }

    /// Whether `asked` only removes values that expired.
    pub(crate) fn reaps(&self, asked: &Asked) -> bool {
        *self == Self::KeyValue && asked.reaps().is_some_and(Reaps::is_one)
    }

    /// Whether a guest may read `spans` of `kv` at `now`, as [`Rules::shows`]
    /// tells: one who holds the last key of this chain, if it showed whom it
    /// speaks for, where the shard trusts these signers.
    pub(crate) fn shows(
        &self,
        (kv, now): (&FieldedState, Time),
        guest: Option<(&Chain, &Trust)>,
        spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        let speaking = |(chain, trust): (&Chain, &Trust)| {
            let session = chain.session(now.get(), trust);
            session.map(|_key| chain.sender())
        };
        let guest = guest.map(speaking).transpose().map_err(Disallowed::new)?;
        match self {
            Self::KeyValue => Err(guestless().into()),
            Self::Ruled(rules) => rules.shows(kv, guest, spans),
        }
    }

    /// What `ingress`, which asks `asked` of a shard that does commands by
    /// `level`, wants, as far as it says so itself.
    pub(crate) fn wanted(&self, (ingress, level): (&Ingress, Level), asked: &Asked) -> Wanted {
        match self {
            Self::KeyValue => asked.command().map_or(Wanted::Garbled, Wanted::Own),
            Self::Ruled(rules) => {
                Wanted::Ruled(Arc::clone(rules), (level, ingress.command().to_vec()))
            }
        }
    }
}

/// What a sender's command asks of the shard.
pub(crate) enum Wanted {
    /// This command of the key-value model.
    Own(Command),
    /// What these rules read these bytes as, where commands are done by the
    /// level.
    Ruled(Arc<dyn Rules>, (Level, Vec<u8>)),
    /// Nothing: it is not a command.
    Garbled,
}

impl Wanted {
    /// What it counts against, and its length, if the shard's rules count
    /// what its commands use.
    pub(crate) fn metered(&self) -> Option<(Quota, usize)> {
        match self {
            Self::Ruled(rules, (_, command)) => Some((rules.quota()?, command.len())),
            Self::Own(_) | Self::Garbled => None,
        }
    }

    /// The same, which came with `grounds`: as a command of the key-value
    /// model, if it came with none and the shard's rules read it as one of
    /// keys alone out of `kv`, whatever the commands of keys do that came
    /// before it and are not in `kv` yet.
    pub(crate) fn apart(
        self,
        kv: &FieldedState,
        signed: (Principal, Deadline),
        grounds: &Grounds,
    ) -> Self {
        let Self::Ruled(rules, (level, command)) = self else {
            return self;
        };
        let read = match rules.sight(&command) {
            Sight::Apart if grounds.proofs().is_empty() => {
                rules.read(kv, signed, Payload::new(level, &command)).ok()
            }
            Sight::Apart | Sight::Whole => None,
        };
        let own = read.filter(Command::is_of_keys);
        own.map_or_else(|| Self::Ruled(rules, (level, command)), Self::Own)
    }

    /// What it does to `kv` at `now`, signed by `asker`,
    /// where only what `passing` lets moves keys between shards, and
    /// `credence` tells whose word on a call's caller to take. The `proofs`
    /// that came with it are for the shard's rules, if it has any.
    pub(crate) fn read(
        self,
        (kv, passing, credence): (&FieldedState, Option<Passing<'_>>, Credence<'_>),
        (asker, now): (Asker, Deadline),
        proofs: &Proofs<'_>,
    ) -> Result<Command, Unread> {
        let signed = (asker.principal(), now);
        let vouched = |call: &Call| credence.takes(kv, call, signed);
        let wanted = match self {
            Self::Garbled => return Err(Unread::Garbled),
            Self::Ruled(rules, (level, command)) => {
                let read = if proofs.is_empty() {
                    rules.read(kv, signed, Payload::new(level, &command))
                } else {
                    rules.shown(kv, proofs, &command)
                };
                return match read.map_err(Unread::from)? {
                    Command::Call(call) => {
                        calls::call(call, asker.principal(), vouched).map_err(Unread::Disallowed)
                    }
                    other @ (Command::Kv(_) | _) => Ok(other),
                };
            }
            Self::Own(wanted) => wanted,
        };
        match (wanted, asker) {
            (Command::Install(install), Asker::Controller(_)) => calls::install(install),
            (Command::Call(call), _) => calls::call(call, asker.principal(), vouched),
            (Command::Ahead(ahead), _) => {
                let apart = |call: &Call| credence.vouches_apart(kv, call, signed);
                calls::ahead(ahead, asker.principal(), apart)
            }
            (Command::Mailed(mailed), _) => calls::mailed(mailed, kv, asker.principal()),
            (other @ (Command::Kv(_) | _), _) => ordinary(other, passing, now),
        }
        .map_err(Unread::Disallowed)
    }
}

/// `command`, if any writer may ask it of the shard at `now`.
///
/// What is installed is for the shard's controllers to change, the answer
/// to an outcall is not one writer's to give, and the shard has no word
/// but the writer's that an app wrote a part of a transaction: all are
/// refused, but for a part that changes nothing. Decisions on transactions across shards are forgotten only once
/// they were kept [`DECISIONS_KEPT`] long. Only a step `passing` lets hands
/// keys to another shard or takes them; sweeping what a handover left
/// changes nothing a read sees, and is always let.
fn ordinary(
    command: Command,
    passing: Option<Passing<'_>>,
    now: Deadline,
) -> Result<Command, Disallowed> {
    let let_pass = passing.is_some_and(|passing| passing.lets(&command));
    let refused = match &command {
        Command::Hand(_) if let_pass => return Ok(command),
        Command::Prepare(prepare) if prepare.part().hands().is_some() && !let_pass => UNRECORDED,
        Command::Kv(_)
        | Command::Txn(_)
        | Command::Decide(_)
        | Command::Script(_)
        | Command::Graph(_)
        | Command::Hand(Hand::Sweep)
        | Command::Tick => return Ok(command),
        Command::Hand(_) => UNRECORDED,
        Command::Prepare(prepare) if is_own(prepare.part()) => return Ok(command),
        Command::Whole(whole) if is_own(whole.prepare().part()) => return Ok(command),
        Command::Prepare(_) | Command::Whole(_) => "a writer may not write as an app",
        Command::Collect(Collect::Fence(horizon) | Collect::Forget(horizon)) => {
            if horizon.after(DECISIONS_KEPT) <= now {
                return Ok(command);
            }
            "decisions are not forgotten so soon"
        }
        Command::Install(_) => "only a controller may change what the shard has installed",
        Command::Outcalled(_) => "a writer may not answer an outcall",
        Command::Call(_) | Command::Ahead(_) | Command::Collect(_) | _ => {
            "the shard takes no such command"
        }
    };
    Err(Disallowed::new(refused))
}

/// Whether any writer may have the shard prepare `part`: one of no app, or one
/// that an app is said to have only read. Nothing comes of that but that the
/// shard looks whether the app is still of that version and may read it.
fn is_own(part: &Part) -> bool {
    part.writer().is_none() || part.only_reads()
}

/// Alike when both read commands as their own, or by the same rules.
impl PartialEq for Commands {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::KeyValue, Self::KeyValue) => true,
            (Self::Ruled(one), Self::Ruled(another)) => {
                std::ptr::addr_eq(Arc::as_ptr(one), Arc::as_ptr(another))
            }
            (Self::KeyValue, Self::Ruled(_)) | (Self::Ruled(_), Self::KeyValue) => false,
        }
    }
}

impl Eq for Commands {}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey, Trust};
    use oleaph_levels::Level;
    use oleaph_storage::{
        Collect, Command, Contents, Deadline, Digest, Draft, End, FieldedState, Hand, Handing,
        Install, OutcallId, Outcalled, Outline, Part, Passage, Prepare, Primary, SpaceId, Span,
        TxnId, Version, Way, Whole, WriteBatch, Writers,
    };

    use oleaph_shard::ShardId;

    use super::grounds::Grounds;
    use super::{
        Arc, Asker, Commands, Credence, DECISIONS_KEPT, Disallowed, Proofs, Rules, Time, Undone,
        Unread,
    };
    use crate::fixture::ingress;
    use crate::order::Asked;
    use crate::replica::terms::{Setting, Terms};

    fn sender() -> Principal {
        Principal::from_bytes(b"sender").unwrap()
    }

    /// Rules that do not say what a guest reads.
    #[derive(Debug)]
    struct Plain;

    impl Rules for Plain {
        fn read(
            &self,
            _kv: &FieldedState,
            _signed: (Principal, Deadline),
            _command: super::Payload<'_>,
        ) -> Result<Command, Undone<Disallowed>> {
            Ok(Command::Kv(WriteBatch::new()))
        }
    }

    #[test]
    fn a_shard_takes_no_guests_unless_its_rules_say_what_they_read() {
        let (kv, trust) = (FieldedState::default(), Trust::keys_only());
        let chain =
            Chain::direct(SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]).verifying_key());
        assert!(chain.session(0, &trust).is_ok());
        for commands in [Commands::KeyValue, Commands::Ruled(Arc::new(Plain))] {
            let guest = Some((&chain, &trust));
            let shown = commands.shows((&kv, Time::ZERO), guest, &[]);
            assert!(matches!(shown, Err(Undone::Refused(_))), "{shown:?}");
        }
    }

    /// Why the shard refuses `command` at `now`; nothing when it takes it
    /// as it is.
    fn refusal(command: &Command, now: Deadline) -> String {
        refused_on(&Terms::first(), command, now)
    }

    /// Why the shard refuses `command` at `now`, on `terms`; nothing when
    /// it takes it as it is.
    fn refused_on(terms: &Terms, command: &Command, now: Deadline) -> String {
        let bytes = command.clone().encode().unwrap().payload().to_vec();
        let signed = (Asker::of(sender(), terms), now);
        let kv = FieldedState::default();
        let trust = Trust::keys_only();
        let asking = ingress(1, 1, bytes);
        let asked = Asked::of(&asking, Level::FIRST);
        let (shard, apps) = (
            oleaph_shard::ShardState::default().shard().clone(),
            super::apps::Apps::new(),
        );
        let credence = Credence::new(&trust, None, (&shard, &apps), &asked);
        let seen = (&kv, None, credence);
        let grounds = Grounds::default();
        let proofs = Proofs::new((ShardId::new(1), terms, Deadline::ZERO), &grounds);
        let wanted = Commands::KeyValue.wanted((&asking, Level::FIRST), &asked);
        match wanted.read(seen, signed, &proofs) {
            Ok(read) => {
                assert_eq!(&read, command, "as it is");
                String::new()
            }
            Err(Unread::Fault(fault)) => fault.to_string(),
            Err(Unread::Disallowed(why)) => why.to_string(),
            Err(Unread::Garbled) => panic!("garbled"),
        }
    }

    #[test]
    fn a_writer_writes_but_neither_installs_nor_answers() {
        let batch = WriteBatch::new().put("a", "1");
        for command in [Command::Kv(batch), Command::Tick] {
            assert_eq!(refusal(&command, Deadline::ZERO), "");
        }
        let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
        let cases = [
            (Command::Install(Install::Writers(Writers::Apps)), "install"),
            (Command::Outcalled(fired), "outcall"),
        ];
        for (command, word) in cases {
            let refused = refusal(&command, Deadline::MAX);
            assert!(refused.contains(word), "{refused}");
        }
    }

    #[test]
    fn a_writer_prepares_a_part_as_itself_and_not_as_an_app() {
        let mut draft = Draft::new(Version::new(1));
        draft.put("app/shop/a", "1");
        let own = draft.into_part(SpaceId::DEFAULT);
        let prepare = |part: Part| {
            let primary = Primary::new(SpaceId::DEFAULT, "a");
            let outline = Outline::alone(&part).unwrap();
            let (id, deadline) = (TxnId::new(1), Deadline::from_millis(9));
            Command::Prepare(Prepare::new(id, primary, deadline, outline, part))
        };
        assert_eq!(refusal(&prepare(own.clone()), Deadline::ZERO), "");
        let app = own.by("shop".parse().unwrap(), Digest::component(b"shop"));
        assert!(refusal(&prepare(app), Deadline::ZERO).contains("as an app"));
        let mut reads = Draft::new(Version::new(1));
        reads.note_read(b"app/shop/a");
        let read = reads.into_part(SpaceId::DEFAULT);
        let by_app = read.by("shop".parse().unwrap(), Digest::component(b"shop"));
        assert_eq!(refusal(&prepare(by_app), Deadline::ZERO), "", "it read");
    }

    #[test]
    fn a_controller_installs_but_answers_no_outcall() {
        let terms = Terms::first().with(Setting::Control(sender()));
        let install = Command::Install(Install::Writers(Writers::Apps));
        assert_eq!(refused_on(&terms, &install, Deadline::ZERO), "");
        let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
        assert_ne!(
            refused_on(&terms, &Command::Outcalled(fired), Deadline::ZERO),
            ""
        );
        let other = Principal::from_bytes(b"other").unwrap();
        let theirs = Terms::first().with(Setting::Control(other));
        assert_ne!(
            refused_on(&theirs, &install, Deadline::ZERO),
            "",
            "another's"
        );
    }

    #[test]
    fn no_command_hands_keys_over_unrecorded() {
        let nothing = || Draft::new(Version::ZERO).into_part(SpaceId::DEFAULT);
        let prepare = |part: Part| {
            let outline = Outline::of([part.digest().unwrap()]).unwrap();
            let primary = Primary::new(SpaceId::DEFAULT, "a");
            let deadline = Deadline::from_millis(9);
            let id = TxnId::new(1);
            Command::Prepare(Prepare::new(id, primary, deadline, outline, part))
        };
        let contents = Contents::new([0; 32]);
        let span = Span::new("m", End::Unbounded).unwrap();
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        let passage = Passage::new(
            TxnId::new(1),
            primary,
            Deadline::from_millis(9),
            span.clone(),
        );
        let handing = Handing::new(Way::Take, span, contents);
        for command in [
            Command::Hand(Hand::Still(passage)),
            prepare(nothing().handing(handing)),
        ] {
            let refused = refusal(&command, Deadline::ZERO);
            assert!(refused.contains("no such handover"), "{refused}");
        }
        assert_eq!(
            refusal(&prepare(nothing()), Deadline::ZERO),
            "",
            "it hands nothing"
        );
        assert_eq!(
            refusal(&Command::Hand(Hand::Sweep), Deadline::ZERO),
            "",
            "sweeping"
        );
    }

    #[test]
    fn no_writer_writes_a_whole_transaction_as_an_app() {
        let whole = |part: Part| {
            let primary = Primary::new(SpaceId::DEFAULT, "a");
            let whole = Whole::new(TxnId::new(1), primary, Deadline::from_millis(9), part);
            Command::Whole(whole.unwrap().unwrap())
        };
        let part = || Draft::new(Version::ZERO).into_part(SpaceId::DEFAULT);
        assert_eq!(refusal(&whole(part()), Deadline::ZERO), "");
        let mut draft = Draft::new(Version::ZERO);
        draft.put("app/shop/a", "1");
        let theirs = draft.into_part(SpaceId::DEFAULT);
        let theirs = theirs.by("shop".parse().unwrap(), Digest::component(b"shop"));
        let refused = refusal(&whole(theirs), Deadline::ZERO);
        assert!(refused.contains("as an app"), "{refused}");
    }

    #[test]
    fn decisions_are_forgotten_only_once_they_were_kept() {
        let horizon = Deadline::from_millis(1_000);
        let kept = horizon.after(DECISIONS_KEPT);
        for step in [Collect::Fence, Collect::Forget] {
            let command = Command::Collect(step(horizon));
            assert_eq!(refusal(&command, kept), "", "kept");
            assert_ne!(refusal(&command, kept.before()), "", "too soon");
            let last = Command::Collect(step(Deadline::MAX));
            assert_ne!(refusal(&last, kept), "", "of all to come");
        }
    }
}
