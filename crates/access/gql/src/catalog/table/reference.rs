//! The columns by which the rows of a table name rows of a table.

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::choice;
use crate::catalog::by::By;
use crate::catalog::name::Name;

/// What becomes of a row when the one that it names goes, or gets another key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "SQL has no others")]
pub enum Action {
    /// Nothing, so it is to name another by the time that is checked, or none.
    Refuse,
    /// Nothing, and it is not to be there.
    Restrict,
    /// The same.
    Cascade,
    /// Its columns are null.
    Null,
    /// Its columns have their defaults.
    Default,
}

/// When it is checked that the rows are there which others name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "SQL has no others")]
pub enum Checked {
    /// When a statement is over.
    Each,
    /// The same, unless a transaction says that it is to be at its end.
    EachUnlessDeferred,
    /// When a transaction is over.
    Commit,
}

/// What a reference does about changes of the rows that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "SQL says no more of one")]
pub struct Actions {
    /// Where one is deleted.
    pub on_delete: Action,
    /// Where one gets another key.
    pub on_update: Action,
}

/// Columns of a table that have the key of a row of some table, or a NULL
/// among them. It is by that alone that a row names another: nothing else
/// says so, and no edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    name: Name,
    by: By,
    to: NodeLabel,
    key: By,
    actions: Actions,
    checked: Checked,
}

impl Reference {
    /// The one called `name`, of columns that have each what the one of `key` in
    /// its place has in the table of `to`.
    pub(crate) fn new(
        name: Name,
        by: By,
        (to, key): (NodeLabel, By),
        (actions, checked): (Actions, Checked),
    ) -> Self {
        Self {
            name,
            by,
            to,
            key,
            actions,
            checked,
        }
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The columns, by their properties.
    #[must_use]
    pub const fn by(&self) -> &By {
        &self.by
    }

    /// The label of the rows that they name.
    #[must_use]
    pub const fn to(&self) -> NodeLabel {
        self.to
    }

    /// The columns of those that they are held against, each in the place of the
    /// one that has the same.
    #[must_use]
    pub const fn key(&self) -> &By {
        &self.key
    }

    /// What becomes of a row when the one that it names changes.
    #[must_use]
    pub const fn actions(&self) -> Actions {
        self.actions
    }

    /// When it is checked.
    #[must_use]
    pub const fn checked(&self) -> Checked {
        self.checked
    }

    /// Appends `name | by | to u16 | key | on_delete u8 | on_update u8 |
    /// checked u8`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        self.by.encode(out);
        out.extend_from_slice(&self.to.id().to_le_bytes());
        self.key.encode(out);
        out.extend([self.actions.on_delete, self.actions.on_update].map(Action::tag));
        out.push(match self.checked {
            Checked::Each => 0,
            Checked::EachUnlessDeferred => 1,
            Checked::Commit => 2,
        });
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self {
            name: Name::new(name).map_err(|_| DecodeError::Invalid)?,
            by: By::decode(reader)?,
            to: NodeLabel::new(reader.read()?),
            key: By::decode(reader)?,
            actions: Actions {
                on_delete: Action::decode(reader)?,
                on_update: Action::decode(reader)?,
            },
            checked: choice(
                reader,
                [Checked::Each, Checked::EachUnlessDeferred, Checked::Commit],
            )?,
        })
    }
}

impl Action {
    const fn tag(self) -> u8 {
        match self {
            Self::Refuse => 0,
            Self::Restrict => 1,
            Self::Cascade => 2,
            Self::Null => 3,
            Self::Default => 4,
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let all = [
            Self::Refuse,
            Self::Restrict,
            Self::Cascade,
            Self::Null,
            Self::Default,
        ];
        choice(reader, all)
    }
}
