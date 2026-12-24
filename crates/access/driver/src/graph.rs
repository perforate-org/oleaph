//! The graph's half of the bytes that cross: a read, a change and what
//! either came to lie as they travel between a client and a shard
//! (`oleaph_graph`), so a language knows one form of each.
//! `napi/ts/graph/wire.ts` and `python/oleaph/_wire.py` are the other side.

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{
    Answer, AnyRead, Change, Found, GlobalVertexId, GraphRead, Refusal, Step, TooMany, found,
};

/// Everything `frame` holds, each read by `one`.
fn all<T>(
    mut reader: Reader<'_>,
    mut one: impl FnMut(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    std::iter::from_fn(|| (reader.remaining() > 0).then(|| one(&mut reader))).collect()
}

/// What `frame` holds, read by `one`, and nothing after it.
fn only<T>(
    frame: &[u8],
    one: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    let mut reader = Reader::new(frame);
    let read = one(&mut reader)?;
    if reader.remaining() > 0 {
        return Err(DecodeError::Invalid);
    }
    Ok(read)
}

/// How many there are, then each, read by `one`; then nodes to the end.
fn counted<T>(
    frame: &[u8],
    mut one: impl FnMut(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<(Vec<T>, Vec<GlobalVertexId>), DecodeError> {
    let mut reader = Reader::new(frame);
    let count = reader.read::<u32>()?;
    let first = (0..count)
        .map(|_| one(&mut reader))
        .collect::<Result<_, _>>()?;
    Ok((first, all(reader, GlobalVertexId::decode)?))
}

fn any_read(reader: &mut Reader<'_>) -> Result<AnyRead, DecodeError> {
    GraphRead::decode(reader).map(AnyRead::new)
}

/// The one read `frame` holds.
///
/// # Errors
///
/// When the frame does not read, as each function here.
pub(crate) fn read(frame: &[u8]) -> Result<AnyRead, DecodeError> {
    only(frame, any_read)
}

/// The reads `frame` holds, in their order.
pub(crate) fn reads(frame: &[u8]) -> Result<Vec<AnyRead>, DecodeError> {
    all(Reader::new(frame), any_read)
}

/// The one change `frame` holds.
pub(crate) fn change(frame: &[u8]) -> Result<Change, DecodeError> {
    only(frame, Change::decode)
}

/// The labels of the node `frame` asks for, and the nodes it goes near.
pub(crate) fn newcomer(frame: &[u8]) -> Result<(Vec<NodeLabel>, Vec<GlobalVertexId>), DecodeError> {
    counted(frame, |reader| reader.read().map(NodeLabel::new))
}

/// The hops of the walk `frame` asks for, and the nodes it starts from.
pub(crate) fn walk(frame: &[u8]) -> Result<(Vec<Step>, Vec<GlobalVertexId>), DecodeError> {
    counted(frame, Step::decode)
}

/// What some reads found, in their order.
///
/// # Errors
///
/// [`TooMany`] when one found more than a frame can count.
pub(crate) fn findings(findings: impl IntoIterator<Item = Found>) -> Result<Vec<u8>, TooMany> {
    let mut out = Vec::new();
    for found in findings {
        found::encode(&Ok(found), &mut out)?;
    }
    Ok(out)
}

/// What a change did.
///
/// # Errors
///
/// Why it did nothing, when the graph refused it.
pub(crate) fn applied(answer: Answer) -> Result<Vec<u8>, Refusal> {
    if let Answer::Refused(refusal) = answer {
        return Err(refusal);
    }
    let mut out = Vec::new();
    answer.encode(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeLabel};
    use oleaph_codec::DecodeError;
    use oleaph_graph::{
        Answer, AnyRead, Applied, Change, Ends, Found, GlobalVertexId, GraphRead, Refusal, Step,
    };
    use proptest::collection::vec;
    use proptest::prelude::{any, proptest};

    use super::{applied, change, findings, newcomer, read, reads, walk};

    const FOLLOWS: EdgeLabel = EdgeLabel::new(3);

    fn vertex(bits: u64) -> GlobalVertexId {
        GlobalVertexId::from_bits(bits).unwrap()
    }

    fn laid(read: GraphRead) -> Vec<u8> {
        let mut out = Vec::new();
        read.encode(&mut out);
        out
    }

    #[test]
    fn a_read_is_alone_in_its_frame_and_reads_follow_each_other() {
        let [a, b] = [GraphRead::Labels(vertex(1)), GraphRead::Labels(vertex(2))];
        assert_eq!(read(&laid(a)), Ok(AnyRead::new(a)));
        let both = [laid(a), laid(b)].concat();
        assert_eq!(read(&both), Err(DecodeError::Invalid));
        assert_eq!(reads(&both), Ok([a, b].map(AnyRead::new).to_vec()));
        assert_eq!(reads(&[]), Ok(Vec::new()));
        assert_eq!(read(&[]), Err(DecodeError::Truncated));
    }

    #[test]
    fn a_change_reads_as_it_was_laid_out() {
        let add = Change::AddEdge(Ends::new(vertex(1), FOLLOWS, vertex(2)));
        let mut frame = Vec::new();
        add.encode(&mut frame).unwrap();
        assert_eq!(change(&frame), Ok(add));
        frame.push(0);
        assert_eq!(change(&frame), Err(DecodeError::Invalid));
    }

    #[test]
    fn a_count_parts_what_leads_from_the_nodes_that_follow() {
        let node = 7_u64.to_le_bytes();
        let frame = [&[2, 0, 0, 0, 5, 0, 6, 0][..], &node].concat();
        let labels = [5, 6].map(NodeLabel::new).to_vec();
        let near = vec![vertex(7)];
        assert_eq!(newcomer(&frame), Ok((labels, near)));
        let hop = [&[1, 0, 0, 0, 3, 0, 2][..], &node, &node].concat();
        let steps = vec![Step::new(FOLLOWS, Direction::Incoming)];
        let starts = vec![vertex(7), vertex(7)];
        assert_eq!(walk(&hop), Ok((steps, starts)));
        // A count of more than there is.
        assert_eq!(walk(&[9, 0, 0, 0]), Err(DecodeError::Truncated));
    }

    #[test]
    fn what_was_found_and_done_lies_as_it_travels() {
        let found = [Found::Degree(2), Found::Neighbors(vec![vertex(1)])];
        let expected = [3, 2, 0, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(findings(found), Ok(expected.to_vec()));
        assert_eq!(applied(Answer::Applied(Applied::Linked)), Ok(vec![2]));
        let refused = Answer::Refused(Refusal::ReservedLabel);
        assert_eq!(applied(refused), Err(Refusal::ReservedLabel));
    }

    proptest! {
        #[test]
        fn a_frame_of_anything_reads_or_is_refused(frame in vec(any::<u8>(), 0..64)) {
            let _read = (read(&frame), reads(&frame), change(&frame));
            let _counted = (newcomer(&frame), walk(&frame));
        }
    }
}
