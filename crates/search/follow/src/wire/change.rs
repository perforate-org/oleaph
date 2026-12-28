//! What the output plugin `pgoutput` tells of changes, by version 1 of
//! its protocol: whole transactions, in the order they were committed.

use bytes::{Buf as _, Bytes};

use super::log::Lsn;

/// The number a database gives a table.
pub(crate) type TableId = u32;

/// The number a database gives a type.
pub(crate) type TypeId = u32;

/// One message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// The changes of the transaction of this number follow. The number
    /// lacks its higher half.
    Begin(u32),
    /// They ended, and the log after them starts here.
    Commit(Lsn),
    /// How the rows of a table are laid out from now on.
    Layout(Layout),
    /// A row was added.
    Insert(TableId, Vec<Cell>),
    /// A row was changed.
    Update {
        table: TableId,
        /// What it was, where its key changed or all of it is told.
        old: Option<Vec<Cell>>,
        new: Vec<Cell>,
    },
    /// A row was removed, of which at least its key is told.
    Delete(TableId, Vec<Cell>),
    /// These tables were emptied.
    Truncate(Vec<TableId>),
    /// What says nothing of rows.
    Other,
}

/// How the rows of a table are laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layout {
    pub table: TableId,
    /// The columns, with their types.
    pub columns: Vec<(String, TypeId)>,
}

/// A value in a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cell {
    /// There is none.
    Null,
    /// It is long, did not change, and is not told.
    Unchanged,
    /// It, as text.
    Text(String),
}

impl Change {
    /// The change that `message` tells, if it is laid out as known.
    pub(crate) fn read(mut message: Bytes) -> Option<Self> {
        let message = &mut message;
        Some(match message.try_get_u8().ok()? {
            b'B' => {
                // Where its commit is, and when it was.
                skip(message, 16)?;
                Self::Begin(message.try_get_u32().ok()?)
            }
            b'C' => {
                // Flags, and where the commit is.
                skip(message, 9)?;
                Self::Commit(Lsn::new(message.try_get_u64().ok()?))
            }
            b'R' => Self::Layout(layout(message)?),
            b'I' => {
                let table = message.try_get_u32().ok()?;
                Self::Insert(table, tagged(message, b"N")?)
            }
            b'U' => {
                let table = message.try_get_u32().ok()?;
                let old = match message.first()? {
                    b'N' => None,
                    _ => Some(tagged(message, b"KO")?),
                };
                let new = tagged(message, b"N")?;
                Self::Update { table, old, new }
            }
            b'D' => {
                let table = message.try_get_u32().ok()?;
                Self::Delete(table, tagged(message, b"KO")?)
            }
            b'T' => {
                let count = message.try_get_u32().ok()?;
                skip(message, 1)?;
                let tables = (0..count).map(|_| message.try_get_u32().ok());
                Self::Truncate(tables.collect::<Option<_>>()?)
            }
            // The origin of a transaction, the name of a type, and what a
            // program wrote into the log.
            b'O' | b'Y' | b'M' => Self::Other,
            _ => return None,
        })
    }
}

fn skip(message: &mut Bytes, len: usize) -> Option<()> {
    (message.len() >= len).then(|| message.advance(len))
}

fn layout(message: &mut Bytes) -> Option<Layout> {
    let table = message.try_get_u32().ok()?;
    let (_schema, _name) = (text(message)?, text(message)?);
    // Which values of a removed row are told.
    skip(message, 1)?;
    let count = message.try_get_u16().ok()?;
    let columns = (0..count).map(|_| {
        // Whether it is of the key.
        skip(message, 1)?;
        let column = (text(message)?, message.try_get_u32().ok()?);
        // What modifies the type.
        skip(message, 4)?;
        Some(column)
    });
    Some(Layout {
        table,
        columns: columns.collect::<Option<_>>()?,
    })
}

/// The text up to the next zero.
fn text(message: &mut Bytes) -> Option<String> {
    let end = message.iter().position(|&byte| byte == 0)?;
    let text = message.split_to(end);
    skip(message, 1)?;
    String::from_utf8(text.into()).ok()
}

/// The row that follows one of `tags`.
fn tagged(message: &mut Bytes, tags: &[u8]) -> Option<Vec<Cell>> {
    let tag = message.try_get_u8().ok()?;
    if !tags.contains(&tag) {
        return None;
    }
    let count = message.try_get_u16().ok()?;
    let cells = (0..count).map(|_| {
        Some(match message.try_get_u8().ok()? {
            b'n' => Cell::Null,
            b'u' => Cell::Unchanged,
            b't' => {
                let len = usize::try_from(message.try_get_u32().ok()?).ok()?;
                let text = (message.len() >= len).then(|| message.split_to(len))?;
                Cell::Text(String::from_utf8(text.into()).ok()?)
            }
            _ => return None,
        })
    });
    cells.collect()
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::{Cell, Change, Layout, Lsn};

    fn read(parts: &[&[u8]]) -> Option<Change> {
        Change::read(Bytes::from(parts.concat()))
    }

    const ROW: &[u8] = b"\0\x03nut\0\0\0\x02ab";

    fn row() -> Vec<Cell> {
        vec![Cell::Null, Cell::Unchanged, Cell::Text("ab".to_owned())]
    }

    #[test]
    fn each_message_reads() {
        let begin = read(&[b"B", &[0; 16], &[0, 0, 1, 2]]);
        assert_eq!(begin, Some(Change::Begin(258)));
        let commit = read(&[b"C", &[0; 9], &7_u64.to_be_bytes(), &[0; 8]]);
        assert_eq!(commit, Some(Change::Commit(Lsn::new(7))));
        let layout = read(&[
            b"R\0\0\0\x05public\0goods\0d\0\x02",
            b"\x01id\0\0\0\0\x17\xff\xff\xff\xff",
            b"\0name\0\0\0\0\x19\xff\xff\xff\xff",
        ]);
        let columns = vec![("id".to_owned(), 23), ("name".to_owned(), 25)];
        assert_eq!(layout, Some(Change::Layout(Layout { table: 5, columns })));
        let table = 5;
        let insert = read(&[b"I\0\0\0\x05N", ROW]);
        assert_eq!(insert, Some(Change::Insert(table, row())));
        let update = |old| Change::Update {
            table,
            old,
            new: row(),
        };
        assert_eq!(read(&[b"U\0\0\0\x05N", ROW]), Some(update(None)));
        for tag in [b"K", b"O"] {
            let told = read(&[b"U\0\0\0\x05", tag, b"\0\x01nN", ROW]);
            assert_eq!(told, Some(update(Some(vec![Cell::Null]))));
            let delete = read(&[b"D\0\0\0\x05", tag, ROW]);
            assert_eq!(delete, Some(Change::Delete(table, row())));
        }
        let truncate = read(&[b"T\0\0\0\x02\0\0\0\0\x05\0\0\0\x06"]);
        assert_eq!(truncate, Some(Change::Truncate(vec![5, 6])));
        for other in [b"O", b"Y", b"M"] {
            assert_eq!(read(&[other]), Some(Change::Other));
        }
    }

    #[test]
    fn what_is_laid_out_otherwise_is_none() {
        for message in [
            &b""[..],
            b"?",
            b"B1234",
            b"I\0\0\0\x05K\0\0",
            b"I\0\0\0\x05N\0\x01x",
            b"I\0\0\0\x05N\0\x01t\0\0\0\x05ab",
            b"I\0\0\0\x05N\0\x01t\0\0\0\x01\xff",
            b"D\0\0\0\x05N\0\0",
            b"U\0\0\0\x05",
            b"T\0\0\0\x02\0\0\0\0\x05",
            b"R\0\0\0\x05public",
        ] {
            assert_eq!(read(&[message]), None, "{message:?}");
        }
    }

    proptest::proptest! {
        #[test]
        fn no_message_breaks_the_reading(tag in 0_usize..8, rest: Vec<u8>) {
            let tag = b"BCRIUDT?"[tag];
            let _change = read(&[&[tag], &rest]);
        }
    }
}
