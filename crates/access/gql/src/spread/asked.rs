//! A query as it is handed on: its text, and all that its plan depends on.

use std::collections::BTreeMap;
use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::Catalog;
use crate::catalog::mark::Mark;
use crate::parsed::text::{Language, Text};
use crate::parsed::{Parsed, Unfit};
use crate::plan::lower::{Lowered, Purpose};
use crate::row::{put_value, read_value};

/// A query's text, the values of its parameters, and the numbers of the
/// names in it. Whoever has them comes to the same plan, step for step, so
/// a plan is never sent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asked {
    text: Text,
    parameters: BTreeMap<String, Value>,
    names: Catalog,
}

impl Asked {
    /// The query `parsed`, that `lowered` came of by `catalog`.
    pub(crate) fn new(
        parsed: &Parsed,
        parameters: &BTreeMap<String, Value>,
        catalog: &Catalog,
        lowered: &Lowered,
    ) -> Self {
        let text = parsed.text();
        Self {
            text: text.clone(),
            parameters: parameters.clone(),
            // What a statement in SQL means is for the tables to say too.
            names: match text.language() {
                Language::Gql => catalog.only(&lowered.known),
                Language::Sql | Language::Counted => {
                    catalog.only_tables(&lowered.known, parsed.mentioned())
                }
            },
        }
    }

    /// The mark of the indexes that its plan may go by.
    pub(crate) fn mark(&self) -> Mark {
        self.names.mark()
    }

    /// Its plan.
    pub(crate) fn lowered(&self) -> Result<Lowered, Unfit> {
        let parsed = Parsed::of(self.text.clone())?;
        let purpose = Purpose::Read(parsed.ending());
        parsed.lowered(purpose, &self.names, &self.parameters)
    }

    /// Appends it: `text | count u32 (name value)* | names`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.text.encode(out)?;
        put_count(out, self.parameters.len())?;
        for (name, value) in &self.parameters {
            put_bytes(out, name.as_bytes())?;
            put_value(out, value)?;
        }
        put_bytes(out, &self.names.encode_seen()?)
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = Text::decode(reader)?;
        let parameters = (0..reader.read::<u32>()?)
            .map(|_| Ok((read_text(reader)?, read_value(reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        let names = Catalog::decode(reader.bytes()?)?;
        Ok(Self {
            text,
            parameters,
            names,
        })
    }
}

fn read_text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)
}
