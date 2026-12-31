//! What a rule is about, and what a request asks for.
//!
//! Apps differ in how they read a path: some take `/login/`, `/LOGIN` or
//! `/%6Cogin` for `/login`, and others do not. A rule takes them all for it.
//! So it may count a request that the app then does not know, and none that it
//! knows gets by.

use std::fmt;
use std::str::FromStr;

use crate::{LONGEST, Unread};

/// Which requests something is about: those for a path of an app, after a
/// method if only that one counts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Asked {
    /// Any, if it names none.
    method: Option<Box<str>>,
    path: Box<[Part]>,
    /// Whether anything may follow.
    beyond: Beyond,
}

/// A part of a path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Part {
    /// This.
    Named(Box<[u8]>),
    /// Any one.
    Any,
}

/// What may follow a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Beyond {
    Nothing,
    Anything,
}

impl Asked {
    /// Whether it is about what `target` asks for.
    #[must_use]
    pub fn has(&self, target: &Target) -> bool {
        let method = self.method.as_deref();
        method.is_none_or(|method| target.is_by(method))
            && target.paths().any(|path| self.leads_to(path))
    }

    fn leads_to(&self, path: &[Box<[u8]>]) -> bool {
        let Some((first, rest)) = path.split_at_checked(self.path.len()) else {
            return false;
        };
        let fits = self.path.iter().zip(first).all(|(part, there)| match part {
            Part::Named(named) => named == there,
            Part::Any => true,
        });
        fits && (rest.is_empty() || self.beyond == Beyond::Anything)
    }
}

impl FromStr for Asked {
    type Err = Unread;

    /// Reads a path, after a method if there is one. A part of the path that
    /// begins with `:` is any, and a last one of `*` is any that follow. One
    /// that shows as more than 1 KiB does not read.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (method, path) = match text.split_once(' ') {
            Some((method, path)) => (Some(method), path),
            None => (None, text),
        };
        let is_method =
            |name: &str| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_uppercase());
        let path = path.strip_prefix('/').ok_or(Unread)?;
        if !method.is_none_or(is_method) || path.contains(['?', '#', ' ', '\\']) {
            return Err(Unread);
        }
        let (path, beyond) = match path.strip_suffix('*') {
            Some(path) if path.is_empty() || path.ends_with('/') => (path, Beyond::Anything),
            Some(_) => return Err(Unread),
            None => (path, Beyond::Nothing),
        };
        if path.contains('*') {
            return Err(Unread);
        }
        let parts = path.split('/').filter(|part| !part.is_empty());
        let parts = parts.map(|part| {
            if part.starts_with(':') {
                Part::Any
            } else {
                Part::Named(plain(part))
            }
        });
        let asked = Self {
            // An app answers HEAD as it does GET, by the same code.
            method: method.map(|method| canonical(method).into()),
            path: parts.collect(),
            beyond,
        };
        if asked.to_string().len() > LONGEST {
            return Err(Unread);
        }
        Ok(asked)
    }
}

impl fmt::Display for Asked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(method) = &self.method {
            write!(f, "{method} ")?;
        }
        for part in &self.path {
            f.write_str("/")?;
            match part {
                Part::Any => f.write_str(":any")?,
                Part::Named(named) => named.iter().try_for_each(|&byte| match byte {
                    b'-' | b'.' | b'_' | b'~' | b'0'..=b'9' | b'a'..=b'z' => {
                        write!(f, "{}", char::from(byte))
                    }
                    other => write!(f, "%{other:02X}"),
                })?,
            }
        }
        match self.beyond {
            Beyond::Anything => f.write_str("/*"),
            Beyond::Nothing if self.path.is_empty() => f.write_str("/"),
            Beyond::Nothing => Ok(()),
        }
    }
}

/// The method that an app answers `method` as.
fn canonical(method: &str) -> &str {
    if method == "HEAD" { "GET" } else { method }
}

/// What a request asks for.
#[derive(Debug)]
pub struct Target {
    method: Box<str>,
    /// The parts of its path as they are written.
    written: Vec<Box<[u8]>>,
    /// Those that are left once `.` and `..` are followed, as in a URL.
    followed: Vec<Box<[u8]>>,
}

impl Target {
    /// That of a request of `method` for `target`, a path and a query.
    #[must_use]
    pub fn of(method: &str, target: &str) -> Self {
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let parts = path.split(['/', '\\']).filter(|part| !part.is_empty());
        let written: Vec<_> = parts.map(plain).collect();
        let mut followed: Vec<Box<[u8]>> = Vec::new();
        for part in &written {
            match &**part {
                b"." => {}
                b".." => drop(followed.pop()),
                _ => followed.push(part.clone()),
            }
        }
        Self {
            method: canonical(method).into(),
            written,
            followed,
        }
    }

    /// Whether it is asked for by `method`.
    fn is_by(&self, method: &str) -> bool {
        self.method.eq_ignore_ascii_case(method)
    }

    /// The paths that an app may take it for.
    fn paths(&self) -> impl Iterator<Item = &[Box<[u8]>]> {
        [&*self.written, &*self.followed].into_iter()
    }
}

/// `part` of a path, with what is written as `%6C` as it is, and in lower
/// case.
fn plain(part: &str) -> Box<[u8]> {
    let mut left = part.as_bytes();
    let mut plain = Vec::with_capacity(left.len());
    while let Some((&first, rest)) = left.split_first() {
        let escaped = if first == b'%' { escaped(rest) } else { None };
        let (byte, rest) = escaped.unwrap_or((first, rest));
        plain.push(byte.to_ascii_lowercase());
        left = rest;
    }
    plain.into()
}

/// The byte that the two digits at the start of `rest` say, and what follows.
fn escaped(rest: &[u8]) -> Option<(u8, &[u8])> {
    let ([high, low], rest) = rest.split_first_chunk()?;
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let byte = digit(*high)?.checked_mul(16)?.checked_add(digit(*low)?)?;
    Some((u8::try_from(byte).ok()?, rest))
}
