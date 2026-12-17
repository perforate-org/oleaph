use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::judged as judge_flat;
use crate::{
    CANDIDATES, Endpoint, FINAL, Judged, Misjudged, PER_REQUEST, Passage, READ_CHARS, state,
};

/// How a fake judge answers a request's body.
type Answering = Arc<dyn Fn(&Value) -> (StatusCode, String) + Send + Sync>;

/// A judge at a local address that answers as `answering` says, and the
/// bodies it was sent.
async fn fake(answering: Answering) -> (Endpoint, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&sent);
    let _served = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (answering, kept) = (Arc::clone(&answering), Arc::clone(&kept));
            let service = service_fn(move |request: Request<Incoming>| {
                answer(request, Arc::clone(&answering), Arc::clone(&kept))
            });
            let _connection = tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    let endpoint = Endpoint::new(addr, "clef".to_owned(), Duration::from_secs(5));
    (endpoint, sent)
}

/// The fake judge's answer to `request`, kept in `kept`.
async fn answer(
    request: Request<Incoming>,
    answering: Answering,
    kept: Arc<Mutex<Vec<String>>>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let raw = String::from_utf8(bytes.to_vec()).unwrap();
    let (status, answer) = answering(&serde_json::from_str(&raw).unwrap());
    kept.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(raw);
    let mut response = Response::new(Full::new(Bytes::from(answer)));
    *response.status_mut() = status;
    Ok(response)
}

/// The number in a passage line `[n] .. #score`: how likely the fake
/// judge finds it answers.
fn score_of(line: &str) -> f64 {
    line.rsplit('#')
        .next()
        .and_then(|score| score.trim().parse().ok())
        .unwrap_or(0.0)
}

/// The passage lines of a request's state.
fn lines(body: &Value) -> Vec<String> {
    let state = body["state"].as_str().unwrap();
    let (_, passages) = state.split_once("Passages:\n").unwrap();
    passages.lines().map(str::to_owned).collect()
}

/// A judge that finds each passage as likely to answer as the number it
/// ends with says, and in the final choice prefers the one ending in
/// `favourite`.
fn reading(favourite: &'static str) -> Answering {
    Arc::new(move |body: &Value| {
        let lines = lines(body);
        let questions = body["questions"].as_object().unwrap();
        let answers = if questions.contains_key("best") {
            let probabilities: serde_json::Map<String, Value> = (1_usize..)
                .zip(&lines)
                .map(|(key, line)| (key.to_string(), json!(liked(line, favourite))))
                .collect();
            json!({ "best": { "probabilities": probabilities } })
        } else {
            let answers: serde_json::Map<String, Value> = (1_usize..)
                .zip(&lines)
                .map(|(key, line)| (format!("c{key}"), json!({ "noul": score_of(line) })))
                .collect();
            Value::Object(answers)
        };
        (StatusCode::OK, json!({ "answers": answers }).to_string())
    })
}

/// How likely the fake judge finds `line` the best: most if it ends in
/// `favourite`.
fn liked(line: &str, favourite: &str) -> f64 {
    if line.ends_with(favourite) {
        0.9
    } else {
        0.005
    }
}

/// Passage texts that end in their likelihood of answering.
fn texts(scores: &[f64]) -> Vec<String> {
    scores
        .iter()
        .map(|score| format!("text #{score}"))
        .collect()
}

/// The bodies a fake judge was sent, as JSON.
fn parsed(raw: &[String]) -> Vec<Value> {
    raw.iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect()
}

/// Whether `body` holds each of `parts`, in their order.
fn written_in_order(body: &str, parts: &[String]) -> bool {
    let places: Vec<Option<usize>> = parts.iter().map(|part| body.find(part.as_str())).collect();
    places.iter().all(Option::is_some) && places.windows(2).all(|pair| pair[0] < pair[1])
}

/// Which passages `judged` puts in which order.
fn places(judged: &[Judged]) -> Vec<usize> {
    judged.iter().map(|judged| judged.place).collect()
}

fn passages(texts: &[String]) -> Vec<Passage<'_>> {
    texts.iter().map(|text| Passage::new(None, text)).collect()
}

#[tokio::test]
async fn the_judge_orders_by_likelihood_then_by_its_final_choice() {
    let (judge, sent) = fake(reading("#0.3")).await;
    let texts = texts(&[0.2, 0.9, 0.3, 0.5]);
    let order = places(&judge_flat(&judge, "tea?", &passages(&texts)).await.unwrap());
    // By likelihood 1, 3, 2, 0; the final choice then puts 2 first.
    assert_eq!(order, [2, 1, 3, 0]);
    let sent = parsed(&sent.lock().unwrap());
    assert_eq!(sent.len(), 2, "one request to judge, one to choose");
    assert_eq!(sent[0]["model"], "clef");
    assert_eq!(
        sent[0]["questions"]["c3"],
        json!({ "type": "noul",
                "instructions": "Does passage [3] contain information that answers the user's question?" })
    );
    assert_eq!(
        sent[1]["questions"]["best"],
        json!({ "type": "choice", "instructions": "Which passage best answers the user's question?",
                "criteria": { "1": null, "2": null, "3": null, "4": null } })
    );
    assert!(
        sent[1]["state"]
            .as_str()
            .unwrap()
            .ends_with("[1] text #0.9\n[2] text #0.5\n[3] text #0.3\n[4] text #0.2"),
        "the final choice reads them as judged: {}",
        sent[1]["state"]
    );
}

#[tokio::test]
async fn the_judge_reads_the_best_candidates_in_requests_of_a_few() {
    let (judge, kept) = fake(reading("none")).await;
    let scores: Vec<f64> = (0..60).map(|n| f64::from(n) / 100.0).collect();
    let texts = texts(&scores);
    let order = places(&judge_flat(&judge, "tea?", &passages(&texts)).await.unwrap());
    // The first 50 by likelihood, highest first; the rest as they came.
    let judged: Vec<usize> = (0..CANDIDATES).rev().collect();
    let rest: Vec<usize> = (CANDIDATES..60).collect();
    let head = &order[..FINAL];
    let mut head_sorted = head.to_vec();
    head_sorted.sort_unstable();
    let mut expected_head: Vec<usize> = judged[..FINAL].to_vec();
    expected_head.sort_unstable();
    assert_eq!(
        head_sorted, expected_head,
        "the final choice orders the best"
    );
    assert_eq!(&order[FINAL..CANDIDATES], &judged[FINAL..]);
    assert_eq!(&order[CANDIDATES..], rest);
    let raw = kept.lock().unwrap().clone();
    let sent = parsed(&raw);
    let sizes: Vec<usize> = sent
        .iter()
        .map(|body| body["questions"].as_object().unwrap().len())
        .collect();
    assert_eq!(
        sizes,
        [PER_REQUEST, PER_REQUEST, 1],
        "two of 25, then the choice"
    );
    // Written in the order glev writes them, not sorted.
    let ids: Vec<String> = (1..=PER_REQUEST).map(|n| format!(r#""c{n}":"#)).collect();
    let options: Vec<String> = (1..=FINAL).map(|n| format!(r#""{n}":null"#)).collect();
    assert!(written_in_order(&raw[0], &ids), "{}", raw[0]);
    assert!(written_in_order(&raw[2], &options), "{}", raw[2]);
    assert_eq!(sent[0]["questions"].as_object().unwrap().len(), PER_REQUEST);
    assert!(
        sent[1]["state"]
            .as_str()
            .unwrap()
            .contains("[1] text #0.25")
    );
}

#[tokio::test]
async fn one_passage_needs_no_choice_and_none_no_request() {
    let (judge, sent) = fake(reading("none")).await;
    let one = texts(&[0.4]);
    assert_eq!(
        places(&judge_flat(&judge, "tea?", &passages(&one)).await.unwrap()),
        [0]
    );
    assert_eq!(judge_flat(&judge, "tea?", &[]).await.unwrap(), []);
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn a_passage_is_read_cut_after_its_title() {
    let long = "x".repeat(READ_CHARS + 5);
    let passages = [
        Passage::new(Some("Tea"), "green"),
        Passage::new(None, &long),
    ];
    assert_eq!(
        state("how?", &passages),
        format!(
            "User question: how?\n\nPassages:\n[1] (Tea) green\n[2] {}",
            "x".repeat(READ_CHARS)
        )
    );
}

#[tokio::test]
async fn an_answer_that_is_not_one_fails() {
    let texts = texts(&[0.2, 0.9]);
    let cases: [(StatusCode, &str); 6] = [
        (StatusCode::INTERNAL_SERVER_ERROR, "{}"),
        (StatusCode::OK, "not json"),
        (StatusCode::OK, r#"{"no":"answers"}"#),
        (StatusCode::OK, r#"{"answers":{"c1":{"noul":0.5}}}"#),
        (
            StatusCode::OK,
            r#"{"answers":{"c1":{"noul":0.5},"c2":{"noul":1.5}}}"#,
        ),
        (
            StatusCode::OK,
            r#"{"answers":{"c1":{"noul":0.5},"c2":{"noul":"high"}}}"#,
        ),
    ];
    for (status, answer) in cases {
        let (judge, _) = fake(Arc::new(move |_: &Value| (status, answer.to_owned()))).await;
        let judged = judge_flat(&judge, "tea?", &passages(&texts)).await;
        assert!(judged.is_err(), "{status} {answer}: {judged:?}");
    }
    let (judge, _) = fake(Arc::new(|body: &Value| {
        let answer = if body["questions"].get("best").is_some() {
            r#"{"answers":{"best":{"probabilities":{"1":0.5}}}}"#
        } else {
            r#"{"answers":{"c1":{"noul":0.5},"c2":{"noul":0.1}}}"#
        };
        (StatusCode::OK, answer.to_owned())
    }))
    .await;
    assert!(matches!(
        judge_flat(&judge, "tea?", &passages(&texts)).await,
        Err(Misjudged::Malformed(_))
    ));
}

#[tokio::test]
async fn a_judge_that_is_not_there_or_too_slow_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let texts = texts(&[0.2, 0.9]);
    let gone = Endpoint::new(addr, "clef".to_owned(), Duration::from_secs(5));
    assert!(matches!(
        judge_flat(&gone, "tea?", &passages(&texts)).await,
        Err(Misjudged::Unreached(_))
    ));
    // A listener that never answers.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow = Endpoint::new(
        silent.local_addr().unwrap(),
        "clef".to_owned(),
        Duration::from_millis(100),
    );
    assert!(matches!(
        judge_flat(&slow, "tea?", &passages(&texts)).await,
        Err(Misjudged::TimedOut)
    ));
}

#[tokio::test]
async fn scores_order_as_the_judge_did() {
    let (judge, _) = fake(reading("#0.3")).await;
    let texts = texts(&[0.2, 0.9, 0.3]);
    let judged = judge_flat(&judge, "tea?", &passages(&texts)).await.unwrap();
    let scores: Vec<u32> = judged.iter().map(|judged| judged.score).collect();
    // The choice's favourite at 1 + 0.9, the others at 1 + 0.005.
    assert_eq!(scores, [31_876_710, 16_861_102, 16_861_102]);
}

#[tokio::test]
async fn past_the_choice_passages_score_how_likely_they_answer() {
    let (judge, _) = fake(reading("#0.3")).await;
    let halves: Vec<f64> = (0..55).map(|_| 0.5).collect();
    let texts = texts(&halves);
    let judged = judge_flat(&judge, "tea?", &passages(&texts)).await.unwrap();
    assert_eq!(
        judged[FINAL].score,
        1 << 23,
        "read but not chosen: its likelihood"
    );
    assert_eq!(judged[CANDIDATES].score, 0, "not read");
}
