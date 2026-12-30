use std::sync::atomic::{AtomicUsize, Ordering};

use hyper::StatusCode;
use oleaph_client::Reply;
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Allowance, Bodies, Deadline, Editions, TxnId};

use super::*;

/// Shards of a space that installed an app, and say how it meets the web.
#[derive(Debug)]
struct Known {
    face: Face,
    asked: AtomicUsize,
}

impl Shards for Known {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: oleaph_client::Call) -> Option<Reply> {
        let _before = self.asked.fetch_add(1, Ordering::Relaxed);
        Some(Reply::Face(digest(), Faced::new(self.face, bodies())))
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn installed(&self, _space: SpaceId, _app: &AppName) -> Option<(Editions, Allowance)> {
        let allowance = Allowance::DEFAULT.exchanging(bodies());
        Some((Editions::new(digest()), allowance))
    }
}

fn digest() -> Digest {
    Digest::component(b"app")
}

fn bodies() -> Bodies {
    Bodies::new(1, 1).unwrap()
}

/// An app that meets the web as `face` says.
fn inside(face: Face) -> Inside<Known> {
    let asked = AtomicUsize::new(0);
    let known = Arc::new(Known { face, asked });
    Inside::new(known, SpaceId::DEFAULT, "shop".parse().unwrap())
}

/// The status and the body that `app` answers a request with, whose body
/// has `length` bytes, when its call replies `reply`.
async fn ask(app: &Inside<Known>, length: usize, reply: &[u8]) -> (StatusCode, Bytes) {
    let request = Request::post("/add?key=n").body(Bytes::from(vec![b'1'; length]));
    let replied = Ok(Interpreted::Replied(reply.to_vec()));
    let response = app.ask(request.unwrap(), |_call| async { replied }).await;
    (response.status(), response.into_body())
}

#[tokio::test]
async fn an_app_without_a_handler_has_its_procedures_at_the_root() {
    let reply = ask(&inside(Face::Procedures), 0, b"5").await;
    assert_eq!(reply, (StatusCode::OK, "5".into()));
}

#[tokio::test]
async fn a_handler_gets_bodies_as_long_as_the_space_lets_them_be() {
    let app = inside(Face::Handler);
    let response = oleaph_storage::Response::new(201, Vec::new(), b"made".to_vec());
    let reply = Vec::try_from(&response).unwrap();
    let most = bodies().request();
    for length in [0, most] {
        let made = (StatusCode::CREATED, "made".into());
        assert_eq!(ask(&app, length, &reply).await, made, "{length}");
    }
    let (status, _why) = ask(&app, most + 1, &reply).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let asked = app.shards.asked.load(Ordering::Relaxed);
    assert_eq!(asked, 1, "how it meets the web stays the same");
}

#[tokio::test]
async fn an_answer_tells_the_number_that_the_call_has() {
    let made = oleaph_storage::Response::new(201, Vec::new(), Vec::new());
    let made = Vec::try_from(&made).unwrap();
    for face in [Face::Handler, Face::Procedures] {
        let (request, mut number) = (Request::post("/add").body(Bytes::new()), None);
        let run = |call: Call| {
            number = call.request();
            std::future::ready(Ok(Interpreted::Replied(made.clone())))
        };
        let response = inside(face).ask(request.unwrap(), run).await;
        let told = response.headers().get("oleaph-request").unwrap();
        assert_eq!(told.to_str().unwrap(), number.unwrap().to_string());
    }
}
