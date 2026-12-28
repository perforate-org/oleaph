//! What a shard's apps sent that has a leaf until it is answered: messages
//! for the shards of their keys, and mails for the daemons of the space.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{
    Call, DaemonName, Dispatch, FieldedState, KvStateOn, Mail, Medium, OutcallId, Sent, Version,
};

use super::{Labels, message_content, sent_label};

/// What the label of a mail starts with: it lies before those of the keys,
/// whose span may have no end.
const MAIL: u8 = b'd';

/// How many mails a proof shows at most.
const MOST: usize = 256;

/// How many bytes of mails fill a proof: it shows no more after them.
const FILLS: usize = 256 << 10;

/// The outcalls that have a leaf.
#[derive(Debug, Clone, Default)]
pub(super) struct Outgoing {
    leaves: BTreeMap<OutcallId, Leaf>,
    /// The labels of the mails among them.
    mails: BTreeSet<Vec<u8>>,
}

/// Which leaf an outcall has.
#[derive(Debug, Clone)]
enum Leaf {
    Message,
    Mail(DaemonName),
}

impl Leaf {
    fn label(&self, id: OutcallId) -> Vec<u8> {
        match self {
            Self::Message => sent_label(id),
            Self::Mail(daemon) => mail_label(daemon, id),
        }
    }
}

impl Outgoing {
    /// Follows what the apps of `kv` sent and await answers to: `sets` the
    /// leaf of each that it did not know to its content, and that of each
    /// answered since to none. What an app asked for never changes.
    pub(super) fn follow<M: Medium>(
        &mut self,
        kv: &KvStateOn<M>,
        mut sets: impl FnMut(Vec<u8>, Option<Vec<u8>>),
    ) {
        let mut answered = mem::take(&mut self.leaves);
        for (id, sent) in kv.outbox() {
            if let Some(leaf) = answered.remove(&id) {
                let _none = self.leaves.insert(id, leaf);
            } else if let Some((leaf, content)) = new(sent) {
                sets(self.know(id, leaf), Some(content));
            }
        }
        for (id, leaf) in answered {
            let label = leaf.label(id);
            let _was = self.mails.remove(&label);
            sets(label, None);
        }
    }

    /// Knows that the outcall `id` has `leaf`, whose label it gives.
    fn know(&mut self, id: OutcallId, leaf: Leaf) -> Vec<u8> {
        let label = leaf.label(id);
        if matches!(leaf, Leaf::Mail(_)) {
            let _new = self.mails.insert(label.clone());
        }
        let _none = self.leaves.insert(id, leaf);
        label
    }

    /// The labels of the first mails to `daemon` past `after` that `kv` had
    /// at version `then`, as many as a proof shows, and the last of them if
    /// there are more.
    pub(super) fn first(
        &self,
        kv: &FieldedState,
        (daemon, after): (&DaemonName, Option<OutcallId>),
        then: Version,
    ) -> (Labels, Option<OutcallId>) {
        let all = mail_labels(daemon, after, None);
        let ids = self.mails.range(all).filter_map(|label| mail_of(label));
        let mut ids = ids.take_while(|id| id.parts().0 <= then).peekable();
        let (mut count, mut bytes) = (0_usize, 0_usize);
        while let Some(id) = ids.next() {
            let sent = kv.awaited(id).and_then(|sent| sent.outcall().mail());
            count = count.saturating_add(1);
            bytes = bytes.saturating_add(sent.map_or(0, Mail::size));
            if (count >= MOST || bytes >= FILLS) && ids.peek().is_some() {
                return (mail_labels(daemon, after, Some(id)), Some(id));
            }
        }
        (mail_labels(daemon, after, None), None)
    }
}

/// The leaf of `sent`, which has none yet, and its content: none for what no
/// other shard and no daemon is to know of.
fn new(sent: &Sent) -> Option<(Leaf, Vec<u8>)> {
    if let Some(mail) = sent.outcall().mail() {
        return Some((Leaf::Mail(mail.daemon().clone()), mail_content(sent)?));
    }
    message_content(sent).map(|content| (Leaf::Message, content))
}

/// The content of the leaf of a mail.
fn mail_content(sent: &Sent) -> Option<Vec<u8>> {
    let home = Call::awaited_at(sent);
    let mut content = Vec::new();
    let dispatch = sent.outcall().mail()?.dispatch(home)?;
    // A mail that did not encode could not have been sent.
    dispatch.encode(&mut content).ok()?;
    Some(content)
}

/// What the leaf labelled `label`, a mail's, holds, if `kv` awaits an answer
/// to it still.
pub(super) fn mail_in(kv: &FieldedState, label: &[u8]) -> Option<Vec<u8>> {
    mail_content(kv.awaited(mail_of(label)?)?)
}

/// What the labels of all mails to `daemon` start with, but for the last byte,
/// which parts them from those to daemons with longer names.
fn addressed(daemon: &DaemonName) -> Vec<u8> {
    [&[MAIL], daemon.to_string().as_bytes()].concat()
}

/// The label of the mail to `daemon` sent as `id`.
fn mail_label(daemon: &DaemonName, id: OutcallId) -> Vec<u8> {
    let (at, index) = id.parts();
    let (at, index) = (at.get().to_be_bytes(), index.to_be_bytes());
    [&addressed(daemon)[..], &[0], &at, &index].concat()
}

/// The mail that `label` is of.
fn mail_of(label: &[u8]) -> Option<OutcallId> {
    let (rest, index) = label.split_last_chunk()?;
    let (_, at) = rest.split_last_chunk()?;
    let at = Version::new(u64::from_be_bytes(*at));
    Some(OutcallId::new(at, u32::from_be_bytes(*index)))
}

/// The labels of the mails to `daemon` past `after`, or of all, up to the mail
/// `through`, or to the last.
fn mail_labels(
    daemon: &DaemonName,
    after: Option<OutcallId>,
    through: Option<OutcallId>,
) -> Labels {
    let end = |byte| [&addressed(daemon)[..], &[byte]].concat();
    (
        after.map_or_else(
            || Bound::Included(end(0)),
            |after| Bound::Excluded(mail_label(daemon, after)),
        ),
        through.map_or_else(
            || Bound::Excluded(end(1)),
            |through| Bound::Included(mail_label(daemon, through)),
        ),
    )
}

/// The labels that a proof of the mails to `daemon` past `after` shows, which
/// says that it ends `through` one, if it does.
pub(super) fn shown_labels(
    (daemon, after): (&DaemonName, Option<OutcallId>),
    through: Option<OutcallId>,
) -> Option<Labels> {
    let goes_on = through.is_none_or(|through| after.is_none_or(|after| after < through));
    goes_on.then(|| mail_labels(daemon, after, through))
}

/// The mail that the leaf labelled `label` holds as `content`.
pub(super) fn read_mail(
    label: &[u8],
    content: &[u8],
) -> Result<(OutcallId, Dispatch), DecodeError> {
    let id = mail_of(label).ok_or(DecodeError::Invalid)?;
    let mut reader = Reader::new(content);
    let mail = Dispatch::decode(&mut reader)?;
    reader.finish().map(|()| (id, mail))
}
