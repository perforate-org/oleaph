//! Chunks in pieces, any few of which make the chunk again.
//!
//! A [`Code`] of `k` + `m` cuts a chunk into `k` pieces and makes `m` more
//! out of them, each as long: any `k` of the `k + m` give the chunk back,
//! so it outlasts the loss of any `m`, in `(k + m) / k` times its bytes.
//! The first `k` pieces are the chunk's own bytes, in order, so a reader
//! that gets those joins them without counting. A code of 1 + `m` makes
//! copies: each piece is the chunk.
//!
//! # The code
//!
//! It is the Reed–Solomon code of the RAID 6 of Linux and of the RAID-Z3 of
//! ZFS, with one more piece. In the field of 256 elements, whose generator
//! is 2, spare piece `j` is
//!
//! ```text
//! 2^(j(k-1)) d₀ + 2^(j(k-2)) d₁ + … + 2^j dₖ₋₂ + dₖ₋₁
//! ```
//!
//! which [Horner's rule] counts with `j` doublings for each piece of the
//! chunk, and no table. That is what makes it fast in safe Rust: the
//! compiler makes vector instructions of the loop. Its price is that only
//! some sizes work. Any `k` pieces give the chunk back when no square
//! matrix cut from the coefficients is singular, which holds up to 21 + 4
//! (a test tries them all), and not for one more piece of data.
//!
//! Past that size the coefficients are those of a [Cauchy matrix], which
//! has no singular square in any size: piece `i` of the data counts
//! `1 / ((255 - j) + i)` times in spare piece `j`, up to
//! [`Code::MOST_PIECES`] in all. Each piece takes several times as long to
//! count: it is for committees that tolerate liars, whose members each make
//! one piece of a chunk, and none while a put waits.
//!
//! What the pieces of a chunk are is fixed: nodes tell each other's pieces
//! by where they stand in the code alone.
//!
//! [Horner's rule]: https://en.wikipedia.org/wiki/Horner%27s_method
//! [Cauchy matrix]: https://en.wikipedia.org/wiki/Cauchy_matrix

mod field;

use std::fmt;

/// How many bytes of each piece are counted before the next: few enough
/// that those of all the spare pieces stay in the processor's nearest cache.
const STRIDE: usize = 4 << 10;

/// The most pieces of data, where there are any to add up, and of spare ones
/// that [`Way::Powers`] does for.
const MOST_POWERS: (u8, u8) = (21, 4);

/// Where the coefficients of a code come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// They are powers of 2, 4 and 8.
    Powers,
    /// They are a Cauchy matrix.
    Cauchy,
}

/// How a chunk is made into pieces: how many it is cut into, and how many
/// more there are to spare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code {
    data: u8,
    spare: u8,
}

/// Which piece of a chunk one is, from 0: those the chunk is cut into, and
/// then the spare ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Index(u8);

impl Index {
    /// The piece `at`, counted from 0.
    #[must_use]
    pub const fn new(at: u8) -> Self {
        Self(at)
    }

    /// Where it stands, from 0.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl Code {
    /// The most pieces there are of a chunk, spare ones included.
    pub const MOST_PIECES: u8 = u8::MAX;

    /// The code that cuts a chunk into `data` pieces and makes `spare` more:
    /// `None` for no data, or more than [`Code::MOST_PIECES`] in all.
    #[must_use]
    pub const fn new(data: u8, spare: u8) -> Option<Self> {
        if data == 0 || data.checked_add(spare).is_none() {
            return None;
        }
        Some(Self { data, spare })
    }

    /// Where its coefficients come from. Those of copies are all 1, as the
    /// 0th power is.
    const fn way(self) -> Way {
        let (data, spare) = MOST_POWERS;
        if self.data == 1 || (self.data <= data && self.spare <= spare) {
            Way::Powers
        } else {
            Way::Cauchy
        }
    }

    /// How many pieces make a chunk.
    #[must_use]
    pub const fn data(self) -> u8 {
        self.data
    }

    /// How many pieces may be lost.
    #[must_use]
    pub const fn spare(self) -> u8 {
        self.spare
    }

    /// How many pieces there are.
    #[must_use]
    pub const fn pieces(self) -> u8 {
        self.data.saturating_add(self.spare)
    }

    /// Each piece there is, in order.
    pub fn indexes(self) -> impl Iterator<Item = Index> + Clone {
        (0..self.pieces()).map(Index)
    }

    /// How many bytes each piece of a chunk of `len` bytes holds. The last
    /// of those it is cut into may hold fewer of the chunk's, or none, and
    /// is filled with zeros.
    #[must_use]
    pub fn piece_len(self, len: usize) -> usize {
        len.div_ceil(usize::from(self.data))
    }

    /// The piece `index` of `chunk`: `None` when the code has none there.
    #[must_use]
    pub fn piece(self, chunk: &[u8], index: Index) -> Option<Vec<u8>> {
        let len = self.piece_len(chunk.len());
        if index.0 < self.data {
            let mut piece = cut(chunk, len, index.0).to_vec();
            piece.resize(len, 0);
            return Some(piece);
        }
        let spare = index.0.checked_sub(self.data)?;
        if spare >= self.spare {
            return None;
        }
        let mut sums = vec![(spare, vec![0; len])];
        self.sum_up(&mut sums, &self.cuts(chunk));
        sums.pop().map(|(_, piece)| piece)
    }

    /// What `chunk` is cut into, without the zeros that fill the last.
    fn cuts(self, chunk: &[u8]) -> Vec<&[u8]> {
        let len = self.piece_len(chunk.len());
        (0..self.data).map(|at| cut(chunk, len, at)).collect()
    }

    /// Every piece of `chunk`, in order.
    #[must_use]
    pub fn split(self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let len = self.piece_len(chunk.len());
        let data = (0..self.data).filter_map(|at| self.piece(chunk, Index(at)));
        let mut sums: Vec<_> = (0..self.spare).map(|spare| (spare, vec![0; len])).collect();
        self.sum_up(&mut sums, &self.cuts(chunk));
        data.chain(sums.into_iter().map(|(_, piece)| piece))
            .collect()
    }

    /// The chunk of `len` bytes that `pieces` are of, or `None` when they
    /// are too few: pieces of another length, or that the code does not
    /// have, count for nothing, and the same one twice counts once. It is
    /// not the chunk when a piece is not the chunk's, which only the
    /// chunk's hash tells.
    #[must_use]
    pub fn join(self, pieces: &[(Index, &[u8])], len: usize) -> Option<Vec<u8>> {
        let piece_len = self.piece_len(len);
        let mut held: Vec<Option<&[u8]>> = vec![None; usize::from(self.pieces())];
        for (index, bytes) in pieces {
            if let Some(place) = held.get_mut(usize::from(index.0)) {
                *place = (bytes.len() == piece_len).then_some(*bytes).or(*place);
            }
        }
        let (data, spare) = held.split_at_checked(usize::from(self.data))?;
        let mut chunk = Vec::with_capacity(piece_len.saturating_mul(data.len()));
        for piece in data {
            match piece {
                Some(bytes) => chunk.extend_from_slice(bytes),
                None => chunk.resize(chunk.len().saturating_add(piece_len), 0),
            }
        }
        let missing: Vec<u8> = (0..self.data)
            .zip(data)
            .filter(|(_, piece)| piece.is_none())
            .map(|(at, _)| at)
            .collect();
        let spare: Vec<(u8, &[u8])> = (0..self.spare)
            .zip(spare)
            .filter_map(|(at, piece)| Some((at, (*piece)?)))
            .take(missing.len())
            .collect();
        for (at, piece) in self.solve(&missing, &spare, data)? {
            let start = piece_len.saturating_mul(usize::from(at));
            let place = chunk.get_mut(start..start.saturating_add(piece_len))?;
            place.copy_from_slice(&piece);
        }
        chunk.truncate(len);
        Some(chunk)
    }

    /// The pieces `missing` from `data`, those the chunk is cut into, by
    /// where they stand, counted from as many `spare` ones: `None` when
    /// there are fewer.
    fn solve(
        self,
        missing: &[u8],
        spare: &[(u8, &[u8])],
        data: &[Option<&[u8]>],
    ) -> Option<Vec<(u8, Vec<u8>)>> {
        let rows: Vec<u8> = spare.iter().map(|(at, _)| *at).collect();
        // What each spare piece is without the pieces there are: the sum of
        // the missing ones alone.
        let mut sums: Vec<(u8, Vec<u8>)> = rows
            .iter()
            .zip(spare)
            .map(|(row, (_, bytes))| (*row, vec![0; bytes.len()]))
            .collect();
        let there: Vec<&[u8]> = data.iter().map(|piece| piece.unwrap_or_default()).collect();
        self.sum_up(&mut sums, &there);
        for ((_, sum), (_, bytes)) in sums.iter_mut().zip(spare) {
            field::double_add(sum, bytes, 0);
        }
        let factors = self.unmix(&rows, missing)?;
        let made = factors.iter().map(|factors| mixed(factors, &sums));
        Some(missing.iter().copied().zip(made).collect())
    }

    /// Counts into `sums`, all zeros, each named by which spare piece it is,
    /// what the pieces `data` of a chunk, in order, come to: what one is
    /// short of counts as zeros.
    fn sum_up(self, sums: &mut [(u8, Vec<u8>)], data: &[&[u8]]) {
        let len = sums.first().map_or(0, |(_, sum)| sum.len());
        for start in (0..len).step_by(STRIDE) {
            let end = start.saturating_add(STRIDE).min(len);
            let blocks: Vec<(u8, &[u8])> = (0..self.data)
                .zip(data)
                .map(|(at, piece)| {
                    let block = piece.get(start.min(piece.len())..end.min(piece.len()));
                    (at, block.unwrap_or_default())
                })
                .collect();
            for (spare, sum) in &mut *sums {
                let sum = sum.get_mut(start..end).unwrap_or_default();
                self.count(sum, &blocks, *spare);
            }
        }
    }

    /// Counts into `sum`, all zeros, of spare piece `spare`, what `blocks`
    /// come to, one of each piece of the data at the same place, each with
    /// where its piece stands.
    fn count(self, sum: &mut [u8], blocks: &[(u8, &[u8])], spare: u8) {
        match self.way() {
            Way::Powers => {
                for (_, block) in blocks {
                    take_in(sum, block, spare);
                }
            }
            Way::Cauchy => {
                let factored = |(at, block)| (self.factor(spare, at), block);
                let parts: Vec<_> = blocks.iter().copied().map(factored).collect();
                field::mix(sum, &parts);
            }
        }
    }

    /// How many times spare piece `spare` counts the piece `at` of the data.
    const fn factor(self, spare: u8, at: u8) -> u8 {
        match self.way() {
            Way::Powers => {
                let after = self.data.saturating_sub(at).saturating_sub(1);
                // At most 3 × 20.
                field::power(2, spare.saturating_mul(after))
            }
            // Never 0, as no piece of data and spare one add up to more
            // than 253.
            Way::Cauchy => field::inverse(u8::MAX.saturating_sub(spare) ^ at),
        }
    }

    /// The inverse of the matrix of what the spare pieces `rows` count of
    /// the pieces `columns` of the data, by Gauss and Jordan: `None` when
    /// it has none, or there are fewer rows.
    fn unmix(self, rows: &[u8], columns: &[u8]) -> Option<Vec<Vec<u8>>> {
        let width = columns.len();
        // Each row of the matrix, and then of the one it turns into the
        // inverse while the matrix turns into the identity.
        let mut lines: Vec<Vec<u8>> = (0..width)
            .zip(rows)
            .map(|(at, row)| {
                let left = columns.iter().map(|column| self.factor(*row, *column));
                let right = (0..width).map(|other| u8::from(other == at));
                left.chain(right).collect()
            })
            .collect();
        for column in 0..width {
            let entry = |line: &Vec<u8>| line.get(column).copied().unwrap_or(0);
            let pivot = lines
                .iter()
                .skip(column)
                .position(|line| entry(line) != 0)?;
            lines.swap(column, column.saturating_add(pivot));
            let mut own = std::mem::take(lines.get_mut(column)?);
            let scale = field::inverse(entry(&own));
            for value in &mut own {
                *value = field::times(*value, scale);
            }
            for line in &mut lines {
                let factor = entry(line);
                field::times_add(line, &own, factor);
            }
            *lines.get_mut(column)? = own;
        }
        Some(
            lines
                .into_iter()
                .map(|line| line.into_iter().skip(width).collect())
                .collect(),
        )
    }
}

/// Written as `k+m`.
impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}+{}", self.data, self.spare)
    }
}

/// The bytes of `chunk` in the piece `at` of those it is cut into, each of
/// `len` bytes: fewer in the last, or none.
fn cut(chunk: &[u8], len: usize, at: u8) -> &[u8] {
    let start = len.saturating_mul(usize::from(at)).min(chunk.len());
    let end = start.saturating_add(len).min(chunk.len());
    chunk.get(start..end).unwrap_or_default()
}

/// Takes the next piece's `bytes` into `sum`, of spare piece `spare`: a
/// step of Horner's rule.
fn take_in(sum: &mut [u8], bytes: &[u8], spare: u8) {
    let (there, short) = sum.split_at_mut(bytes.len().min(sum.len()));
    field::double_add(there, bytes, spare);
    for _ in 0..spare {
        field::double_all(short);
    }
}

/// Each of `sums` times its one of `factors`, all added up.
fn mixed(factors: &[u8], sums: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut piece = vec![0; sums.first().map_or(0, |(_, sum)| sum.len())];
    let mut parts: Vec<(u8, _)> = factors
        .iter()
        .zip(sums)
        .map(|(factor, (_, sum))| (*factor, sum.chunks(STRIDE)))
        .collect();
    for block in piece.chunks_mut(STRIDE) {
        let blocks: Vec<(u8, &[u8])> = parts
            .iter_mut()
            .filter_map(|(factor, blocks)| Some((*factor, blocks.next()?)))
            .collect();
        field::mix(block, &blocks);
    }
    piece
}

#[cfg(test)]
mod tests;
