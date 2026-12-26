//! Where a node stands: what may fail at once with it.

use std::fmt;
use std::io::{self, Write};
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::namespace::is_label;

/// The name of a region or a data center: a DNS label, as a namespace
/// name is, such as `ap-northeast-1` or `tokyo-2`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(String);

/// Text that is not a [`Label`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a region or data center is 1 to 63 lowercase letters, digits and hyphens, \
     starting with a letter and not ending with a hyphen"
)]
pub struct BadLabel;

impl Label {
    /// The label as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bytes = reader.bytes()?;
        if !is_label(bytes) {
            return Err(DecodeError::Invalid);
        }
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)?;
        Ok(Self(text))
    }
}

impl FromStr for Label {
    type Err = BadLabel;

    fn from_str(text: &str) -> Result<Self, BadLabel> {
        if is_label(text.as_bytes()) {
            Ok(Self(text.to_owned()))
        } else {
            Err(BadLabel)
        }
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a node stands: its region, and the data center in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    region: Label,
    datacenter: Label,
}

impl Place {
    /// Data center `datacenter` of region `region`.
    #[must_use]
    pub const fn new(region: Label, datacenter: Label) -> Self {
        Self { region, datacenter }
    }

    /// The region.
    #[must_use]
    pub const fn region(&self) -> &Label {
        &self.region
    }

    /// The data center.
    #[must_use]
    pub const fn datacenter(&self) -> &Label {
        &self.datacenter
    }

    /// Writes the region and the data center, each with its length.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        put_bytes(out, self.region.as_str().as_bytes())?;
        put_bytes(out, self.datacenter.as_str().as_bytes())
    }

    /// Reads what [`Place::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(Label::decode(reader)?, Label::decode(reader)?))
    }
}

/// Text that is not a [`Place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadPlace {
    /// There is no slash between the region and the data center.
    #[error("a place is <region>/<data center>")]
    Whole,
    /// One of the two is no label.
    #[error(transparent)]
    Label(#[from] BadLabel),
}

/// Reads what [`Place`]'s `Display` writes: `<region>/<data center>`.
impl FromStr for Place {
    type Err = BadPlace;

    fn from_str(text: &str) -> Result<Self, BadPlace> {
        let (region, datacenter) = text.split_once('/').ok_or(BadPlace::Whole)?;
        Ok(Self::new(region.parse()?, datacenter.parse()?))
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.region, self.datacenter)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadLabel, BadPlace, Label, Place};

    #[test]
    fn a_place_reads_as_it_is_written() {
        let place: Place = "tokyo/tokyo-1".parse().unwrap();
        assert_eq!(
            (place.region().as_str(), place.datacenter().as_str()),
            ("tokyo", "tokyo-1")
        );
        assert_eq!(place.to_string(), "tokyo/tokyo-1");
        assert_eq!("tokyo".parse::<Place>(), Err(BadPlace::Whole));
        assert_eq!(
            "tokyo/Tokyo".parse::<Place>(),
            Err(BadPlace::Label(BadLabel))
        );
        for text in ["", "Tokyo", "tokyo-", "1tokyo"] {
            assert_eq!(text.parse::<Label>(), Err(BadLabel), "{text:?}");
        }
    }
}
