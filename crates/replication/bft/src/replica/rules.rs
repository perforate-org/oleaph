//! What a shard makes of the commands its senders sign: the key-value
//! model's own commands, or what a shard's own [`Rules`] read them as.
//!
//! Most shards hold data that clients write as they please, within the
//! writers a charter names: a command is a [`Command`] as it encodes. A
//! shard that keeps a record others rely on, such as the registry of the
//! global meta shard, takes only the changes its rules allow instead:
//! every replica reads each command alike, against the state as it
//! stands, into the key-value changes it makes, or refuses it.

use std::fmt;
use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_shard::Shard;
use oleaph_storage::{Collect, Command, Deadline, Encoded, Hand, KvState, Passage, Way};

use crate::committee::Conveyance;

pub(crate) mod apps;
mod calls;
#[cfg(test)]
pub(crate) mod fixture;
pub(crate) mod grounds;

/// How long past the deadline of its transaction a decision is kept, in
/// milliseconds, whoever asks to forget it: that long, whoever runs into a
/// lock of the transaction can still ask how it was decided. An honest
/// collector waits longer, so that its clock may be ahead of the shard's.
const DECISIONS_KEPT: u64 = 300_000;

/// Why a shard does not hand keys over.
const UNRECORDED: &str = "the registry the shard follows records no such handover";

/// How a shard reads the commands its senders sign into changes to its
/// key-value state.
///
/// Every replica of the shard must hold the same rules,
/// and they must read alike on every replica: from the state and the
/// command alone, with no clock, no randomness and no I/O.
pub trait Rules: fmt::Debug + Send + Sync {
    /// What `command`, which `sender` signed, does to `kv`.
    ///
    /// # Errors
    ///
    /// When the rules do not allow it, for the reason given.
    fn read(&self, kv: &KvState, sender: Principal, command: &[u8]) -> Result<Command, Disallowed>;
}

/// Why a shard's rules do not allow a command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Disallowed(Arc<str>);

impl Disallowed {
    /// Disallowed for `reason`.
    #[must_use]
    pub fn new(reason: impl fmt::Display) -> Self {
        Self(reason.to_string().into())
    }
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
    const fn principal(self) -> Principal {
        match self {
            Self::Controller(principal) | Self::Writer(principal) => principal,
        }
    }
}

/// What a shard may hand over to another now, or take: the conveyance the
/// registry it follows holds open, if any.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Passing<'terms> {
    conveyance: &'terms Conveyance,
    way: Way,
}

impl<'terms> Passing<'terms> {
    /// As `conveyance` says of `here`, as it is, at the moment `now`.
    pub(crate) fn of(conveyance: &'terms Conveyance, here: &Shard, now: Deadline) -> Option<Self> {
        if conveyance.until().has_passed(now) {
            return None;
        }
        let way = conveyance.way(here)?;
        Some(Self { conveyance, way })
    }

    /// Whether `command`, which moves keys between shards, is a step of it:
    /// of its transaction, over its span, going its way, and with no
    /// deadline past the conveyance's.
    fn lets(self, command: &Command) -> bool {
        let passes = |way: Way, passage: &Passage| {
            let (id, span, until) = (passage.id(), passage.span(), passage.deadline());
            way == self.way && self.conveyance.is_made_by(id, span, until)
        };
        match command {
            Command::Hand(Hand::Open(passage)) => passes(Way::Take, passage),
            Command::Hand(Hand::Still(passage)) => passes(Way::Give, passage),
            // Its span and deadline are the passage's it was opened with.
            Command::Hand(Hand::Stage(id, _)) => {
                self.way == Way::Take && *id == self.conveyance.id()
            }
            Command::Prepare(prepare) => prepare.part().hands().is_some_and(|handing| {
                let (id, until) = (prepare.id(), prepare.deadline());
                handing.way() == self.way && self.conveyance.is_made_by(id, handing.span(), until)
            }),
            Command::Kv(_)
            | Command::Txn(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Script(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Graph(_)
            | Command::Hand(_)
            | Command::Tick
            | _ => false,
        }
    }
}

impl Commands {
    /// What `command`, which `asker` signed, does to `kv` at `now`,
    /// where only what `passing` lets moves keys between shards.
    pub(crate) fn read(
        &self,
        (kv, passing): (&KvState, Option<Passing<'_>>),
        (asker, now): (Asker, Deadline),
        command: Vec<u8>,
    ) -> Result<Command, Unread> {
        match self {
            Self::KeyValue => Encoded::decode(command)
                .map_err(|_| Unread::Garbled)
                .and_then(|encoded| {
                    let wanted = encoded.into_command();
                    match (wanted, asker) {
                        (Command::Install(install), Asker::Controller(_)) => {
                            calls::install(install)
                        }
                        (Command::Call(call), _) => calls::call(call, asker.principal()),
                        (Command::Ahead(ahead), _) => calls::ahead(ahead, asker.principal()),
                        (other @ (Command::Kv(_) | _), _) => ordinary(other, passing, now),
                    }
                    .map_err(Unread::Disallowed)
                }),
            Self::Ruled(rules) => rules
                .read(kv, asker.principal(), &command)
                .map_err(Unread::Disallowed),
        }
    }
}

/// `command`, if any writer may ask it of the shard at `now`.
///
/// What is installed is for the shard's controllers to change, the answer
/// to an outcall is not one writer's to give, and the shard has no word
/// but the writer's that an app wrote a part of a transaction: all are
/// refused. Decisions on transactions across shards are forgotten only once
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
        Command::Prepare(prepare) if prepare.part().writer().is_none() => return Ok(command),
        Command::Prepare(_) => "a writer may not write as an app",
        Command::Collect(Collect::Fence(horizon) | Collect::Forget(horizon)) => {
            if horizon.millis().saturating_add(DECISIONS_KEPT) <= now.millis() {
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
    use oleaph_crypto::Principal;
    use oleaph_storage::{
        Collect, Command, Contents, Deadline, Digest, Draft, End, Hand, Handing, Install, KvState,
        NamespaceId, OutcallId, Outcalled, Outline, Part, Passage, Prepare, Primary, Span, TxnId,
        Version, Way, WriteBatch, Writers,
    };

    use super::{Commands, DECISIONS_KEPT, Unread};
    use crate::replica::terms::{Setting, Terms};

    fn sender() -> Principal {
        Principal::from_bytes(b"sender").unwrap()
    }

    /// Why the shard refuses `command` at `now`; nothing when it takes it
    /// as it is.
    fn refusal(command: &Command, now: u64) -> String {
        refused_on(&Terms::first(), command, now)
    }

    /// Why the shard refuses `command` at `now`, on `terms`; nothing when
    /// it takes it as it is.
    fn refused_on(terms: &Terms, command: &Command, now: u64) -> String {
        let bytes = command.clone().encode().unwrap().payload().to_vec();
        let signed = (terms.asker(sender()), Deadline::new(now));
        match Commands::KeyValue.read((&KvState::default(), None), signed, bytes) {
            Ok(read) => {
                assert_eq!(&read, command, "as it is");
                String::new()
            }
            Err(Unread::Disallowed(why)) => why.to_string(),
            Err(Unread::Garbled) => panic!("garbled"),
        }
    }

    #[test]
    fn a_writer_writes_but_neither_installs_nor_answers() {
        let batch = WriteBatch::new().put("a", "1");
        for command in [Command::Kv(batch), Command::Tick] {
            assert_eq!(refusal(&command, 0), "");
        }
        let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
        let cases = [
            (Command::Install(Install::Writers(Writers::Apps)), "install"),
            (Command::Outcalled(fired), "outcall"),
        ];
        for (command, word) in cases {
            let refused = refusal(&command, u64::MAX);
            assert!(refused.contains(word), "{refused}");
        }
    }

    #[test]
    fn a_writer_prepares_a_part_as_itself_and_not_as_an_app() {
        let mut draft = Draft::new(Version::new(1));
        draft.put("app/shop/a", "1");
        let own = draft.into_part(NamespaceId::DEFAULT);
        let prepare = |part: Part| {
            let primary = Primary::new(NamespaceId::DEFAULT, "a");
            let outline = Outline::alone(&part).unwrap();
            let (id, deadline) = (TxnId::new(1), Deadline::new(9));
            Command::Prepare(Prepare::new(id, primary, deadline, outline, part))
        };
        assert_eq!(refusal(&prepare(own.clone()), 0), "");
        let app = own.by("shop".parse().unwrap(), Digest::component(b"shop"));
        assert!(refusal(&prepare(app), 0).contains("as an app"));
    }

    #[test]
    fn a_controller_installs_but_answers_no_outcall() {
        let terms = Terms::first().with(Setting::Control(sender()));
        let install = Command::Install(Install::Writers(Writers::Apps));
        assert_eq!(refused_on(&terms, &install, 0), "");
        let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
        assert_ne!(refused_on(&terms, &Command::Outcalled(fired), 0), "");
        let other = Principal::from_bytes(b"other").unwrap();
        let theirs = Terms::first().with(Setting::Control(other));
        assert_ne!(refused_on(&theirs, &install, 0), "", "another's");
    }

    #[test]
    fn no_command_hands_keys_over_unrecorded() {
        let nothing = || Draft::new(Version::ZERO).into_part(NamespaceId::DEFAULT);
        let prepare = |part: Part| {
            let outline = Outline::of([part.digest().unwrap()]).unwrap();
            let primary = Primary::new(NamespaceId::DEFAULT, "a");
            let deadline = Deadline::new(9);
            let id = TxnId::new(1);
            Command::Prepare(Prepare::new(id, primary, deadline, outline, part))
        };
        let contents = Contents::new([0; 32]);
        let span = Span::new("m", End::Unbounded).unwrap();
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        let passage = Passage::new(TxnId::new(1), primary, Deadline::new(9), span.clone());
        let handing = Handing::new(Way::Take, span, contents);
        for command in [
            Command::Hand(Hand::Still(passage)),
            prepare(nothing().handing(handing)),
        ] {
            let refused = refusal(&command, 0);
            assert!(refused.contains("no such handover"), "{refused}");
        }
        assert_eq!(refusal(&prepare(nothing()), 0), "", "it hands nothing");
        assert_eq!(refusal(&Command::Hand(Hand::Sweep), 0), "", "sweeping");
    }

    #[test]
    fn decisions_are_forgotten_only_once_they_were_kept() {
        let horizon = 1_000;
        let kept = horizon + DECISIONS_KEPT;
        for step in [Collect::Fence, Collect::Forget] {
            let command = Command::Collect(step(Deadline::new(horizon)));
            assert_eq!(refusal(&command, kept), "", "kept");
            assert_ne!(refusal(&command, kept - 1), "", "too soon");
            let last = Command::Collect(step(Deadline::new(u64::MAX)));
            assert_ne!(refusal(&last, kept), "", "of all to come");
        }
    }
}
