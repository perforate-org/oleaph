//! Functions of one catalog, for whoever reads a statement by another.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use oleaph_codec::DecodeError;

use super::Virtuals;
use crate::catalog::Catalog;
use crate::catalog::index::Indexes;
use crate::catalog::layout::Layouts;
use crate::catalog::name::Name;

/// What a catalog lends to a statement that another is asked for: functions and types, and
/// all that they go by but tables and views.
#[derive(Debug, Clone, Default)]
pub struct Lent {
    /// One that has nothing else.
    catalog: Arc<Catalog>,
    /// The bytes of that, which tell it from others.
    bytes: Arc<[u8]>,
}

impl PartialEq for Lent {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for Lent {}

impl PartialOrd for Lent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Lent {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bytes.cmp(&other.bytes)
    }
}

impl Lent {
    /// The types of `catalog` that are called `types`, and its functions that are called
    /// `calls`.
    ///
    /// # Errors
    ///
    /// When they are too many for a length to say.
    pub(crate) fn of(
        catalog: &Catalog,
        types: &BTreeSet<Name>,
        calls: BTreeSet<Name>,
    ) -> io::Result<Self> {
        let read = catalog.views_read([BTreeSet::new(), types.clone(), calls]);
        let views = Virtuals {
            functions: read.functions,
            ..Virtuals::default()
        };
        let named = views.types().chain(types);
        let tables = catalog
            .tables
            .only(|_| false)
            .naming(named, &catalog.tables);
        let catalog = Catalog {
            tables: Arc::new(tables),
            views: Arc::new(views),
            indexes: Arc::new(Indexes::default()),
            layouts: Arc::new(Layouts::default()),
            ..catalog.only(&BTreeSet::new())
        };
        let bytes = catalog.encode_seen()?.into();
        Ok(Self {
            catalog: Arc::new(catalog),
            bytes,
        })
    }

    /// Whether that is nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let tables = &self.catalog.tables;
        let mut types = tables.enumerations().iter().map(|(name, _)| name);
        let mut domains = tables.domains().iter();
        let mut functions = self.catalog.functions();
        types.next().is_none() && domains.next().is_none() && functions.next().is_none()
    }

    /// The tables and the views that the functions read: who lends these tells of the rows as
    /// well.
    #[must_use]
    pub fn sources(&self) -> BTreeSet<&Name> {
        let functions = self.catalog.functions();
        let sources = functions.flat_map(|(_, function)| function.query().sources());
        sources.map(|(name, _)| name).collect()
    }

    /// It, as a catalog that has nothing else.
    pub(crate) fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The next catalog after `held`, which has these functions and no others by their
    /// names, and these types where it has none that are called so.
    #[must_use]
    pub fn taken_by(&self, held: &Catalog) -> Catalog {
        let views = Virtuals {
            functions: held
                .views
                .functions
                .borrowing(&self.catalog.views.functions),
            ..held.views.as_ref().clone()
        };
        let mut version = held.version.saturating_add(1);
        let tables = held.tables.borrowing(&self.catalog.tables, &mut version);
        let is_used = |name: &Name| self.catalog.within(name).next().is_some();
        let used = self.catalog.schemas.only(is_used);
        let schemas = held.schemas.as_ref().clone();
        let schemas = used.iter().fold(schemas, |schemas, (name, _)| {
            schemas.with(name, version).unwrap_or(schemas)
        });
        if views == *held.views && tables == *held.tables && schemas == *held.schemas {
            return held.clone();
        }
        Catalog {
            version,
            views: Arc::new(views),
            tables: Arc::new(tables),
            schemas: Arc::new(schemas),
            ..held.clone()
        }
    }

    /// Its bytes: those of it as a catalog.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The one that `bytes` keep.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        Ok(Self {
            catalog: Arc::new(Catalog::decode(bytes)?),
            bytes: bytes.into(),
        })
    }
}
