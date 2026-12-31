//! What a catalog says of a query, as it is handed on with it.

use std::io;
use std::sync::{Arc, OnceLock};

use oleaph_codec::DecodeError;

use crate::catalog::Catalog;
use crate::parsed::kept::Kept;

/// Those read last. Queries of one text come with the same bytes each time.
static READ: Kept<Vec<u8>, Arc<Handed>> = Kept::new();

/// A catalog, or part of one, and its bytes once they are asked for.
#[derive(Debug)]
pub(crate) struct Handed {
    /// The names, and what goes by them.
    pub catalog: Catalog,
    /// Its bytes, once somebody asked for [them](Self::bytes).
    pub bytes: OnceLock<Vec<u8>>,
}

impl PartialEq for Handed {
    fn eq(&self, other: &Self) -> bool {
        self.catalog == other.catalog
    }
}

impl Handed {
    /// What `catalog` says.
    pub(crate) const fn new(catalog: Catalog) -> Self {
        Self {
            catalog,
            bytes: OnceLock::new(),
        }
    }

    /// What `bytes` say.
    pub(crate) fn read(bytes: &[u8]) -> Result<Arc<Self>, DecodeError> {
        READ.by(bytes, || {
            let catalog = Catalog::decode(bytes)?;
            Ok(Arc::new(Self {
                catalog,
                bytes: OnceLock::from(bytes.to_vec()),
            }))
        })
    }

    /// Its bytes.
    pub(crate) fn bytes(&self) -> io::Result<&[u8]> {
        if let Some(bytes) = self.bytes.get() {
            return Ok(bytes);
        }
        let bytes = self.catalog.encode_seen()?;
        Ok(self.bytes.get_or_init(|| bytes))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Handed;
    use crate::catalog::Catalog;
    use crate::catalog::table::alteration::tests::done;

    #[test]
    fn what_is_handed_on_is_read_once() {
        let (catalog, ..) = done(&Catalog::default(), "CREATE TABLE handed (id INTEGER)");
        let handed = Handed::new(catalog);
        let bytes = handed.bytes().unwrap();
        assert!(
            std::ptr::eq(bytes, handed.bytes().unwrap()),
            "they are kept"
        );
        let read = Handed::read(bytes).unwrap();
        assert_eq!(*read, handed);
        assert_ne!(*read, Handed::new(Catalog::default()));
        assert_eq!(read.bytes().unwrap(), bytes);
        assert!(Arc::ptr_eq(&read, &Handed::read(bytes).unwrap()));
        assert!(Handed::read(&[1]).is_err());
    }
}
