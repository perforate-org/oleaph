//! Messages from one app to another: a call of a procedure of an app in
//! the same space, which may lie on another shard, sent through the
//! outbox and delivered exactly once.
//!
//! A message waits in its sender's outbox as an outcall does, stamped as
//! the call that sent it applies with a [`Delivery`]: an id no other
//! message has, and the moment after which it is no longer delivered. The
//! sender's leader proposes the call of the procedure on the shard of the
//! keys it declares, carrying that stamp, and hands what it came to back
//! to the sender's handler. A leader may deliver one message twice, as
//! when leadership moved before the answer applied: the receiving shard
//! keeps what each delivery it applied replied until an hour after the
//! delivery's moment, and answers a second with the first's reply,
//! running nothing. Past that moment it takes no delivery of the message
//! at all, so it never runs one twice, whatever the shards' clocks say:
//! it answers a delivery it did not take as expired while it would still
//! remember taking it, and as forgotten after, when it cannot tell
//! (`specs/messages` checks this).

use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_logs::RequestId;

use super::daemon::DaemonCall;
use super::{Handing, put_each, read_each};
use crate::across::Deadline;
use crate::command::app::AppName;
use crate::error::{Error, Result};
use crate::outcome::Interpreted;
use crate::version::Version;

/// How long a message may wait to be delivered.
pub const LIFE: Duration = Duration::from_secs(60 * 60);

/// A call of the procedure `procedure` of the app `app`, on the keys
/// under the prefixes `prefixes` of its area, given `args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    app: AppName,
    procedure: Box<[u8]>,
    prefixes: Vec<Vec<u8>>,
    args: Vec<Vec<u8>>,
    delivery: Option<Delivery>,
}

impl Message {
    /// A call of `procedure` of `app`, which declares the keys under
    /// `prefixes` of the app's area, given `args`.
    #[must_use]
    pub fn new(app: AppName, procedure: &[u8], prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        Self {
            app,
            procedure: procedure.into(),
            prefixes,
            args,
            delivery: None,
        }
    }

    /// How it is delivered, once a shard keeps it in its outbox, and its
    /// call's parts: the app, the procedure, the prefixes it declares and
    /// the arguments.
    pub(super) fn delivering(&self) -> Option<(Delivery, Handing)> {
        Some((self.delivery?, self.parts()))
    }

    /// Its call's parts: the app, the procedure, the prefixes it declares and
    /// the arguments.
    pub(super) fn parts(&self) -> Handing {
        (
            self.app.clone(),
            self.procedure.to_vec(),
            self.prefixes.clone(),
            self.args.clone(),
        )
    }

    /// It stamped as the call that sent it applies: by the call whose
    /// first key is `home`, applied at `at`, as its `index`th outcall, on
    /// the shard's clock `now`.
    pub(crate) fn stamped(
        mut self,
        home: &[u8],
        (at, index): (Version, u32),
        now: Deadline,
    ) -> Self {
        let mut named = home.to_vec();
        named.extend_from_slice(&at.get().to_le_bytes());
        named.extend_from_slice(&index.to_le_bytes());
        self.delivery = Some(Delivery {
            id: MessageId(sha1_smol::Sha1::from(&named).digest().bytes()),
            until: now.after(LIFE),
        });
        self
    }

    /// Appends `app | procedure | count u32 | prefix* | count u32 | arg*`,
    /// then `0`, or `1 | delivery` once stamped, each procedure, prefix
    /// and arg length prefixed.
    ///
    /// # Errors
    ///
    /// When a part is longer than its prefix counts.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.app.encode(out)?;
        put_bytes(out, &self.procedure).map_err(Error::too_large)?;
        put_each(out, &self.prefixes)?;
        put_each(out, &self.args)?;
        Delivery::put(self.delivery, out);
        Ok(())
    }

    /// Reads what [`Message::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are no message.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let app = AppName::decode(reader)?;
        Ok(Self {
            app,
            procedure: reader.bytes()?.into(),
            prefixes: read_each(reader)?,
            args: read_each(reader)?,
            delivery: Delivery::read(reader)?,
        })
    }
}

/// Which message: no other message has the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageId([u8; 20]);

impl MessageId {
    /// The id of these bytes.
    #[must_use]
    pub const fn new(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(&self) -> &[u8; 20] {
        &self.0
    }
}

/// What names the call of a daemon's program, as no message that somebody
/// sends is named.
impl TryFrom<&DaemonCall> for MessageId {
    type Error = Error;

    fn try_from(call: &DaemonCall) -> Result<Self> {
        let mut named = Vec::new();
        call.encode(&mut named)?;
        let named = blake3::derive_key(OF_DAEMON, &named);
        Ok(Delivery::of(&named, Deadline::ZERO).id())
    }
}

/// The number of the request that delivers the message, which is the same
/// wherever it is made of the id.
impl From<MessageId> for RequestId {
    fn from(id: MessageId) -> Self {
        Self::hashed(id.0.first_chunk().copied().unwrap_or_default())
    }
}

/// Which message a delivery is, and until when it may be delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Delivery {
    id: MessageId,
    until: Deadline,
}

/// The delivery, until that moment, of the call that was given this random
/// value and has nothing else to tell it from others: no message that
/// somebody sends is named so.
impl From<([u8; 32], Deadline)> for Delivery {
    fn from((value, until): ([u8; 32], Deadline)) -> Self {
        Self::of(&blake3::derive_key(KNOWN, &value), until)
    }
}

impl Delivery {
    /// How many bytes one takes.
    pub const LEN: usize = 28;

    /// The delivery of the message `id`, until `until`.
    #[must_use]
    pub const fn new(id: MessageId, until: Deadline) -> Self {
        Self { id, until }
    }

    /// The delivery, until `until`, of the message `named` names: bytes
    /// that name no other message, which its id is derived from.
    #[must_use]
    pub fn of(named: &[u8], until: Deadline) -> Self {
        let hash = blake3::derive_key(NAMED, named);
        let id = hash
            .get(..20)
            .and_then(|id| id.try_into().ok())
            .unwrap_or([0; 20]);
        Self::new(MessageId(id), until)
    }

    /// The message it delivers: no other message has this id.
    #[must_use]
    pub const fn id(self) -> MessageId {
        self.id
    }

    /// The moment after which the message is no longer delivered.
    #[must_use]
    pub const fn until(self) -> Deadline {
        self.until
    }

    /// The moment the call that sent the message applied, on its shard's
    /// clock.
    pub(crate) fn sent(self) -> Deadline {
        self.until.ago(LIFE)
    }

    /// Appends `0` for none, or `1 | id [20] | until u64`.
    fn put(delivery: Option<Self>, out: &mut Vec<u8>) {
        match delivery {
            None => out.push(NONE),
            Some(delivery) => {
                out.push(SOME);
                delivery.encode(out);
            }
        }
    }

    /// Reads what [`Delivery::put`] wrote off the front of `reader`.
    fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NONE => Ok(None),
            SOME => Self::decode(reader).map(Some),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// Appends `id [20] | until u64`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&<[u8; Self::LEN]>::from(self));
    }

    /// Reads what [`Delivery::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(reader.read::<[u8; Self::LEN]>()?.into())
    }
}

/// `id [20] | until u64`.
impl From<Delivery> for [u8; Delivery::LEN] {
    fn from(delivery: Delivery) -> Self {
        let mut bytes = [0; Delivery::LEN];
        let (id, until) = bytes.split_at_mut(20);
        id.copy_from_slice(&delivery.id.0);
        until.copy_from_slice(&delivery.until.nanos().to_le_bytes());
        bytes
    }
}

impl From<[u8; Self::LEN]> for Delivery {
    fn from(bytes: [u8; Self::LEN]) -> Self {
        let (mut id, mut until) = ([0; 20], [0; 8]);
        let (first, rest) = bytes.split_at(20);
        id.copy_from_slice(first);
        until.copy_from_slice(rest);
        let until = Deadline::from_nanos(u64::from_le_bytes(until));
        Self::new(MessageId(id), until)
    }
}

/// That a call took the message it delivers: how it was delivered, the
/// first key of the call, whose shard remembers it, and what the call
/// replied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Took {
    delivery: Delivery,
    home: Vec<u8>,
    reply: Interpreted,
}

impl Took {
    /// The call whose first key is `home` took the message of `delivery`,
    /// and replied `reply`.
    pub(crate) const fn new(delivery: Delivery, home: Vec<u8>, reply: Interpreted) -> Self {
        Self {
            delivery,
            home,
            reply,
        }
    }

    /// How the message was delivered.
    pub(crate) const fn delivery(&self) -> Delivery {
        self.delivery
    }

    /// The first key of the call, and what it replied.
    pub(crate) fn into_parts(self) -> (Vec<u8>, Interpreted) {
        (self.home, self.reply)
    }

    /// Appends `id [20] | until u64 | home | reply`, the home length
    /// prefixed and the reply as [`Interpreted`] encodes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.delivery.encode(out);
        put_bytes(out, &self.home).map_err(Error::too_large)?;
        self.reply.encode(out).map_err(Error::too_large)
    }

    /// Reads what [`Took::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            delivery: Delivery::decode(reader)?,
            home: reader.bytes()?.to_vec(),
            reply: Interpreted::decode(reader)?,
        })
    }
}

/// The context that the id of a message [`Delivery::of`] names is
/// derived in.
const NAMED: &str = "oleaph 2026-12 named message";

/// The context that what names a call by its random value is derived in.
const KNOWN: &str = "oleaph 2027-01 what names a call by its draw";

/// The context that what names a daemon's call is derived in.
const OF_DAEMON: &str = "oleaph 2027-01 what names a call of a daemon";

/// The tag of no delivery.
const NONE: u8 = 0;
/// The tag of a delivery.
const SOME: u8 = 1;
