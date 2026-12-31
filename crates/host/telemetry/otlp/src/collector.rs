//! What takes logs in: the OpenTelemetry Collector, or a service that speaks
//! its protocol.

use std::fmt;
use std::io;
use std::str::FromStr;
use std::time::Duration;

use hyper::body::Bytes;
use hyper::header::{CONTENT_ENCODING, CONTENT_TYPE, HeaderName, HeaderValue, RETRY_AFTER};
use hyper::{HeaderMap, Method, Request, StatusCode, Uri};
use oleaph_fetch::{Answer, Fetcher};
use serde::Deserialize;

use crate::record::{Call, request, zipped};

/// The most bytes of an answer that are read.
const MOST_READ: usize = 64 << 10;
/// The most characters of what a server says that are told.
const MOST_TOLD: usize = 300;

/// The headers that a collector knows its customers by, one on each line of a
/// file: `<name>: <value>`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers(HeaderMap);

/// They are secret.
impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Headers").finish_non_exhaustive()
    }
}

/// Lines that are no headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("each line is `<name>: <value>`, a header that the collector asks for")]
pub struct BadHeaders;

impl FromStr for Headers {
    type Err = BadHeaders;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut headers = HeaderMap::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, value) = line.split_once(':').ok_or(BadHeaders)?;
            let name: HeaderName = name.trim().parse().map_err(|_| BadHeaders)?;
            let mut value: HeaderValue = value.trim().parse().map_err(|_| BadHeaders)?;
            value.set_sensitive(true);
            let _more = headers.append(name, value);
        }
        Ok(Self(headers))
    }
}

/// What a collector made of what it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taken {
    /// It took all of it in.
    All,
    /// It took in all but so many records, for the reason it gives, and would
    /// not take those either if it was asked again.
    Without(u64, String),
}

/// Why a collector took in nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Untaken {
    /// It may take it later: not before the time it tells, if it does.
    #[error("{0}")]
    Later(String, Option<Duration>),
    /// It was too much at once.
    #[error("it takes less at once")]
    TooMuch,
    /// It takes nothing like that, whenever it is asked.
    #[error("{0}")]
    Never(String),
}

/// The part of an answer that tells what was not taken in.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Answered {
    partial_success: Option<Partly>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Partly {
    rejected_log_records: Count,
    error_message: String,
}

/// A number of 64 bits, which the protocol writes as a text or a number.
#[derive(Deserialize)]
#[serde(untagged)]
enum Count {
    Number(u64),
    Text(String),
}

impl Default for Count {
    fn default() -> Self {
        Self::Number(0)
    }
}

impl Count {
    fn get(&self) -> u64 {
        match self {
            Self::Number(count) => *count,
            Self::Text(text) => text.parse().unwrap_or_default(),
        }
    }
}

/// One that is reached over HTTP.
#[derive(Debug)]
pub struct Collector {
    address: Uri,
    headers: Headers,
    fetcher: Fetcher,
}

impl Collector {
    /// The one that takes logs at `address`, and knows whoever sends them by
    /// `headers`.
    ///
    /// # Errors
    ///
    /// When `address` is no URL of HTTP, or no thread can be started.
    pub fn new(address: &str, headers: Headers) -> io::Result<Self> {
        let address: Uri = address.parse().map_err(io::Error::other)?;
        if !matches!(address.scheme_str(), Some("http" | "https")) {
            return Err(io::Error::other(format!("{address} is no URL of HTTP")));
        }
        Ok(Self {
            address,
            headers,
            fetcher: Fetcher::new("logs-sent")?.reading(MOST_READ),
        })
    }

    /// Sends what `calls` logged. It may block for some seconds.
    ///
    /// # Errors
    ///
    /// When the collector took in none of it.
    pub fn send(&self, calls: &[Call]) -> Result<Taken, Untaken> {
        let later = |error: io::Error| Untaken::Later(error.to_string(), None);
        let body = request(calls).and_then(|body| zipped(&body));
        let body = Bytes::from(body.map_err(later)?);
        let answer = self.fetcher.ask(|| {
            let mut request = Request::new(body.clone());
            *request.method_mut() = Method::POST;
            *request.uri_mut() = self.address.clone();
            let headers = request.headers_mut();
            headers.clone_from(&self.headers.0);
            for (name, value) in [
                (CONTENT_TYPE, "application/json"),
                (CONTENT_ENCODING, "gzip"),
            ] {
                let _none = headers.insert(name, HeaderValue::from_static(value));
            }
            Ok(request)
        });
        read(&answer.map_err(later)?)
    }
}

/// What `answer` says. Only what is wrong with the records themselves is a
/// reason to give them up: a key that ran out, or an address that is wrong, may
/// be put right.
fn read(answer: &Answer) -> Result<Taken, Untaken> {
    let status = answer.status();
    if status.is_success() {
        let answered: Answered = serde_json::from_slice(answer.body()).unwrap_or_default();
        let partly = answered.partial_success.unwrap_or_default();
        return Ok(match partly.rejected_log_records.get() {
            0 => Taken::All,
            count => Taken::Without(count, partly.error_message),
        });
    }
    let said = String::from_utf8_lossy(answer.body());
    let said: String = said.trim().chars().take(MOST_TOLD).collect();
    let said = format!("it answered {status}: {said}");
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => Err(Untaken::TooMuch),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Err(Untaken::Never(said)),
        _ => {
            let after = answer.headers().get(RETRY_AFTER);
            let after = after.and_then(|after| after.to_str().ok()?.parse().ok());
            Err(Untaken::Later(said, after.map(Duration::from_secs)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use flate2::read::GzDecoder;
    use hyper::Response;

    use super::{Answer, Collector, Headers, Taken, Untaken, read};
    use crate::record::request;
    use crate::record::tests::call;

    fn answer(status: u16, after: Option<&str>, body: &str) -> Answer {
        let mut answer = Response::builder().status(status);
        if let Some(after) = after {
            answer = answer.header("retry-after", after);
        }
        answer.body(body.as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn what_an_answer_says_decides_what_becomes_of_the_records() {
        let partly = |count: &str| {
            let said = format!(
                r#"{{"partialSuccess":{{"rejectedLogRecords":{count},"errorMessage":"old"}}}}"#
            );
            read(&answer(200, None, &said))
        };
        assert_eq!(partly("0"), Ok(Taken::All));
        let without = Ok(Taken::Without(2, "old".to_owned()));
        assert_eq!((partly("2"), partly("\"2\"")), (without.clone(), without));
        for body in ["", "{}", "ok", r#"{"partialSuccess":{}}"#] {
            assert_eq!(read(&answer(202, None, body)), Ok(Taken::All), "{body}");
        }
        assert_eq!(read(&answer(413, None, "")), Err(Untaken::TooMuch));
        for status in [400, 422] {
            let refused = read(&answer(status, None, "bad"));
            assert!(matches!(refused, Err(Untaken::Never(why)) if why.ends_with(": bad")));
        }
        for status in [401, 403, 404, 429, 500, 503] {
            let refused = read(&answer(status, Some("7"), "no"));
            let after = Some(Duration::from_secs(7));
            assert!(matches!(refused, Err(Untaken::Later(_, told)) if told == after));
        }
        let refused = read(&answer(503, Some("soon"), &"x".repeat(1000)));
        assert!(matches!(refused, Err(Untaken::Later(why, None)) if why.len() < 400));
    }

    #[test]
    fn headers_are_read_from_lines_and_not_shown() {
        let headers: Headers = "# mine\n\nauthorization: Bearer a:b\nx-set: 1\n"
            .parse()
            .unwrap();
        assert_eq!(headers.0["authorization"], "Bearer a:b");
        assert_eq!(headers.0["x-set"], "1");
        assert_eq!(format!("{headers:?}"), "Headers { .. }");
        for bad in ["secret", "a b: c", "a: \u{1}"] {
            assert!(bad.parse::<Headers>().is_err(), "{bad}");
        }
    }

    /// The lines of the head of the one request that comes to `listener`, in
    /// small letters, and its body, once it was answered.
    fn answered(listener: &TcpListener) -> (Vec<String>, Vec<u8>) {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let lines = reader.by_ref().lines().map(Result::unwrap);
        let head: Vec<String> = lines
            .take_while(|line| !line.is_empty())
            .map(|line| line.to_ascii_lowercase())
            .collect();
        let mut lengths = head
            .iter()
            .filter_map(|line| line.strip_prefix("content-length: "));
        let mut body = vec![0; lengths.next().unwrap().parse().unwrap()];
        reader.read_exact(&mut body).unwrap();
        let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        stream.write_all(answer).unwrap();
        (head, body)
    }

    #[test]
    fn a_collector_is_sent_what_was_logged_with_the_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let serving = thread::spawn(move || answered(&listener));
        let headers = "X-Key: k".parse().unwrap();
        let collector = Collector::new(&format!("http://{address}/v1/logs"), headers).unwrap();
        let calls = [call("n1", &["a"])];
        assert_eq!(collector.send(&calls), Ok(Taken::All));
        let (head, body) = serving.join().unwrap();
        for line in [
            "post /v1/logs http/1.1",
            "x-key: k",
            "content-type: application/json",
            "content-encoding: gzip",
        ] {
            assert!(head.iter().any(|told| told == line), "{line}: {head:?}");
        }
        let mut sent = Vec::new();
        let _count = GzDecoder::new(&*body).read_to_end(&mut sent).unwrap();
        assert_eq!(sent, request(&calls).unwrap());
    }

    #[test]
    fn only_what_speaks_http_is_a_collector() {
        for address in ["grpc://host:4317", "host/v1/logs", "a b"] {
            assert!(Collector::new(address, Headers::default()).is_err());
        }
    }
}
