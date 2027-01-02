//! What a node announces of itself to the meta shard: where it serves
//! Redis clients, whether it runs a judge, and which images its replicas
//! have on its disk. Each node [`announce`]s them with its heartbeat. The
//! [`Absence`] of a node, others announce.
//!
//! It records a node that runs a judge under `judge/<node u64 BE>`, with
//! the SHA-256 of the judge's model file as the value, so that a client
//! can send a judged search's best passages to one of them, wherever the
//! space's shards are. The record is written when the node runs a
//! judge and removed when it does not.
//!
//! What it records of a node that serves Redis clients, a [`Gateway`], is in
//! the gateways module, of one that keeps pieces of chunks, a [`Keeper`],
//! is in the keepers module, and of the images, each an [`ImageReport`], in
//! the image module, and of the release it runs, in the levels module.
//!
//! [`announce`]: crate::announce

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::nodes::absence::Absence;
use crate::nodes::gateways::Gateway;
use crate::nodes::image::ImageReport;
use crate::nodes::keepers::{self, Keeper};
use crate::nodes::levels::Known;

/// A record of a node in the meta shard, or its removal.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Announcement {
    /// The node serves Redis clients, as the gateway says.
    Gateway(Gateway),
    /// The node runs a judge.
    Judge(JudgeNode),
    /// The node runs no judge.
    NoJudge(NodeId),
    /// The node keeps pieces of chunks.
    Keeper(Keeper),
    /// The node keeps no pieces of chunks, or is to keep none any more.
    NoKeeper(NodeId),
    /// The node is to hold no replicas.
    Away(Absence),
    /// The node is no longer away as it was.
    Back(Absence),
    /// The node has this image of a shard on its disk.
    Image(ImageReport),
    /// The node runs a release.
    Release(Known),
}

/// The tags of each kind.
const GATEWAY: u8 = 0;
const JUDGE: u8 = 1;
const NO_JUDGE: u8 = 2;
const KEEPER: u8 = 3;
const NO_KEEPER: u8 = 4;
const AWAY: u8 = 5;
const BACK: u8 = 6;
const IMAGE: u8 = 7;
const RELEASE: u8 = 8;

impl Announcement {
    /// The key of its record.
    pub(crate) fn key(&self) -> Vec<u8> {
        match self {
            Self::Gateway(gateway) => gateway.key(),
            Self::Judge(judge) => judge_key(judge.node()),
            Self::NoJudge(node) => judge_key(*node),
            Self::Keeper(keeper) => keepers::key(keeper.node()),
            Self::NoKeeper(node) => keepers::key(*node),
            Self::Away(absence) | Self::Back(absence) => absence.key(),
            Self::Image(image) => image.key(),
            Self::Release(known) => known.key(),
        }
    }

    /// The value its record holds, or `None` when it removes the record.
    pub(crate) fn value(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(match self {
            Self::Gateway(gateway) => Some(gateway.value()?),
            Self::Judge(judge) => Some(judge.value()),
            Self::Keeper(keeper) => Some(keeper.value()?),
            Self::Away(absence) => Some(absence.value()),
            Self::Image(image) => Some(image.value()?),
            Self::Release(known) => Some(known.value()),
            Self::NoJudge(_) | Self::NoKeeper(_) | Self::Back(_) => None,
        })
    }

    /// Whether the meta shard records it so already, where its record holds
    /// `value`.
    pub(crate) fn is_told_by(&self, value: Option<&[u8]>) -> io::Result<bool> {
        if let (Self::Release(known), Some(value)) = (self, value) {
            return Ok(known.is_told_by(value));
        }
        Ok(self.value()?.as_deref() == value)
    }

    /// Writes it as `tag u8` and what it announces.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Gateway(gateway) => {
                out.push(GATEWAY);
                gateway.encode(out)?;
            }
            Self::Judge(judge) => {
                out.push(JUDGE);
                judge.encode(out);
            }
            Self::NoJudge(node) => {
                out.push(NO_JUDGE);
                out.extend_from_slice(&node.get().to_le_bytes());
            }
            Self::Keeper(keeper) => {
                out.push(KEEPER);
                keeper.encode(out)?;
            }
            Self::NoKeeper(node) => {
                out.push(NO_KEEPER);
                out.extend_from_slice(&node.get().to_le_bytes());
            }
            Self::Away(absence) => {
                out.push(AWAY);
                absence.encode(out);
            }
            Self::Back(absence) => {
                out.push(BACK);
                absence.encode(out);
            }
            Self::Image(image) => {
                out.push(IMAGE);
                image.encode(out)?;
            }
            Self::Release(known) => {
                out.push(RELEASE);
                known.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Announcement::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            GATEWAY => Self::Gateway(Gateway::decode(reader)?),
            JUDGE => Self::Judge(JudgeNode::decode(reader)?),
            NO_JUDGE => Self::NoJudge(NodeId::new(reader.read()?)),
            KEEPER => Self::Keeper(Keeper::decode(reader)?),
            NO_KEEPER => Self::NoKeeper(NodeId::new(reader.read()?)),
            AWAY => Self::Away(Absence::decode(reader)?),
            BACK => Self::Back(Absence::decode(reader)?),
            IMAGE => Self::Image(ImageReport::decode(reader)?),
            RELEASE => Self::Release(Known::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The prefix of every judge's key.
pub(crate) const JUDGES: &[u8] = b"judge/";
/// The first key after every judge's.
pub(crate) const JUDGES_END: &[u8] = b"judge0";

/// The SHA-256 of a judge's model file, which names the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Model([u8; 32]);

impl Model {
    /// The model whose file's SHA-256 is `digest`.
    #[must_use]
    pub const fn new(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    /// The SHA-256.
    #[must_use]
    pub const fn digest(&self) -> &[u8; 32] {
        &self.0
    }
}

/// A node that runs a judge, and its model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JudgeNode {
    node: NodeId,
    model: Model,
}

impl JudgeNode {
    /// `node` runs a judge of `model`.
    #[must_use]
    pub const fn new(node: NodeId, model: Model) -> Self {
        Self { node, model }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Its model.
    #[must_use]
    pub const fn model(&self) -> Model {
        self.model
    }

    /// The value of its record: the model's SHA-256.
    pub(crate) fn value(&self) -> Vec<u8> {
        self.model.0.to_vec()
    }

    /// The judge the record `key`, `value` holds.
    pub(crate) fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(JUDGES).ok_or(DecodeError::Invalid)?;
        let id: [u8; 8] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(value);
        let model = Model(reader.read()?);
        reader.finish()?;
        Ok(Self::new(NodeId::new(u64::from_be_bytes(id)), model))
    }

    /// Writes it as `node u64 | model [u8; 32]`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        out.extend_from_slice(&self.model.0);
    }

    /// Reads what [`JudgeNode::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Ok(Self::new(node, Model(reader.read()?)))
    }
}

/// The key of `node`'s judge record.
pub(crate) fn judge_key(node: NodeId) -> Vec<u8> {
    [JUDGES, &node.get().to_be_bytes()].concat()
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use proptest::prelude::*;

    use super::{Announcement, JUDGES, JUDGES_END, JudgeNode, Model, judge_key};
    use crate::nodes::absence::tests::absences;
    use crate::nodes::gateways::tests::gateways;
    use crate::nodes::image::tests::images;
    use crate::nodes::keepers::Keeper;
    use crate::nodes::keepers::tests::keepers;
    use crate::nodes::levels::tests::knowns;

    pub(crate) fn judges() -> impl Strategy<Value = JudgeNode> {
        (any::<u64>(), any::<[u8; 32]>())
            .prop_map(|(node, model)| JudgeNode::new(NodeId::new(node), Model::new(model)))
    }

    #[test]
    fn a_record_names_its_node_and_holds_its_model() {
        let judge = JudgeNode::new(NodeId::new(2), Model::new([7; 32]));
        let key = judge_key(judge.node());
        assert_eq!(key, b"judge/\0\0\0\0\0\0\0\x02");
        assert!(key.as_slice() >= JUDGES && key.as_slice() < JUDGES_END);
        assert_eq!(judge.model().digest(), &[7; 32]);
        assert_eq!(JudgeNode::from_record(&key, &judge.value()), Ok(judge));
        assert_eq!(
            JudgeNode::from_record(b"judge/\x02", &judge.value()),
            Err(DecodeError::Invalid),
            "a short id"
        );
        assert_eq!(
            JudgeNode::from_record(b"gateway/\0\0\0\0\0\0\0\x02", &judge.value()),
            Err(DecodeError::Invalid),
            "another record"
        );
        let longer = [judge.value().as_slice(), &[0]].concat();
        assert_eq!(
            JudgeNode::from_record(&key, &longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
        assert!(
            JudgeNode::from_record(&key, &[7; 31]).is_err(),
            "a short model"
        );
    }

    proptest! {
        #[test]
        fn judges_roundtrip(judge in judges()) {
            let mut out = Vec::new();
            judge.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(JudgeNode::decode(&mut reader), Ok(judge));
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(JudgeNode::from_record(&judge_key(judge.node()), &judge.value()), Ok(judge));
        }
    }

    pub(crate) fn announcements() -> impl Strategy<Value = Announcement> {
        prop_oneof![
            gateways().prop_map(Announcement::Gateway),
            judges().prop_map(Announcement::Judge),
            any::<u64>().prop_map(|node| Announcement::NoJudge(NodeId::new(node))),
            keepers().prop_map(Announcement::Keeper),
            any::<u64>().prop_map(|node| Announcement::NoKeeper(NodeId::new(node))),
            absences().prop_map(Announcement::Away),
            absences().prop_map(Announcement::Back),
            images().prop_map(Announcement::Image),
            knowns().prop_map(Announcement::Release),
        ]
    }

    #[test]
    fn no_judge_removes_what_a_judge_records() {
        let node = NodeId::new(3);
        let judge = JudgeNode::new(node, Model::new([1; 32]));
        assert_eq!(
            Announcement::Judge(judge).key(),
            Announcement::NoJudge(node).key()
        );
        assert_eq!(Announcement::NoJudge(node).value().unwrap(), None);
        let kept = Announcement::Judge(judge).value().unwrap();
        assert_eq!(kept, Some(vec![1; 32]));
        assert_eq!(
            Announcement::decode(&mut Reader::new(&[9])),
            Err(DecodeError::Tag(9))
        );
    }

    #[test]
    fn no_keeper_removes_what_a_keeper_records() {
        let keeper = Keeper::new(NodeId::new(3), "20".parse().unwrap(), None);
        let announced = Announcement::Keeper(keeper.clone());
        let removed = Announcement::NoKeeper(keeper.node());
        assert_eq!(announced.key(), removed.key());
        assert_eq!(announced.value().unwrap(), Some(keeper.value().unwrap()));
        assert_eq!(removed.value().unwrap(), None);
    }

    proptest! {
        #[test]
        fn who_is_back_is_no_longer_away(absence in absences()) {
            let away = Announcement::Away(absence.clone());
            let back = Announcement::Back(absence.clone());
            prop_assert_eq!(away.key(), back.key());
            prop_assert_eq!(away.value().unwrap(), Some(absence.value()));
            prop_assert_eq!(back.value().unwrap(), None);
        }

        #[test]
        fn announcements_roundtrip(announcement in announcements()) {
            let mut out = Vec::new();
            announcement.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Announcement::decode(&mut reader), Ok(announcement));
            prop_assert_eq!(reader.finish(), Ok(()));
        }
    }
}
