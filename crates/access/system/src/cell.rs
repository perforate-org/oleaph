//! What a row has in a column, from what it is here.

use oleaph_gql::Value;

/// Something that a row of a table has in a column.
pub(crate) trait Cell {
    /// It as a value.
    fn cell(self) -> Value;
}

impl Cell for &str {
    fn cell(self) -> Value {
        Value::Text(self.to_owned())
    }
}

impl Cell for String {
    fn cell(self) -> Value {
        Value::Text(self)
    }
}

/// A letter is a text of one.
impl Cell for char {
    fn cell(self) -> Value {
        Value::Text(self.to_string())
    }
}

impl Cell for bool {
    fn cell(self) -> Value {
        Value::Bool(self)
    }
}

impl Cell for i16 {
    fn cell(self) -> Value {
        Value::Int16(self)
    }
}

impl Cell for i32 {
    fn cell(self) -> Value {
        Value::Int32(self)
    }
}

impl Cell for i64 {
    fn cell(self) -> Value {
        Value::Int64(self)
    }
}

impl Cell for f32 {
    fn cell(self) -> Value {
        Value::Float32(self)
    }
}

/// What is not there is NULL.
impl<T: Cell> Cell for Option<T> {
    fn cell(self) -> Value {
        self.map_or(Value::Null, Cell::cell)
    }
}

impl<T: Cell> Cell for Vec<T> {
    fn cell(self) -> Value {
        Value::List(self.into_iter().map(Cell::cell).collect())
    }
}

/// What is so, as `information_schema` has it.
pub(crate) const YES: &str = "YES";

/// What is not.
pub(crate) const NO: &str = "NO";
