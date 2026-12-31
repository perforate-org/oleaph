//! Sends calls where they are to go.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_otlp::{Call, Collector, Taken, Untaken, request, zipped};
use oleaph_storage::Deadline;

use crate::args::archival::moment::Moment;
use crate::args::keeping::forwarding::Outlet;
use crate::client::keeping::off;

/// About how many bytes of calls a collector is sent at once, or lie on a line
/// of a file.
const AT_ONCE: u64 = 1 << 20;

/// Calls on their way to one place.
#[derive(Debug, Clone)]
pub(super) struct Batch {
    calls: Arc<[Call]>,
    /// How many of them the place has.
    done: usize,
}

/// Why something is not at its place yet.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Trouble {
    pub why: String,
    /// How long it asks not to be bothered.
    pub after: Option<Duration>,
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self {
            why: error.to_string(),
            after: None,
        }
    }
}

impl Batch {
    pub(super) fn new(calls: Vec<Call>) -> Self {
        Self {
            calls: calls.into(),
            done: 0,
        }
    }

    /// How many calls the place has.
    pub(super) const fn done(&self) -> usize {
        self.done
    }

    /// Those that it has not.
    pub(super) fn into_left(self) -> Vec<Call> {
        self.left().to_vec()
    }

    fn left(&self) -> &[Call] {
        self.calls.get(self.done..).unwrap_or_default()
    }

    /// Sends what is left of them, those of `space`, to `outlet`, and says
    /// what it would not take.
    pub(super) async fn send(
        &mut self,
        outlet: &Outlet,
        space: &str,
    ) -> Result<Vec<String>, Trouble> {
        match outlet {
            Outlet::Collector(collector) => {
                let (mut batch, collector) = (self.clone(), Arc::clone(collector));
                let (done, sent) = off(move || {
                    let sent = batch.hand_to(&collector);
                    (batch.done, sent)
                })
                .await?;
                self.done = done;
                sent
            }
            Outlet::Files(files) => {
                let Some(first) = self.left().first() else {
                    return Ok(Vec::new());
                };
                let (folder, moment) = named(space, first);
                let batch = self.clone();
                let (hash, bytes) = off(move || batch.written()).await??;
                let name = format!("{moment}-{hash}.jsonl.gz");
                files.leave(folder, name, bytes).await?;
                self.done = self.calls.len();
                Ok(Vec::new())
            }
        }
    }

    /// Hands what is left to `collector`, a part after the other: less at once
    /// where it is too much, and none of what it will never take.
    fn hand_to(&mut self, collector: &Collector) -> Result<Vec<String>, Trouble> {
        let (mut at_once, mut told) = (AT_ONCE, Vec::new());
        while let Some(part) = Some(first(self.left(), at_once)).filter(|part| !part.is_empty()) {
            let count = part.len();
            let gone = match collector.send(part) {
                Ok(Taken::Without(records, why)) => {
                    told.push(format!("it refused {records} records: {why}"));
                    count
                }
                Ok(_) => count,
                Err(Untaken::Later(why, after)) => return Err(Trouble { why, after }),
                // Some of them may be what it does not take.
                Err(_) if count > 1 => 0,
                Err(refused) => {
                    told.push(format!("it refused a call: {refused}"));
                    count
                }
            };
            at_once = if gone == 0 {
                size(part).div_euclid(2)
            } else {
                at_once.saturating_mul(2).min(AT_ONCE)
            };
            self.done = self.done.saturating_add(gone);
        }
        Ok(told)
    }

    /// The file of what is left, each line of which a collector would take,
    /// and the first digits of the hash of what is in it.
    fn written(&self) -> io::Result<(String, Vec<u8>)> {
        let (mut text, mut left) = (Vec::new(), self.left());
        while !left.is_empty() {
            let part = first(left, AT_ONCE);
            text.extend(request(part)?);
            text.push(b'\n');
            left = left.get(part.len()..).unwrap_or_default();
        }
        let hash = blake3::hash(&text).to_hex();
        Ok((hash.chars().take(16).collect(), zipped(&text)?))
    }
}

/// About how many bytes `calls` take.
fn size(calls: &[Call]) -> u64 {
    calls.iter().map(Call::size).sum()
}

/// The first of `calls`, no more than `bytes` of them, but one at least.
fn first(calls: &[Call], bytes: u64) -> &[Call] {
    let mut left = bytes;
    let fit = calls.iter().take_while(|call| {
        let fits = call.size() <= left;
        left = left.saturating_sub(call.size());
        fits
    });
    let count = fit.count().max(1).min(calls.len());
    calls.get(..count).unwrap_or_default()
}

/// The folder of a file of calls of `space` that begins with `call`, that of
/// its day, and the time of day, which its name begins with.
fn named(space: &str, call: &Call) -> (String, String) {
    let at = Moment::at(Deadline::from_millis(call.at().millis()));
    let at = format!("{at:.3}").replace(':', "-");
    let (day, time) = at.split_once('T').unwrap_or((&at, ""));
    (format!("{space}/{day}"), time.to_owned())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::Duration;

    use oleaph_keeper::Files;
    use oleaph_logs::{Entry, Lines, Moment, Outcome, Trigger, Work};
    use oleaph_otlp::{Call, Collector, Headers, Origin, request, zipped};
    use oleaph_vault::{Directory, Vault as _};

    use super::{AT_ONCE, Batch, Outlet, Trouble, first, size};

    fn calls(asked: &[&str]) -> Vec<Call> {
        let calls = asked.iter().map(|asked| {
            let work = Work::new([1; 32], Trigger::Http, asked);
            let at = Moment::from_millis(1);
            let entry = Entry::new(at, work, Outcome::Answered(200), Lines::NONE);
            let of = ("games".to_owned(), "shop".to_owned());
            Call::new(Origin::new(of, "n1".to_owned()), (*asked).to_owned(), entry)
        });
        calls.collect()
    }

    /// Reads a request off `reader`, and tells how long its body is.
    fn length(reader: &mut impl std::io::BufRead) -> usize {
        let lines = reader.lines().map(Result::unwrap);
        let lengths = lines
            .take_while(|line| !line.is_empty())
            .filter_map(|line| {
                let line = line.to_ascii_lowercase();
                line.strip_prefix("content-length: ")?.parse::<usize>().ok()
            });
        lengths.sum()
    }

    /// A collector that gives `answers`, each to one request, and the bodies
    /// that it was sent, each before it is answered.
    fn collector(answers: Vec<&'static str>) -> (Outlet, Receiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/logs", listener.local_addr().unwrap());
        let (says, bodies) = channel();
        // Nobody waits for it: it may be asked less often than it answers.
        let _serving = thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut body = vec![0; length(&mut reader)];
                reader.read_exact(&mut body).unwrap();
                says.send(body).unwrap();
                let head = "HTTP/1.1 ";
                let tail = "\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
                stream
                    .write_all([head, answer, tail].concat().as_bytes())
                    .unwrap();
            }
        });
        let collector = Collector::new(&url, Headers::default()).unwrap();
        (Outlet::Collector(Arc::new(collector)), bodies)
    }

    //= docs/apps.md#send-the-logs-elsewhere
    //# A record that a service calls malformed is left out, and it says so.
    #[tokio::test]
    async fn a_call_that_is_refused_holds_up_no_other() {
        // To all, the first, the others, the second, and the third.
        let answers = ["413 X", "200 OK", "400 X", "400 X", "200 OK"];
        let (outlet, bodies) = collector(answers.to_vec());
        let all = calls(&["/a", "/b", "/c"]);
        let mut batch = Batch::new(all.clone());
        let told = batch.send(&outlet, "games").await.unwrap();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(batch.done(), 3);
        let sent_there: Vec<_> = bodies.try_iter().collect();
        let sent = |calls: &[Call]| zipped(&request(calls).unwrap()).unwrap();
        let parts = [0..3, 0..1, 1..3, 1..2, 2..3];
        assert_eq!(sent_there, parts.map(|part| sent(&all[part])));
    }

    #[tokio::test]
    async fn what_is_not_taken_yet_is_left() {
        let (outlet, bodies) = collector(vec!["401 X", "200 OK"]);
        let mut batch = Batch::new(calls(&["/a"]));
        let Err(Trouble { why, after: None }) = batch.send(&outlet, "games").await else {
            panic!("it is no customer");
        };
        assert!(why.contains("401"), "{why}");
        assert_eq!(batch.done(), 0);
        assert_eq!(batch.send(&outlet, "games").await, Ok(Vec::new()));
        assert_eq!(batch.done(), 1);
        assert_eq!(bodies.try_iter().count(), 2);
    }

    //= docs/apps.md#send-the-logs-elsewhere
    //# `<space>/<day>/<time>-<hash>.jsonl.gz`
    #[tokio::test]
    async fn files_lie_in_the_folder_of_their_day() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Directory::new(dir.path().to_owned()));
        let files = Files::new("here".parse().unwrap(), Arc::<Directory>::clone(&vault))
            .every(Duration::ZERO);
        let all = calls(&["/a", "/b"]);
        let mut batch = Batch::new(all.clone());
        for _ in 0..2 {
            let sent = batch.send(&Outlet::Files(files.clone()), "games").await;
            assert_eq!(sent, Ok(Vec::new()));
            assert_eq!(batch.done(), 2);
        }
        let names = vault.names("games/1970-01-01").unwrap();
        let [name] = names.as_slice() else {
            panic!("{names:?}");
        };
        assert!(name.starts_with("00-00-00.001Z-"), "{name}");
        assert!(name.ends_with(".jsonl.gz"), "{name}");
        let line = [request(&all).unwrap(), b"\n".to_vec()].concat();
        let there = vault.get("games/1970-01-01", name).unwrap();
        assert_eq!(there, Some(zipped(&line).unwrap()));
    }

    #[test]
    fn a_part_is_no_more_than_fits_but_one() {
        let all = calls(&["/a", "/b", "/c"]);
        let one = size(&all[..1]);
        for (bytes, count) in [
            (0, 1),
            (one, 1),
            (2 * one, 2),
            (3 * one - 1, 2),
            (AT_ONCE, 3),
        ] {
            assert_eq!(first(&all, bytes).len(), count, "{bytes}");
        }
        assert!(first(&[], 5).is_empty());
    }
}
