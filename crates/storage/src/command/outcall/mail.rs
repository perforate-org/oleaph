//! What an app asks of a daemon of its space: an HTTP request to the
//! daemon's program, whose answer comes back once.
//!
//! A mail waits in its shard's outbox as an outcall does, until the app was
//! told what came of it. The shard numbers its mails to each daemon as the
//! calls that send them apply. The shard's leader brings a mail to the
//! daemon's mailbox, maybe more than once, and the mailbox tells by the
//! number whether it had it before. No clock is involved in that, so a mail
//! may wait for as long as the daemon is away; the mailbox gives up one that
//! nobody took on within [`LIFE`].
//!
//! `specs/mailbox` models this.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cow::Id;
use oleaph_crypto::Principal;

use super::{Fetched, OutcallId, Outcalled, Request, Unanswered, put_fetched, read_fetched};
use crate::across::Deadline;
use crate::command::install::{DaemonName, Daemons};
use crate::error::{Error, Result};
use crate::span::Prefix;
use crate::version::Version;

/// How long a mail may wait for the daemon's program, at most.
pub const LIFE: Duration = Duration::from_secs(4 * 24 * 60 * 60);

/// How long past the moment a mail waits until its daemon has to bring what
/// came of it: its program may have taken it on just before.
const RETURNS: Duration = Duration::from_secs(60 * 60);

/// How many bytes a mail's request may hold.
pub const LARGEST: usize = 128 << 10;

/// Which mails are numbered together: those that one shard sent one daemon
/// since the shard last split off another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Line([u8; 16]);

impl Line {
    /// The line whose first mail is the `index`th outcall of the call whose
    /// first key is `home`, applied at `at` on the shard's clock `now`: no
    /// other call has the same.
    fn from(home: &[u8], (at, index): (Version, u32), now: Deadline) -> Self {
        let mut named = at.get().to_le_bytes().to_vec();
        named.extend_from_slice(&index.to_le_bytes());
        named.extend_from_slice(&now.nanos().to_le_bytes());
        named.extend_from_slice(home);
        let hash = blake3::derive_key(LINE, &named);
        let half = hash.first_chunk().copied();
        Self(half.unwrap_or_default())
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// Which mail to a daemon: no other has the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MailId {
    line: Line,
    number: u64,
}

impl MailId {
    /// How many bytes it takes.
    pub const LEN: usize = 24;

    /// The mail that has `number` in `line`, whose first has 1.
    const fn new(line: Line, number: u64) -> Self {
        Self { line, number }
    }

    /// The line it is numbered in.
    #[must_use]
    pub const fn line(self) -> Line {
        self.line
    }

    /// Its number there.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.number
    }

    /// The mail after it in its line.
    const fn next(self) -> Self {
        Self::new(self.line, self.number.saturating_add(1))
    }
}

impl Id for MailId {
    fn key(&self) -> impl AsRef<[u8]> {
        <[u8; Self::LEN]>::from(*self)
    }

    fn of(key: &[u8]) -> Option<Self> {
        <[u8; Self::LEN]>::try_from(key).ok().map(Self::from)
    }
}

/// Its bytes, in whose order the mails of a line are: `line [16] | number
/// u64`, the number big endian.
impl From<MailId> for [u8; MailId::LEN] {
    fn from(id: MailId) -> Self {
        let mut bytes = [0; MailId::LEN];
        let (line, number) = bytes.split_at_mut(16);
        line.copy_from_slice(&id.line.0);
        number.copy_from_slice(&id.number.to_be_bytes());
        bytes
    }
}

impl From<[u8; Self::LEN]> for MailId {
    fn from(bytes: [u8; Self::LEN]) -> Self {
        let (mut line, mut number) = ([0; 16], [0; 8]);
        let (front, back) = bytes.split_at(16);
        line.copy_from_slice(front);
        number.copy_from_slice(back);
        Self::new(Line(line), u64::from_be_bytes(number))
    }
}

/// `<line>.<number>`, the line in hexadecimal.
impl fmt::Display for MailId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.line.0 {
            write!(f, "{byte:02x}")?;
        }
        write!(f, ".{}", self.number)
    }
}

/// How a shard keeps a mail: which it is, and until when it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    id: MailId,
    until: Deadline,
}

impl Posted {
    /// The mail `id`, which waits `until` then.
    pub(super) const fn new(id: MailId, until: Deadline) -> Self {
        Self { id, until }
    }

    /// Which mail it is.
    #[must_use]
    pub const fn id(self) -> MailId {
        self.id
    }

    /// Until when it waits for the daemon's program.
    #[must_use]
    pub const fn until(self) -> Deadline {
        self.until
    }

    /// Until when its shard waits for what came of it.
    #[must_use]
    pub fn given_up(self) -> Deadline {
        self.until.after(RETURNS)
    }
}

/// A request to the program of a daemon of the same space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    daemon: DaemonName,
    request: Request,
    stage: Stage,
}

/// How far a mail is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// No shard keeps it yet. Once one does, it waits this long.
    Written(Duration),
    /// A shard keeps it.
    Posted(Posted),
}

impl Mail {
    /// `request`, whose URL is a path, to the program of `daemon`.
    #[must_use]
    pub const fn new(daemon: DaemonName, request: Request) -> Self {
        Self {
            daemon,
            request,
            stage: Stage::Written(LIFE),
        }
    }

    /// It waiting no longer than `life` for the daemon's program: [`LIFE`]
    /// at most.
    #[must_use]
    pub fn within(self, life: Duration) -> Self {
        Self {
            stage: Stage::Written(life.min(LIFE)),
            ..self
        }
    }

    /// Whom the daemon that it is for signs as, if `daemons` lets it in.
    pub(crate) fn addressee(&self, daemons: &Daemons) -> Option<Principal> {
        daemons.principal(&self.daemon)
    }

    /// The daemons whose programs answer `mails`, each once.
    pub(crate) fn addressees<'mail>(mails: &[&'mail Self]) -> BTreeSet<&'mail DaemonName> {
        mails.iter().map(|mail| &mail.daemon).collect()
    }

    /// The daemon whose program answers it.
    #[must_use]
    pub const fn daemon(&self) -> &DaemonName {
        &self.daemon
    }

    /// The request.
    #[must_use]
    pub const fn request(&self) -> &Request {
        &self.request
    }

    /// How many bytes its request takes: [`LARGEST`] at most, or a host
    /// does not send it.
    #[must_use]
    pub fn size(&self) -> usize {
        let headers = self.request.headers().iter();
        let headers = headers.map(|(name, value)| name.len().saturating_add(value.len()));
        let ends = [self.request.url().len(), self.request.body().len()];
        headers.chain(ends).fold(0, usize::saturating_add)
    }

    /// What its app is told that `came` of it: no body longer than it takes.
    ///
    /// # Errors
    ///
    /// The reason that `came` gives, and [`Unanswered::TooLarge`] for a body
    /// that is too long.
    fn told(&self, came: Fetched) -> Fetched {
        came.and_then(|response| {
            if self.request.takes(&response) {
                Ok(response)
            } else {
                Err(Unanswered::TooLarge)
            }
        })
    }

    /// It with nothing of its request but how much it takes: all that telling
    /// its app what came of it needs.
    pub(super) fn emptied(self) -> Self {
        Self {
            request: Request::new(self.request.method(), "", self.request.limit()),
            ..self
        }
    }

    /// It as its shard shows it to whom it is for, once one keeps it: a
    /// [`Dispatch`] as it encodes. The shard of `home` is told what came of
    /// it.
    pub(crate) fn shown(&self, home: Vec<u8>) -> Option<Vec<u8>> {
        let dispatch = Dispatch {
            posted: self.posted()?,
            home,
            request: self.request.clone(),
        };
        let mut shown = Vec::new();
        // A mail that did not encode could not have been sent.
        dispatch.encode(&mut shown).ok()?;
        Some(shown)
    }

    /// Where `place` says that a shard keeps the mails to its daemon that are
    /// numbered as it is, if one keeps it.
    pub(crate) fn placed<T>(&self, place: impl FnOnce(&DaemonName, MailId) -> T) -> Option<T> {
        Some(place(&self.daemon, self.posted()?.id()))
    }

    /// How its shard keeps it, if one does.
    #[must_use]
    pub const fn posted(&self) -> Option<Posted> {
        match self.stage {
            Stage::Written(_) => None,
            Stage::Posted(posted) => Some(posted),
        }
    }

    /// It as a shard keeps it from `now` on: numbered after the `last` one
    /// to its daemon, which it is from then on. The first begins a
    /// [`Line`], named by the call that asked for it.
    pub(super) fn numbered<'l>(
        self,
        (home, at, now): (&[u8], (Version, u32), Deadline),
        last: impl FnOnce(&DaemonName) -> &'l mut Option<MailId>,
    ) -> Self {
        let last = last(&self.daemon);
        let first = || MailId::new(Line::from(home, at, now), 1);
        let id = last.map_or_else(first, MailId::next);
        *last = Some(id);
        let until = match self.stage {
            Stage::Written(life) => now.after(life),
            Stage::Posted(posted) => posted.until,
        };
        self.with(Posted::new(id, until))
    }

    /// It kept as `posted` says.
    pub(super) fn with(self, posted: Posted) -> Self {
        Self {
            stage: Stage::Posted(posted),
            ..self
        }
    }

    /// Appends `daemon | request`, then `0 | life u64`, in nanoseconds, or
    /// `1 | mail [24] | until u64` once a shard keeps it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.daemon.encode(out)?;
        self.request.encode(out)?;
        match self.stage {
            Stage::Written(life) => {
                out.push(WRITTEN);
                let nanos = u64::try_from(life.as_nanos()).unwrap_or(u64::MAX);
                out.extend_from_slice(&nanos.to_le_bytes());
            }
            Stage::Posted(posted) => {
                out.push(POSTED);
                out.extend_from_slice(posted.id.key().as_ref());
                posted.until.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Mail::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mail = Self::new(DaemonName::decode(reader)?, Request::decode(reader)?);
        match reader.read::<u8>()? {
            WRITTEN => Ok(mail.within(Duration::from_nanos(reader.read()?))),
            POSTED => {
                let id = MailId::from(reader.read::<[u8; MailId::LEN]>()?);
                Ok(mail.with(Posted::new(id, Deadline::decode(reader)?)))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A mail as its shard shows it to the daemon it is for: all that whoever
/// brings back what came of it needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatch {
    posted: Posted,
    home: Vec<u8>,
    request: Request,
}

impl Dispatch {
    /// How its shard keeps the mail.
    #[must_use]
    pub const fn posted(&self) -> Posted {
        self.posted
    }

    /// Which mail it is and until when it waits, the key whose shard is told
    /// what came of it, and what it asks.
    #[must_use]
    pub fn into_parts(self) -> (Posted, Vec<u8>, Request) {
        (self.posted, self.home, self.request)
    }

    /// Appends `mail [24] | until u64 | home | request`, the
    /// home length prefixed.
    ///
    /// # Errors
    ///
    /// When a part is longer than its prefix counts.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(self.posted.id.key().as_ref());
        self.posted.until.encode(out);
        put_bytes(out, &self.home).map_err(Error::too_large)?;
        self.request.encode(out)
    }

    /// Reads what `Dispatch::encode` wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are no mail.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let posted = Posted::new(
            MailId::from(reader.read::<[u8; MailId::LEN]>()?),
            Deadline::decode(reader)?,
        );
        let home = reader.bytes()?.to_vec();
        let request = Request::decode(reader)?;
        Ok(Self {
            posted,
            home,
            request,
        })
    }
}

/// What came of a mail, as whoever serves the daemon tells the shard that
/// awaits it. It names the mail by its number: where a shard keeps it may
/// change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailed {
    id: MailId,
    home: Vec<u8>,
    came: Fetched,
}

impl Mailed {
    /// That `came` of the mail `id`, to the shard of the key `home`.
    #[must_use]
    pub const fn new(id: MailId, home: Vec<u8>, came: Fetched) -> Self {
        Self { id, home, came }
    }

    /// The same, to the shard that holds the key of the app in `area`.
    pub(crate) fn under(self, area: &Prefix) -> Self {
        let home = area.key(&self.home);
        Self { home, ..self }
    }

    /// The mail.
    #[must_use]
    pub const fn id(&self) -> MailId {
        self.id
    }

    /// The key whose shard awaits it.
    #[must_use]
    pub fn home(&self) -> &[u8] {
        &self.home
    }

    /// The same, for `mail`, which its shard awaits as `id`: an answer that
    /// is larger than it takes is none.
    #[must_use]
    pub fn outcalled(self, id: OutcallId, mail: &Mail) -> Outcalled {
        Outcalled::new(id, mail.told(self.came))
    }

    /// Appends `mail [24] | home | came`, the home length
    /// prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(self.id.key().as_ref());
        put_bytes(out, &self.home).map_err(Error::too_large)?;
        put_fetched(out, self.came.as_ref().map_err(|why| *why))
    }

    /// Reads what [`Mailed::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = MailId::from(reader.read::<[u8; MailId::LEN]>()?);
        let home = reader.bytes()?.to_vec();
        let tag = reader.read()?;
        Ok(Self::new(id, home, read_fetched(tag, reader)?))
    }
}

/// The context that a line's name is derived in.
const LINE: &str = "oleaph 2026-12 mails to a daemon";

/// The tag of a mail no shard keeps yet.
const WRITTEN: u8 = 0;
/// The tag of one that a shard keeps.
const POSTED: u8 = 1;

#[cfg(test)]
mod tests {
    use super::{Line, MailId};

    #[test]
    fn a_mail_is_shown_by_its_line_and_its_number() {
        let line = Line(std::array::from_fn(|at| if at == 0 { 0xa } else { 0xff }));
        let shown = MailId::new(line, 12).to_string();
        assert_eq!(shown, format!("0a{}.12", "ff".repeat(15)));
    }
}
