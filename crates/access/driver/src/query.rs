//! The queries' half of the bytes that cross. A query and its answer lie as
//! [`oleaph_query::frame`] lays them, whose other side is
//! `napi/ts/query/value.ts` and `python/oleaph/_value.py`; here is what names
//! a label.

use oleaph_codec::{DecodeError, Reader};
pub(crate) use oleaph_query::frame::{Query, answer};
use oleaph_query::{Name, Named};

use crate::failure::Failure;

/// The kinds of label a name may be of.
const NODES: u8 = 0;
const EDGES: u8 = 1;

/// The number of the label `frame` names, and its name.
///
/// # Errors
///
/// When it does not read, or the name is none.
pub(crate) fn naming(frame: &[u8]) -> Result<(u16, Named), Failure> {
    let mut reader = Reader::new(frame);
    let kind: u8 = reader.read()?;
    let number = reader.read()?;
    let name = Name::new(text(&mut reader)?)?;
    reader.finish()?;
    match kind {
        NODES => Ok((number, Named::NodeLabel(name))),
        EDGES => Ok((number, Named::EdgeLabel(name))),
        other => Err(DecodeError::Tag(other).into()),
    }
}

fn text<'frame>(reader: &mut Reader<'frame>) -> Result<&'frame str, Failure> {
    Ok(std::str::from_utf8(reader.bytes()?)?)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::put_bytes;
    use oleaph_query::Named;

    use super::naming;

    #[test]
    fn a_name_is_of_a_label_of_nodes_or_of_edges() {
        let named = |kind| {
            let mut frame = vec![kind, 2, 1];
            put_bytes(&mut frame, b"Person").unwrap();
            frame
        };
        let name = || "Person".parse().unwrap();
        assert_eq!(naming(&named(0)), Ok((258, Named::NodeLabel(name()))));
        assert_eq!(naming(&named(1)), Ok((258, Named::EdgeLabel(name()))));
        let nameless = vec![0, 0, 0, 0, 0, 0, 0];
        let long = [named(0), vec![0]].concat();
        for frame in [named(2), nameless, long] {
            assert_eq!(naming(&frame).unwrap_err().code(), "invalid-argument");
        }
    }
}
