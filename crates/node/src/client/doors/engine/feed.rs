//! Filling an index from the table it follows.

use std::sync::Arc;

use oleaph_follow::{Sink, Source, State, Status, follow};
use oleaph_search::{Document, Id, IndexName};
use oleaph_storage::WriteBatch;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::Indexed;
use super::origins::RECORDS;

/// About how many bytes of documents are written at once: a record of the
/// log holds no more than 64 MiB.
const PART: usize = 8 << 20;

/// The longest document: what puts one over HTTP cannot send a longer one.
const LONGEST: usize = oleaph_search::MOST_BODY;

/// An index that a source is to fill.
#[derive(Debug)]
pub(super) struct Feed {
    index: IndexName,
    source: Arc<Source>,
    told: watch::Sender<Status>,
}

impl Feed {
    /// Has the documents of `index` in `indexed` come from `source`, from
    /// when this is started on.
    pub(super) fn new(indexed: &Indexed, index: IndexName, source: Source) -> Self {
        let (told, status) = watch::channel(Status::default());
        let source = Arc::new(source);
        indexed.follow(index.clone(), (Arc::clone(&source), status));
        Self {
            index,
            source,
            told,
        }
    }

    /// Has `tasks` follow the source into `indexed`, and say how it does.
    pub(super) fn start(self, indexed: Arc<Indexed>, tasks: &mut JoinSet<()>) {
        let Self {
            index,
            source,
            told,
        } = self;
        let _said = tasks.spawn(say(index.clone(), told.subscribe()));
        let _filled = tasks.spawn(async move {
            follow(&source, &Fill { indexed, index }, &told).await;
        });
    }
}

/// Says on the standard output whenever `status` is that something else is
/// done for `index`.
async fn say(index: IndexName, mut status: watch::Receiver<Status>) {
    let mut last = String::new();
    while status.changed().await.is_ok() {
        let line = line(&index, &status.borrow_and_update());
        if line != last {
            // Whoever closed the output does not want to know.
            let _said = tokio::io::stdout().write_all(line.as_bytes()).await;
            last = line;
        }
    }
}

/// What to say of `status`.
fn line(index: &IndexName, status: &Status) -> String {
    match (&status.state, &status.advice) {
        (State::Starting, _) => String::new(),
        (State::Copying, Some(advice)) => format!("{index}: copying; {advice}\n"),
        (State::Copying, None) => format!("{index}: copying\n"),
        (State::Following, _) => format!("{index}: following\n"),
        (State::Failing { error }, _) => format!("{index}: failing: {error}\n"),
        (_, _) => format!("{index}: {status:?}\n"),
    }
}

/// An index as the documents of a source fill it.
struct Fill {
    indexed: Arc<Indexed>,
    index: IndexName,
}

impl Sink for Fill {
    async fn load(&self) -> Result<Option<String>, String> {
        let records = self.indexed.entries(RECORDS).await;
        let mut records = records.map_err(|error| error.to_string())?.into_iter();
        let name = self.index.as_str().as_bytes();
        let record = records.find(|(index, _)| index == name);
        let record = record.map(|(_, record)| String::from_utf8(record));
        record.transpose().map_err(|error| error.to_string())
    }

    async fn save(&self, record: String) -> Result<(), String> {
        // It is an index, if an empty one, once it has a source.
        let _known = self
            .indexed
            .made(&self.index)
            .await
            .map_err(|error| error.to_string())?;
        let batch = WriteBatch::new().put(self.index.as_str(), record);
        let saved = self.indexed.change_in(RECORDS, batch).await;
        saved.map_err(|error| error.to_string())
    }

    async fn stored(&self, ids: Vec<String>) -> Result<Vec<Option<String>>, String> {
        let Ok(known) = self.indexed.index(&self.index) else {
            return Ok(vec![None; ids.len()]);
        };
        let keys: Vec<Vec<u8>> = ids.into_iter().map(String::into_bytes).collect();
        let stored = self.indexed.values(known.space, &keys).await;
        let stored = stored.map_err(|error| error.to_string())?;
        let read = |json: Option<Vec<u8>>| json.and_then(|json| String::from_utf8(json).ok());
        Ok(stored.into_iter().map(read).collect())
    }

    async fn apply(&self, changes: Vec<(String, Option<String>)>) -> Result<u64, String> {
        let known = self.indexed.made(&self.index).await;
        let known = known.map_err(|error| error.to_string())?;
        let mut skipped = 0_u64;
        let mut changes = changes.into_iter().peekable();
        while changes.peek().is_some() {
            let (batch, unfit) = part(&mut changes);
            skipped = skipped.saturating_add(unfit);
            // Whoever searches finds them a little later: the source is not
            // to wait for an index that is slower than it.
            let written = self.indexed.write(known.space, batch).await;
            let _version = written.map_err(|error| error.to_string())?;
        }
        Ok(skipped)
    }

    async fn ids(&self, after: Option<String>) -> Result<Vec<String>, String> {
        let Ok(known) = self.indexed.index(&self.index) else {
            return Ok(Vec::new());
        };
        // The first key after another is the same with a zero after it.
        let start = after.map(|after| [after.as_bytes(), &[0]].concat());
        let mut start = Some(start.unwrap_or_default());
        loop {
            let entries = self.indexed.next(known.space, &mut start).await;
            let Some(entries) = entries.map_err(|error| error.to_string())? else {
                return Ok(Vec::new());
            };
            let ids = entries.into_iter();
            let ids: Vec<String> = ids
                .filter_map(|(id, _)| String::from_utf8(id).ok())
                .collect();
            if !ids.is_empty() {
                return Ok(ids);
            }
        }
    }

    async fn clear(&self) -> Result<(), String> {
        let Ok(known) = self.indexed.index(&self.index) else {
            return Ok(());
        };
        let cleared = self.indexed.clear(known.space).await;
        cleared.map_err(|error| error.to_string())
    }
}

/// As many of `changes` as are written at once, and how many of the
/// documents there cannot be kept, which are removed instead.
fn part(changes: &mut impl Iterator<Item = (String, Option<String>)>) -> (WriteBatch, u64) {
    let (mut batch, mut bytes, mut unfit) = (WriteBatch::new(), 0_usize, 0_u64);
    while bytes < PART
        && let Some((id, document)) = changes.next()
    {
        let is_put = document.is_some();
        let document = document.and_then(|json| fitting(&id, json));
        if is_put && document.is_none() {
            unfit = unfit.saturating_add(1);
        }
        let length = document.as_ref().map_or(0, String::len);
        bytes = bytes.saturating_add(id.len()).saturating_add(length);
        batch = match document {
            Some(json) => batch.put(id, json),
            None => batch.delete(id),
        };
    }
    (batch, unfit)
}

/// `json` if it can be the document called `id`.
fn fitting(id: &str, json: String) -> Option<String> {
    let id: Id = id.parse().ok()?;
    if json.len() > LONGEST {
        return None;
    }
    let document = Document::read(id, json.into_bytes())?;
    Some(document.as_json().to_owned())
}

#[cfg(test)]
mod tests {
    use oleaph_follow::{State, Status};
    use oleaph_search::IndexName;

    use super::{LONGEST, PART, fitting, line, part};

    #[test]
    fn a_line_says_what_is_done() {
        let index: IndexName = "goods".parse().unwrap();
        let mut status = Status::default();
        assert_eq!(line(&index, &status), "");
        status.advice = Some("mind the log".to_owned());
        status.state = State::Copying;
        assert_eq!(line(&index, &status), "goods: copying; mind the log\n");
        status.state = State::Following;
        assert_eq!(line(&index, &status), "goods: following\n");
        status.advice = None;
        status.state = State::Copying;
        assert_eq!(line(&index, &status), "goods: copying\n");
        let error = "gone".to_owned();
        status.state = State::Failing { error };
        assert_eq!(line(&index, &status), "goods: failing: gone\n");
    }

    #[test]
    fn a_part_ends_once_it_is_long_enough() {
        let json = |len: usize| Some(format!("\"{}\"", "x".repeat(len.saturating_sub(2))));
        let half = PART >> 1;
        // Each with an id of one byte.
        for (second, left) in [(half - 1, 1), (half - 2, 0)] {
            let changes = [("a", json(half - 1)), ("b", json(second)), ("c", None)];
            let mut changes = changes
                .map(|(id, document)| (id.to_owned(), document))
                .into_iter();
            assert_eq!(part(&mut changes).1, 0);
            assert_eq!(changes.count(), left);
        }
        // One that cannot be kept is told of, and counts for its id alone.
        let changes = [("a", Some("?".to_owned())), ("b", None), ("c", json(3))];
        let mut changes = changes
            .map(|(id, document)| (id.to_owned(), document))
            .into_iter();
        assert_eq!(part(&mut changes).1, 1);
        assert_eq!(changes.count(), 0);
    }

    #[test]
    fn what_no_document_can_be_does_not_fit() {
        assert_eq!(fitting("a", "{}".to_owned()).as_deref(), Some("{}"));
        assert_eq!(fitting("", "{}".to_owned()), None);
        assert_eq!(fitting("a\n", "{}".to_owned()), None);
        let long = |len: usize| format!("\"{}\"", "x".repeat(len.saturating_sub(2)));
        assert!(fitting("a", long(LONGEST)).is_some());
        assert!(fitting("a", long(LONGEST.saturating_add(1))).is_none());
    }
}
