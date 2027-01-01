//! What one client follows, and what it is told.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use hyper::{HeaderMap, StatusCode};
use oleaph_doors::Load;
use oleaph_edge::Asker;
use oleaph_storage::Deadline;
use tokio::time::Instant;

use super::asks::{Followed, Question, Said};
use super::reader::{CROWDED, Follows, Live, Name, Whose};
use crate::Apps;
use crate::asked::rates::Rates;

/// How many questions a client follows at most at once.
const MOST: usize = 100;

/// How long passes at most until a client is told something: longer than its
/// answers take to be found to stand.
const BEAT: Duration = Duration::from_secs(7);

/// What a client follows of the apps of a server.
pub(super) struct Following<A> {
    apps: Arc<A>,
    rates: Arc<Rates>,
    /// The headers of the request that opened the connection.
    headers: HeaderMap,
    whom: Asker,
    session: Box<dyn Follows>,
    questions: BTreeMap<Name, Asked>,
    /// When the client was told something last.
    told: Instant,
}

/// The `questions` of those whom the app that signed them in signs in no more, as
/// `apps` hear.
async fn unheard(apps: &impl Apps, questions: &BTreeMap<Name, Asked>) -> Vec<Name> {
    let mut unheard = Vec::new();
    for (name, asked) in questions {
        if !asked.question.is_heard(apps).await {
            unheard.push(name.clone());
        }
    }
    unheard
}

/// A question, as it is asked now.
struct Asked {
    question: Question,
    by: By,
    /// What the node holds of it.
    _load: Load,
}

/// How a question is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// As the client does.
    Client,
    /// As nobody in particular does.
    Anyone,
}

impl<A: Apps> Following<A> {
    /// A client that follows nothing yet of what `live` keeps up to date of
    /// `apps`, over a connection that `whom` opened with `headers`.
    pub(super) fn new(
        (apps, live): (Arc<A>, &Live),
        rates: Arc<Rates>,
        (headers, whom): (HeaderMap, Asker),
    ) -> Self {
        Self {
            apps,
            rates,
            headers,
            whom,
            session: live.session(),
            questions: BTreeMap::new(),
            told: Instant::now(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.questions.is_empty()
    }

    /// Does what the client `said`, and says what it is told at once.
    pub(super) async fn take(&mut self, said: Said) -> Vec<String> {
        match said {
            Said::Follow(followed) => self.follow(followed).await.into_iter().collect(),
            Said::Leave(left) => {
                self.leave(&left.into_name());
                Vec::new()
            }
        }
    }

    async fn follow(&mut self, followed: Followed) -> Option<String> {
        let name = followed.name().to_owned();
        if self.questions.len() >= MOST && !self.questions.contains_key(&name) {
            let why = format!("a connection follows {MOST} requests at most");
            return Some(ended(&name, (StatusCode::TOO_MANY_REQUESTS, &why)));
        }
        let mut load = Load::from(self.whom.network());
        if load.hold(followed.len()).is_err() {
            self.leave(&name);
            return Some(ended(&name, (StatusCode::SERVICE_UNAVAILABLE, CROWDED)));
        }
        let asking = (self.apps.as_ref(), &self.rates);
        let sent = (self.headers.clone(), self.whom);
        let question = match followed.question(asking, sent).await {
            Ok(question) => question,
            Err(answer) => {
                self.leave(&name);
                let (status, why) = answer.into_text();
                return Some(ended(&name, (status, &why)));
            }
        };
        self.session.follow(name.clone(), question.own().clone());
        let asked = Asked {
            question,
            by: By::Client,
            _load: load,
        };
        let _former = self.questions.insert(name, asked);
        None
    }

    fn leave(&mut self, name: &Name) {
        self.session.leave(name);
        let _former = self.questions.remove(name);
    }

    /// What the client is to be told next, once there is something. Nothing is
    /// lost if this is dropped before.
    pub(super) async fn next(&mut self) -> Vec<String> {
        // Nothing came yet that would be lost if this is dropped.
        let unheard = unheard(self.apps.as_ref(), &self.questions).await;
        if !unheard.is_empty() {
            return self.end(&unheard, "the sign-in ended");
        }
        let until = self.told.checked_add(BEAT).unwrap_or(self.told);
        let news = if self.questions.is_empty() {
            None
        } else {
            tokio::time::timeout_at(until, self.session.next())
                .await
                .ok()
        };
        // Whoever follows nothing is told that the server is there.
        if news.is_none() {
            tokio::time::sleep_until(until).await;
        }
        self.told = Instant::now();
        // Before it is told anything: what it signed may not hold any more.
        let mut lines = self.expire();
        let Some(news) = news else {
            lines.push("{}".to_owned());
            return lines;
        };
        let mut is_whole = true;
        // One that just expired has no answer to wait for.
        let mut changed = news.changed;
        changed.retain(|name| self.questions.contains_key(name));
        for name in changed {
            match self.told(&name) {
                Some(line) => lines.push(line),
                None => is_whole = false,
            }
        }
        if is_whole {
            let moment = news.moment.millis();
            lines.push(serde_json::json!({ "moment": moment }).to_string());
        }
        lines
    }

    /// Ends each question whose signature speaks for nobody any more, and says
    /// so.
    fn expire(&mut self) -> Vec<String> {
        let checking = (Deadline::of(self.apps.now()), self.apps.trust());
        let expired = self.questions.iter();
        let expired = expired.filter(|(_, asked)| !asked.question.stands(checking));
        let expired: Vec<_> = expired.map(|(name, _)| name.clone()).collect();
        self.end(&expired, "the signature expired")
    }

    /// Ends the questions called `names`, and says `why`.
    fn end(&mut self, names: &[Name], why: &str) -> Vec<String> {
        let lines = names.iter().map(|name| {
            self.leave(name);
            ended(name, (StatusCode::UNAUTHORIZED, why))
        });
        lines.collect()
    }

    /// What the client is told of the answer to `name`, if that is one for it:
    /// one that is no longer everybody's is made for the client itself next.
    fn told(&mut self, name: &Name) -> Option<String> {
        let asked = self.questions.get_mut(name)?;
        let answer = self.session.answer(name)?;
        let line = match (asked.by, answer.whose()) {
            (By::Client, _) | (By::Anyone, Whose::Anyones) => Some(answer.line(name)),
            (By::Anyone, Whose::Theirs) => None,
        };
        match (asked.by, answer.whose(), asked.question.shared()) {
            (By::Client, Whose::Anyones, Some(shared)) => {
                asked.by = By::Anyone;
                self.session.exchange(name, shared.clone());
            }
            (By::Anyone, Whose::Theirs, _) => {
                asked.by = By::Client;
                self.session
                    .follow(name.clone(), asked.question.own().clone());
            }
            _ => {}
        }
        line
    }
}

/// What a client is told of `name` that it follows no longer, for `why`, as
/// the answer to its request would have said it.
fn ended(name: &str, (status, why): (StatusCode, &str)) -> String {
    serde_json::json!({ "ended": name, "status": status.as_u16(), "why": why }).to_string()
}
