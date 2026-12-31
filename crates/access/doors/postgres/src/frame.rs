//! What a client sends, as version 3 of the protocol lays it out.
//!
//! The first message of a connection has no tag, and says what the
//! connection is to be; every one after it is `tag u8, length u32, body`,
//! where the length counts itself. All integers are big-endian, and a text
//! ends in a zero.

use std::mem;

/// The most bytes that one message may have: a client that sends more is
/// refused before they are held.
const LONGEST: usize = 64 << 20;

/// The most bytes that the first message may have.
const LONGEST_FIRST: usize = 10_000;

/// The most bytes that a password may have: a pass by the longest keys is a
/// third of that, and nobody was let in yet.
const LONGEST_PASSWORD: usize = 64 << 10;

/// The number that opens a connection of version 3, whose lower half is a
/// minor version.
const VERSION: u32 = 3 << 16;
const CANCEL: u32 = 80_877_102;
const ENCRYPT_TLS: u32 = 80_877_103;
const ENCRYPT_GSS: u32 = 80_877_104;

/// The first message of a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum First {
    /// It is to be encrypted by TLS. The client goes on without if it is told
    /// no.
    Encrypt,
    /// The same by the keys of Kerberos.
    Kerberos,
    /// It cancels what another one runs.
    Cancel(Key),
    /// It is to answer queries.
    Start {
        /// The newest minor version that the client speaks.
        minor: u16,
        /// What it says of itself, such as its `user` and its `database`.
        settings: Vec<(String, String)>,
    },
}

/// What names a connection to whoever would cancel what it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    /// Its number.
    pub process: u32,
    /// What only its client is told.
    pub secret: u32,
}

/// A message of a connection that was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Message {
    /// `Q`: the statements of a text, run and answered at once.
    Query(String),
    /// `P`: a statement to keep.
    Parse {
        /// What it is kept as; empty for one that the next replaces.
        name: String,
        text: String,
        /// The type of each parameter, zero where the server is to tell.
        kinds: Vec<u32>,
    },
    /// `B`: a kept statement with its parameters.
    Bind {
        /// What the two are kept as.
        portal: String,
        statement: String,
        /// `None` for NULL.
        values: Vec<Option<Vec<u8>>>,
        /// How the values are written.
        formats: Formats,
        /// How the rows are to be written.
        results: Formats,
    },
    /// `D`: what one takes and gives is to be told.
    Describe(Kept),
    /// `E`: one that is bound is to run.
    Execute {
        portal: String,
        /// The most rows to send of it now; zero for all.
        limit: u32,
    },
    /// `C`: one is needed no longer.
    Close(Kept),
    /// `H`: the client waits for what it is to be told so far.
    Flush,
    /// `S`: what came since the last one belongs together, and ends here.
    Sync,
    /// `d`: a part of the rows of a `COPY`.
    CopyData(Vec<u8>),
    /// `c`: those were all.
    CopyDone,
    /// `f`: they are not to be added after all, as this says why.
    CopyFail(String),
    /// `X`: the client leaves.
    Terminate,
    /// Any other, by its tag.
    Other(u8),
}

impl Message {
    /// Whether the client is to be told how it stands before anything that
    /// comes after it is done.
    pub(crate) const fn is_end(&self) -> bool {
        matches!(self, Self::Query(_) | Self::Sync | Self::Terminate)
    }

    /// How many bytes it takes in memory, about.
    pub(crate) fn weight(&self) -> usize {
        let held = match self {
            Self::Query(text) | Self::CopyFail(text) => text.len(),
            Self::Parse { name, text, kinds } => {
                let kinds = kinds.len().saturating_mul(size_of::<u32>());
                name.len().saturating_add(text.len()).saturating_add(kinds)
            }
            Self::Bind {
                portal,
                statement,
                values,
                formats,
                results,
            } => {
                let formats = formats.0.len().saturating_add(results.0.len());
                let names = portal.len().saturating_add(statement.len());
                values
                    .iter()
                    .map(|value| value.as_ref().map_or(0, Vec::len))
                    .map(|length| length.saturating_add(size_of::<Option<Vec<u8>>>()))
                    .fold(names.saturating_add(formats), usize::saturating_add)
            }
            Self::Execute { portal: name, .. }
            | Self::Describe(Kept::Statement(name) | Kept::Portal(name))
            | Self::Close(Kept::Statement(name) | Kept::Portal(name)) => name.len(),
            Self::CopyData(bytes) => bytes.len(),
            Self::Flush | Self::Sync | Self::CopyDone | Self::Terminate | Self::Other(_) => 0,
        };
        held.saturating_add(size_of::<Self>())
    }

    /// Whether the client waits for what it is to be told.
    pub(crate) const fn is_waiting(&self) -> bool {
        let is_copied = matches!(self, Self::CopyDone | Self::CopyFail(_));
        self.is_end() || is_copied || matches!(self, Self::Flush)
    }
}

/// Something that a connection keeps, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kept {
    Statement(String),
    Portal(String),
}

/// How a value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Text,
    Binary,
}

/// How each of several values is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Formats(Vec<Format>);

impl Formats {
    /// All of them as text.
    pub(crate) const TEXT: Self = Self(Vec::new());

    /// How the value at `place` is written: one format goes for all.
    pub(crate) fn at(&self, place: usize) -> Format {
        match self.0.as_slice() {
            [] => Format::Text,
            [all] => *all,
            each => each.get(place).copied().unwrap_or(Format::Text),
        }
    }
}

/// Bytes that are no message. Where the next one begins is not known then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

/// Something at the start of what arrived, and how many bytes it took;
/// `None` when more of it is to come.
pub(crate) type Read<T> = Result<Option<(T, usize)>, Malformed>;

/// The first message of a connection, of which `arrived`.
pub(crate) fn first(arrived: &[u8]) -> Read<First> {
    let Some((body, taken)) = body(arrived, LONGEST_FIRST)? else {
        return Ok(None);
    };
    let mut body = Body(body);
    let first = match body.long()? {
        ENCRYPT_TLS => First::Encrypt,
        ENCRYPT_GSS => First::Kerberos,
        CANCEL => First::Cancel(Key {
            process: body.long()?,
            secret: body.long()?,
        }),
        number if number >> 16 == VERSION >> 16 => {
            let mut settings = Vec::new();
            loop {
                let name = body.text()?;
                if name.is_empty() {
                    break;
                }
                settings.push((name, body.text()?));
            }
            First::Start {
                minor: u16::try_from(number & 0xFFFF).map_err(|_| Malformed)?,
                settings,
            }
        }
        _ => return Err(Malformed),
    };
    Ok(Some((first, taken)))
}

/// The password of a client that was asked for one, of which `arrived`.
pub(crate) fn password(arrived: &[u8]) -> Read<String> {
    let Some((tag, rest)) = arrived.split_first() else {
        return Ok(None);
    };
    if *tag != b'p' {
        return Err(Malformed);
    }
    let Some((body, taken)) = body(rest, LONGEST_PASSWORD)? else {
        return Ok(None);
    };
    Ok(Some((Body(body).text()?, taken.saturating_add(1))))
}

/// The next message, of which `arrived`.
pub(crate) fn message(arrived: &[u8]) -> Read<Message> {
    let Some((tag, rest)) = arrived.split_first() else {
        return Ok(None);
    };
    let Some((body, taken)) = body(rest, LONGEST)? else {
        return Ok(None);
    };
    let mut body = Body(body);
    let message = match tag {
        b'Q' => Message::Query(body.text()?),
        b'P' => Message::Parse {
            name: body.text()?,
            text: body.text()?,
            kinds: body.each(Body::long)?,
        },
        b'B' => {
            let (portal, statement) = (body.text()?, body.text()?);
            let formats = Formats(body.each(Body::format)?);
            Message::Bind {
                portal,
                statement,
                values: body.each(Body::value)?,
                formats,
                results: Formats(body.each(Body::format)?),
            }
        }
        b'D' => Message::Describe(body.kept()?),
        b'E' => Message::Execute {
            portal: body.text()?,
            limit: body.long()?,
        },
        b'C' => Message::Close(body.kept()?),
        b'H' => Message::Flush,
        b'S' => Message::Sync,
        b'd' => Message::CopyData(mem::take(&mut body.0).to_vec()),
        b'c' => Message::CopyDone,
        b'f' => Message::CopyFail(body.text()?),
        b'X' => Message::Terminate,
        tag => Message::Other(*tag),
    };
    Ok(Some((message, taken.saturating_add(1))))
}

/// How many bytes the message takes that begins with what `arrived`, if that
/// says so.
pub(crate) fn announced(arrived: &[u8]) -> Option<usize> {
    let length = arrived.get(1..)?.first_chunk::<4>()?;
    let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
    length.checked_add(1)
}

/// The body whose length is at the start of `arrived`, and how many bytes
/// the two take, if it is all there.
fn body(arrived: &[u8], longest: usize) -> Read<&[u8]> {
    let Some((length, rest)) = arrived.split_first_chunk::<4>() else {
        return Ok(None);
    };
    let length = usize::try_from(u32::from_be_bytes(*length)).map_err(|_| Malformed)?;
    let within = length.checked_sub(4).ok_or(Malformed)?;
    if length > longest {
        return Err(Malformed);
    }
    Ok(rest.get(..within).map(|body| (body, length)))
}

/// What is left to read of the body of a message.
struct Body<'a>(&'a [u8]);

impl Body<'_> {
    fn long(&mut self) -> Result<u32, Malformed> {
        let (number, rest) = self.0.split_first_chunk().ok_or(Malformed)?;
        self.0 = rest;
        Ok(u32::from_be_bytes(*number))
    }

    fn short(&mut self) -> Result<u16, Malformed> {
        let (number, rest) = self.0.split_first_chunk().ok_or(Malformed)?;
        self.0 = rest;
        Ok(u16::from_be_bytes(*number))
    }

    /// A text up to its zero, which ends it.
    fn text(&mut self) -> Result<String, Malformed> {
        let end = self.0.iter().position(|byte| *byte == 0);
        let (text, rest) = end
            .and_then(|end| self.0.split_at_checked(end))
            .ok_or(Malformed)?;
        self.0 = rest.get(1..).unwrap_or_default();
        String::from_utf8(text.to_vec()).map_err(|_| Malformed)
    }

    /// As many as a number before them says, each as `one` reads it.
    fn each<T>(
        &mut self,
        one: impl Fn(&mut Self) -> Result<T, Malformed>,
    ) -> Result<Vec<T>, Malformed> {
        let count = self.short()?;
        // Each takes bytes, so a body cannot make this hold more than it has.
        (0..count).map(|_| one(self)).collect()
    }

    fn format(&mut self) -> Result<Format, Malformed> {
        match self.short()? {
            0 => Ok(Format::Text),
            1 => Ok(Format::Binary),
            _ => Err(Malformed),
        }
    }

    /// The bytes of a value after their number, which is -1 for NULL.
    fn value(&mut self) -> Result<Option<Vec<u8>>, Malformed> {
        let length = self.long()?;
        if length == u32::MAX {
            return Ok(None);
        }
        let length = usize::try_from(length).map_err(|_| Malformed)?;
        let (value, rest) = self.0.split_at_checked(length).ok_or(Malformed)?;
        self.0 = rest;
        Ok(Some(value.to_vec()))
    }

    fn kept(&mut self) -> Result<Kept, Malformed> {
        let (kind, rest) = self.0.split_first().ok_or(Malformed)?;
        self.0 = rest;
        match kind {
            b'S' => self.text().map(Kept::Statement),
            b'P' => self.text().map(Kept::Portal),
            _ => Err(Malformed),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{
        First, Format, Kept, Key, LONGEST_PASSWORD, Malformed, Message, announced, first, message,
        password,
    };

    /// `body` after its length.
    fn framed(body: &[u8]) -> Vec<u8> {
        let length = u32::try_from(body.len().saturating_add(4)).unwrap();
        [&length.to_be_bytes(), body].concat()
    }

    #[test]
    fn a_message_says_early_how_long_it_is() {
        let whole = told(b'Q', &[b"SELECT 1\0"]);
        assert_eq!(announced(&whole[..4]), None);
        for arrived in [&whole[..5], &whole] {
            assert_eq!(announced(arrived), Some(whole.len()));
        }
    }

    /// The message `tag` of `parts`.
    fn told(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        [&[tag][..], &framed(&parts.concat())].concat()
    }

    /// What `bytes` are, of which any part alone is none.
    fn read(bytes: &[u8]) -> Result<Message, Malformed> {
        let mut parts = (0..bytes.len()).map(|end| message(&bytes[..end]));
        let early = parts.find(|part| *part != Ok(None));
        let more = [bytes, b"S"].concat();
        let whole = message(&more)?.filter(|(_, taken)| *taken == bytes.len());
        early
            .map_or(whole, |_| None)
            .map(|(message, _)| message)
            .ok_or(Malformed)
    }

    #[test]
    fn a_connection_begins_with_what_it_is_for() {
        let start = [&[0, 3, 0, 2][..], b"user\0me\0database\0d\0\0"].concat();
        let settings = [("user", "me"), ("database", "d")];
        let settings = settings.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let length = start.len() + 4;
        let started = First::Start {
            minor: 2,
            settings: settings.to_vec(),
        };
        assert_eq!(first(&framed(&start)), Ok(Some((started, length))));
        assert_eq!(first(&framed(&start)[..length - 1]), Ok(None));
        for (code, what) in [
            (80_877_103_u32, First::Encrypt),
            (80_877_104, First::Kerberos),
        ] {
            let asked = framed(&code.to_be_bytes());
            assert_eq!(first(&asked), Ok(Some((what, 8))));
        }
        let cancel = [80_877_102_u32, 7, 9].map(u32::to_be_bytes).concat();
        let key = Key {
            process: 7,
            secret: 9,
        };
        assert_eq!(first(&framed(&cancel)), Ok(Some((First::Cancel(key), 16))));
    }

    #[test]
    fn a_password_is_one_text_that_is_not_too_long() {
        let said = |text: &[u8]| [&b"p"[..], &framed(text)].concat();
        let whole = said(b"secret\0");
        let read = Ok(Some(("secret".to_owned(), whole.len())));
        assert_eq!(password(&whole), read);
        let more = [&whole[..], b"Q"].concat();
        assert_eq!(password(&more), read, "what comes next is left");
        for length in 0..whole.len() {
            assert_eq!(password(&whole[..length]), Ok(None), "{length}");
        }
        let longest = [vec![b'a'; LONGEST_PASSWORD - 5], vec![0]].concat();
        assert!(password(&said(&longest)).is_ok_and(|one| one.is_some()));
        let longer = [&b"a"[..], &longest].concat();
        for none in [
            said(&longer),
            // It is not waited for.
            said(&longer)[..5].to_vec(),
            said(b""),
            said(b"secret"),
            said(b"\xFF\0"),
            [&b"Q"[..], &framed(b"SELECT 1\0")].concat(),
            b"Q".to_vec(),
        ] {
            assert_eq!(password(&none), Err(Malformed), "{none:?}");
        }
    }

    #[test]
    fn a_connection_of_another_kind_is_malformed() {
        for other in [
            framed(&[0, 2, 0, 0]),
            framed(&[0, 2, 0, 0, 0]),
            framed(&[0, 3, 0, 0, b'a']),
            framed(&[]),
            vec![0, 0, 0, 3],
            10_001_u32.to_be_bytes().to_vec(),
        ] {
            assert_eq!(first(&other), Err(Malformed), "{other:?}");
        }
        assert_eq!(first(&10_000_u32.to_be_bytes()), Ok(None));
    }

    #[test]
    fn each_message_is_read_as_it_is_laid_out() {
        let query = Message::Query("SELECT 1".to_owned());
        assert_eq!(read(&told(b'Q', &[b"SELECT 1\0"])), Ok(query));
        let parse = Message::Parse {
            name: "s".to_owned(),
            text: "T".to_owned(),
            kinds: vec![23, 0],
        };
        let parts: [&[u8]; 3] = [b"s\0T\0", &[0, 2], &[0, 0, 0, 23, 0, 0, 0, 0]];
        assert_eq!(read(&told(b'P', &parts)), Ok(parse));
        let execute = Message::Execute {
            portal: "p".to_owned(),
            limit: 5,
        };
        assert_eq!(read(&told(b'E', &[b"p\0", &[0, 0, 0, 5]])), Ok(execute));
        let kept = |name: &str| (name.to_owned(), name.to_owned());
        let (statement, portal) = kept("k");
        let statement = Message::Describe(Kept::Statement(statement));
        assert_eq!(read(&told(b'D', &[b"Sk\0"])), Ok(statement));
        let portal = Message::Close(Kept::Portal(portal));
        assert_eq!(read(&told(b'C', &[b"Pk\0"])), Ok(portal));
        let rows = Message::CopyData(b"a\0b".to_vec());
        assert_eq!(read(&told(b'd', &[b"a\0b"])), Ok(rows));
        let failed = Message::CopyFail("no".to_owned());
        assert!(failed.is_waiting());
        assert_eq!(read(&told(b'f', &[b"no\0"])), Ok(failed));
        for (tag, bare, is_end) in [
            (b'H', Message::Flush, false),
            (b'S', Message::Sync, true),
            (b'X', Message::Terminate, true),
            (b'd', Message::CopyData(Vec::new()), false),
            (b'c', Message::CopyDone, false),
            (b'p', Message::Other(b'p'), false),
        ] {
            assert_eq!(bare.is_end(), is_end, "{bare:?}");
            let waits = is_end || matches!(bare, Message::Flush | Message::CopyDone);
            assert_eq!(bare.is_waiting(), waits, "{bare:?}");
            assert_eq!(read(&told(tag, &[])), Ok(bare));
        }
    }

    #[test]
    fn values_come_with_their_formats() {
        let bind = |formats: &[u8]| {
            let values: &[u8] = &[0, 2, 0, 0, 0, 1, b'x', 0xFF, 0xFF, 0xFF, 0xFF];
            read(&told(b'B', &[b"p\0s\0", formats, values, &[0, 0]]))
        };
        let formats_of = |formats: &[u8]| {
            let Message::Bind {
                values, formats, ..
            } = bind(formats).unwrap()
            else {
                panic!("it binds");
            };
            assert_eq!(values, [Some(b"x".to_vec()), None]);
            [0, 1].map(|place| formats.at(place))
        };
        assert_eq!(formats_of(&[0, 0]), [Format::Text; 2]);
        assert_eq!(formats_of(&[0, 1, 0, 1]), [Format::Binary; 2]);
        let mixed = formats_of(&[0, 2, 0, 1, 0, 0]);
        assert_eq!(mixed, [Format::Binary, Format::Text]);
        assert_eq!(bind(&[0, 1, 0, 2]), Err(Malformed), "there is no third");
    }

    #[test]
    fn what_does_not_hold_what_it_says_is_malformed() {
        for other in [
            told(b'Q', &[b"no end"]),
            told(b'Q', &[&[0xFF, 0]]),
            told(b'P', &[b"s\0T\0", &[0, 9], &[0, 0, 0, 1]]),
            told(b'E', &[b"p\0", &[0]]),
            told(b'D', &[b"Xk\0"]),
            told(b'D', &[]),
            told(b'B', &[b"p\0s\0", &[0, 0, 0, 1, 0, 0, 0, 9, b'x', 0, 0]]),
            vec![b'S', 0, 0, 0, 3],
            vec![b'Q', 0xFF, 0, 0, 0],
        ] {
            assert_eq!(message(&other), Err(Malformed), "{other:?}");
        }
    }

    proptest! {
        #[test]
        fn whatever_comes_is_a_message_or_malformed(
            tag in prop::sample::select(&b"QPBDECHSXd"[..]),
            parts in prop::collection::vec(
                prop_oneof![
                    Just(b"k\0".to_vec()),
                    prop::collection::vec(0_u8..3, 0..6),
                    any::<Vec<u8>>(),
                ],
                0..6,
            ),
            more: Vec<u8>,
        ) {
            let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            let whole = told(tag, &parts);
            if let Ok(read) = message(&[&whole[..], &more].concat()) {
                let (_message, taken) = read.unwrap();
                prop_assert_eq!(taken, whole.len());
            }
            let opening = framed(&parts.concat());
            if let Ok(read) = first(&[&opening[..], &more].concat()) {
                let (_first, taken) = read.unwrap();
                prop_assert_eq!(taken, opening.len());
            }
            let _read = (message(&more), first(&more));
        }
    }
}
