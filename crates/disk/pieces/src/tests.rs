use proptest::prelude::*;

use super::{Code, Index, Way, field};

/// `chunk` cut and joined again from the pieces of `kept` alone.
fn joined(code: Code, chunk: &[u8], kept: &[usize]) -> Option<Vec<u8>> {
    let pieces = code.split(chunk);
    let kept: Vec<(Index, &[u8])> = kept
        .iter()
        .map(|at| {
            (
                Index::new(u8::try_from(*at).unwrap()),
                pieces[*at].as_slice(),
            )
        })
        .collect();
    code.join(&kept, chunk.len())
}

/// Every way to take `count` of the first `of` numbers.
fn choices(of: usize, count: usize) -> Vec<Vec<usize>> {
    let Some(rest) = count.checked_sub(1) else {
        return vec![Vec::new()];
    };
    (0..of)
        .flat_map(|last| {
            choices(last, rest).into_iter().map(move |mut rest| {
                rest.push(last);
                rest
            })
        })
        .collect()
}

#[test]
fn a_code_has_some_data_and_few_enough_pieces() {
    assert_eq!(Code::new(0, 2), None);
    assert_eq!(Code::new(170, 86), None);
    assert_eq!(Code::new(255, 1), None);
    let widest = Code::new(170, 85).unwrap();
    assert_eq!(
        (widest.data(), widest.spare(), widest.pieces()),
        (170, 85, Code::MOST_PIECES)
    );
    assert_eq!(widest.to_string(), "170+85");
    let last = widest.indexes().last().unwrap();
    assert_eq!((last, last.get()), (Index::new(254), 254));
}

/// Every square matrix cut from the coefficients has an inverse, so that
/// any pieces of data that are missing follow from as many spare ones. It
/// covers every narrower code too, as its matrix is the last columns of
/// this one's.
#[test]
fn any_few_pieces_make_the_chunk() {
    let widest = Code::new(21, 4).unwrap();
    let bytes = |choice: &[usize]| -> Vec<u8> {
        choice.iter().map(|at| u8::try_from(*at).unwrap()).collect()
    };
    let mut tried = 0;
    for count in 1..=4 {
        for rows in choices(4, count) {
            for columns in choices(21, count) {
                let inverse = widest.unmix(&bytes(&rows), &bytes(&columns));
                assert!(inverse.is_some(), "{rows:?} of {columns:?}");
                tried += 1;
            }
        }
    }
    assert_eq!(tried, 4 * 21 + 6 * 210 + 4 * 1330 + 5985);
}

/// The powers of 2 would not do past [`MOST_POWERS`].
#[test]
fn a_code_goes_by_powers_as_far_as_they_do() {
    let way = |data, spare| Code::new(data, spare).unwrap().way();
    assert_eq!((way(21, 4), way(22, 4)), (Way::Powers, Way::Cauchy));
    assert_eq!((way(2, 5), way(1, 254)), (Way::Cauchy, Way::Powers));
    // Three spare pieces of 22, and the determinant of what they count.
    let lost = |rows: &[u8], columns: &[u8]| {
        let factor =
            |row: usize, column: usize| field::power(2, rows[row] * (21 - columns[column]));
        (0..3).fold(0, |sum, at| {
            let (next, last) = ((at + 1) % 3, (at + 2) % 3);
            let one = field::times(factor(1, next), factor(2, last));
            let other = field::times(factor(1, last), factor(2, next));
            sum ^ field::times(factor(0, at), one ^ other)
        }) == 0
    };
    let bytes = |choice: Vec<usize>| -> Vec<u8> {
        choice
            .into_iter()
            .map(|at| u8::try_from(at).unwrap())
            .collect()
    };
    let columns: Vec<_> = choices(22, 3).into_iter().map(bytes).collect();
    let stuck = |rows: Vec<u8>| columns.iter().any(|columns| lost(&rows, columns));
    assert!(choices(4, 3).into_iter().map(bytes).any(stuck));
}

/// A Cauchy matrix needs only that no two of what its rows and columns
/// stand for are the same, and then nothing is divided by 0.
#[test]
fn the_widest_codes_count_every_piece() {
    for (data, spare) in [(170, 85), (1, 254), (254, 1), (128, 127), (22, 4)] {
        let code = Code::new(data, spare).unwrap();
        let every = (0..spare).flat_map(|row| (0..data).map(move |at| (row, at)));
        for (row, at) in every {
            assert_ne!(code.factor(row, at), 0, "{code}: {at} in {row}");
        }
    }
}

#[test]
fn every_choice_of_enough_pieces_gives_the_chunk_back() {
    let chunk: Vec<u8> = (0..1000_u32)
        .map(|n| u8::try_from(n * 7 % 251).unwrap())
        .collect();
    for (data, spare) in [(1, 2), (2, 2), (4, 2), (6, 3), (10, 4), (8, 5)] {
        let code = Code::new(data, spare).unwrap();
        let all = usize::from(code.pieces());
        for kept in choices(all, usize::from(data)) {
            assert_eq!(
                joined(code, &chunk, &kept).as_ref(),
                Some(&chunk),
                "{code}: {kept:?}"
            );
        }
        let few: Vec<usize> = (1..usize::from(data)).collect();
        assert_eq!(joined(code, &chunk, &few), None, "{code}: too few");
    }
}

#[test]
fn a_code_of_one_makes_copies() {
    let code = Code::new(1, 2).unwrap();
    assert_eq!(code.split(b"chunk"), [b"chunk", b"chunk", b"chunk"]);
}

/// The pieces of a chunk are the same for good: nodes of different versions
/// hold them side by side.
#[test]
fn the_pieces_of_a_chunk_are_fixed() {
    let code = Code::new(4, 4).unwrap();
    let expected: [&[u8]; 8] = [
        &[1, 2],
        &[3, 4],
        &[5, 6],
        &[7, 0],
        // Counted by hand: the pieces times 1, then 8, 4, 2 and 1, and so
        // on with the powers of 4 and of 8.
        &[0, 0],
        &[0x09, 0x0c],
        &[0x63, 0xd8],
        &[0xd5, 0x59],
    ];
    assert_eq!(code.split(&[1, 2, 3, 4, 5, 6, 7]), expected);
    let cauchy = Code::new(2, 5).unwrap();
    // 1 / 0xff and 1 / 0xfe, and so on down to 1 / 0xfb and 1 / 0xfa.
    let spares: [&[u8]; 7] = [&[1], &[2], &[0x01], &[0x99], &[0x01], &[0x9c], &[0xb8]];
    assert_eq!(cauchy.split(&[1, 2]), spares);
}

#[test]
fn what_is_no_piece_counts_for_nothing() {
    let code = Code::new(2, 1).unwrap();
    let split = code.split(b"abcd");
    let piece = |at: u8| (Index::new(at), split[usize::from(at)].as_slice());
    let join = |pieces: &[(Index, &[u8])]| code.join(pieces, 4);
    assert_eq!(join(&[piece(0), piece(0)]), None, "the same twice");
    assert_eq!(
        join(&[piece(0), (Index::new(3), b"zz")]),
        None,
        "past the last"
    );
    assert_eq!(join(&[piece(0), (Index::new(1), b"c")]), None, "too short");
    let whole = Some(b"abcd".to_vec());
    assert_eq!(join(&[piece(0), piece(2), (Index::new(1), b"c")]), whole);
    assert_eq!(join(&[piece(1), (Index::new(1), b"c"), piece(2)]), whole);
    assert_eq!(code.piece(b"abcd", Index::new(3)), None);
}

proptest! {
    //= docs/storage.md#where-chunks-are-stored-in-a-cft-space
    //# The leader picks a code by the number of such nodes
    #[test]
    fn a_chunk_outlasts_the_loss_of_its_spare_pieces(
        chunk in prop::collection::vec(any::<u8>(), 1..20_000),
        (data, spare) in prop_oneof![(1_u8..=21, 0_u8..=4), (1_u8..=30, 0_u8..=15)],
        order in Just((0..45_usize).collect::<Vec<_>>()).prop_shuffle(),
    ) {
        let code = Code::new(data, spare).unwrap();
        let len = code.piece_len(chunk.len());
        for (index, piece) in code.indexes().zip(code.split(&chunk)) {
            prop_assert_eq!(piece.len(), len);
            prop_assert_eq!(code.piece(&chunk, index), Some(piece));
        }
        let kept: Vec<usize> = order
            .into_iter()
            .filter(|at| *at < usize::from(code.pieces()))
            .take(usize::from(data))
            .collect();
        prop_assert_eq!(joined(code, &chunk, &kept), Some(chunk));
    }
}
