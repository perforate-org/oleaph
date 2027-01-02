//! What a dealer hands to each member, and what a member shows of it.

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Tolerance;
use zeroize::Zeroizing;

use crate::field::{add_times, times};
use crate::tree::{Hash, Root, Tree, climb, leaf};

/// How long a secret is.
pub(crate) const SECRET: usize = 32;

/// How long a share is: a secret's and, so that its hash tells nothing of it,
/// twice as much that is drawn beside each.
pub(crate) const SHARE: usize = SECRET * 3;

/// The place of a secret among those of a deal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place(u16);

impl Place {
    /// How many secrets are dealt at once.
    pub const COUNT: u16 = 1024;

    /// The place `at`, from 0, if a deal has it.
    #[must_use]
    pub const fn new(at: u16) -> Option<Self> {
        if at < Self::COUNT {
            Some(Self(at))
        } else {
            None
        }
    }

    /// Which it is, from 0.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    fn index(self) -> usize {
        usize::from(self.0)
    }

    fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).map(Self)
    }
}

/// Where a member sits in its committee, in the order of the members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Seat(u8);

impl Seat {
    /// The seat of the member at `at`, from 0, if a committee that deals has so
    /// many: 255 at most.
    #[must_use]
    pub fn new(at: usize) -> Option<Self> {
        u8::try_from(at).ok().filter(|at| *at < u8::MAX).map(Self)
    }

    /// Which it is, from 0.
    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }

    /// Where a secret's polynomial has this member's share: never at 0, where
    /// it has the secret.
    pub(crate) const fn point(self) -> u8 {
        self.0.saturating_add(1)
    }

    /// Those of a committee of `tolerance`, if a deal is for so many.
    pub(crate) fn all(tolerance: Tolerance) -> Option<Vec<Self>> {
        (0..tolerance.members()).map(Self::new).collect()
    }
}

/// The hash over all the shares of one secret.
pub(crate) fn over(shares: &[[u8; SHARE]]) -> Tree {
    Tree::over(shares.iter().map(|share| leaf(share)).collect())
}

/// Secrets that a member drew, cut into shares for all.
#[derive(Debug)]
pub struct Deal {
    root: Root,
    hands: Vec<Hand>,
}

impl Deal {
    /// One for a committee of `tolerance`, whose secrets `random` fills in,
    /// which must be a cryptographically secure source: `None` if the committee
    /// is too large, or the source fails.
    #[must_use]
    pub fn draw(
        tolerance: Tolerance,
        mut random: impl FnMut(&mut [u8]) -> Option<()>,
    ) -> Option<Self> {
        let seats = Seat::all(tolerance)?;
        let secrets = Place::all().map(|_| {
            let mut coefficients = Vec::new();
            for _ in 0..=tolerance.faults() {
                let mut each = Zeroizing::new([0; SHARE]);
                random(each.as_mut_slice())?;
                coefficients.push(each);
            }
            Some(
                seats
                    .iter()
                    .map(|seat| value(&coefficients, *seat))
                    .collect(),
            )
        });
        Some(Self::commit(&seats, &secrets.collect::<Option<Vec<_>>>()?))
    }

    /// One of `secrets`, each cut into the shares of `seats`, whether or not
    /// they fit one secret.
    pub(crate) fn commit(seats: &[Seat], secrets: &[Vec<[u8; SHARE]>]) -> Self {
        let trees: Vec<Tree> = secrets.iter().map(|shares| over(shares)).collect();
        let tops: Vec<Hash> = trees.iter().map(Tree::top).collect();
        let hands = seats.iter().map(|seat| Hand {
            tops: tops.clone(),
            shares: secrets
                .iter()
                .zip(&trees)
                .filter_map(|(shares, tree)| {
                    let share = *shares.get(seat.index())?;
                    Some((share, tree.path(seat.index())))
                })
                .collect(),
        });
        let hands = hands.collect();
        let root = Root::new(Tree::over(tops).top());
        Self { root, hands }
    }

    /// What the ledger is to hold of it.
    #[must_use]
    pub const fn root(&self) -> Root {
        self.root
    }

    /// What each member is to get, by its seat.
    #[must_use]
    pub fn into_hands(self) -> Vec<Hand> {
        self.hands
    }
}

/// The share of `seat` in the secret whose polynomial has `coefficients`.
fn value(coefficients: &[Zeroizing<[u8; SHARE]>], seat: Seat) -> [u8; SHARE] {
    let mut share = [0; SHARE];
    for coefficient in coefficients.iter().rev() {
        for (byte, term) in share.iter_mut().zip(coefficient.iter()) {
            *byte = times(*byte, seat.point()) ^ term;
        }
    }
    share
}

/// One member's shares of a deal, with what shows that they go with its root.
#[derive(Clone, PartialEq, Eq)]
pub struct Hand {
    /// The hash over all the shares of each secret.
    tops: Vec<Hash>,
    /// Its own share of each, and the path from that to the hash over them.
    shares: Vec<([u8; SHARE], Vec<Hash>)>,
}

/// It says nothing of the shares, which are secret.
impl std::fmt::Debug for Hand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hand").finish_non_exhaustive()
    }
}

impl Hand {
    /// Whether they are the shares of the member at `seat` in a committee of
    /// `tolerance`, of the deal that has `root`: only then can it show any.
    #[must_use]
    pub fn is_dealt(&self, root: Root, (seat, tolerance): (Seat, Tolerance)) -> bool {
        let at = (seat.index(), tolerance.members());
        self.tops.len() == usize::from(Place::COUNT)
            && self.shares.len() == self.tops.len()
            && Root::new(Tree::over(self.tops.clone()).top()) == root
            && self
                .shares
                .iter()
                .zip(&self.tops)
                .all(|((share, path), top)| climb(leaf(share), at, path) == Some(*top))
    }

    /// The share that the member at `seat` shows of the secret at `place`.
    #[must_use]
    pub fn show(&self, seat: Seat, place: Place) -> Option<Share> {
        let (bytes, within) = self.shares.get(place.index())?;
        Some(Share {
            seat,
            bytes: *bytes,
            within: within.clone(),
            above: Tree::over(self.tops.clone()).path(place.index()),
        })
    }

    /// Appends for each secret `top | share`, then the paths, all as long:
    /// `count u8 | (hash*)*`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let height = self.shares.first().map_or(0, |(_, path)| path.len());
        out.push(u8::try_from(height).unwrap_or(u8::MAX));
        for (top, (share, path)) in self.tops.iter().zip(&self.shares) {
            out.extend_from_slice(top);
            out.extend_from_slice(share);
            out.extend_from_slice(path.as_flattened());
        }
    }

    /// Reads what [`Hand::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let height = read_height(reader)?;
        let (mut tops, mut shares) = (Vec::new(), Vec::new());
        for _ in Place::all() {
            tops.push(reader.read()?);
            let share = reader.read()?;
            shares.push((share, read_path(reader, height)?));
        }
        Ok(Self { tops, shares })
    }
}

/// The most hashes on a path: over 255 members, or over [`Place::COUNT`].
const HIGHEST: u8 = 10;

fn read_height(reader: &mut Reader<'_>) -> Result<u8, DecodeError> {
    let height = reader.read::<u8>()?;
    if height > HIGHEST {
        return Err(DecodeError::Tag(height));
    }
    Ok(height)
}

fn read_path(reader: &mut Reader<'_>, height: u8) -> Result<Vec<Hash>, DecodeError> {
    (0..height).map(|_| reader.read()).collect()
}

/// One member's share of one secret, shown to all to open that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    seat: Seat,
    bytes: [u8; SHARE],
    within: Vec<Hash>,
    above: Vec<Hash>,
}

impl Share {
    /// Whose it is.
    #[must_use]
    pub const fn seat(&self) -> Seat {
        self.seat
    }

    #[cfg(test)]
    pub(crate) const fn bytes(&self) -> &[u8; SHARE] {
        &self.bytes
    }

    /// The path from the hash over the shares of its secret to the root.
    pub(crate) fn above(&self) -> &[Hash] {
        &self.above
    }

    /// Whether it is its member's share of the secret at `place` of the deal
    /// that has `root`, for a committee of `tolerance`. Any other is forged.
    #[must_use]
    pub fn is_dealt(&self, root: Root, (place, tolerance): (Place, Tolerance)) -> bool {
        let at = (self.seat.index(), tolerance.members());
        let top = climb(leaf(&self.bytes), at, &self.within);
        top.is_some_and(|top| tops(top, place, &self.above) == Some(root))
    }

    /// Appends `seat u8 | share | count u8 | hash* | count u8 | hash*`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.seat.0);
        out.extend_from_slice(&self.bytes);
        for path in [&self.within, &self.above] {
            out.push(u8::try_from(path.len()).unwrap_or(u8::MAX));
            out.extend_from_slice(path.as_flattened());
        }
    }

    /// Reads what [`Share::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let at = reader.read::<u8>()?;
        let seat = Seat::new(usize::from(at)).ok_or(DecodeError::Tag(at))?;
        let bytes = reader.read()?;
        let mut path = || read_height(reader).and_then(|height| read_path(reader, height));
        let (within, above) = (path()?, path()?);
        Ok(Self {
            seat,
            bytes,
            within,
            above,
        })
    }
}

/// The root of the deal where `top` is the hash over the shares of the secret
/// at `place`, as `above` shows.
pub(crate) fn tops(top: Hash, place: Place, above: &[Hash]) -> Option<Root> {
    let at = (place.index(), usize::from(Place::COUNT));
    climb(top, at, above).map(Root::new)
}

/// The share of `seat` that goes with `shares`, of which each has the weight
/// that `weigh` says.
pub(crate) fn mixed<'a>(
    shares: impl IntoIterator<Item = &'a Share>,
    weigh: impl Fn(&Share) -> u8,
) -> [u8; SHARE] {
    let mut made = [0; SHARE];
    for share in shares {
        add_times(&mut made, &share.bytes, weigh(share));
    }
    made
}
