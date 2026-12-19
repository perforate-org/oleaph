//! Messages from one app to another: a call of a procedure of an app in
//! the same namespace, which may lie on another shard, sent through the
//! outbox and delivered exactly once.
//!
//! A message waits in its sender's outbox as an outcall does, stamped as
//! the call that sent it applies with a [`Delivery`]: an id no other
//! message has, and the moment after which it is no longer delivered. The
//! sender's leader proposes the call of the procedure on the shard of the
//! keys it declares, carrying that stamp, and hands what it came to back
//! to the sender's handler. A leader may deliver one message twice, as
//! when leadership moved before the answer applied: the receiving shard
//! keeps what each delivery it applied replied until the delivery's
//! moment passes, and answers a second with the first's reply, running
//! nothing. Past that moment it takes no delivery of the message at all,
//! so it never runs one twice, whatever the shards' clocks say.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::Handing;
use crate::across::Deadline;
use crate::command::install::AppName;
use crate::error::{Error, Result};
use crate::outcome::{Abort, Interpreted};
use crate::version::Version;

/// How long a message may wait to be delivered.
pub const LIFE: Duration = Duration::from_secs(60 * 60);

/// A call of the procedure `procedure` of the app `app`, on the keys
/// under the prefixes `prefixes` of its space, given `args`.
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
    /// `prefixes` of the app's space, given `args`.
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

    /// The app it calls.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Its call's parts: the app, the procedure, the prefixes it declares
    /// and the arguments.
    pub(crate) fn parts(&self) -> Handing {
        (
            self.app.clone(),
            self.procedure.to_vec(),
            self.prefixes.clone(),
            self.args.clone(),
        )
    }

    /// How it is delivered, once a shard keeps it in its outbox.
    #[must_use]
    pub const fn delivery(&self) -> Option<Delivery> {
        self.delivery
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
        let life = u64::try_from(LIFE.as_millis()).unwrap_or(u64::MAX);
        self.delivery = Some(Delivery {
            id: MessageId(sha1_smol::Sha1::from(&named).digest().bytes()),
            until: Deadline::new(now.millis().saturating_add(life)),
        });
        self
    }

    /// Appends `app | procedure | count u32 | prefix* | count u32 | arg*`,
    /// then `0`, or `1 | delivery` once stamped, each procedure, prefix
    /// and arg length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.app.encode(out)?;
        put_bytes(out, &self.procedure).map_err(Error::too_large)?;
        for list in [&self.prefixes, &self.args] {
            let count = u32::try_from(list.len()).map_err(|_| Error::BatchTooLarge)?;
            out.extend_from_slice(&count.to_le_bytes());
            for bytes in list {
                put_bytes(out, bytes).map_err(Error::too_large)?;
            }
        }
        Delivery::put(self.delivery, out);
        Ok(())
    }

    /// Reads what [`Message::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let app = AppName::decode(reader)?;
        let procedure = reader.bytes()?.into();
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..reader.read::<u32>()? {
                list.push(reader.bytes()?.to_vec());
            }
        }
        let [prefixes, args] = lists;
        Ok(Self {
            app,
            procedure,
            prefixes,
            args,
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

/// Which message a delivery is, and until when it may be delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Delivery {
    id: MessageId,
    until: Deadline,
}

impl Delivery {
    /// The delivery of the message `id`, until `until`.
    #[must_use]
    pub const fn new(id: MessageId, until: Deadline) -> Self {
        Self { id, until }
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

    /// Appends `0` for none, or `1 | id [20] | until u64`.
    pub(crate) fn put(delivery: Option<Self>, out: &mut Vec<u8>) {
        match delivery {
            None => out.push(NONE),
            Some(Self { id, until }) => {
                out.push(SOME);
                out.extend_from_slice(id.bytes());
                until.encode(out);
            }
        }
    }

    /// Reads what [`Delivery::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NONE => Ok(None),
            SOME => Ok(Some(Self {
                id: MessageId(reader.read()?),
                until: Deadline::decode(reader)?,
            })),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The tag of no delivery.
const NONE: u8 = 0;
/// The tag of a delivery.
const SOME: u8 = 1;

/// The messages a shard took, each until its delivery's moment passes,
/// with what the call that took it replied: what answers a second
/// delivery of one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Received(BTreeMap<MessageId, Taken>);

/// A message a shard took: until when, the first key of the call that
/// took it, the version it applied at, and what it replied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Taken {
    until: Deadline,
    home: Vec<u8>,
    at: Version,
    reply: Interpreted,
}

impl Received {
    /// None taken.
    pub(crate) const EMPTY: Self = Self(BTreeMap::new());

    /// Whether to run the call that makes `delivery` at `now`: `None`
    /// when it is to run, or the version and reply of the call that
    /// took the message before. Forgets each message whose moment passed
    /// by `now`, as no delivery of it is taken any more.
    ///
    /// # Errors
    ///
    /// [`Abort::Expired`] when the moment of `delivery` passed by `now`
    /// and the shard did not take the message before.
    pub(crate) fn admit(
        &mut self,
        delivery: Delivery,
        now: Deadline,
    ) -> Result<Option<(Version, Interpreted)>, Abort> {
        self.0.retain(|_, taken| !taken.until.has_passed(now));
        if let Some(taken) = self.0.get(&delivery.id) {
            return Ok(Some((taken.at, taken.reply.clone())));
        }
        if delivery.until.has_passed(now) {
            return Err(Abort::Expired);
        }
        Ok(None)
    }

    /// Notes that the call whose first key is `home`, applied at `at`,
    /// took the message of `delivery`, and replied `reply`.
    pub(crate) fn took(
        &mut self,
        delivery: Delivery,
        (home, at): (Vec<u8>, Version),
        reply: Interpreted,
    ) {
        let _new = self.0.insert(
            delivery.id,
            Taken {
                until: delivery.until,
                home,
                at,
                reply,
            },
        );
    }

    /// The messages a half of a split from `at` on took, which this half
    /// then no longer holds: those whose calls' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let (kept, moved) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(_, taken)| taken.home.as_slice() < at);
        self.0 = kept;
        Self(moved)
    }

    /// Appends `count u32 | (id [20] | until u64 | home | at u64 |
    /// reply)*` in id order, each home length prefixed and each reply as
    /// [`Interpreted`] encodes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (id, taken) in &self.0 {
            out.extend_from_slice(id.bytes());
            taken.until.encode(out);
            put_bytes(out, &taken.home)?;
            out.extend_from_slice(&taken.at.get().to_le_bytes());
            taken.reply.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Received::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the ids are out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut received = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = MessageId(reader.read()?);
            if received
                .last_key_value()
                .is_some_and(|(before, _)| *before >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let taken = Taken {
                until: Deadline::decode(reader)?,
                home: reader.bytes()?.to_vec(),
                at: Version::new(reader.read()?),
                reply: Interpreted::decode(reader)?,
            };
            let _new = received.insert(id, taken);
        }
        Ok(Self(received))
    }
}
