//! Calls of apps that await the answers to their HTTP requests, run as a node
//! runs them: again, with the answers, until they ask for no more.

use oleaph_storage::{
    Answers, Call, Command, Deadline, Fetched, Interpreted, KvState, Outcome, Request, Response,
    Version, Wanted,
};

/// What came of a call.
pub(super) struct Served {
    pub(super) said: (u16, String),
    /// The requests of each round.
    pub(super) rounds: Vec<Vec<Request>>,
}

impl Served {
    /// How many requests each round has.
    pub(super) fn counts(&self) -> Vec<usize> {
        self.rounds.iter().map(Vec::len).collect()
    }
}

/// What the call of an app stops for, of `call` run on `state`.
fn wanted(state: &KvState, call: &Call, now: Deadline) -> Option<Wanted> {
    let kept = state.resolve(call, now).unwrap().unwrap();
    let ran = kept.run(call, now, &mut &*state).unwrap().unwrap();
    ran.wanted().cloned()
}

/// What `call` comes to on `state`, which it takes to `version`, once `server`
/// answered all that it asks for: each round a quarter of a second after the
/// one before, the first a second after the epoch.
pub(super) fn served(
    (state, version): (&mut KvState, u64),
    call: &Call,
    server: impl Fn(&Request) -> Fetched,
) -> Served {
    let (mut answers, mut rounds) = (Answers::default(), Vec::new());
    let mut now = 1_000;
    loop {
        let hearing = call.clone().hearing(answers.clone());
        let Some(wanted) = wanted(state, &hearing, Deadline::from_millis(now)) else {
            break;
        };
        assert!(rounds.len() < 20, "it goes on asking: {rounds:?}");
        answers = answers.after(&wanted);
        now += 250;
        let mut round = Vec::new();
        for (want, _, request) in wanted.requests() {
            answers.hear(want, Deadline::from_millis(now), server(request));
            round.push(request.clone());
        }
        rounds.push(round);
    }
    let command = Command::Call(call.clone().hearing(answers));
    let moment = Deadline::from_millis(now);
    let outcome = state.apply_noting(Version::new(version), moment, command, |_| {});
    let Outcome::Called { reply, .. } = outcome.unwrap_or_else(|never| match never {}) else {
        panic!("not called");
    };
    let Interpreted::Replied(reply) = reply else {
        panic!("no response: {reply:?}");
    };
    let (status, _, said) = Response::try_from(reply.as_slice()).unwrap().into_parts();
    Served {
        said: (status, String::from_utf8(said).unwrap()),
        rounds,
    }
}
