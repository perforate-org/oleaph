//! The codings the body of a response is sent in (RFC 9110, section 8.4.1):
//! which of those a server has the client takes, Brotli (RFC 7932), Zstandard
//! (RFC 8878), and what changed since a file that the client has (RFC 9842).

mod form;
mod packed;
mod since;
mod taking;

use bytes::Bytes;

pub use form::Form;
pub use packed::{Packed, is_packed};
pub use since::Since;
pub use taking::Taking;

/// A coding a body may be sent in, by its name in `Content-Encoding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Coding {
    /// Brotli.
    Brotli,
    /// Zstandard.
    Zstandard,
    /// Zstandard with a file that the client has for its dictionary (RFC
    /// 9842).
    DictionaryZstandard,
}

/// How hard Zstandard is to try. On pages and JSON of 3 to 340 KB, 3 leaves
/// about a twentieth more than Brotli does at 5, in a tenth of its time; 6
/// leaves a fiftieth less in up to three times that of 3.
const LEVEL: i32 = 3;

impl Coding {
    /// Its name, in `Accept-Encoding` and `Content-Encoding`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Zstandard => "zstd",
            Self::DictionaryZstandard => "dcz",
        }
    }

    /// `body` in it; `None` when that would save less than an eighth of it,
    /// and so is not worth the work of reading it, or when it takes more than
    /// the body, as a dictionary.
    ///
    /// It takes about a millisecond for each 30 KB in Brotli, and for each
    /// 700 KB in Zstandard.
    #[must_use]
    pub fn coded(self, body: &[u8]) -> Option<Bytes> {
        match self {
            Self::Brotli => Packed::of(body).map(|packed| packed.coded()),
            Self::Zstandard => {
                let coded = zstd::bulk::compress(body, LEVEL).ok()?;
                is_worth(&coded, body).then(|| coded.into())
            }
            Self::DictionaryZstandard => None,
        }
    }
}

/// Whether `coded` saves enough of `body` to be sent for it.
const fn is_worth(coded: &[u8], body: &[u8]) -> bool {
    coded.len() < body.len().saturating_sub(body.len().div_ceil(8))
}

/// How much a client likes something, in thousandths; nothing is not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Weight(u16);

impl Weight {
    const MOST: Self = Self(1000);
    const NONE: Self = Self(0);

    /// The weight `parameters` give what they follow: `q=` with at most
    /// three digits after the point. The most without one; none if it does
    /// not read, as what the client meant is unknown.
    fn of<'text>(parameters: impl Iterator<Item = &'text str>) -> Self {
        let mut given = parameters.filter_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim().eq_ignore_ascii_case("q").then(|| value.trim())
        });
        given
            .next()
            .map_or(Self::MOST, |value| Self::read(value).unwrap_or(Self::NONE))
    }

    fn read(value: &str) -> Option<Self> {
        let (whole, part) = value.split_once('.').unwrap_or((value, ""));
        if part.len() > 3 || !part.bytes().all(|digit| digit.is_ascii_digit()) {
            return None;
        }
        let part: u16 = format!("{part:0<3}").parse().ok()?;
        match whole {
            "0" => Some(Self(part)),
            "1" => (part == 0).then_some(Self::MOST),
            _ => None,
        }
    }
}

/// The codings a client takes, as its `Accept-Encoding` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accepted<'header> {
    /// Each as the client named it, and how much it likes it.
    named: Vec<(&'header str, Weight)>,
}

impl<'header> Accepted<'header> {
    /// What the `values` of a request's `Accept-Encoding` headers say.
    pub fn of(values: impl IntoIterator<Item = &'header str>) -> Self {
        let items = values.into_iter().flat_map(|value| value.split(','));
        let named = items.filter_map(|item| {
            let mut parts = item.split(';');
            let name = parts.next()?.trim();
            (!name.is_empty()).then(|| (name, Weight::of(parts)))
        });
        Self {
            named: named.collect(),
        }
    }

    /// The one of `offered` that the client likes most, and the first of
    /// those it likes as much; `None` when it is best sent the body as it
    /// is, since it takes none of them, or likes that more.
    pub fn best(&self, offered: impl IntoIterator<Item = Coding>) -> Option<Coding> {
        let plain = self.named("identity").unwrap_or(Weight::NONE);
        let mut best = None;
        let mut most = Weight::NONE;
        for coding in offered {
            let weight = self.named(coding.name()).or_else(|| self.named("*"));
            let weight = weight.unwrap_or(Weight::NONE);
            if weight > most && weight >= plain {
                (best, most) = (Some(coding), weight);
            }
        }
        best
    }

    /// How much the client said it likes what is called `name`, if it did.
    fn named(&self, name: &str) -> Option<Weight> {
        let mut named = self.named.iter();
        let found = named.find(|(named, _)| named.eq_ignore_ascii_case(name))?;
        Some(found.1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Accepted, Coding};

    fn takes(values: &[&'static str]) -> bool {
        let accepted = Accepted::of(values.iter().copied());
        accepted.best([Coding::Brotli]) == Some(Coding::Brotli)
    }

    #[test]
    fn a_client_is_sent_what_it_takes() {
        for value in [
            "br",
            "BR",
            "gzip, deflate, br, zstd",
            "gzip;q=1.0, br;q=0.001",
            "br ; Q=0.5",
            "br;level=4",
            "br;q=1.",
            "br;q=1.000",
            "*",
            "gzip, *;q=0.1",
            "identity;q=0.5, br;q=0.5",
            "identity;q=0, *",
        ] {
            assert!(takes(&[value]), "{value}");
        }
        assert!(takes(&["gzip", "br"]));
    }

    #[test]
    fn a_client_is_not_sent_what_it_does_not_take() {
        for value in [
            "",
            ",",
            "gzip",
            "br;q=0",
            "br;q=0.000",
            "br;q=0, *",
            "*;q=0",
            "identity, br;q=0.9",
            "br;q=1.001",
            "br;q=2",
            "br;q=0.1234",
            "br;q=0.+1",
            "br;q=",
            "brotli",
        ] {
            assert!(!takes(&[value]), "{value}");
        }
        assert!(!takes(&[]));
    }

    #[test]
    fn the_first_of_what_a_client_likes_as_much_is_sent() {
        let offered = [
            Coding::DictionaryZstandard,
            Coding::Zstandard,
            Coding::Brotli,
        ];
        for (value, best) in [
            ("br, dcz, zstd", Some(Coding::DictionaryZstandard)),
            ("gzip, br, zstd", Some(Coding::Zstandard)),
            ("br, dcz;q=0.9", Some(Coding::Brotli)),
            ("br, dcb", Some(Coding::Brotli)),
            ("zstd;q=0.5, br", Some(Coding::Brotli)),
            ("gzip", None),
        ] {
            assert_eq!(Accepted::of([value]).best(offered), best, "{value}");
        }
    }

    #[test]
    fn a_body_is_coded_where_that_saves_enough() {
        let page = "<li>lamp</li>".repeat(100);
        for coding in [Coding::Brotli, Coding::Zstandard] {
            assert_eq!(coding.coded(b"abc"), None);
            assert!(coding.coded(page.as_bytes()).unwrap().len() < 100);
        }
        let bare = Coding::DictionaryZstandard.coded(page.as_bytes());
        assert_eq!(bare, None);
        let coded = Coding::Zstandard.coded(page.as_bytes()).unwrap();
        let whole = zstd::bulk::decompress(&coded, page.len()).unwrap();
        assert_eq!(whole, page.as_bytes());
        assert!(super::is_worth(&[0; 6], &[0; 8]) && !super::is_worth(&[0; 7], &[0; 8]));
    }

    #[test]
    fn nothing_is_chosen_of_nothing() {
        assert_eq!(Accepted::of(["*"]).best([]), None);
    }
}
