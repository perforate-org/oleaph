//! What a page of a copy says: what the original held at a moment, whole or as
//! what changed since the page before it, and where the chunks lie.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::num::NonZeroU16;
use std::sync::Arc;

use oleaph_client::ChunkName;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_objects::{BucketName, ETag, Entry, Moment, ObjectKey};

use crate::name::{FileName, PageName, hex};

/// The byte a page starts with: the version of its format.
const FORMAT: u8 = 1;

/// The tag of what is not there.
const NONE: u8 = 0;
/// The tag of what is there, or of a body put whole.
const SOME: u8 = 1;
/// The tag of a body put in parts.
const PARTS: u8 = 2;

type Result<T, E = DecodeError> = std::result::Result<T, E>;

/// The folder that a place holds the copies in.
pub(crate) const COPIES: &str = "copy";

/// The folder of the copy called `copy`.
pub(crate) fn folder_of(copy: &str) -> String {
    format!("{COPIES}/{copy}")
}

const BUCKET: u8 = 0;
const ARCHIVE: u8 = 1;

/// What a copy is of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Identity {
    /// A bucket.
    Bucket {
        /// The namespace it is of.
        namespace: String,
        /// The bucket.
        bucket: BucketName,
        /// When it was made: another of the same name is another bucket.
        created: Moment,
    },
    /// An archive of a cluster, or of a member of one.
    Archive {
        /// What whoever copies it calls it.
        name: String,
    },
}

impl Identity {
    /// The folder its copy lies in, which does not say what it is of to whoever
    /// cannot guess the names and the moment.
    pub(crate) fn folder(&self) -> io::Result<String> {
        let mut named = Vec::new();
        self.encode(&mut named)?;
        let hash = blake3::derive_key("oleaph 2026-12 kept copy", &named);
        let (folder, _) = hash.split_at(16);
        Ok(folder_of(&hex(folder)))
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Bucket {
                namespace,
                bucket,
                created,
            } => {
                out.push(BUCKET);
                put_bytes(out, namespace.as_bytes())?;
                put_bytes(out, bucket.as_bytes())?;
                out.extend_from_slice(&created.millis().to_le_bytes());
                Ok(())
            }
            Self::Archive { name } => {
                out.push(ARCHIVE);
                put_bytes(out, name.as_bytes())
            }
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            BUCKET => Self::Bucket {
                namespace: text(reader)?,
                bucket: read(reader)?,
                created: Moment::from_millis(reader.read()?),
            },
            ARCHIVE => Self::Archive {
                name: text(reader)?,
            },
            tag => return Err(DecodeError::Tag(tag)),
        })
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bucket {
                namespace, bucket, ..
            } => write!(f, "{bucket} of {namespace}"),
            Self::Archive { name } => write!(f, "the archive of {name}"),
        }
    }
}

/// How an object's body was put, and the chunks it lies in, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Laid {
    /// Whole.
    Whole(Vec<ChunkName>),
    /// In parts, each with its number.
    Parts(Vec<(NonZeroU16, Vec<ChunkName>)>),
}

/// An object, as its bucket's catalog says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Object {
    pub size: u64,
    pub content_type: String,
    pub etag: ETag,
    pub metadata: Vec<(String, String)>,
    pub created: Moment,
    pub laid: Laid,
}

impl Object {
    /// The object that `entry` records, whose body is `laid`.
    pub(crate) fn of(entry: &Entry, laid: Laid) -> Self {
        Self {
            size: entry.size(),
            content_type: entry.content_type().to_owned(),
            etag: entry.etag(),
            metadata: entry.metadata().to_vec(),
            created: entry.created(),
            laid,
        }
    }

    /// Whether `entry` records it: an object put over is of another moment,
    /// or another body.
    pub(crate) fn is_of(&self, entry: &Entry) -> bool {
        self.size == entry.size()
            && self.etag == entry.etag()
            && self.created == entry.created()
            && self.content_type == entry.content_type()
            && self.metadata == entry.metadata()
    }

    /// The chunks its body lies in, in order.
    pub(crate) fn chunks(&self) -> impl Iterator<Item = ChunkName> {
        let (whole, parts) = match &self.laid {
            Laid::Whole(chunks) => (&chunks[..], &[][..]),
            Laid::Parts(parts) => (&[][..], &parts[..]),
        };
        let parts = parts.iter().flat_map(|(_, chunks)| chunks);
        whole.iter().chain(parts).copied()
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.size.to_le_bytes());
        put_bytes(out, self.content_type.as_bytes())?;
        put_bytes(out, self.etag.to_string().as_bytes())?;
        put_count(out, self.metadata.len())?;
        for (name, value) in &self.metadata {
            put_bytes(out, name.as_bytes())?;
            put_bytes(out, value.as_bytes())?;
        }
        out.extend_from_slice(&self.created.millis().to_le_bytes());
        match &self.laid {
            Laid::Whole(chunks) => {
                out.push(SOME);
                put_chunks(out, chunks)
            }
            Laid::Parts(parts) => {
                out.push(PARTS);
                put_count(out, parts.len())?;
                parts.iter().try_for_each(|(number, chunks)| {
                    out.extend_from_slice(&number.get().to_le_bytes());
                    put_chunks(out, chunks)
                })
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            size: reader.read()?,
            content_type: text(reader)?,
            etag: read(reader)?,
            metadata: each(reader, |reader| Ok((text(reader)?, text(reader)?)))?,
            created: Moment::from_millis(reader.read()?),
            laid: match reader.read::<u8>()? {
                SOME => Laid::Whole(each(reader, chunk)?),
                PARTS => Laid::Parts(each(reader, |reader| {
                    let number = NonZeroU16::new(reader.read()?).ok_or(DecodeError::Invalid)?;
                    Ok((number, each(reader, chunk)?))
                })?),
                tag => return Err(DecodeError::Tag(tag)),
            },
        })
    }
}

/// Where a chunk lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement {
    /// The bundle.
    pub bundle: FileName,
    /// From which of the bytes it holds on.
    pub at: u64,
    pub len: u32,
}

/// What a page says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Page {
    pub of: Identity,
    pub through: Moment,
    /// The page it says the changes since, unless it says everything.
    pub parent: Option<PageName>,
    /// The objects there are, or, since the parent, those that changed, and
    /// those that are gone.
    pub objects: Vec<(ObjectKey, Option<Arc<Object>>)>,
    /// Where the chunks of the objects lie: those the parent does not say.
    pub placed: Vec<(ChunkName, Placement)>,
    /// Every object whose body could not be read.
    pub lacking: Vec<ObjectKey>,
}

impl Page {
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = vec![FORMAT];
        self.of.encode(&mut out)?;
        out.extend_from_slice(&self.through.millis().to_le_bytes());
        match &self.parent {
            None => out.push(NONE),
            Some(parent) => {
                out.push(SOME);
                put_bytes(&mut out, parent.to_string().as_bytes())?;
            }
        }
        put_count(&mut out, self.objects.len())?;
        for (key, object) in &self.objects {
            put_bytes(&mut out, key.as_str().as_bytes())?;
            match object {
                None => out.push(NONE),
                Some(object) => {
                    out.push(SOME);
                    object.encode(&mut out)?;
                }
            }
        }
        let mut bundles = BTreeMap::<FileName, Vec<_>>::new();
        for (chunk, placed) in &self.placed {
            bundles
                .entry(placed.bundle)
                .or_default()
                .push((chunk, placed));
        }
        put_count(&mut out, bundles.len())?;
        for (bundle, chunks) in bundles {
            put_bytes(&mut out, bundle.to_string().as_bytes())?;
            put_count(&mut out, chunks.len())?;
            for (chunk, placed) in chunks {
                out.extend_from_slice(chunk.as_bytes());
                out.extend_from_slice(&placed.at.to_le_bytes());
                out.extend_from_slice(&placed.len.to_le_bytes());
            }
        }
        put_count(&mut out, self.lacking.len())?;
        for key in &self.lacking {
            put_bytes(&mut out, key.as_str().as_bytes())?;
        }
        Ok(out)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader::new(bytes);
        let format = reader.read::<u8>()?;
        if format != FORMAT {
            return Err(DecodeError::Version(format));
        }
        let of = Identity::decode(&mut reader)?;
        let through = Moment::from_millis(reader.read()?);
        let parent = match reader.read::<u8>()? {
            NONE => None,
            SOME => Some(read(&mut reader)?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let objects = each(&mut reader, |reader| {
            let key = read(reader)?;
            let object = match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Arc::new(Object::decode(reader)?)),
                tag => return Err(DecodeError::Tag(tag)),
            };
            Ok((key, object))
        })?;
        let placed = each(&mut reader, |reader| {
            let bundle = read(reader)?;
            each(reader, |reader| {
                let (chunk, at, len) = (chunk(reader)?, reader.read()?, reader.read()?);
                Ok((chunk, Placement { bundle, at, len }))
            })
        })?;
        let lacking = each(&mut reader, read)?;
        reader.finish()?;
        Ok(Self {
            of,
            through,
            parent,
            objects,
            placed: placed.into_iter().flatten().collect(),
            lacking,
        })
    }
}

/// Writes how many there are of something.
pub(crate) fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn put_chunks(out: &mut Vec<u8>, chunks: &[ChunkName]) -> io::Result<()> {
    put_count(out, chunks.len())?;
    for chunk in chunks {
        out.extend_from_slice(chunk.as_bytes());
    }
    Ok(())
}

/// Reads as many as were written with [`put_count`] before them, each with
/// `one`.
pub(crate) fn each<'a, T>(
    reader: &mut Reader<'a>,
    mut one: impl FnMut(&mut Reader<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| one(reader)).collect()
}

pub(crate) fn chunk(reader: &mut Reader<'_>) -> Result<ChunkName> {
    Ok(ChunkName::from_bytes(reader.read()?))
}

fn text(reader: &mut Reader<'_>) -> Result<String> {
    String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)
}

/// Reads what its text says.
fn read<T: std::str::FromStr>(reader: &mut Reader<'_>) -> Result<T> {
    let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    text.parse().map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;
    use std::sync::Arc;

    use oleaph_client::ChunkName;
    use oleaph_objects::{ETag, Moment};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{Identity, Laid, Object, Page, Placement};
    use crate::name::{FileName, PageName};

    fn chunk() -> impl Strategy<Value = ChunkName> {
        any::<[u8; 32]>().prop_map(ChunkName::from_bytes)
    }

    fn laid() -> impl Strategy<Value = Laid> {
        let number = (1_u16..=10_000).prop_map(|number| NonZeroU16::new(number).unwrap());
        prop_oneof![
            vec(chunk(), 0..3).prop_map(Laid::Whole),
            vec((number, vec(chunk(), 0..3)), 1..3).prop_map(Laid::Parts),
        ]
    }

    fn object() -> impl Strategy<Value = Arc<Object>> {
        let described = (any::<String>(), vec(any::<(String, String)>(), 0..3));
        let whole = any::<u8>().prop_map(|body| ETag::of(&[body]));
        let etag = prop_oneof![
            whole.clone(),
            whole.prop_map(|part| ETag::of_parts(&[part, part]).unwrap()),
        ];
        (any::<u64>(), described, etag, any::<u64>(), laid()).prop_map(
            |(size, (content_type, metadata), etag, created, laid)| {
                Arc::new(Object {
                    size,
                    content_type,
                    etag,
                    metadata,
                    created: Moment::from_millis(created),
                    laid,
                })
            },
        )
    }

    fn file() -> impl Strategy<Value = FileName> {
        any::<[u8; 16]>().prop_map(|id| FileName::of(id, &id))
    }

    fn placed() -> impl Strategy<Value = (ChunkName, Placement)> {
        (chunk(), file(), any::<u64>(), any::<u32>())
            .prop_map(|(chunk, bundle, at, len)| (chunk, Placement { bundle, at, len }))
    }

    prop_compose! {
        fn page()(
            namespace: String,
            moments: [u64; 3],
            parent in proptest::option::of(file()),
            objects in vec(("[a-z]{1,9}", proptest::option::of(object())), 0..4),
            placed in vec(placed(), 0..4),
            lacking in vec("[a-z]{1,9}", 0..3),
        ) -> Page {
            let [created, through, before] = moments.map(Moment::from_millis);
            let mut placed = placed;
            placed.sort_by_key(|(_, placed)| placed.bundle);
            Page {
                of: Identity::Bucket { namespace, bucket: "photos".parse().unwrap(), created },
                through,
                parent: parent.map(|file| PageName::new(before, file)),
                objects: objects
                    .into_iter()
                    .map(|(key, object)| (key.parse().unwrap(), object))
                    .collect(),
                placed,
                lacking: lacking.iter().map(|key| key.parse().unwrap()).collect(),
            }
        }
    }

    proptest! {
        #[test]
        fn a_page_is_read_back(page in page()) {
            let bytes = page.encode().unwrap();
            prop_assert_eq!(Page::decode(&bytes), Ok(page));
            prop_assert!(Page::decode(bytes.split_last().unwrap().1).is_err());
            prop_assert!(Page::decode(&[&bytes[..], &[0]].concat()).is_err());
        }

        #[test]
        fn no_bytes_panic(bytes: Vec<u8>) {
            let _page = Page::decode(&[&[super::FORMAT], &bytes[..]].concat());
        }
    }

    #[test]
    fn a_page_of_another_format_is_none() {
        assert!(Page::decode(&[2]).unwrap_err().to_string().contains('2'));
    }
}
