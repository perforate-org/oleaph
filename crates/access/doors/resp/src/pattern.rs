//! Glob patterns, as `KEYS` and `SCAN ... MATCH` take them: `*` any bytes,
//! `?` one byte, `[abc]`, `[^abc]` and `[a-z]` one byte of a class, and a
//! backslash before a byte to mean that byte itself.

/// A glob pattern, read once and matched against many keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pattern {
    tokens: Vec<Token>,
}

/// One step of a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Token {
    /// Any bytes, none among them.
    Any,
    /// Any one byte.
    One,
    /// This byte.
    Byte(u8),
    /// One byte of a class.
    Class(Class),
}

/// The bytes one `[...]` step matches.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Class {
    within: Within,
    ranges: Vec<(u8, u8)>,
}

/// Whether a class matches the bytes it names, or every other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Within {
    Named,
    Others,
}

impl Class {
    fn matches(&self, byte: u8) -> bool {
        let named = self
            .ranges
            .iter()
            .any(|(low, high)| (*low..=*high).contains(&byte));
        match self.within {
            Within::Named => named,
            Within::Others => !named,
        }
    }
}

impl Token {
    /// Whether this step, which is not [`Token::Any`], takes `byte`.
    fn takes(&self, byte: u8) -> bool {
        match self {
            Self::Any | Self::One => true,
            Self::Byte(own) => *own == byte,
            Self::Class(class) => class.matches(byte),
        }
    }
}

impl Pattern {
    /// The pattern `text` spells. Every text spells one: a class left
    /// open ends with the pattern, as in Redis.
    #[must_use]
    pub fn new(text: &[u8]) -> Self {
        let mut tokens = Vec::new();
        let mut rest = text;
        while let Some((first, tail)) = rest.split_first() {
            let (token, next) = match first {
                // Stars in a row are one star.
                b'*' if tokens.last() == Some(&Token::Any) => (None, tail),
                b'*' => (Some(Token::Any), tail),
                b'?' => (Some(Token::One), tail),
                b'\\' => {
                    let (byte, next) = escaped(tail);
                    (Some(Token::Byte(byte)), next)
                }
                b'[' => {
                    let (class, next) = class(tail);
                    (Some(Token::Class(class)), next)
                }
                other => (Some(Token::Byte(*other)), tail),
            };
            tokens.extend(token);
            rest = next;
        }
        Self { tokens }
    }

    /// Whether `key` matches the pattern.
    #[must_use]
    pub fn matches(&self, key: &[u8]) -> bool {
        // Every step but `*` takes one byte, so on a mismatch it is
        // enough to let the last `*` take one byte more.
        let mut step = 0_usize;
        let mut at = 0_usize;
        let mut star: Option<(usize, usize)> = None;
        // Each turn takes a token or a byte, or moves the last `*` on by
        // one byte, after which the steps it took are taken again: at
        // most this many turns in all.
        let turns = self
            .tokens
            .len()
            .saturating_add(2)
            .saturating_mul(key.len().saturating_add(2));
        for _ in 0..turns {
            let token = self.tokens.get(step);
            let byte = key.get(at).copied();
            match (token, byte) {
                (Some(Token::Any), _) => {
                    star = Some((step, at));
                    step = step.saturating_add(1);
                }
                (Some(token), Some(byte)) if token.takes(byte) => {
                    step = step.saturating_add(1);
                    at = at.saturating_add(1);
                }
                (None, None) => return true,
                // The last star takes one byte more, if one is left.
                _ => match star.filter(|(_, from)| key.get(*from).is_some()) {
                    None => return false,
                    Some((starred, from)) => {
                        let from = from.saturating_add(1);
                        star = Some((starred, from));
                        step = starred.saturating_add(1);
                        at = from;
                    }
                },
            }
        }
        false
    }
}

/// The byte a backslash escapes, at the start of `rest`, and what
/// follows it: the backslash itself when nothing does.
fn escaped(rest: &[u8]) -> (u8, &[u8]) {
    rest.split_first()
        .map_or((b'\\', rest), |(byte, tail)| (*byte, tail))
}

/// The class whose text, after its `[`, starts `rest`, and what follows
/// its `]`.
fn class(mut rest: &[u8]) -> (Class, &[u8]) {
    let within = match rest.split_first() {
        Some((b'^', after)) => {
            rest = after;
            Within::Others
        }
        _ => Within::Named,
    };
    let mut ranges = Vec::new();
    while let Some((first, tail)) = rest.split_first() {
        let (low, next) = match first {
            b']' => return (Class { within, ranges }, tail),
            b'\\' => escaped(tail),
            other => (*other, tail),
        };
        rest = match next {
            [b'-', high, beyond @ ..] if *high != b']' => {
                ranges.push((low.min(*high), low.max(*high)));
                beyond
            }
            _ => {
                ranges.push((low, low));
                next
            }
        };
    }
    (Class { within, ranges }, rest)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Pattern;

    fn matches(pattern: &str, key: &str) -> bool {
        Pattern::new(pattern.as_bytes()).matches(key.as_bytes())
    }

    #[test]
    fn globs_match_as_in_redis() {
        let cases = [
            ("*", "", true),
            ("*", "anything", true),
            ("h?llo", "hello", true),
            ("h?llo", "hllo", false),
            ("h*llo", "heeeello", true),
            ("h[ae]llo", "hallo", true),
            ("h[ae]llo", "hillo", false),
            ("h[^e]llo", "hallo", true),
            ("h[^e]llo", "hello", false),
            ("h[a-b]llo", "hbllo", true),
            ("h[b-a]llo", "hallo", true),
            ("h[a-b]llo", "hcllo", false),
            ("h[a-c]llo", "hbllo", true),
            ("h[c-a]llo", "hbllo", true),
            ("*a*a*a*b", "aaaaaaaaaaaaaaaa", false),
            ("*a*a*a*b", "aaaaaaaaaaaaaaab", true),
            ("a*b*c", "aXbYbZc", true),
            ("h\\*llo", "h*llo", true),
            ("h\\*llo", "hello", false),
            ("user:*:name", "user:42:name", true),
            ("user:*:name", "user:42:age", false),
            ("a*b*c", "aXbYbZc", true),
            ("a*b*c", "aXbYbZ", false),
            ("[abc", "b", true),
            ("[a-]", "-", true),
            ("ab", "abc", false),
        ];
        for (pattern, key, expected) in cases {
            assert_eq!(matches(pattern, key), expected, "{pattern} on {key}");
        }
    }

    /// A pattern of literal bytes, `?` and `*`, and a slow matcher of
    /// them by recursion.
    fn slow(pattern: &[u8], key: &[u8]) -> bool {
        match pattern.split_first() {
            None => key.is_empty(),
            Some((b'*', rest)) => (0..=key.len()).any(|skip| slow(rest, &key[skip..])),
            Some((b'?', rest)) => !key.is_empty() && slow(rest, &key[1..]),
            Some((byte, rest)) => key.first() == Some(byte) && slow(rest, &key[1..]),
        }
    }

    proptest! {
        #[test]
        fn stars_and_marks_match_as_recursion_does(
            pattern in proptest::collection::vec(prop_oneof![Just(b'*'), Just(b'?'), Just(b'a'), Just(b'b')], 0..8),
            key in proptest::collection::vec(prop_oneof![Just(b'a'), Just(b'b')], 0..10),
        ) {
            prop_assert_eq!(Pattern::new(&pattern).matches(&key), slow(&pattern, &key));
        }
    }
}
