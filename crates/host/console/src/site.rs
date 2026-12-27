//! The files of the web app, which are built into the node.

use hyper::body::Bytes;
use hyper::header::{ACCEPT_ENCODING, HeaderMap};

/// How a copy of a file is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    all(bare, not(test)),
    expect(dead_code, reason = "a crate built without the web app has no file")
)]
pub(crate) enum Coding {
    /// As it is.
    Plain,
    Brotli,
    Gzip,
}

impl Coding {
    /// Its name in `Content-Encoding`, unless the file is as it is.
    pub(crate) const fn name(self) -> Option<&'static str> {
        match self {
            Self::Plain => None,
            Self::Brotli => Some("br"),
            Self::Gzip => Some("gzip"),
        }
    }

    /// Whether whoever sent `headers` takes it.
    fn suits(self, headers: &HeaderMap) -> bool {
        self.name().is_none_or(|name| {
            headers
                .get_all(ACCEPT_ENCODING)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .any(|taken| takes(taken, name))
        })
    }
}

/// Whether `taken`, one of the codings an `Accept-Encoding` lists, is `name`
/// and not refused with a weight of zero.
fn takes(taken: &str, name: &str) -> bool {
    let (coding, weight) = taken.split_once(';').unwrap_or((taken, "q=1"));
    let refused = weight
        .trim()
        .strip_prefix("q=")
        .and_then(|weight| weight.parse::<f32>().ok())
        .is_some_and(|weight| weight <= 0.0);
    coding.trim().eq_ignore_ascii_case(name) && !refused
}

/// How long a browser may keep a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lasting {
    /// Its name stays while its content changes: it is asked for each time.
    Changing,
    /// Its name is of its content.
    Forever,
}

/// A file of the web app.
#[derive(Debug, Clone, Copy)]
pub(crate) struct File {
    /// Where it lies in the site.
    path: &'static str,
    kind: &'static str,
    /// Its copies, the smallest first.
    copies: &'static [(Coding, &'static [u8])],
}

impl File {
    /// The one at `path`, of the media type `kind`, with its `copies`, the
    /// smallest first.
    #[cfg_attr(
        all(bare, not(test)),
        expect(dead_code, reason = "a crate built without the web app has no file")
    )]
    pub(crate) const fn new(
        path: &'static str,
        kind: &'static str,
        copies: &'static [(Coding, &'static [u8])],
    ) -> Self {
        Self { path, kind, copies }
    }

    /// Its media type.
    pub(crate) const fn kind(&self) -> &'static str {
        self.kind
    }

    /// Its smallest copy that whoever sent `headers` takes.
    pub(crate) fn copy(&self, headers: &HeaderMap) -> Option<(Coding, Bytes)> {
        let copy = self.copies.iter().find(|(coding, _)| coding.suits(headers));
        copy.map(|(coding, bytes)| (*coding, Bytes::from_static(bytes)))
    }

    /// How long a browser may keep it: the page and its manifest alone are
    /// not named after what they hold.
    pub(crate) fn lasting(&self) -> Lasting {
        if [INDEX, "manifest.webmanifest"].contains(&self.path) {
            Lasting::Changing
        } else {
            Lasting::Forever
        }
    }
}

/// The page itself.
const INDEX: &str = "index.html";

/// The web app: no file at all, in a node built without it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Site(&'static [File]);

impl Site {
    /// The one built into this crate.
    #[cfg_attr(
        not(bare),
        expect(
            clippy::large_include_file,
            reason = "the page's engine is 1.6 MB, and a node carries all it serves"
        )
    )]
    pub(crate) const BUILT: Self = Self(include!(concat!(env!("OUT_DIR"), "/site.rs")));

    /// That of `files`.
    #[cfg(test)]
    pub(crate) const fn of(files: &'static [File]) -> Self {
        Self(files)
    }

    /// The file a browser asks for at `path`.
    pub(crate) fn at(self, path: &str) -> Option<&'static File> {
        let path = if path == "/" {
            INDEX
        } else {
            path.strip_prefix('/')?
        };
        self.0.iter().find(|file| file.path == path)
    }
}
