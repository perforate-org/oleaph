use proptest::prelude::*;

use super::{Code, Index};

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
    assert_eq!(Code::new(22, 0), None);
    assert_eq!(Code::new(4, 5), None);
    let widest = Code::new(21, 4).unwrap();
    assert_eq!(
        (widest.data(), widest.spare(), widest.pieces()),
        (21, 4, 25)
    );
    assert_eq!(widest.to_string(), "21+4");
    let last = widest.indexes().last().unwrap();
    assert_eq!((last, last.get()), (Index::new(24), 24));
}

/// Every square matrix cut from the coefficients has an inverse, so that
/// any pieces of data that are missing follow from as many spare ones. It
/// covers every narrower code too, as its matrix is the last columns of
/// this one's.
#[test]
fn any_few_pieces_make_the_chunk() {
    let widest = Code::new(Code::MOST_DATA, Code::MOST_SPARE).unwrap();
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

/// One more piece of data would not do: hence [`Code::MOST_DATA`].
#[test]
fn a_wider_code_would_lose_some_chunks() {
    let wider = Code { data: 22, spare: 4 };
    let stuck = choices(4, 3).into_iter().chain(choices(4, 4)).any(|rows| {
        let rows: Vec<u8> = rows.iter().map(|at| u8::try_from(*at).unwrap()).collect();
        choices(22, rows.len()).into_iter().any(|columns| {
            let columns: Vec<u8> = columns
                .iter()
                .map(|at| u8::try_from(*at).unwrap())
                .collect();
            wider.unmix(&rows, &columns).is_none()
        })
    });
    assert!(stuck);
}

#[test]
fn every_choice_of_enough_pieces_gives_the_chunk_back() {
    let chunk: Vec<u8> = (0..1000_u32)
        .map(|n| u8::try_from(n * 7 % 251).unwrap())
        .collect();
    for (data, spare) in [(1, 2), (2, 2), (4, 2), (6, 3), (10, 4)] {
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
    #[test]
    fn a_chunk_outlasts_the_loss_of_its_spare_pieces(
        chunk in prop::collection::vec(any::<u8>(), 1..20_000),
        (data, spare) in (1_u8..=21, 0_u8..=4),
        order in Just((0..25_usize).collect::<Vec<_>>()).prop_shuffle(),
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
