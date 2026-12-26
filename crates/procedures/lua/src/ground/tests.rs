use std::ops::Bound;

use oleaph_resp::{Local, Reply};
use oleaph_storage::{
    Allowance, Body, Call, Deadline, Digest, Fuel, Holding, Interpret as _, Interpreted, Lifetime,
    Session, Unread,
};

use super::{DOUBT, Ground, SLACK, Task};
use crate::{Limits, Lua51};

/// Keys that hold nothing.
struct Nothing;

impl Holding for Nothing {
    type Error = Unread;

    fn held(&mut self, _key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Unread> {
        Ok(None)
    }

    fn keys_between(
        &mut self,
        _start: Bound<&[u8]>,
        _end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        Ok(Vec::new())
    }
}

const LIMITS: Limits = Limits::new(64 << 20);

/// What `body` comes to in `ground`, and what it allocated.
fn run(ground: &Ground, body: &str) -> (Result<Reply, Reply>, usize) {
    let mut nothing = Nothing;
    let mut session = Session::new(Deadline::ZERO, &mut nothing);
    let call = Call::new(Digest::of(body.as_bytes()), Vec::new(), Vec::new());
    let ran = ground.run(
        Task::new(
            Body::new(
                Digest::of(body.as_bytes()),
                body.as_bytes(),
                Allowance::DEFAULT,
            ),
            &call,
            0,
        ),
        &Local::new(&mut session),
    );
    let allocated = ran.allocated;
    (ran.into_reply(), allocated)
}

const SCRIPTS: [&str; 7] = [
    "local s = '' for i = 1, 2000 do s = s .. i end return #s",
    "local t = {} for i = 1, 5000 do t[i] = 'key:' .. i end return #t",
    "return #string.rep('ab', 100000)",
    "local function f(n) if n == 0 then return 0 end return 1 + f(n - 1) end return f(150)",
    "local function f(n) if n == 0 then return 0 end return 1 + f(n - 1) end return f(15000)",
    "local t = {} for i = 1, 300 do t[{}] = i end local n = 0 for _ in pairs(t) do n = n + 1 end return n",
    "return table.concat({'a', 'b', 'c'}, ',')",
];

#[test]
fn a_kept_state_comes_to_what_a_new_one_does_and_allocates_little_less() {
    let kept = Ground::new(LIMITS).unwrap();
    for _round in 0..3 {
        for body in SCRIPTS {
            let (reply, allocated) = run(&kept, body);
            let (anew, afresh) = run(&Ground::new(LIMITS).unwrap(), body);
            assert_eq!(reply, anew, "{body}");
            assert!(
                afresh <= allocated + DOUBT,
                "{body}: a new state allocated {afresh}, the kept one {allocated}"
            );
        }
    }
}

#[test]
fn a_run_near_the_limit_or_refused_does_not_settle() {
    let ground = Ground::new(Limits::new(4 << 20)).unwrap();
    let mut nothing = Nothing;
    let mut session = Session::new(Deadline::ZERO, &mut nothing);
    let local = Local::new(&mut session);
    let settles = |body: &str| {
        let call = Call::new(Digest::of(body.as_bytes()), Vec::new(), Vec::new());
        ground
            .run(
                Task::new(
                    Body::new(
                        Digest::of(body.as_bytes()),
                        body.as_bytes(),
                        Allowance::DEFAULT,
                    ),
                    &call,
                    0,
                ),
                &local,
            )
            .settles(ground.limits())
    };
    assert!(settles("return 1"));
    assert!(
        !settles("return #string.rep('x', 3500000)"),
        "near the limit"
    );
    assert!(
        !settles("return pcall(string.rep, 'x', 1e9)"),
        "refused, though caught"
    );
    assert!(!settles("error('not enough memory', 0)"), "as if refused");
    assert!(
        settles("error('not enough memory')"),
        "a script's own error, where"
    );
}

#[test]
fn a_kept_state_sheds_what_a_deep_script_grew() {
    let ground = Ground::new(LIMITS).unwrap();
    let empty = ground.floor.get();
    let (reply, _allocated) = run(&ground, SCRIPTS[4]);
    assert_eq!(reply, Ok(Reply::Integer(15_000)));
    let after = ground.floor.get();
    assert!(after <= empty + (SLACK >> 2), "{empty} then {after}");
}

#[test]
fn a_script_runs_within_its_shards_budget() {
    let body = "for i = 1, 50000 do end return 1";
    let call = Call::new(Digest::of(body.as_bytes()), Vec::new(), Vec::new());
    let interpreted = |fuel: Fuel| {
        let mut nothing = Nothing;
        let holding: &mut (dyn Holding<Error = Unread> + Send) = &mut nothing;
        let mut session = Session::new(Deadline::ZERO, holding);
        matches!(
            Lua51::new(LIMITS).interpret(
                Body::new(
                    Digest::of(body.as_bytes()),
                    body.as_bytes(),
                    Allowance::DEFAULT.burning(fuel)
                ),
                &call,
                &mut session
            ),
            Interpreted::Replied(_)
        )
    };
    assert!(interpreted(Fuel::DEFAULT));
    // A Lua instruction burns ten, and the loop runs 50 000 of them.
    assert!(!interpreted(Fuel::new(450_000)), "fewer instructions");
    assert!(interpreted(Fuel::new(550_000)), "enough of them");
    assert!(interpreted(Fuel::DEFAULT), "and as many again");
}
