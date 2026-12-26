//! What stands before a file in its piece: its name, as the chain knows a piece
//! by its hash alone.

use std::io::{self, Write as _};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_codec::{DecodeError, Format, put_bytes};

/// How many bytes stand before each file: enough for any name. What is not
/// used is zero.
pub(crate) const LABEL: usize = 1_024;

/// How a label is written, of a length that stands before it.
const FORMAT: Format = Format::new(*b"OLFC", 1);

/// The name of a file, and when it was put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Label {
    pub folder: String,
    pub name: String,
    /// To the millisecond.
    pub put: SystemTime,
}

impl Label {
    /// The piece of the file `bytes` so named.
    pub(crate) fn piece(&self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let since = self.put.duration_since(UNIX_EPOCH).unwrap_or_default();
        let since = u64::try_from(since.as_millis()).map_err(io::Error::other)?;
        let label = FORMAT.write(Vec::new(), |out| {
            out.write_all(&since.to_le_bytes())?;
            put_bytes(out, self.folder.as_bytes())?;
            put_bytes(out, self.name.as_bytes())
        })?;
        let mut piece = Vec::with_capacity(LABEL.saturating_add(bytes.len()));
        put_bytes(&mut piece, &label)?;
        if piece.len() > LABEL {
            let why = format!("the name {}/{} is too long", self.folder, self.name);
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        piece.resize(LABEL, 0);
        piece.write_all(bytes)?;
        Ok(piece)
    }

    /// What the file is under in `folder`: itself, or a folder in it.
    pub(crate) fn within(&self, folder: &str) -> Option<&str> {
        if self.folder == folder {
            return Some(&self.name);
        }
        let rest = self.folder.strip_prefix(folder)?;
        let rest = match folder {
            "" => rest,
            _ => rest.strip_prefix('/')?,
        };
        rest.split('/').next()
    }

    /// The label at the start of `piece`, of which that much is there at
    /// least.
    pub(crate) fn read(piece: &[u8]) -> Result<Self, DecodeError> {
        let mut label = FORMAT.read(oleaph_codec::Reader::new(piece).bytes()?)?;
        let since = Duration::from_millis(label.read()?);
        let mut text = || {
            let bytes = label.bytes()?;
            String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)
        };
        let (folder, name) = (text()?, text()?);
        label.finish()?;
        let put = UNIX_EPOCH.checked_add(since);
        let put = put.ok_or(DecodeError::Invalid)?;
        Ok(Self { folder, name, put })
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::{Duration, UNIX_EPOCH};

    use super::{LABEL, Label};

    fn label(folder: &str, name: &str) -> Label {
        Label {
            folder: folder.to_owned(),
            name: name.to_owned(),
            put: UNIX_EPOCH
                .checked_add(Duration::from_millis(1_798_250_000_123))
                .unwrap(),
        }
    }

    #[test]
    fn a_piece_starts_with_its_label() {
        let label = label("a/bundle", "0123");
        let piece = label.piece(b"the file").unwrap();
        assert_eq!(piece[LABEL..], *b"the file");
        assert_eq!(Label::read(&piece[..LABEL]), Ok(label));
        assert!(Label::read(&[0; LABEL]).is_err());
    }

    #[test]
    fn a_label_has_room_for_so_long_a_name() {
        // What is written beside the name, of any length that needs as many
        // bytes to say.
        let (name, piece) = (0..LABEL)
            .rev()
            .map(|len| "n".repeat(len))
            .find_map(|name| Some((name.clone(), label("", &name).piece(b"x").ok()?)))
            .unwrap();
        assert_eq!(name.len(), 992, "it fills the label");
        assert_eq!(piece.len(), LABEL + 1);
        assert_eq!(Label::read(&piece), Ok(label("", &name)));
        let error = label("", &format!("{name}n")).piece(b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_folder_has_files_and_folders() {
        let label = label("a/bundle/b", "file");
        assert_eq!(label.within("a/bundle/b"), Some("file"));
        assert_eq!(label.within("a/bundle"), Some("b"));
        assert_eq!(label.within("a"), Some("bundle"));
        assert_eq!(label.within(""), Some("a"));
        assert_eq!(label.within("a/bun"), None);
        assert_eq!(label.within("b"), None);
    }
}
