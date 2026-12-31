//! The sections of a component, as they are in its bytes.

use wasm_encoder::RawSection;
use wasmparser::BinaryReader;

/// The section ids of a component this reads or writes.
pub(super) mod id {
    pub(in crate::components) const CUSTOM: u8 = 0;
    pub(in crate::components) const CORE_MODULE: u8 = 1;
    pub(in crate::components) const CORE_INSTANCE: u8 = 2;
    pub(in crate::components) const CORE_TYPE: u8 = 3;
    pub(in crate::components) const COMPONENT: u8 = 4;
    pub(in crate::components) const INSTANCE: u8 = 5;
    pub(in crate::components) const ALIAS: u8 = 6;
    pub(in crate::components) const IMPORT: u8 = 10;
    pub(in crate::components) const EXPORT: u8 = 11;
}

/// A section of a component, as it is in its bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Section<'a> {
    id: u8,
    bytes: &'a [u8],
}

impl<'a> Section<'a> {
    /// That of `id` which holds `bytes`.
    pub(super) const fn new(id: u8, bytes: &'a [u8]) -> Self {
        Self { id, bytes }
    }

    /// What it holds: one of [`id`], in a component.
    pub(super) const fn id(self) -> u8 {
        self.id
    }

    /// What is in it.
    pub(super) const fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// Reads it.
    pub(super) fn reader(self) -> BinaryReader<'a> {
        BinaryReader::new(self.bytes, 0)
    }

    /// It, as it is written.
    pub(super) const fn raw(self) -> RawSection<'a> {
        RawSection {
            id: self.id,
            data: self.bytes,
        }
    }
}

/// What the custom section `name` among `sections` holds.
pub(super) fn named<'a>(sections: &[Section<'a>], name: &str) -> Option<&'a [u8]> {
    let mut custom = sections
        .iter()
        .filter(|section| section.id == id::CUSTOM)
        .map(|section| section.reader());
    custom.find_map(|mut held| {
        let named = held.read_string().ok()? == name;
        let rest = held.bytes_remaining();
        named.then(|| held.read_bytes(rest).ok()).flatten()
    })
}

/// The sections of the component `bytes`, if it is one.
pub(super) fn sections(bytes: &[u8]) -> Option<Vec<Section<'_>>> {
    let mut reader = BinaryReader::new(bytes, 0);
    let _header = reader.read_bytes(8).ok()?;
    let mut sections = Vec::new();
    while !reader.eof() {
        let id = reader.read_u8().ok()?;
        let size = reader.read_var_u32().ok()?;
        let section = reader.read_bytes(usize::try_from(size).ok()?).ok()?;
        sections.push(Section::new(id, section));
    }
    Some(sections)
}
