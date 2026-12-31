//! What a call reads and writes counts in its fuel.

use oleaph_storage::{
    AppName, Call, Command, Fuel, Incoming, Install, Interpreted, KvState, Method, Outcome, Version,
};

use super::web::{WEB_GUEST, answered};
use super::{GUEST, interpreting};

const OUT: &[u8] = b"ERR the procedure ran out of fuel";

/// How large the values are that the calls move.
const BYTES: usize = 1 << 20;

/// A shard with one app, whose calls it counts.
struct Shard {
    state: KvState,
    app: AppName,
    version: u64,
}

impl Shard {
    fn running(body: &[u8]) -> Self {
        interpreting();
        let app: AppName = "shop".parse().unwrap();
        let install = Install::App {
            app: app.clone(),
            body: body.to_vec(),
        };
        let mut shard = Self {
            state: KvState::default(),
            app,
            version: 0,
        };
        let _installed = shard.apply(Command::Install(install));
        shard
    }

    fn apply(&mut self, command: Command) -> Outcome {
        self.version = self.version.checked_add(1).unwrap();
        self.state
            .apply(Version::new(self.version), command)
            .unwrap_or_else(|never| match never {})
    }

    /// What `call` came to within `fuel`, and what it burned.
    fn call(&mut self, call: &Call, fuel: u64) -> (Interpreted, u64) {
        let _given = self.apply(Command::Install(Install::Fuel(Fuel::new(fuel))));
        let before = self.burned();
        let Outcome::Called { reply, .. } = self.apply(Command::Call(call.clone())) else {
            panic!("not called");
        };
        (reply, self.burned().checked_sub(before).unwrap())
    }

    fn burned(&self) -> u64 {
        self.state
            .usage()
            .find(|(app, _)| **app == self.app)
            .map_or(0, |(_, spent)| spent.fuel())
    }

    /// Asks for `procedure` on one key, with `args`.
    fn asks(&self, procedure: &str, args: Vec<Vec<u8>>) -> Call {
        let keys = vec![b"k".to_vec()];
        Call::app(self.app.clone(), procedure.into(), keys, args)
    }

    /// Writes [`BYTES`] bytes, then reads them.
    fn set_get(&self) -> Call {
        self.asks("set-get", vec![vec![b'x'; BYTES]])
    }
}

/// Whether `reply` is what [`Shard::set_get`] replies: compared by hand, as
/// a failure would print it all.
fn got(reply: &Interpreted) -> bool {
    *reply == Interpreted::Replied(vec![b'x'; BYTES])
}

//= docs/apps.md#limits
//# A call burns 1 of its fuel for each instruction it runs, 1 for each byte
//# of the values it reads or writes
#[test]
fn a_call_burns_a_unit_for_each_byte_it_writes_or_reads() {
    let mut shard = Shard::running(GUEST);
    let call = shard.set_get();
    let (first, fresh) = shard.call(&call, Fuel::DEFAULT.get());
    assert!(got(&first));
    // The second write reads what the first left.
    let (second, burned) = shard.call(&call, Fuel::DEFAULT.get());
    assert!(got(&second));
    assert!(fresh > 2 << 20, "written and read: {fresh}");
    assert!(burned > 3 << 20, "read, written and read: {burned}");
    let (enough, again) = shard.call(&call, burned);
    assert!(got(&enough), "it may burn all it is given");
    assert_eq!(again, burned);
    let (short, _) = shard.call(&call, burned.checked_sub(1).unwrap());
    assert_eq!(short, Interpreted::Failed(OUT.to_vec()), "and no more");
}

//= docs/apps.md#limits
//# One that burns more than it has stops, and none of its writes apply.
/// The procedure has the fuel to go on, and is not let to: it would burn that
/// as it takes the value in.
#[test]
fn a_call_stops_at_the_read_that_takes_it_past_its_fuel() {
    let mut shard = Shard::running(GUEST);
    let written = shard.call(&shard.set_get(), Fuel::DEFAULT.get()).0;
    assert!(got(&written));
    let take = shard.asks("take", Vec::new());
    let (reply, burned) = shard.call(&take, 1 << 19);
    assert_eq!(reply, Interpreted::Failed(OUT.to_vec()));
    assert!((1 << 20..5 << 18).contains(&burned), "{burned}");
    let (kept, _) = shard.call(&take, Fuel::DEFAULT.get());
    assert!(got(&kept), "it did not take it");
}

//= docs/apps.md#limits
//# A call burns 1 of its fuel for each instruction it runs, 1 for each byte
//# of the values it reads or writes
#[test]
fn a_handler_burns_what_it_writes_too() {
    let mut shard = Shard::running(WEB_GUEST);
    let text = "x".repeat(1 << 20);
    let incoming = Incoming::new(Method::Post, "/notes/1/1", Vec::new(), text.into_bytes());
    let call = Call::web(shard.app.clone(), &incoming).unwrap();
    // Each run draws the same, or its hash maps would burn another amount.
    let call = call.told_apart([1; 16]);
    // The second write reads what the first left.
    let _first = shard.call(&call, Fuel::DEFAULT.get());
    let (kept, burned) = shard.call(&call, Fuel::DEFAULT.get());
    assert_eq!(answered(&kept), (200, "kept".to_owned()));
    assert!(burned > 1 << 20, "{burned}");
    let (enough, _) = shard.call(&call, burned);
    assert_eq!(answered(&enough), (200, "kept".to_owned()));
    let (short, _) = shard.call(&call, burned.checked_sub(1).unwrap());
    assert_eq!(short, Interpreted::Failed(OUT.to_vec()));
}

//= docs/apps.md#limits
//# One that goes too deep stops, as one out of fuel does.
#[test]
fn a_call_that_goes_too_deep_stops_and_writes_nothing() {
    let mut shard = Shard::running(GUEST);
    let mut deep = |depth: &str| {
        let call = shard.asks("deep", vec![depth.into()]);
        shard.call(&call, Fuel::DEFAULT.get())
    };
    let (reached, _) = deep("10000");
    assert!(matches!(reached, Interpreted::Replied(_)), "{reached:?}");
    let (stopped, burned) = deep("1000000");
    let why = b"ERR the procedure called too deep".to_vec();
    assert_eq!(stopped, Interpreted::Failed(why));
    assert_eq!(deep("1000000").1, burned, "each time as deep");
    let take = shard.asks("take", Vec::new());
    let (left, _) = shard.call(&take, Fuel::DEFAULT.get());
    assert_eq!(left, reached, "what the first wrote");
}
