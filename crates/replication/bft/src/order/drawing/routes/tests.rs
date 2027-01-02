use std::time::Duration;

use super::Routes;
use crate::view::Time;

/// The parts of `route`, which a space sets apart.
fn route(route: &str) -> Vec<Box<[u8]>> {
    route
        .split(' ')
        .map(|part| part.as_bytes().into())
        .collect()
}

/// What learned each of `drew`, each a second after the one before.
fn learned(drew: &[&str]) -> Routes {
    let mut routes = Routes::default();
    for (at, one) in (1..).zip(drew) {
        routes.learn(route(one), second(at));
    }
    routes
}

fn second(at: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(at))
}

#[test]
fn only_the_routes_that_drew_are_known() {
    let routes = learned(&["post draw", "post deal", "post draw"]);
    assert_eq!(routes.count(), 2);
    assert_eq!(routes.last(&route("post draw")), Some(second(3)), "again");
    assert_eq!(routes.last(&route("post deal")), Some(second(2)));
    for other in ["post buy", "put draw", "post draw ann", "post"] {
        assert_eq!(routes.last(&route(other)), None, "{other}");
    }
}

#[test]
fn a_place_that_says_much_may_say_anything() {
    let two = ["post ann draw", "post bob draw"];
    assert_eq!(learned(&two).last(&route("post cat draw")), None);
    let others = ["post x deal", "post ann draw 1"];
    let mut routes = learned(&[&two[..], &others, &["post cat draw"]].concat());
    assert_eq!(routes.count(), 3, "the three are one");
    assert_eq!(routes.last(&route("post dan draw")), Some(second(5)));
    assert_eq!(routes.last(&route("post dan deal")), None);
    assert_eq!(routes.last(&route("post x deal")), Some(second(3)), "apart");
    assert_eq!(routes.last(&route("put dan draw")), None);
    routes.learn(route("post eve draw"), second(6));
    assert_eq!(routes.count(), 3);
    assert_eq!(routes.last(&route("post dan draw")), Some(second(6)));
}

#[test]
fn procedures_that_draw_say_nothing_of_the_others() {
    let routes = learned(&["draw", "deal", "roll", "spin"]);
    assert_eq!(routes.count(), 4);
    assert_eq!(routes.last(&route("buy")), None);
}
