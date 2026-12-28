//! Who is asked for certificates.

use std::fmt;
use std::str::FromStr;

use hyper::Uri;
use rustls::pki_types::CertificateDer;

/// An authority that makes certificates for whoever runs a name, by the URL
/// of its directory (RFC 8555, 7.1.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    directory: String,
    /// Who vouches for the authority itself, besides those that browsers
    /// trust.
    roots: Vec<CertificateDer<'static>>,
}

/// The authorities that go by a name.
const KNOWN: [(&str, &str); 2] = [
    (
        "letsencrypt",
        "https://acme-v02.api.letsencrypt.org/directory",
    ),
    (
        "letsencrypt-staging",
        "https://acme-staging-v02.api.letsencrypt.org/directory",
    ),
];

/// What names no [`Authority`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "not an authority: `letsencrypt`, `letsencrypt-staging`, or the `https://` URL of a directory"
)]
#[non_exhaustive]
pub struct NotAnAuthority;

impl FromStr for Authority {
    type Err = NotAnAuthority;

    fn from_str(named: &str) -> Result<Self, NotAnAuthority> {
        let known = KNOWN.iter().find(|(name, _)| *name == named);
        let directory = known.map_or(named, |(_, directory)| directory);
        let uri: Uri = directory.parse().map_err(|_| NotAnAuthority)?;
        if uri.scheme_str() != Some("https") || uri.host().is_none_or(str::is_empty) {
            return Err(NotAnAuthority);
        }
        Ok(Self {
            directory: directory.to_owned(),
            roots: Vec::new(),
        })
    }
}

impl fmt::Display for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = KNOWN
            .iter()
            .find(|(_, directory)| *directory == self.directory);
        f.write_str(known.map_or(&self.directory, |(name, _)| name))
    }
}

impl Authority {
    /// The same, which `roots` vouch for as well: an organization's own.
    #[must_use]
    pub fn vouched_for_by(self, roots: Vec<CertificateDer<'static>>) -> Self {
        Self { roots, ..self }
    }

    /// A name for what is kept that is of this one alone, of letters, digits,
    /// dots and dashes.
    #[must_use]
    pub fn slug(&self) -> String {
        let spelled = |letter: char| letter.is_ascii_alphanumeric() || letter == '.';
        let directory = self.directory.rsplit("//").next().unwrap_or_default();
        directory.replace(|letter: char| !spelled(letter), "-")
    }

    pub(crate) fn directory(&self) -> &str {
        &self.directory
    }

    pub(crate) fn roots(&self) -> &[CertificateDer<'static>] {
        &self.roots
    }
}

#[cfg(test)]
mod tests {
    use super::{Authority, NotAnAuthority};

    #[test]
    fn an_authority_goes_by_its_name_or_its_directory() {
        for (named, directory) in [
            (
                "letsencrypt",
                "https://acme-v02.api.letsencrypt.org/directory",
            ),
            (
                "letsencrypt-staging",
                "https://acme-staging-v02.api.letsencrypt.org/directory",
            ),
            ("https://ca.example/dir", "https://ca.example/dir"),
        ] {
            let authority: Authority = named.parse().unwrap();
            assert_eq!(authority.directory(), directory);
            assert_eq!(authority.to_string(), named);
        }
        let authority: Authority = "https://ca.example:8/a/dir".parse().unwrap();
        assert_eq!(authority.slug(), "ca.example-8-a-dir");
        for named in ["", "letsencrypt.org", "http://ca.example/dir", "https://"] {
            assert_eq!(named.parse::<Authority>(), Err(NotAnAuthority), "{named}");
        }
    }
}
