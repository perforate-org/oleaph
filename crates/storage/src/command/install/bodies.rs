//! How large the bodies of the requests an app is asked and of the
//! responses it gives may be.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// How large the body of a request to an app, and that of its response,
/// may be: each a whole number of MiB from 1 to 32.
///
/// A request travels whole in one command of the log, so the other writes
/// of the shard wait for it to reach the replicas. A response is held
/// whole until it is sent.
///
/// Written `<request>MiB <response>MiB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Bodies {
    request: u16,
    response: u16,
}

/// Text, bytes or numbers that are no [`Bodies`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "the bodies of requests and responses are `<n>MiB <n>MiB`, each 1 to {}",
    Bodies::MOST.request
)]
pub struct BadBodies;

impl Bodies {
    /// A namespace's until it says others: 2 MiB of request and 4 MiB of
    /// response. An app in JavaScript burned 680 million of the billion
    /// that [`Fuel::DEFAULT`](super::Fuel::DEFAULT) lets it to read 2 MiB
    /// of JSON, and could not read 4.
    pub const DEFAULT: Self = Self {
        request: 2,
        response: 4,
    };

    /// The most a namespace may say, 32 MiB of each: half of what one
    /// command of the log holds.
    pub const MOST: Self = Self {
        request: 32,
        response: 32,
    };

    /// `request` MiB of request, and `response` MiB of response.
    ///
    /// # Errors
    ///
    /// When either is none, or more than [`Bodies::MOST`] says.
    pub const fn new(request: u16, response: u16) -> Result<Self, BadBodies> {
        if request == 0
            || response == 0
            || request > Self::MOST.request
            || response > Self::MOST.response
        {
            return Err(BadBodies);
        }
        Ok(Self { request, response })
    }

    /// How many bytes the body of a request may hold.
    #[must_use]
    pub fn request(self) -> usize {
        usize::from(self.request) << 20
    }

    /// How many bytes the body of a response may hold.
    #[must_use]
    pub fn response(self) -> usize {
        usize::from(self.response) << 20
    }

    /// Appends the MiB of each, `request u16 | response u16`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.request.to_le_bytes());
        out.extend_from_slice(&self.response.to_le_bytes());
    }

    /// Reads what [`Bodies::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it ends early, or holds what are no [`Bodies`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.read()?, reader.read()?).map_err(|_| DecodeError::Invalid)
    }
}

impl Default for Bodies {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl FromStr for Bodies {
    type Err = BadBodies;

    fn from_str(text: &str) -> Result<Self, BadBodies> {
        let mebibytes = |size: &str| size.strip_suffix("MiB")?.parse().ok();
        let (request, response) = text.split_once(' ').ok_or(BadBodies)?;
        mebibytes(request)
            .zip(mebibytes(response))
            .ok_or(BadBodies)
            .and_then(|(request, response)| Self::new(request, response))
    }
}

impl fmt::Display for Bodies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}MiB {}MiB", self.request, self.response)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadBodies, Bodies};

    #[test]
    fn bodies_are_whole_mebibytes_within_bounds() {
        let bodies: Bodies = "3MiB 5MiB".parse().unwrap();
        assert_eq!((bodies.request(), bodies.response()), (3 << 20, 5 << 20));
        assert_eq!(bodies.to_string(), "3MiB 5MiB");
        for bound in [Bodies::new(1, 1).unwrap(), Bodies::DEFAULT, Bodies::MOST] {
            assert_eq!(bound.to_string().parse(), Ok(bound), "{bound}");
        }
        for bad in [
            "",
            "3MiB",
            "3 5",
            "0MiB 5MiB",
            "3MiB 0MiB",
            "33MiB 5MiB",
            "3MiB 33MiB",
            "3MiB  5MiB",
        ] {
            assert_eq!(bad.parse::<Bodies>(), Err(BadBodies), "{bad}");
        }
        assert_eq!(
            BadBodies.to_string(),
            "the bodies of requests and responses are `<n>MiB <n>MiB`, each 1 to 32"
        );
        assert_eq!(Bodies::default().to_string(), "2MiB 4MiB", "the default");
    }

    #[test]
    fn bodies_read_back() {
        let bodies = Bodies::new(3, 5).unwrap();
        let mut bytes = Vec::new();
        bodies.encode(&mut bytes);
        assert_eq!(bytes, [3, 0, 5, 0]);
        assert_eq!(Bodies::decode(&mut Reader::new(&bytes)), Ok(bodies));
        assert!(Bodies::decode(&mut Reader::new(&[33, 0, 5, 0])).is_err());
    }
}
