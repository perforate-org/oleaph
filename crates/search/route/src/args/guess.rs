//! Arguments for parameters of any name.
//!
//! glev's rules take a value by the parameter's name (`topic`, `team`,
//! `from` …). A procedure's parameters may be named anything, so what a
//! question gives is also read by its form alone: quoted text, numbers and
//! the names of people. A form names no parameter, so its values go to
//! the parameters still wanting one only when they are as many as those
//! parameters, in order; otherwise the asker is asked, rather than a
//! procedure called with what was guessed.

use std::collections::BTreeMap;

use oleaph_storage::{Kind, Parameter};

/// Openings of quoted text and the closing each wants.
const QUOTES: [(char, char); 5] = [
    ('"', '"'),
    ('\u{201c}', '\u{201d}'),
    ('\u{2018}', '\u{2019}'),
    ('「', '」'),
    ('『', '』'),
];

/// Japanese suffixes that follow a person's name.
const HONORIFICS: [&str; 7] = ["さん", "くん", "君", "ちゃん", "さま", "様", "氏"];

/// What a question gives by form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Guesses {
    /// Quoted text, in order.
    quoted: Vec<String>,
    /// Whole numbers outside quotes, in order.
    numbers: Vec<i64>,
    /// Names of people, in order, each once.
    names: Vec<String>,
}

impl Guesses {
    /// What `question` gives by form.
    pub(super) fn of(question: &str) -> Self {
        let (quoted, rest) = quotes(question);
        Self {
            quoted,
            numbers: numbers(&rest),
            names: names(&rest),
        }
    }

    /// The arguments for `wanting`, the parameters no rule by name gave
    /// one, by name: integers take the numbers, text and bytes the quoted
    /// text or, with none quoted, the names; each only when there are as
    /// many as the parameters of its kinds.
    pub(super) fn assign<'a>(&self, wanting: &[&'a Parameter]) -> BTreeMap<&'a str, Vec<u8>> {
        let texts = if self.quoted.is_empty() {
            &self.names
        } else {
            &self.quoted
        };
        let mut assigned = BTreeMap::new();
        zip_if_as_many(
            wanting,
            |kind| kind == Kind::Integer,
            self.numbers.iter().map(|n| n.to_string().into_bytes()),
            &mut assigned,
        );
        zip_if_as_many(
            wanting,
            |kind| matches!(kind, Kind::Text | Kind::Bytes),
            texts.iter().map(|text| text.clone().into_bytes()),
            &mut assigned,
        );
        assigned
    }
}

/// Gives the parameters of `wanting` whose kind `takes` the `values`, in
/// order, if there are exactly as many.
fn zip_if_as_many<'a>(
    wanting: &[&'a Parameter],
    takes: impl Fn(Kind) -> bool,
    values: impl ExactSizeIterator<Item = Vec<u8>>,
    assigned: &mut BTreeMap<&'a str, Vec<u8>>,
) {
    let taking: Vec<&str> = wanting
        .iter()
        .filter(|parameter| takes(parameter.kind()))
        .map(|parameter| parameter.name())
        .collect();
    if taking.len() == values.len() {
        assigned.extend(taking.into_iter().zip(values));
    }
}

/// The quoted spans of `question`, trimmed and not empty, and the
/// question without them.
fn quotes(question: &str) -> (Vec<String>, String) {
    let mut quoted = Vec::new();
    let mut rest = String::new();
    let mut chars = question.chars();
    while let Some(c) = chars.next() {
        let Some(&(_, close)) = QUOTES.iter().find(|(open, _)| *open == c) else {
            rest.push(c);
            continue;
        };
        let inside: String = chars.by_ref().take_while(|&d| d != close).collect();
        let inside = inside.trim();
        if !inside.is_empty() {
            quoted.push(inside.to_owned());
        }
        rest.push(' ');
    }
    (quoted, rest)
}

/// The whole numbers of `text`: runs of digits, full width too, with a
/// minus sign before them where no letter or digit does.
fn numbers(text: &str) -> Vec<i64> {
    let mut found = Vec::new();
    let mut run = String::new();
    let (mut two_back, mut one_back) = (' ', ' ');
    for c in text.chars().chain([' ']) {
        if let Some(digit) = c.to_digit(10).or_else(|| full_width_digit(c)) {
            if run.is_empty() && one_back == '-' && !two_back.is_alphanumeric() {
                run.push('-');
            }
            run.extend(char::from_digit(digit, 10));
        } else if !run.is_empty() {
            found.extend(run.parse::<i64>());
            run.clear();
        }
        (two_back, one_back) = (one_back, c);
    }
    found
}

/// The digit a full-width digit stands for.
fn full_width_digit(c: char) -> Option<u32> {
    u32::from(c)
        .checked_sub(u32::from('０'))
        .filter(|digit| *digit < 10)
}

/// The names of people in `text`, each once: an English word that opens
/// with a capital letter, other than the first word or "I" ("Alice",
/// "Alice's"), and the name before a Japanese honorific ("アリスさん").
fn names(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for name in english(text).into_iter().chain(honored(text)) {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

fn english(text: &str) -> Vec<String> {
    text.split_whitespace()
        .enumerate()
        .filter_map(|(place, word)| {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
            let word = word
                .strip_suffix("'s")
                .or_else(|| word.strip_suffix("\u{2019}s"))
                .unwrap_or(word);
            let capital = word.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            (place > 0 && capital && word != "I").then(|| word.to_owned())
        })
        .collect()
}

fn honored(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for honorific in HONORIFICS {
        for (at, _) in text.match_indices(honorific) {
            let before = text.get(..at).unwrap_or_default();
            let name: String = before
                .chars()
                .rev()
                .take_while(|&c| in_name(c))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !name.is_empty() {
                found.push((at, name));
            }
        }
    }
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

/// Whether `c` may be part of a name before an honorific: katakana, a
/// kanji or a letter, but no hiragana, which particles are written in.
fn in_name(c: char) -> bool {
    matches!(c, '\u{30a0}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}')
        || c.is_alphanumeric() && !matches!(c, '\u{3040}'..='\u{309f}')
}

#[cfg(test)]
mod tests;
