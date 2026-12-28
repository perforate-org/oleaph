//! Reads the pages of `docs/support`, for the tests that hold them to the
//! code.
//!
//! A page tells what works in tables of three columns: what it is, whether
//! it works, and examples of it, each in backticks. A test of the crate that
//! the page is about runs every example. So a page that promises too much
//! fails a test, and so does one that denies what works by now.
//!
//! ```
//! use oleaph_support_pages::{Page, Works};
//!
//! let page = Page::read("## Queries\n\n| Feature | Works | Example |\n| --- | --- | --- |\n| Bits | no | `1 \\| 2` |\n");
//! let [row] = page.rows() else { panic!() };
//! assert_eq!(row.works(), Works::No);
//! assert_eq!(row.examples(), ["1 | 2"]);
//! ```

/// Whether a page says that something works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a page says yes or no, and a test is to tell what each means"
)]
pub enum Works {
    /// It does.
    Yes,
    /// It is refused.
    No,
}

/// One row of a table of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    section: String,
    feature: String,
    works: Works,
    examples: Vec<String>,
}

impl Row {
    /// The heading that the table is under.
    #[must_use]
    pub fn section(&self) -> &str {
        &self.section
    }

    /// What it is about, as the page words it.
    #[must_use]
    pub fn feature(&self) -> &str {
        &self.feature
    }

    /// Whether it works, as the page says.
    #[must_use]
    pub const fn works(&self) -> Works {
        self.works
    }

    /// What its last column has in backticks.
    #[must_use]
    pub fn examples(&self) -> &[String] {
        &self.examples
    }

    /// The row of the table that `line` is, under `section`: none for a
    /// heading of a table, for the line below it and for other text.
    fn read(section: &str, line: &str) -> Option<Self> {
        let cells = cells(line)?;
        let [feature, works, examples] = cells.as_slice() else {
            return None;
        };
        let works = match works.as_str() {
            "yes" => Works::Yes,
            "no" => Works::No,
            _ => return None,
        };
        Some(Self {
            section: section.to_owned(),
            feature: feature.clone(),
            works,
            examples: ticked(examples),
        })
    }
}

/// A page of `docs/support`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    before: Vec<String>,
    rows: Vec<Row>,
}

impl Page {
    /// What `text`, a page in Markdown, says.
    #[must_use]
    pub fn read(text: &str) -> Self {
        let mut section = "";
        let mut rows = Vec::new();
        for line in text.lines() {
            match line.strip_prefix("## ") {
                Some(heading) => section = heading,
                None => rows.extend(Row::read(section, line)),
            }
        }
        Self {
            before: before(text),
            rows,
        }
    }

    /// The statements that its examples come after: those of the first block
    /// of code, each ended by a semicolon.
    #[must_use]
    pub fn before(&self) -> &[String] {
        &self.before
    }

    /// The rows of its tables, from top to bottom.
    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The examples of all that it says works, or does not.
    pub fn examples(&self, works: Works) -> impl Iterator<Item = &str> {
        let rows = self.rows.iter().filter(move |row| row.works == works);
        rows.flat_map(|row| row.examples.iter().map(String::as_str))
    }
}

/// The cells of `line`, if it is of a table. `\|` is a bar inside a cell.
fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = vec![String::new()];
    let mut letters = line.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '|' {
            cells.push(String::new());
            continue;
        }
        let bar = (letter == '\\').then(|| letters.next_if_eq(&'|')).flatten();
        if let Some(cell) = cells.last_mut() {
            cell.push(bar.unwrap_or(letter));
        }
    }
    Some(cells.iter().map(|cell| cell.trim().to_owned()).collect())
}

/// What `text` has in backticks. Two of them hold a text with one inside, as
/// in Markdown.
fn ticked(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('`') {
        let (_, from) = rest.split_at(at);
        let inside = from.trim_start_matches('`');
        let (fence, _) = from.split_at(from.len().saturating_sub(inside.len()));
        let Some((code, after)) = inside.split_once(fence) else {
            break;
        };
        found.push(code.trim().to_owned());
        rest = after;
    }
    found
}

/// The statements in the first block of code of `text`.
fn before(text: &str) -> Vec<String> {
    let block = text.split("```").nth(1).unwrap_or_default();
    let block = block.split_once('\n').map_or("", |(_, code)| code);
    let statements = block.split(';').map(str::trim);
    let statements = statements.filter(|statement| !statement.is_empty());
    statements.map(str::to_owned).collect()
}

#[cfg(test)]
mod tests;
