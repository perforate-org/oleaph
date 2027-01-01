//! Why something was not done, as `PostgreSQL` says it: a state of five
//! letters that programs go by, and words for people.

use leaph_sql::{Location, SqlError};
use oleaph_gql::{Remark, Unfit};
pub(crate) use oleaph_query::State;
use oleaph_query::{Broken, Fault, Unanswered};

mod blame;
mod declared;

use self::blame::Blame;
use self::declared::{Told, remarked};

/// How bad it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Severity {
    /// The statement was not run.
    Error,
    /// The connection ends.
    Fatal,
    /// It was run, though it may not do what is wanted.
    Warning,
    /// The same, and nothing to worry about.
    Notice,
    /// The same, which was asked for.
    Info,
}

/// Where in what the client sent something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    /// Here in the statement that was read.
    Read(Location),
    /// At this character of the whole text, from 1.
    Sent(usize),
}

impl Spot {
    /// It, where the statement that was read starts at the byte `start` of
    /// `sent`, if it is there.
    fn found_in(self, sent: &str, start: usize) -> Option<Self> {
        let Self::Read(at) = self else {
            return Some(self);
        };
        let (before, read) = sent.split_at_checked(start)?;
        let above = usize::try_from(at.line()).ok()?.checked_sub(1)?;
        let mut lines = read.split_inclusive('\n');
        let above = lines.by_ref().take(above).map(|line| line.chars().count());
        let above = above.fold(before.chars().count(), usize::saturating_add);
        let column = usize::try_from(at.column()).ok()?;
        // What ends there is just before the end.
        let width = lines.next().map_or(0, |line| line.chars().count());
        let place = above.saturating_add(column);
        (column <= width.saturating_add(1)).then_some(Self::Sent(place))
    }
}

/// Why something was not done, or what there is to say of what was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    severity: Severity,
    state: State,
    said: String,
    /// Where in the text that was sent it is, if that is known.
    spot: Option<Spot>,
    /// Where it was, if there is more to say of that than which statement.
    place: Option<String>,
    /// What of a table it is about, each by the letter that a client knows it
    /// by.
    blamed: Vec<(u8, String)>,
}

impl Refusal {
    /// It was not done, and `state` and `said` say why.
    pub(crate) fn new(state: State, said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            state,
            said: said.into(),
            spot: None,
            place: None,
            blamed: Vec::new(),
        }
    }

    /// What came of it.
    pub(crate) const fn state(&self) -> State {
        self.state
    }

    /// That there is no room in memory for `what`.
    pub(crate) fn crowded(what: &str) -> Self {
        let said = format!("out of memory: there is no room for {what} now");
        Self::new(State::OutOfMemory, said)
    }

    /// Whether the pass that a client showed did not hold.
    pub(crate) fn is_of_pass(&self) -> bool {
        self.state == State::BadPassword
    }

    /// It, where something at `place` is why.
    pub(crate) fn at(self, place: String) -> Self {
        Self {
            place: Some(place),
            ..self
        }
    }

    /// It, where the statement that it is about starts at the byte `start` of
    /// `sent`.
    pub(crate) fn found_in(self, sent: &str, start: usize) -> Self {
        let spot = self.spot.and_then(|spot| spot.found_in(sent, start));
        Self { spot, ..self }
    }

    /// It, where so many more characters were sent `before` what it was found
    /// in.
    pub(crate) fn after(self, before: usize) -> Self {
        let spot = self.spot.map(|spot| match spot {
            Spot::Sent(place) => Spot::Sent(place.saturating_add(before)),
            Spot::Read(_) => spot,
        });
        Self { spot, ..self }
    }

    /// It, where it was found in something else than what the client sent.
    pub(crate) fn elsewhere(self) -> Self {
        Self { spot: None, ..self }
    }

    /// It, where the connection ends with it.
    pub(crate) fn fatal(self) -> Self {
        Self {
            severity: Severity::Fatal,
            ..self
        }
    }

    /// It, where something else goes on without what was not done.
    pub(crate) fn into_warning(self) -> Self {
        Self {
            severity: Severity::Warning,
            ..self
        }
    }

    /// What there is to say of something that was done.
    pub(crate) fn notice(said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Notice,
            ..Self::new(State::Unsupported, said)
        }
    }

    /// It, with `detail` of why.
    pub(crate) fn because(self, detail: String) -> Self {
        self.with(vec![(b'D', detail)])
    }

    /// It, with `more` to say, each by the letter that a client knows it by.
    fn with(self, more: Vec<(u8, String)>) -> Self {
        Self {
            blamed: more,
            ..self
        }
    }

    /// What there is to say of what a statement did, by `remark`.
    pub(crate) fn remarks(remark: &Remark) -> Vec<Self> {
        remarked(remark)
    }

    /// The same, where it is what the client wants to know.
    pub(crate) fn info(said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Info,
            ..Self::notice(said)
        }
    }

    /// The same of what does nothing, by `state`.
    pub(crate) fn warning(state: State, said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::new(state, said)
        }
    }

    /// The five letters of why.
    pub(crate) fn code(&self) -> &'static str {
        self.state.code()
    }

    /// Its fields, each by the letter that a client knows it by.
    pub(crate) fn fields(&self) -> Vec<(u8, String)> {
        let severity = match self.severity {
            Severity::Error => "ERROR",
            Severity::Fatal => "FATAL",
            Severity::Warning => "WARNING",
            Severity::Notice => "NOTICE",
            Severity::Info => "INFO",
        };
        let code = match self.severity {
            // One of success.
            Severity::Notice | Severity::Info => "00000",
            Severity::Error | Severity::Fatal | Severity::Warning => self.state.code(),
        };
        let mut fields = vec![
            (b'S', severity.to_owned()),
            (b'V', severity.to_owned()),
            (b'C', code.to_owned()),
            (b'M', self.said.clone()),
        ];
        let blamed = self.blamed.iter();
        fields.extend(blamed.map(|(letter, said)| (*letter, said.clone())));
        if let Some(Spot::Sent(place)) = self.spot {
            fields.push((b'P', place.to_string()));
        }
        let place = self.place.iter();
        fields.extend(place.map(|place| (b'W', place.clone())));
        fields
    }
}

impl From<Unanswered> for Refusal {
    fn from(why: Unanswered) -> Self {
        let state = State::from(&why);
        if let Unanswered::Unfit(why) = why {
            return Self::from(why);
        }
        if let Unanswered::Unchanged(unchanged) = &why
            && let Some(told) = Told::unchanged(unchanged)
        {
            return Self::new(state, told.said).with(told.fields);
        }
        let blame = if let Unanswered::Taken(about) = &why {
            Blame::taken(about)
        } else if let Unanswered::Breach { why, about, .. } = &why {
            Blame::breach(*why, about)
        } else if let Unanswered::Broken(Broken::Fault(Fault::Domain(domain, rule))) = &why {
            Blame::outside(domain, rule.as_deref())
        } else {
            return Self::new(state, why.to_string());
        };
        Self {
            blamed: blame.fields,
            ..Self::new(state, blame.said.unwrap_or_else(|| why.to_string()))
        }
    }
}

impl From<SqlError> for Refusal {
    fn from(why: SqlError) -> Self {
        Self::from(&why)
    }
}

impl From<&SqlError> for Refusal {
    fn from(why: &SqlError) -> Self {
        let hint = advice(why).map(|hint| (b'H', hint));
        Self {
            spot: why.at().map(Spot::Read),
            ..Self::new(State::from(why), why.to_string()).with(hint.into_iter().collect())
        }
    }
}

/// What may be meant instead by a statement that is refused for `why`.
fn advice(why: &SqlError) -> Option<String> {
    if let SqlError::NoTable {
        alias: Some(alias), ..
    } = why
    {
        let hint = format!("Perhaps you meant to reference the table alias \"{alias}\".");
        return Some(hint);
    }
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "these reasons grow, and there is nothing to add to most"
    )]
    let hint = match why {
        SqlError::Misapplied { .. } => {
            "No function matches the given name and argument types. \
             You might need to add explicit type casts."
        }
        SqlError::NoOperator { left: Some(_), .. } => {
            "No operator matches the given name and argument types. \
             You might need to add explicit type casts."
        }
        SqlError::NoOperator { left: None, .. } => {
            "No operator matches the given name and argument type. \
             You might need to add an explicit type cast."
        }
        SqlError::Misassigned { .. } => "You will need to rewrite or cast the expression.",
        _ => return None,
    };
    Some(hint.to_owned())
}

impl From<Unfit> for Refusal {
    fn from(why: Unfit) -> Self {
        if let Unfit::Sql(why) = &why {
            return Self::from(why);
        }
        if let Unfit::Spoiling(why) = &why {
            return Self::from(why).elsewhere();
        }
        Self::new(State::from(&why), why.to_string())
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_client::Error as Failure;
    use oleaph_query::{Broken, Error as Uncataloged, Fault, Unanswered, Unindexed};
    use oleaph_shard::SpaceId;

    use super::{Refusal, State};

    #[test]
    fn what_no_statement_comes_to_has_a_state_too() {
        let index = Unanswered::Catalog(Uncataloged::Unindexed(Unindexed::Full));
        assert_eq!(State::from(&index), State::Unsupported);
        let bytes = Value::from_binary_bytes(&[]).unwrap_err();
        let fault = Unanswered::Broken(Broken::Fault(Fault::Malformed(bytes)));
        assert_eq!(State::from(&fault), State::Internal);
        let nowhere = Unanswered::from(Broken::Unread(Failure::Unmapped(SpaceId::DEFAULT)));
        assert_eq!(State::from(&nowhere), State::NoDatabase);
    }

    #[test]
    fn a_client_is_told_how_bad_it_is() {
        let error = Refusal::new(State::Within, "said");
        for (refusal, severity, code) in [
            (error.clone(), "ERROR", "25001"),
            (error.clone().fatal(), "FATAL", "25001"),
            (error.into_warning(), "WARNING", "25001"),
            (Refusal::warning(State::Within, "said"), "WARNING", "25001"),
            (Refusal::notice("said"), "NOTICE", "00000"),
        ] {
            let fields = [
                (b'S', severity),
                (b'V', severity),
                (b'C', code),
                (b'M', "said"),
            ];
            let fields = fields.map(|(letter, said)| (letter, said.to_owned()));
            assert_eq!(refusal.fields(), fields);
        }
    }
}
