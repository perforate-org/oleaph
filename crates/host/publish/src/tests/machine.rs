//! A machine that puts versions with a key of its own.

use oleaph_crypto::{Algorithm, Principal, SigningKey};
use oleaph_jobs::{Machine, Reach, Trigger, Work};

use super::files::{Wire, build, job, shop};
use super::*;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [seed; 32])
}

/// The publisher of the space `mine`: the machine with the key of seed 1.
pub(super) fn publisher() -> Publisher {
    Publisher::machine(Principal::of(&key(1).verifying_key()), Reach::Live)
}

/// The machine with the key of `seed`, that built the main branch.
fn machine(seed: u8) -> Pass {
    let main = Trigger::Branch("main".to_owned());
    let work = Work::new("shop".to_owned(), main, "72e129e4".to_owned());
    let machine = Machine::new(key(seed), work.unwrap()).unwrap();
    Pass::Machine(Box::new(machine))
}

/// A node that has had enough of the first token it is shown.
struct Weary<W> {
    line: W,
    refused: Mutex<Option<String>>,
    asked: Mutex<Vec<String>>,
}

impl<W: Line> Line for &Weary<W> {
    async fn send(&self, request: Request<Bytes>) -> io::Result<Response<Vec<u8>>> {
        if let Some(token) = request.headers().get(AUTHORIZATION) {
            let token = token.to_str().unwrap().to_owned();
            self.asked.lock().push(token.clone());
            if *self.refused.lock().get_or_insert_with(|| token.clone()) == token {
                let mut response = Response::new(b"the token holds no more".to_vec());
                *response.status_mut() = StatusCode::UNAUTHORIZED;
                return Ok(response);
            }
        }
        self.line.send(request).await
    }
}

#[tokio::test]
async fn a_machine_puts_a_version_by_its_own_key() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let (_folder, built) = build("one", "a", "site");
    let courier = job(&wire, "mine");
    let put = async |right, pass| courier.put(&built, (&shop(), right), pass).await;
    let refused = put(Right::Live.into(), machine(1))
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("bucket"), "{refused}");

    let without = tempfile::TempDir::new().unwrap();
    std::fs::write(without.path().join("app.wasm"), "one").unwrap();
    std::fs::write(without.path().join("app.json"), r#"{"format": 1}"#).unwrap();
    let bare = oleaph_deploy::Built::open(without.path()).unwrap();
    let done = courier
        .put(&bare, (&shop(), Right::Live.into()), machine(1))
        .await;
    assert_eq!(done.unwrap().files.sent, 0);
    assert_eq!(entrance.book.published.lock().len(), 1);
    let shown = entrance.book.published.lock()[0].1.key().cloned();
    assert!(shown.is_some(), "who checks the token is to have the key");

    let other = courier
        .put(&bare, (&shop(), Right::Live.into()), machine(2))
        .await;
    let why = other.unwrap_err().to_string();
    assert!(why.contains("401"), "{why}");
    let more = courier.close(12, machine(1)).await.unwrap_err().to_string();
    assert!(more.contains("403"), "{more}");
    assert_eq!(entrance.book.published.lock().len(), 1);
}

#[tokio::test]
async fn a_machine_signs_another_token_when_one_ran_out() {
    let entrance = entrance();
    let wire = Wire::of(&entrance);
    let weary = Weary {
        line: &wire,
        refused: Mutex::default(),
        asked: Mutex::default(),
    };
    let courier = Courier::over(&weary, "https://db.example", &"mine".parse().unwrap(), ID);
    // The machine may not do that: the node says so once it takes the token.
    let why = courier.close(12, machine(1)).await.unwrap_err().to_string();
    assert!(why.contains("403"), "{why}");
    let asked = weary.asked.lock().clone();
    assert_eq!(asked.len(), 2);
    assert_ne!(asked.first(), asked.last());
}

#[tokio::test]
async fn a_machine_shows_a_key_that_reads() {
    let entrance = entrance();
    let Pass::Machine(machine) = machine(1) else {
        panic!("a machine");
    };
    let token = machine.token(&ask(Right::Live), [1; 16], files::now());
    let sent = async |shown: Option<String>| {
        let mut request =
            Request::post(path("mine", "live")).header(AUTHORIZATION, format!("Bearer {token}"));
        if let Some(shown) = shown {
            request = request.header(KEY, shown);
        }
        let body = Full::new(Bytes::from(version(b"one", 0)));
        entrance.answers(request.body(body).unwrap()).await
    };
    let of = |algorithm| {
        let key = SigningKey::from_seed(algorithm, [1; 32]);
        Some(key.verifying_key().to_string())
    };
    for (shown, says) in [
        (None, "was not shown"),
        (Some("ed".to_owned()), ""),
        (of(Algorithm::Ed25519), "quantum"),
        (of(Algorithm::MlDsa65), "another key"),
    ] {
        let (status, why) = sent(shown).await;
        assert_eq!(status, 401, "{why}");
        assert!(why.contains(says), "{why}");
    }
    let (status, told) = sent(Some(machine.key())).await;
    assert_eq!(status, 200, "{told}");
}

#[test]
fn a_machine_is_told_to_the_log_by_its_principal() {
    let whose = Principal::of(&key(1).verifying_key());
    assert_eq!(format!("{:?}", machine(1)), format!("Machine({whose:?})"));
}
