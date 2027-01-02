//! The keys a member votes with, on its disk.
//!
//! A key counts for one epoch of one shard (`specs/tenure`). The member
//! draws the next at random, keeps it here, and posts it; the change that
//! ends the epoch names it; and once a quorum closed the epoch, the member
//! votes with it and the one before is gone from the disk. Whoever reads
//! the disk later finds nothing to sign an old epoch's blocks with.
//!
//! The keys are in a file apart from the journal and the states, which
//! backups copy: a copy of a key would outlive it. A member whose file is
//! lost, or is an old copy without the key its committee knows it by, does
//! not vote until a committee knows it by one it holds.
//!
//! The file has two slots. What changes is written over the older one and
//! synced, and then the other is zeroed, in place: a new file would leave
//! the old one's bytes in blocks nobody writes over. A disk that writes
//! elsewhere what is written over, as a file system that copies on write
//! does, may keep them all the same.

use std::convert::identity;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{SigningKey, VerifyingKey, VoteSecret};
use oleaph_levels::Release;
use oleaph_shard::Epoch as SpanEpoch;
use zeroize::Zeroizing;

use crate::committee::{Domain, NextKey, Tenure};
use crate::dag::{Config, Handover, Nonce};
use crate::view::Epoch;

/// Fills bytes from a cryptographically secure source.
type Source = Box<dyn FnMut(&mut [u8]) -> io::Result<()> + Send>;

/// The keys of one member in one shard: the one it votes with in the epoch
/// it sits in, and the one it is to vote with in the epoch after, once it
/// drew it.
///
/// Beside them, in files of their own, are the keys it drew for the shards
/// that splits of this one make ([`Keyring::heir`]), or that it founds beside
/// this one ([`Keyring::founder`]), until the keyring of such a shard takes
/// its own over.
pub struct Keyring {
    vault: Vault,
    source: Source,
    /// What it does to a key before it hands it out to sign with.
    hands: fn(SigningKey) -> SigningKey,
    path: PathBuf,
    /// Files that may hold a key it is to vote with here.
    spares: Vec<PathBuf>,
}

impl Keyring {
    /// The keys in the file at `path`, which it creates when there is
    /// none; new ones are drawn from `source`, which fills the bytes it is
    /// given and must be a cryptographically secure one. No other may be open meanwhile.
    ///
    /// # Errors
    ///
    /// When the file cannot be made, read or written, or is open already.
    pub fn open(
        path: &Path,
        source: impl FnMut(&mut [u8]) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let file = file(path)?;
        file.try_lock()?;
        Ok(Self {
            vault: Vault::open(file)?,
            source: Box::new(source),
            hands: identity,
            path: path.to_owned(),
            spares: Vec::new(),
        })
    }

    /// The same, which takes a key a committee knows the member by over
    /// from the file at any of `spares` that holds it as the next: one
    /// drawn before it was known which shard it is for.
    #[must_use]
    pub fn sparing(mut self, spares: impl IntoIterator<Item = PathBuf>) -> Self {
        self.spares.extend(spares);
        self
    }

    /// The same, whose keys sign one message always alike, as a
    /// deterministic simulation needs ([`SigningKey::repeatable`]): for no
    /// keys that guard anything.
    #[must_use]
    pub fn repeatable(mut self) -> Self {
        self.hands = SigningKey::repeatable;
        self
    }

    /// Whether the member may vote in `epoch` where the committee knows it
    /// by `seat`: it holds that key, or went past the epoch and holds it no
    /// more.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn fits(&self, epoch: Epoch, seat: &VerifyingKey) -> io::Result<bool> {
        if self.vault.passed(epoch) || self.vault.knows(seat) {
            return Ok(true);
        }
        for spare in self.spares.iter().filter(|spare| spare.exists()) {
            if Vault::shared(spare)?.knows(seat) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Where the key for the shard that a split of the span as it is in
    /// `span` makes is, of the member whose keys of the shard split are at
    /// `path`.
    #[must_use]
    pub fn heirs(path: &Path, span: SpanEpoch) -> PathBuf {
        path.with_extension(format!("heir-{}", span.get()))
    }

    /// Where the key for the shard asked for in `round` is, of the member
    /// whose keys of the shard it is founded beside are at `path`.
    #[must_use]
    pub fn founders(path: &Path, round: u64) -> PathBuf {
        path.with_extension(format!("founder-{round}"))
    }

    /// Goes to `epoch`, where the committee knows the member by `seat`,
    /// if it holds it, and returns the key it votes with there: none if
    /// it does not hold that key, or went to a later epoch already. The
    /// key it voted with before is gone from the disk then, unless it is
    /// the same.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn enter(
        &mut self,
        epoch: Epoch,
        seat: Option<&VerifyingKey>,
    ) -> io::Result<Option<SigningKey>> {
        if self.vault.passed(epoch) {
            return Ok(None);
        }
        let Some(seat) = seat else {
            self.vault.seat(epoch, None)?;
            return Ok(None);
        };
        if let Some(key) = self.vault.enter(epoch, seat)? {
            return Ok(Some((self.hands)(key)));
        }
        for spare in self.spares.clone() {
            if !spare.exists() {
                continue;
            }
            let mut spare = Vault::shared(&spare)?;
            if let Some(key) = spare.hand(seat, epoch, &mut self.vault)? {
                return Ok(Some((self.hands)(key)));
            }
        }
        self.vault.seat(epoch, None)?;
        Ok(None)
    }

    /// Lets go of the key it votes with, for a member that no longer holds all
    /// it signed: it might sign another block in the place of one it does not
    /// know of. It votes in no epoch up to the one it sat in any more. The
    /// key it is to vote with in the epoch after is there still, and signed
    /// nothing yet.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn forfeit(&mut self) -> io::Result<()> {
        self.vault.forfeit()
    }

    /// Whether it holds the key of an epoch it sits in.
    pub(super) const fn is_seated(&self) -> bool {
        self.vault.is_seated()
    }

    /// The key the member is to vote with in the epoch after the one it
    /// is in, on its disk: the same until it goes there.
    ///
    /// # Errors
    ///
    /// When there is no randomness to draw it from, or the file cannot be
    /// written.
    pub fn upcoming(&mut self) -> io::Result<SigningKey> {
        self.vault.next(&mut self.source).map(self.hands)
    }

    /// Fills `bytes` at random, if there is any randomness.
    pub(super) fn fill(&mut self, bytes: &mut [u8]) -> Option<()> {
        (self.source)(bytes).ok()
    }

    /// What the member asks others with next: drawn at random.
    ///
    /// # Errors
    ///
    /// When there is no randomness to draw it from.
    pub(super) fn nonce(&mut self) -> io::Result<Nonce> {
        let mut bytes = [0; Nonce::LEN];
        (self.source)(&mut bytes)?;
        Ok(Nonce::new(bytes))
    }

    /// The key the member is to vote with in the shard that a split of the
    /// span as it is in `span` makes, on its disk: the same until that
    /// shard's keyring takes it over.
    ///
    /// # Errors
    ///
    /// As [`Keyring::upcoming`].
    pub fn heir(&mut self, span: SpanEpoch) -> io::Result<SigningKey> {
        self.drawn(&Self::heirs(&self.path, span))
    }

    /// The key the member is to vote with in the shard it is asked to found
    /// in `round`, on its disk: the same until that shard's keyring takes it
    /// over.
    ///
    /// # Errors
    ///
    /// As [`Keyring::upcoming`].
    pub fn founder(&mut self, round: u64) -> io::Result<SigningKey> {
        self.drawn(&Self::founders(&self.path, round))
    }

    /// The key in the file at `path`, drawn if it holds none.
    fn drawn(&mut self, path: &Path) -> io::Result<SigningKey> {
        Vault::shared(path)?.next(&mut self.source).map(self.hands)
    }

    /// The key the member of `config`, which runs `release`, votes with in
    /// `tenure`, signed with the one it votes with now, if it votes.
    ///
    /// # Errors
    ///
    /// When it cannot draw or keep the key.
    pub(super) fn renewal(
        &mut self,
        (config, release): (&Config, Release),
        tenure: Tenure,
    ) -> io::Result<Option<NextKey>> {
        let Some(now) = config.key() else {
            return Ok(None);
        };
        let domain = config.vouchers().domain();
        let next = match tenure {
            Tenure::Next => self.upcoming()?,
            Tenure::Heir(span) => self.heir(span)?,
            Tenure::Founder(round) => self.founder(round)?,
        };
        let next = NextKey::sign(now, domain, (config.node(), release), (tenure, &next));
        Ok(Some(next))
    }
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring")
            .field("path", &self.path)
            .field("vault", &self.vault)
            .finish_non_exhaustive()
    }
}

/// A member, and the keys it votes with.
#[derive(Debug)]
pub struct Voter {
    config: Config,
    keyring: Keyring,
}

impl Voter {
    /// The member of `config`, which votes with the key of `keyring` that
    /// the committee of its epoch knows it by, whatever that of `config`
    /// is.
    #[must_use]
    pub const fn new(config: Config, keyring: Keyring) -> Self {
        Self { config, keyring }
    }

    /// What the member signs in, in the epoch it is of.
    pub(super) const fn domain(&self) -> Domain {
        self.config.vouchers().domain()
    }

    /// Goes to the epoch `handover` started, or stays in the one it is of
    /// if there is none, and returns the member there.
    ///
    /// # Errors
    ///
    /// As [`Keyring::enter`].
    pub(super) fn enter(&mut self, handover: Option<&Handover>) -> io::Result<Config> {
        let config = self.config.clone();
        Ok(if let Some(handover) = handover {
            let known = handover.key(config.node());
            let key = self.keyring.enter(handover.epoch(), known)?;
            handover.seat(config, key)
        } else {
            let known = config.vouchers().committee().key(config.node());
            let key = self.keyring.enter(config.epoch(), known)?;
            config.voting(key)
        })
    }

    /// As [`Keyring::is_seated`].
    pub(super) const fn is_seated(&self) -> bool {
        self.keyring.is_seated()
    }

    /// As [`Keyring::forfeit`].
    pub(super) fn forfeit(&mut self) -> io::Result<()> {
        self.keyring.forfeit()
    }

    /// The keys alone.
    pub(super) fn into_keyring(self) -> Keyring {
        self.keyring
    }
}

/// The key of `secret`, if a committee knows it by `seat`.
fn known(secret: Option<&VoteSecret>, seat: &VerifyingKey) -> Option<SigningKey> {
    let key = secret?.signing_key();
    (key.verifying_key() == *seat).then_some(key)
}

/// A file of keys, and what it holds.
#[derive(Debug)]
struct Vault {
    file: File,
    held: Held,
    place: Place,
}

/// What the file holds.
#[derive(Debug, Default)]
struct Held {
    /// How often it was written: of two slots, the higher counts.
    serial: u64,
    /// The epoch the member sits in.
    epoch: Epoch,
    seat: Option<VoteSecret>,
    next: Option<VoteSecret>,
}

/// Which slot of the file holds what counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    First,
    Second,
}

impl Place {
    /// The other slot.
    const fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }

    /// Where the slot starts.
    fn at(self) -> SeekFrom {
        match self {
            Self::First => SeekFrom::Start(0),
            Self::Second => SeekFrom::Start(Held::span()),
        }
    }
}

impl Vault {
    /// What `file` holds.
    fn open(mut file: File) -> io::Result<Self> {
        let mut slot = |place: Place| -> io::Result<Option<Held>> {
            let mut bytes = Zeroizing::new(Vec::with_capacity(Held::LEN));
            let _at = file.seek(place.at())?;
            let _read = (&file).take(Held::span()).read_to_end(&mut bytes)?;
            Ok(Held::decode(&bytes).ok())
        };
        let (first, second) = (slot(Place::First)?, slot(Place::Second)?);
        let serial = |held: &Option<Held>| held.as_ref().map(|held| held.serial);
        let (held, place) = if serial(&first) >= serial(&second) {
            (first, Place::First)
        } else {
            (second, Place::Second)
        };
        let mut vault = Self {
            file,
            held: held.unwrap_or_default(),
            place,
        };
        // It may have stopped before it zeroed what no longer counts.
        vault.wipe(place.other())?;
        Ok(vault)
    }

    /// The file at `path`, once whoever else has it open is done.
    fn shared(path: &Path) -> io::Result<Self> {
        let file = file(path)?;
        file.lock()?;
        Self::open(file)
    }

    /// Whether it holds the key of an epoch the member sits in.
    const fn is_seated(&self) -> bool {
        self.held.seat.is_some()
    }

    /// Whether the member went past `epoch`.
    fn passed(&self, epoch: Epoch) -> bool {
        epoch < self.held.epoch
    }

    /// Whether it holds the key a committee knows the member by as `seat`.
    fn knows(&self, seat: &VerifyingKey) -> bool {
        let knows = |secret: &VoteSecret| known(Some(secret), seat).is_some();
        self.held.seat.iter().chain(&self.held.next).any(knows)
    }

    /// Goes to `epoch` with the key a committee knows by `seat`, if it
    /// holds it, and returns that.
    fn enter(&mut self, epoch: Epoch, seat: &VerifyingKey) -> io::Result<Option<SigningKey>> {
        if let Some(now) = known(self.held.seat.as_ref(), seat) {
            if epoch > self.held.epoch {
                self.held.epoch = epoch;
                self.write()?;
            }
            return Ok(Some(now));
        }
        let next = known(self.held.next.as_ref(), seat);
        if next.is_some() {
            let secret = self.held.next.take();
            self.seat(epoch, secret)?;
        }
        Ok(next)
    }

    /// Hands the next key to `taker`, which goes to `epoch` with it, if a
    /// committee knows it by `seat`, and returns it.
    fn hand(
        &mut self,
        seat: &VerifyingKey,
        epoch: Epoch,
        taker: &mut Self,
    ) -> io::Result<Option<SigningKey>> {
        let next = known(self.held.next.as_ref(), seat);
        if next.is_some() {
            // It is in the other file before it leaves this one.
            taker.seat(epoch, self.held.next.take())?;
            self.write()?;
        }
        Ok(next)
    }

    /// Goes to `epoch` with `secret` to vote with, and without the one
    /// before.
    fn seat(&mut self, epoch: Epoch, secret: Option<VoteSecret>) -> io::Result<()> {
        if self.held.epoch == epoch && self.held.seat.is_none() && secret.is_none() {
            return Ok(());
        }
        self.held.epoch = epoch;
        self.held.seat = secret;
        self.write()
    }

    /// Goes past the epoch it sits in, without the key of that.
    fn forfeit(&mut self) -> io::Result<()> {
        if self.held.seat.is_none() {
            return Ok(());
        }
        self.seat(self.held.epoch.next().unwrap_or(self.held.epoch), None)
    }

    /// The next key, drawn from `source` if there is none.
    fn next(&mut self, source: &mut Source) -> io::Result<SigningKey> {
        if let Some(next) = &self.held.next {
            return Ok(next.signing_key());
        }
        let drawn = VoteSecret::draw(|bytes| source(bytes))?;
        let key = drawn.signing_key();
        self.held.next = Some(drawn);
        self.write()?;
        Ok(key)
    }

    /// Writes what it holds over the slot that does not count, and zeroes
    /// the other once that is on the disk.
    fn write(&mut self) -> io::Result<()> {
        self.held.serial = self.held.serial.saturating_add(1);
        let place = self.place.other();
        let _at = self.file.seek(place.at())?;
        self.file.write_all(&self.held.encode())?;
        self.file.sync_all()?;
        self.place = place;
        self.wipe(place.other())
    }

    /// Zeroes the slot at `place`.
    fn wipe(&mut self, place: Place) -> io::Result<()> {
        let _at = self.file.seek(place.at())?;
        self.file.write_all(&[0; Held::LEN])?;
        self.file.sync_all()
    }
}

/// What the checksum of a slot is derived in. Fixed forever.
const CHECKSUM: &str = "oleaph 2026-12 bft vote keys";

/// How long a checksum is.
const SUM: usize = 32;

impl Held {
    /// How long a slot is: the serial and the epoch, two keys with whether
    /// each is there, and the checksum of those.
    const LEN: usize = 2 * 8 + 2 * (1 + VoteSecret::LEN) + SUM;

    /// How long a slot is, as a file counts.
    fn span() -> u64 {
        u64::try_from(Self::LEN).unwrap_or(u64::MAX)
    }

    /// It as a slot holds it.
    fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(Self::LEN));
        out.extend_from_slice(&self.serial.to_le_bytes());
        out.extend_from_slice(&self.epoch.get().to_le_bytes());
        for secret in [&self.seat, &self.next] {
            out.push(u8::from(secret.is_some()));
            match secret {
                Some(secret) => out.extend_from_slice(secret.as_bytes()),
                None => out.extend_from_slice(&[0; VoteSecret::LEN]),
            }
        }
        let sum = blake3::derive_key(CHECKSUM, &out);
        out.extend_from_slice(&sum);
        out
    }

    /// Reads what [`Held::encode`] wrote.
    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let body = bytes.len().saturating_sub(SUM);
        let (body, sum) = bytes.split_at_checked(body).ok_or(DecodeError::Truncated)?;
        if blake3::derive_key(CHECKSUM, body) != *sum {
            return Err(DecodeError::Checksum);
        }
        let mut reader = Reader::new(body);
        let serial = reader.read()?;
        let epoch = Epoch::new(reader.read()?);
        let seat = secret(&mut reader)?;
        let next = secret(&mut reader)?;
        reader.finish()?;
        Ok(Self {
            serial,
            epoch,
            seat,
            next,
        })
    }
}

/// Reads a key and whether it is there.
fn secret(reader: &mut Reader<'_>) -> Result<Option<VoteSecret>, DecodeError> {
    let held: u8 = reader.read()?;
    let secret = VoteSecret::draw(|bytes| {
        *bytes = reader.read()?;
        Ok::<_, DecodeError>(())
    })?;
    Ok((held != 0).then_some(secret))
}

/// The file at `path`, which only its owner can read, made with its
/// directory if there is none.
fn file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    let _both = options.read(true).write(true);
    match options.open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        opened => return opened,
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    oleaph_wal::disk::create_dir_all(dir)?;
    let _new = options.create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _private = options.mode(0o600);
    }
    let file = options.open(path)?;
    oleaph_wal::sync_dir(dir)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use oleaph_crypto::SigningKey;

    use super::{Held, Keyring};
    use crate::view::Epoch;
    use oleaph_shard::Epoch as SpanEpoch;

    /// The keys in `path`; the `n`th drawn since is all `from + n`.
    fn open(path: &Path, from: u8) -> Keyring {
        let mut drawn = from;
        Keyring::open(path, move |bytes| {
            bytes.fill(drawn);
            drawn = drawn.wrapping_add(1);
            Ok(())
        })
        .unwrap()
    }

    /// Whether the file at `path` holds the key all `byte`.
    fn holds(path: &Path, byte: u8) -> bool {
        let bytes = std::fs::read(path).unwrap();
        bytes.windows(32).any(|part| part == [byte; 32])
    }

    /// Goes to `epoch` with `key` for its seat.
    fn enter(ring: &mut Keyring, epoch: u64, key: &SigningKey) -> Option<SigningKey> {
        let seat = key.verifying_key();
        ring.enter(Epoch::new(epoch), Some(&seat)).unwrap()
    }

    //= docs/bft.md#start-a-committee
    //# A node makes a new vote key for each epoch of each shard and deletes the
    //# last one, so that whoever breaks into it later cannot sign a false
    //# history in the name of an earlier committee.
    #[test]
    fn a_key_is_gone_once_its_epoch_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("votes").join("7");
        let mut ring = open(&path, 1);
        let first = ring.upcoming().unwrap();
        assert_eq!(enter(&mut ring, 0, &first), Some(first.clone()), "seated");
        let second = ring.upcoming().unwrap();
        assert_ne!(first, second, "another");
        assert_eq!(ring.upcoming().unwrap(), second, "drawn once");
        drop(ring);

        ring = open(&path, 9);
        assert_eq!(ring.upcoming().unwrap(), second, "on the disk");
        assert_eq!(enter(&mut ring, 0, &first), Some(first.clone()), "still");
        assert!(holds(&path, 1) && holds(&path, 2), "both");
        assert_eq!(enter(&mut ring, 1, &second), Some(second.clone()), "next");
        assert!(!holds(&path, 1) && holds(&path, 2), "the first is gone");
        assert_eq!(enter(&mut ring, 0, &first), None, "no way back");
        assert_eq!(enter(&mut ring, 0, &second), None, "nor with the next");
        let fits =
            |epoch, key: &SigningKey| ring.fits(Epoch::new(epoch), &key.verifying_key()).unwrap();
        assert!(fits(0, &first), "past it");
        assert!(fits(1, &second), "there");
        assert!(!fits(1, &first), "under a key that is gone");
        drop(ring);
        assert_eq!(enter(&mut open(&path, 9), 1, &second), Some(second), "kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "owner only");
        }
    }

    /// It signed blocks with it that it does not know of any more.
    #[test]
    fn a_key_forfeited_signs_nothing_and_the_next_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.upcoming().unwrap();
        ring.forfeit().unwrap();
        assert_eq!(enter(&mut ring, 3, &first), Some(first.clone()), "not yet");
        assert!(ring.is_seated());
        let second = ring.upcoming().unwrap();
        ring.forfeit().unwrap();
        assert!(!ring.is_seated());
        assert!(!holds(&path, 1) && holds(&path, 2), "off the disk");
        let written = std::fs::read(&path).unwrap();
        ring.forfeit().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), written, "once");
        drop(ring);

        ring = open(&path, 9);
        let seat = first.verifying_key();
        assert!(ring.fits(Epoch::new(3), &seat).unwrap(), "past it");
        assert_eq!(enter(&mut ring, 3, &first), None, "no way back");
        assert_eq!(enter(&mut ring, 3, &second), None, "nor with the next");
        assert_eq!(enter(&mut ring, 4, &second), Some(second), "votes again");
    }

    #[test]
    fn a_seat_may_keep_its_key_and_one_left_out_loses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.upcoming().unwrap();
        let _seated = enter(&mut ring, 0, &first);
        let second = ring.upcoming().unwrap();
        assert_eq!(enter(&mut ring, 1, &first), Some(first), "carried over");
        assert_eq!(ring.upcoming().unwrap(), second, "to be posted again");
        assert_eq!(ring.enter(Epoch::new(2), None).unwrap(), None, "left out");
        assert!(!holds(&path, 1) && holds(&path, 2), "never voted with yet");
        assert_eq!(enter(&mut ring, 3, &second), Some(second), "seated again");
        let stranger = SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [7; 32]);
        assert_eq!(enter(&mut ring, 4, &stranger), None, "not its key");
        assert!(!holds(&path, 2), "gone too");
    }

    #[test]
    fn a_file_of_keys_notes_each_epoch_its_member_goes_to_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.upcoming().unwrap();
        let own = first.verifying_key();
        let stranger = SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [7; 32]);
        let stranger = stranger.verifying_key();
        // It keeps its key for an epoch, and is then left out of two.
        for (epoch, seat) in [(0, Some(&own)), (1, Some(&own)), (2, None), (3, None)] {
            let key = ring.enter(Epoch::new(epoch), seat).unwrap();
            assert_eq!(key.is_some(), seat.is_some(), "{epoch}");
            let written = std::fs::read(&path).unwrap();
            assert_eq!(ring.enter(Epoch::new(epoch), seat).unwrap(), key);
            assert_eq!(std::fs::read(&path).unwrap(), written, "{epoch}: once");
            let past = epoch.checked_sub(1).map(Epoch::new);
            let past = past.is_none_or(|past| ring.fits(past, &stranger).unwrap());
            assert!(past, "{epoch}: past the one before");
            let there = ring.fits(Epoch::new(epoch), &stranger).unwrap();
            assert!(!there, "{epoch}: not past it");
        }
    }

    #[test]
    fn a_keyring_takes_over_the_key_drawn_for_its_shard() {
        let dir = tempfile::tempdir().unwrap();
        let (parent, child) = (dir.path().join("7"), dir.path().join("8"));
        let mut ring = open(&parent, 1);
        let span = SpanEpoch::new(3);
        let heir = ring.heir(span).unwrap();
        assert_eq!(ring.heir(span).unwrap(), heir, "drawn once");
        assert_ne!(ring.heir(SpanEpoch::new(4)).unwrap(), heir, "of one split");
        assert_ne!(ring.upcoming().unwrap(), heir, "nor its own next");
        let spare = Keyring::heirs(&parent, span);
        assert!(holds(&spare, 1), "beside the parent's");
        assert!(!holds(&parent, 1), "and not in its file");

        let missing = dir.path().join("none");
        let spares = [
            missing.clone(),
            Keyring::heirs(&parent, SpanEpoch::new(4)),
            spare.clone(),
        ];
        let mut born = open(&child, 9).sparing(spares);
        let seat = heir.verifying_key();
        assert!(born.fits(Epoch::FIRST, &seat).unwrap(), "it would take it");
        assert_eq!(enter(&mut born, 0, &heir), Some(heir.clone()), "taken over");
        assert!(holds(&child, 1) && !holds(&spare, 1), "moved");
        assert!(!missing.exists(), "none made");
        drop(born);
        assert_eq!(enter(&mut open(&child, 9), 0, &heir), Some(heir), "kept");
    }

    #[test]
    fn a_keyring_holds_a_key_for_each_shard_it_is_to_found() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("7");
        let mut ring = open(&parent, 1);
        let first = ring.founder(1).unwrap();
        assert_eq!(ring.founder(1).unwrap(), first, "drawn once");
        assert_ne!(ring.founder(2).unwrap(), first, "of one round");
        assert_ne!(
            ring.heir(SpanEpoch::new(1)).unwrap(),
            first,
            "nor a split's"
        );
        let spare = Keyring::founders(&parent, 1);
        assert!(
            holds(&spare, 1) && !holds(&parent, 1),
            "beside the parent's"
        );
        let mut born = open(&dir.path().join("9"), 9).sparing([spare.clone()]);
        assert_eq!(enter(&mut born, 0, &first), Some(first), "taken over");
        assert!(!holds(&spare, 1), "moved");
    }

    #[test]
    fn a_file_of_keys_is_open_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let ring = open(&path, 1);
        assert!(Keyring::open(&path, |_| Ok(())).is_err(), "in use");
        drop(ring);
        assert!(Keyring::open(&path, |_| Ok(())).is_ok(), "let go");
    }

    #[test]
    fn a_file_torn_as_it_was_written_holds_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.upcoming().unwrap();
        let _seated = enter(&mut ring, 0, &first);
        drop(ring);
        let before = std::fs::read(&path).unwrap();
        let second = open(&path, 2).upcoming().unwrap();
        let after = std::fs::read(&path).unwrap();
        let (one, two) = (before.split_at(Held::LEN), after.split_at(Held::LEN));
        let zeroed = [0; Held::LEN].as_slice();
        assert_eq!((one.1, two.0), (zeroed, zeroed), "one slot counts");
        for torn in 0..=Held::LEN {
            let written = [one.0, &two.1[..torn], &one.1[torn..]].concat();
            std::fs::write(&path, written).unwrap();
            let mut again = open(&path, 5);
            assert_eq!(enter(&mut again, 0, &first), Some(first.clone()), "{torn}");
            let next = again.upcoming().unwrap();
            assert_eq!(
                next == second,
                torn == Held::LEN,
                "{torn}: the later counts"
            );
        }
    }

    #[test]
    fn a_key_that_cannot_be_drawn_or_kept_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = Keyring::open(&path, |_| Err(io::Error::other("no source"))).unwrap();
        assert!(ring.upcoming().is_err(), "no randomness");
        assert!(
            Keyring::open(dir.path(), |_| Ok(())).is_err(),
            "a directory"
        );
        assert_eq!(format!("{ring:?}").matches("None").count(), 2, "{ring:?}");
    }
}
