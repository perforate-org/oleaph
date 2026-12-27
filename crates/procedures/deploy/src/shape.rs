//! The forms that a file may lie there in.

use std::collections::BTreeSet;

use oleaph_coding::Form;
use oleaph_objects::ObjectKey;

use crate::name::FileName;

/// How many versions back a browser may be and still be sent only what
/// changed.
pub(crate) const BACK: usize = 4;

/// A form that a file may be in there, and the key it lies at then.
#[derive(Debug, Clone)]
pub(crate) enum Shape {
    /// The file.
    Whole(ObjectKey),
    /// It in Brotli.
    Brotli(ObjectKey),
    /// What changed in it since an older file.
    Since(ObjectKey, FileName),
}

impl Shape {
    /// Those that the file `name` may be in, `olders` being the files that
    /// browsers may have of its versions before: the file itself first.
    pub(crate) fn all(name: &FileName, olders: BTreeSet<&FileName>) -> Vec<Self> {
        let whole = name.key(&Form::Whole).map(Self::Whole);
        let brotli = name.key(&Form::Brotli).map(Self::Brotli);
        let since = |older: &FileName| Some(Self::Since(name.key(&older.since())?, older.clone()));
        let since = olders.into_iter().filter_map(since);
        whole.into_iter().chain(brotli).chain(since).collect()
    }

    /// Where it lies.
    pub(crate) const fn key(&self) -> &ObjectKey {
        match self {
            Self::Whole(key) | Self::Brotli(key) | Self::Since(key, _) => key,
        }
    }
}
