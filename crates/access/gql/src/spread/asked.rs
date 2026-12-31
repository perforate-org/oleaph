//! A query as it is handed on: its text, and all that its plan depends on.

use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::mark::Mark;
use crate::parsed::prepared::Prepared;
use crate::parsed::prepared::handed::Handed;
use crate::parsed::text::Text;
use crate::parsed::{Parsed, Unfit};
use crate::plan::given::Given;
use crate::row::{put_value, read_value};

/// A query's text, the values of its parameters, and the numbers of the
/// names in it. Whoever has them comes to the same plan, step for step, so
/// a plan is never sent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asked {
    text: Text,
    given: Given,
    names: Arc<Handed>,
}

impl Asked {
    /// The query `text`, whose parameters have the values `given`, by the `names` that
    /// are in it.
    pub(crate) const fn new(text: Text, given: Given, names: Arc<Handed>) -> Self {
        Self { text, given, names }
    }

    /// The mark of the indexes that its plan may go by.
    pub(crate) fn mark(&self) -> Mark {
        self.names.catalog.mark()
    }

    /// The values of its parameters.
    pub(crate) const fn given(&self) -> &Given {
        &self.given
    }

    /// Its plan.
    pub(crate) fn prepared(&self) -> Result<Arc<Prepared>, Unfit> {
        Parsed::of(&self.text)?.prepared(&self.names.catalog, self.given.all())
    }

    /// Appends it: `text | count u32 (name value)* | names`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.text.encode(out)?;
        let given = self.given.all();
        put_count(out, given.len())?;
        for (name, value) in given {
            put_bytes(out, name.as_bytes())?;
            put_value(out, value)?;
        }
        put_bytes(out, self.names.bytes()?)
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = Text::decode(reader)?;
        let given = (0..reader.read::<u32>()?)
            .map(|_| Ok((read_text(reader)?, read_value(reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        let names = Handed::read(reader.bytes()?)?;
        Ok(Self {
            text,
            given: Given::new(given),
            names,
        })
    }
}

fn read_text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Asked, Given, Handed, Mark, Text};
    use crate::catalog::Catalog;
    use crate::catalog::table::alteration::tests::done;

    #[test]
    fn a_query_goes_by_the_mark_of_the_names_handed_on_with_it() {
        let (catalog, ..) = done(&Catalog::default(), "CREATE TABLE asked (id INTEGER)");
        let mark = catalog.mark();
        assert_ne!(mark, Mark::default());
        let text = Text::gql("MATCH (a:asked) RETURN a".to_owned());
        let asked = Asked::new(text, Given::default(), Arc::new(Handed::new(catalog)));
        assert_eq!(asked.mark(), mark);
    }
}
