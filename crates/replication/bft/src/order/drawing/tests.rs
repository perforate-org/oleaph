use std::collections::BTreeSet;
use std::time::Duration;

use oleaph_levels::Level;
use oleaph_storage::{AppName, Call, Command, Incoming, Method, WriteBatch};

use super::{Drawing, Drew, KEPT, MOST};
use crate::fixture::{caller, ingress, whom};
use crate::order::{Docket, Gist, Order, SignedIngress};
use crate::view::Time;

/// A call of `app`, whose one argument is `size` bytes.
fn call(app: &str, size: usize) -> Command {
    procedure((app, "p"), size)
}

fn procedure((app, name): (&str, &str), size: usize) -> Command {
    let (app, args) = (app.parse().unwrap(), vec![vec![1; size]]);
    Command::Call(Call::app(app, name.into(), Vec::new(), args))
}

/// A `POST` of `path` to `shop`.
fn post(path: &str) -> Command {
    let incoming = Incoming::new(Method::Post, path, Vec::new(), Vec::new());
    let shop: AppName = "shop".parse().unwrap();
    Command::Call(Call::web(shop, &incoming).unwrap())
}

fn drew(app: &str) -> Drew {
    Drew::of(&call(app, 0)).unwrap()
}

/// Whether the order of `command` asks for a value, handed in at `now`.
fn asks(drawing: &Drawing, command: &Command, now: Time) -> bool {
    let payload = command.clone().encode().unwrap().payload().to_vec();
    let order = Order::Command(SignedIngress::sign(
        &caller(),
        &whom(),
        ingress(1, 1, payload),
    ));
    let docket = Docket::new(order.encode());
    let given = drawing.asking(docket.clone(), &Gist::of(order, Level::FIRST), now);
    given.as_bytes() != docket.as_bytes()
}

fn after(wait: Duration) -> Time {
    Time::ZERO.after(wait)
}

#[test]
fn calls_of_an_app_that_drew_ask_for_a_value_for_a_while() {
    let drawing = Drawing::default();
    let shop = call("shop", 1);
    assert!(!asks(&drawing, &shop, Time::ZERO), "nobody drew");
    drawing.learn(BTreeSet::from([drew("shop")]), Time::ZERO);
    assert!(asks(&drawing, &shop, Time::ZERO));
    assert!(!asks(&drawing, &call("game", 1), Time::ZERO), "another app");
    let last = KEPT.checked_sub(Duration::from_millis(1)).unwrap();
    assert!(asks(&drawing, &shop, after(last)));
    assert!(!asks(&drawing, &shop, after(KEPT)));
    drawing.learn(BTreeSet::from([drew("shop")]), after(last));
    assert!(asks(&drawing, &shop, after(KEPT)), "it drew again");
}

/// Those it runs by the way would wait for nothing.
#[test]
fn the_rest_of_an_app_that_drew_asks_for_no_value() {
    let drawing = Drawing::default();
    let drew = [post("/draw?of=9"), call("shop", 1)].map(|call| Drew::of(&call).unwrap());
    drawing.learn(drew.into(), Time::ZERO);
    for asking in [post("/draw"), post("/draw?of=6"), call("shop", 2)] {
        assert!(asks(&drawing, &asking, Time::ZERO), "{asking:?}");
    }
    for other in [post("/buy"), post("/draw/6"), procedure(("shop", "q"), 1)] {
        assert!(!asks(&drawing, &other, Time::ZERO), "{other:?}");
    }
}

#[test]
fn only_calls_and_setups_draw() {
    let put = Command::Kv(WriteBatch::new().put("a", "1"));
    assert_eq!(Drew::of(&put), None);
}

#[test]
fn too_many_apps_are_learned_anew() {
    let drawing = Drawing::default();
    let many = (0..MOST).map(|app| drew(&format!("app{app}")));
    drawing.learn(many.collect(), Time::ZERO);
    assert!(asks(&drawing, &call("app0", 1), Time::ZERO), "all of them");
    drawing.learn(BTreeSet::from([drew("shop")]), Time::ZERO);
    assert!(asks(&drawing, &call("shop", 1), Time::ZERO));
    assert!(!asks(&drawing, &call("app0", 1), Time::ZERO), "forgotten");
}
