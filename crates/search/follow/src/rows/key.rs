//! What tells a row from the others of its table.

use serde::{Deserialize, Serialize};

/// The values of the key of a row, as text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Key(Vec<String>);

impl Key {
    pub(crate) const fn new(values: Vec<String>) -> Self {
        Self(values)
    }

    /// What the document of the row is called: the value of the key, or
    /// a JSON array of them where there are several.
    pub(crate) fn id(&self) -> String {
        match self.0.as_slice() {
            [one] => one.clone(),
            several => serde_json::json!(several).to_string(),
        }
    }

    /// The key whose document is called `id`, in a table whose key has
    /// `columns` columns.
    pub(crate) fn named(id: &str, columns: usize) -> Option<Self> {
        if columns == 1 {
            return Some(Self(vec![id.to_owned()]));
        }
        let values: Vec<String> = serde_json::from_str(id).ok()?;
        (values.len() == columns).then_some(Self(values))
    }

    pub(crate) fn values(&self) -> &[String] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::Key;

    #[test]
    fn a_key_and_an_id_name_each_other() {
        let one = Key::new(vec!["a,b".to_owned()]);
        assert_eq!(one.id(), "a,b");
        assert_eq!(Key::named("a,b", 1), Some(one));
        let two = Key::new(vec!["a\"".to_owned(), "1".to_owned()]);
        assert_eq!(two.id(), r#"["a\"","1"]"#);
        assert_eq!(Key::named(&two.id(), 2), Some(two.clone()));
        assert_eq!(Key::named(&two.id(), 3), None);
        assert_eq!(Key::named("x", 2), None);
        assert_eq!(two.values().len(), 2);
    }
}
