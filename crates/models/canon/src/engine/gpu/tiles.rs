//! The digits of a matrix as an NVIDIA GPU multiplies with them.

use rayon::prelude::*;

/// The rows, and the columns, of a tile.
const SIDE: usize = 16;

/// The `planes` of a matrix of `cols` columns in the order of `DIGIT_AT` in
/// `nvidia.cu`: of 16 rows and 16 columns together, first all first digits, then
/// all second, then all third.
pub(super) fn tiled(planes: &[i8], cols: usize) -> Vec<i8> {
    let row = cols.saturating_mul(3);
    let group = row.saturating_mul(SIDE).max(1);
    let mut all = vec![0_i8; planes.len()];
    all.par_chunks_exact_mut(group)
        .zip(planes.par_chunks_exact(group))
        .for_each(|(tiles, rows)| {
            let columns = (0..cols).step_by(SIDE);
            let parts = columns
                .flat_map(|column| (0..3_usize).map(move |plane| (column, plane)))
                .flat_map(|(column, plane)| {
                    let first = plane.saturating_mul(cols).saturating_add(column);
                    (0..SIDE).map(move |line| line.saturating_mul(row).saturating_add(first))
                });
            for (line, from) in tiles.chunks_exact_mut(SIDE).zip(parts) {
                if let Some(part) = rows.get(from..from.saturating_add(SIDE)) {
                    line.copy_from_slice(part);
                }
            }
        });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(
        clippy::integer_division,
        reason = "it is how `nvidia.cu` finds a digit"
    )]
    fn every_digit_is_where_the_gpu_looks_for_it() {
        let (rows, cols) = (48, 64);
        let digits = || (0..=i8::MAX).chain(i8::MIN..0).cycle().step_by(7);
        let planes: Vec<i8> = digits().take(rows * 3 * cols).collect();
        let tiles = tiled(&planes, cols);
        assert_eq!(tiles.len(), planes.len());
        for row in 0..rows {
            for (at, &digit) in planes[row * 3 * cols..][..3 * cols].iter().enumerate() {
                let (plane, column) = (at / cols, at % cols);
                let start = row / 16 * 48 * cols + column / 16 * 768 + plane * 256 + row % 16 * 16;
                assert_eq!(
                    tiles[start + column % 16],
                    digit,
                    "{plane} of {row}, {column}"
                );
            }
        }
    }
}
