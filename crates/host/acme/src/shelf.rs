//! What an issuer keeps, by what it is.

use std::io;
use std::time::SystemTime;

use tokio::time::sleep;

use crate::pem::Pem;
use crate::records::{Next, Records};
use crate::turn::{PROLONG_EVERY, Turn, Wanted};

/// The record of the account at the authority.
const ACCOUNT: &str = "account.json";
/// What the record of a certificate ends with, after its name.
const CERTIFICATE: &str = ".pem";

/// The records of what one authority made, as one of the issuers that share
/// them sees them.
pub(crate) struct Shelf {
    records: Box<dyn Records>,
    /// Tells it from the others.
    me: u64,
}

/// The record of the certificate of `name`.
fn certificate(name: &str) -> String {
    format!("{name}{CERTIFICATE}")
}

/// That of what the authority is shown there.
fn proof(name: &str) -> String {
    format!("{name}.proof")
}

/// That of whose turn it is to have one made.
fn turn(name: &str) -> String {
    format!("{name}.turn")
}

impl Shelf {
    pub(crate) fn of(records: impl Records) -> Self {
        Self {
            records: Box::new(records),
            me: rand::random(),
        }
    }

    /// What it keeps of the account, if there is one.
    pub(crate) async fn account(&self) -> io::Result<Option<Vec<u8>>> {
        self.records.read(ACCOUNT).await
    }

    /// Keeps `account`, unless there is one: the one that is kept then.
    pub(crate) async fn keep_account(&self, account: Vec<u8>) -> io::Result<Vec<u8>> {
        let mut kept = Vec::new();
        let mut first = |found: Option<&[u8]>| {
            kept = found.unwrap_or(&account).to_vec();
            found.map_or_else(|| Next::Put(account.clone()), |_| Next::Keep)
        };
        self.records.change(ACCOUNT, &mut first).await?;
        Ok(kept)
    }

    /// The names it keeps certificates of.
    pub(crate) async fn names(&self) -> io::Result<Vec<String>> {
        let records = self.records.names().await?;
        let of = |record: &String| Some(record.strip_suffix(CERTIFICATE)?.to_owned());
        Ok(records.iter().filter_map(of).collect())
    }

    /// The certificate of `name`, if it keeps one that can be read.
    pub(crate) async fn certificate(&self, name: &str) -> io::Result<Option<Pem>> {
        let kept = self.records.read(&certificate(name)).await?;
        Ok(kept
            .and_then(|pem| String::from_utf8(pem).ok())
            .map(Pem::new))
    }

    /// Keeps `made` for `name`, in place of the one before.
    pub(crate) async fn keep(&self, name: &str, made: &Pem) -> io::Result<()> {
        self.put(&certificate(name), made.as_bytes()).await
    }

    /// Keeps `over` for `name` no more. One that came in its place stays.
    pub(crate) async fn forget(&self, name: &str, over: &Pem) -> io::Result<()> {
        let mut forget = |found: Option<&[u8]>| match found {
            Some(found) if found == over.as_bytes() => Next::Delete,
            _ => Next::Keep,
        };
        self.records.change(&certificate(name), &mut forget).await
    }

    /// Has every issuer show the authority `digest` that looks who runs
    /// `name`, until the turn at it ends.
    pub(crate) async fn prove(&self, name: &str, digest: &[u8]) -> io::Result<()> {
        self.put(&proof(name), digest).await
    }

    /// What the authority is to be shown there now.
    pub(crate) async fn proof(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.records.read(&proof(name)).await
    }

    /// Asks for a turn to have the certificate of `name` made. Whoever has it
    /// [holds](Shelf::hold) on to it, and [ends](Shelf::end) it.
    pub(crate) async fn want(&self, name: &str) -> io::Result<Wanted> {
        let mut came = Wanted::Others;
        let mut take = |last: Option<&[u8]>| {
            came = Turn::after(last.and_then(Turn::read), self.me, SystemTime::now());
            match came {
                Wanted::Had(turn) => Next::Put(turn.said()),
                Wanted::Others | Wanted::Refused => Next::Keep,
            }
        };
        self.records.change(&turn(name), &mut take).await?;
        Ok(came)
    }

    /// Holds on to `held`, a turn at `name`, for good.
    pub(crate) async fn hold(&self, name: &str, held: Turn) {
        loop {
            sleep(PROLONG_EVERY).await;
            let held = held.prolonged(SystemTime::now());
            // Where that fails now and then, it is still held.
            drop(self.leave(name, held, Next::Put(held.said())).await);
        }
    }

    /// Ends `held`, a turn at `name`: the authority made a certificate, or
    /// what is `left` of the turn says that it refused.
    pub(crate) async fn end(&self, name: &str, held: Turn, left: Option<Turn>) -> io::Result<()> {
        let mut forget = |_: Option<&[u8]>| Next::Delete;
        self.records.change(&proof(name), &mut forget).await?;
        let left = left.map_or(Next::Delete, |left| Next::Put(left.said()));
        self.leave(name, held, left).await
    }

    /// Has `next` become of the record of `held`, a turn at `name`, unless it
    /// is another's by now.
    async fn leave(&self, name: &str, held: Turn, next: Next) -> io::Result<()> {
        let mut leave = |last: Option<&[u8]>| match last.and_then(Turn::read) {
            Some(last) if last.is_of(held) => next.clone(),
            _ => Next::Keep,
        };
        self.records.change(&turn(name), &mut leave).await
    }

    /// Has the record `name` say `said`.
    async fn put(&self, name: &str, said: &[u8]) -> io::Result<()> {
        let mut put = |_: Option<&[u8]>| Next::Put(said.to_vec());
        self.records.change(name, &mut put).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::Shelf;
    use crate::pem::Pem;
    use crate::records::Files;
    use crate::turn::{Turn, Wanted};

    #[tokio::test]
    async fn what_is_kept_is_of_one_name_and_goes_with_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let [shelf, other] = [(); 2].map(|()| Shelf::of(Files::at(dir.path().into()).unwrap()));
        for name in ["a.example", "b.example"] {
            shelf.prove(name, name.as_bytes()).await.unwrap();
        }
        let proof = shelf.proof("a.example").await.unwrap();
        assert_eq!(proof.as_deref(), Some(b"a.example".as_slice()));

        // Another came in place of the one that ran out.
        let [over, made] = ["1", "2"].map(|pem| Pem::new(pem.to_owned()));
        shelf.keep("a.example", &made).await.unwrap();
        shelf.forget("a.example", &over).await.unwrap();
        assert!(shelf.certificate("a.example").await.unwrap() == Some(made));

        let had = shelf.want("a.example").await.unwrap();
        assert!(matches!(had, Wanted::Had(_)));
        let beside = other.want("b.example").await.unwrap();
        assert!(matches!(beside, Wanted::Had(_)), "of another name");
        // One that lost its turn leaves that of whoever has it.
        let Wanted::Had(lost) = Turn::after(None, 0, SystemTime::UNIX_EPOCH) else {
            panic!("nobody had it");
        };
        other.end("a.example", lost, None).await.unwrap();
        assert_eq!(other.want("a.example").await.unwrap(), Wanted::Others);
    }
}
