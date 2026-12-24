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

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{SigningKey, VerifyingKey, VoteSecret};
use zeroize::Zeroizing;

use crate::view::Epoch;

/// Fills bytes from a cryptographically secure source.
type Source = Box<dyn FnMut(&mut [u8; VoteSecret::LEN]) -> io::Result<()> + Send>;

/// The keys of one member in one shard: the one it votes with in the epoch
/// it sits in, and the one it is to vote with in the epoch after, once it
/// drew it.
pub struct Keyring {
    file: File,
    source: Source,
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
    const fn at(self) -> SeekFrom {
        match self {
            Self::First => SeekFrom::Start(0),
            Self::Second => SeekFrom::Start(Held::LEN as u64),
        }
    }
}

impl Keyring {
    /// The keys in the file at `path`, which it creates when there is
    /// none; new ones are drawn from `source`, which must be a
    /// cryptographically secure one.
    ///
    /// # Errors
    ///
    /// When the file cannot be made, read or written.
    pub fn open(
        path: &Path,
        source: impl FnMut(&mut [u8; VoteSecret::LEN]) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let mut file = file(path)?;
        let mut slot = |place: Place| -> io::Result<Option<Held>> {
            let mut bytes = Zeroizing::new(Vec::with_capacity(Held::LEN));
            let _at = file.seek(place.at())?;
            let _read = (&file).take(Held::LEN as u64).read_to_end(&mut bytes)?;
            Ok(Held::decode(&bytes).ok())
        };
        let (first, second) = (slot(Place::First)?, slot(Place::Second)?);
        let serial = |held: &Option<Held>| held.as_ref().map(|held| held.serial);
        let (held, place) = if serial(&first) >= serial(&second) {
            (first, Place::First)
        } else {
            (second, Place::Second)
        };
        let mut ring = Self {
            file,
            source: Box::new(source),
            held: held.unwrap_or_default(),
            place,
        };
        // It may have stopped before it zeroed what no longer counts.
        ring.wipe(place.other())?;
        Ok(ring)
    }

    /// Goes to `epoch`, where the committee knows the member by `seat`,
    /// if it holds it, and returns the key it votes with there: none if
    /// it does not hold that key, or went to a later epoch already. The
    /// key it voted with before is gone from the disk then, unless it is
    /// the same.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn enter(
        &mut self,
        epoch: Epoch,
        seat: Option<&VerifyingKey>,
    ) -> io::Result<Option<SigningKey>> {
        if epoch < self.held.epoch {
            return Ok(None);
        }
        let key = |held: &Option<VoteSecret>| held.as_ref().map(VoteSecret::signing_key);
        let known = |key: &SigningKey| seat.is_some_and(|seat| key.verifying_key() == *seat);
        if let Some(next) = key(&self.held.next).filter(known) {
            self.held.seat = self.held.next.take();
            self.held.epoch = epoch;
            self.write()?;
            return Ok(Some(next));
        }
        let now = key(&self.held.seat).filter(known);
        let spent = now.is_none() && self.held.seat.is_some();
        if spent {
            self.held.seat = None;
        }
        if spent || epoch > self.held.epoch {
            self.held.epoch = epoch;
            self.write()?;
        }
        Ok(now)
    }

    /// The key the member is to vote with in the epoch after the one it
    /// is in, on its disk: the same until it goes there.
    ///
    /// # Errors
    ///
    /// When there is no randomness to draw it from, or the file cannot be
    /// written.
    pub fn next(&mut self) -> io::Result<SigningKey> {
        if let Some(next) = &self.held.next {
            return Ok(next.signing_key());
        }
        let drawn = VoteSecret::draw(&mut self.source)?;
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

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring")
            .field("held", &self.held)
            .finish_non_exhaustive()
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

    /// The keys in `path`; the `n`th drawn since is all `from + n`.
    fn open(path: &Path, from: u8) -> Keyring {
        let mut drawn = from;
        Keyring::open(path, move |bytes| {
            *bytes = [drawn; 32];
            drawn += 1;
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

    #[test]
    fn a_key_is_gone_once_its_epoch_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("votes").join("7");
        let mut ring = open(&path, 1);
        let first = ring.next().unwrap();
        assert_eq!(enter(&mut ring, 0, &first), Some(first.clone()), "seated");
        let second = ring.next().unwrap();
        assert_ne!(first, second, "another");
        assert_eq!(ring.next().unwrap(), second, "drawn once");
        drop(ring);

        let mut ring = open(&path, 9);
        assert_eq!(ring.next().unwrap(), second, "on the disk");
        assert_eq!(enter(&mut ring, 0, &first), Some(first.clone()), "still");
        assert!(holds(&path, 1) && holds(&path, 2), "both");
        assert_eq!(enter(&mut ring, 1, &second), Some(second.clone()), "next");
        assert!(!holds(&path, 1) && holds(&path, 2), "the first is gone");
        assert_eq!(enter(&mut ring, 0, &first), None, "no way back");
        assert_eq!(enter(&mut ring, 0, &second), None, "nor with the next");
        drop(ring);
        assert_eq!(enter(&mut open(&path, 9), 1, &second), Some(second), "kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "owner only");
        }
    }

    #[test]
    fn a_seat_may_keep_its_key_and_one_left_out_loses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.next().unwrap();
        let _seated = enter(&mut ring, 0, &first);
        let second = ring.next().unwrap();
        assert_eq!(enter(&mut ring, 1, &first), Some(first), "carried over");
        assert_eq!(ring.next().unwrap(), second, "to be posted again");
        assert_eq!(ring.enter(Epoch::new(2), None).unwrap(), None, "left out");
        assert!(!holds(&path, 1) && holds(&path, 2), "never voted with yet");
        assert_eq!(enter(&mut ring, 3, &second), Some(second), "seated again");
        let stranger = SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [7; 32]);
        assert_eq!(enter(&mut ring, 4, &stranger), None, "not its key");
        assert!(!holds(&path, 2), "gone too");
    }

    #[test]
    fn a_file_torn_as_it_was_written_holds_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        let mut ring = open(&path, 1);
        let first = ring.next().unwrap();
        let _seated = enter(&mut ring, 0, &first);
        drop(ring);
        let before = std::fs::read(&path).unwrap();
        let second = open(&path, 2).next().unwrap();
        let after = std::fs::read(&path).unwrap();
        let (one, two) = (before.split_at(Held::LEN), after.split_at(Held::LEN));
        let zeroed = [0; Held::LEN].as_slice();
        assert_eq!((one.1, two.0), (zeroed, zeroed), "one slot counts");
        for torn in 0..=Held::LEN {
            let written = [one.0, &two.1[..torn], &one.1[torn..]].concat();
            std::fs::write(&path, written).unwrap();
            let mut ring = open(&path, 5);
            assert_eq!(enter(&mut ring, 0, &first), Some(first.clone()), "{torn}");
            let next = ring.next().unwrap();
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
        assert!(ring.next().is_err(), "no randomness");
        assert!(
            Keyring::open(dir.path(), |_| Ok(())).is_err(),
            "a directory"
        );
        assert_eq!(format!("{ring:?}").matches("None").count(), 2, "{ring:?}");
    }
}
