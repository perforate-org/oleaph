//! A handler's response that points to an object, which the server answers
//! with in its place.

use std::time::SystemTime;

use hyper::header::HeaderMap;
use hyper::{Method, StatusCode};
use oleaph_objects::{Access, BucketName, Catalog, Claimant, ObjectKey, Refused, Store, Vouchers};
use oleaph_storage::{AppName, Header};

use super::forms::{header, varies, wanted};
use super::{Asked, OBJECTS, asked, object, read, told, unfetched};
use crate::answer::{Answer, PACKED, POINTER};

/// The headers that describe the object alone, whatever the handler says.
const OF_THE_OBJECT: [&str; 3] = ["etag", "content-range", "accept-ranges"];

/// What a handler's `answer` to a request of `method` with `headers` comes to:
/// the object it points to, among `objects`, as `app` reaches them, with
/// the headers the handler gave, in the first form that is there of those
/// that whoever asks reads; or the same answer, if it does not succeed or
/// points to none.
pub(crate) async fn sent(
    (objects, app, now): (impl Store, &AppName, SystemTime),
    (method, headers): (&Method, &HeaderMap),
    answer: Answer,
) -> Answer {
    let (status, mut given, body) = match answer.into_visited() {
        Ok(visited) => visited,
        Err(answer) => return answer,
    };
    let Some((_, pointer)) = given.iter().find(|one| named(one, POINTER)) else {
        return Answer::responded(status, given, body);
    };
    if status != StatusCode::OK {
        return Answer::responded(status, given, body);
    }
    let Some((bucket, key)) = at(pointer) else {
        let why = format!("the handler's {POINTER} names no object");
        return Answer::why(StatusCode::INTERNAL_SERVER_ERROR, why);
    };
    // A handler may point to an object whatever it was asked with.
    let method = if *method == Method::HEAD {
        Method::HEAD
    } else {
        Method::GET
    };
    let (range, unless, bodied) = match asked(&method, headers) {
        Ok(Asked::Read {
            range,
            unless,
            bodied,
        }) => (range, unless, bodied),
        Ok(Asked::Write { .. }) => return Answer::responded(status, given, body),
        Err(why) => return unfetched(why),
    };
    let offered = given.iter().find(|one| named(one, PACKED));
    let offered = offered.map(|(_, forms)| forms.clone());
    let catalog = Catalog::new(objects);
    let vouchers = Vouchers::of(&catalog);
    let mut missing = Refused::NoSuchKey;
    for form in wanted(offered.as_deref().unwrap_or_default(), headers) {
        let Ok(at) = form.at(key.as_str()).parse() else {
            continue;
        };
        let redeemed = vouchers
            .redeem((&bucket, &at), Access::Read, Claimant::App(app), now)
            .await;
        let object = match redeemed {
            Ok(reach) => read(&reach, range, unless.as_deref(), bodied).await,
            Err(why) => Err(why),
        };
        match object {
            Ok(object) => {
                given.retain(|one| !OF_THE_OBJECT.iter().any(|name| named(one, name)));
                given.extend(header(&form));
                given.extend(offered.is_some().then(varies));
                return object.given(given);
            }
            // The next form may be there: the object itself is the last.
            Err(why) => missing = why,
        }
    }
    told(&missing)
}

/// Whether `header` is called `name`.
fn named((given, _): &Header, name: &str) -> bool {
    given.eq_ignore_ascii_case(name)
}

/// The object that `pointer` names.
fn at(pointer: &[u8]) -> Option<(BucketName, ObjectKey)> {
    let path = std::str::from_utf8(pointer).ok()?;
    let mut path = path.strip_prefix('/')?.splitn(3, '/');
    let (Some(OBJECTS), Some(bucket), Some(key)) = (path.next(), path.next(), path.next()) else {
        return None;
    };
    object(bucket, key).ok()
}
