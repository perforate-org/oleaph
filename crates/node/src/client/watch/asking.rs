//! Asks nodes what they keep of the work they did.

use std::collections::BTreeMap;
use std::io;

use futures_util::future::join_all;
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Peer};
use oleaph_logs::plain;
use oleaph_net::{Quic, Wall};
use oleaph_shard::SpaceId;

use super::question::{Inquiry, Part, Told};

/// The nodes that may have worked for a space.
pub(super) struct Asking {
    quic: Quic,
    nodes: BTreeMap<NodeId, Peer>,
}

impl Asking {
    /// `nodes`, reached through `quic`.
    pub(super) const fn new(quic: Quic, nodes: BTreeMap<NodeId, Peer>) -> Self {
        Self { quic, nodes }
    }

    /// Those that keep `space`, as `client` knows them.
    pub(super) fn of(quic: Quic, client: &Client<Quic, Wall>, space: SpaceId) -> Self {
        Self::new(quic, client.keepers(space))
    }

    /// What each of them tells, asked at once: what it found, or why it told
    /// nothing.
    pub(super) async fn ask<P: Part>(
        &self,
        inquiry: &Inquiry,
    ) -> Vec<(NodeId, Result<Vec<P>, Untold>)> {
        self.ask_each(|_| inquiry.clone()).await
    }

    /// The same, when each is asked what `inquiry` makes of it.
    pub(super) async fn ask_each<P: Part>(
        &self,
        inquiry: impl Fn(NodeId) -> Inquiry,
    ) -> Vec<(NodeId, Result<Vec<P>, Untold>)> {
        let asked = self.nodes.iter().map(|(node, peer)| {
            let inquiry = inquiry(*node);
            async move { (node, self.ask_one(*node, peer, &inquiry).await) }
        });
        let asked = asked.map(|told| async move {
            let (node, told) = told.await;
            let found = match told {
                Ok(Told::Found(found)) => Ok(found),
                Ok(Told::Barred) => Err(Untold::Barred),
                Ok(Told::Failed(why)) => Err(Untold::Failed(why)),
                Err(error) => Err(Untold::Silent(error.to_string())),
            };
            (*node, found)
        });
        join_all(asked).await
    }

    /// What `node`, reached as `peer`, answers to `inquiry`.
    async fn ask_one<P: Part>(
        &self,
        node: NodeId,
        peer: &Peer,
        inquiry: &Inquiry,
    ) -> io::Result<Told<P>> {
        let answer = self.quic.logs(node, peer, &inquiry.encode()?).await?;
        Told::decode(&answer).map_err(io::Error::other)
    }
}

/// Why a node told nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Untold {
    /// It could not be reached, or did not answer in time.
    Silent(String),
    /// It says that whoever asked controls no such space.
    Barred,
    /// It could not look.
    Failed(String),
}

impl Untold {
    /// What is said of `node`.
    fn said(&self, node: NodeId) -> String {
        match self {
            Self::Silent(why) => format!("{node} did not answer: {}", plain(why)),
            Self::Barred => format!("{node} tells this client nothing of the space"),
            Self::Failed(why) => format!("{node} could not look: {}", plain(why)),
        }
    }
}

/// The nodes that told nothing, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Silence(BTreeMap<NodeId, Untold>);

impl Silence {
    /// `node` told nothing, as `untold` says.
    pub(super) fn add(&mut self, node: NodeId, untold: Untold) {
        let _none = self.0.insert(node, untold);
    }

    /// Whether some node told nothing, and each because whoever asked controls
    /// no such space.
    pub(super) fn is_barred(&self) -> bool {
        !self.0.is_empty() && self.0.values().all(|untold| *untold == Untold::Barred)
    }

    /// A line for each of them.
    pub(super) fn lines(&self) -> impl Iterator<Item = String> {
        self.0.iter().map(|(node, untold)| untold.said(*node))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::{Silence, Untold};

    #[test]
    fn a_node_that_tells_nothing_is_named() {
        let mut silence = Silence::default();
        assert!(!silence.is_barred(), "nobody was asked");
        silence.add(NodeId::new(1), Untold::Barred);
        assert!(silence.is_barred());
        silence.add(NodeId::new(2), Untold::Silent("timed out".to_owned()));
        silence.add(NodeId::new(3), Untold::Failed("no\rdisk".to_owned()));
        assert!(!silence.is_barred());
        let lines: Vec<String> = silence.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "n1 tells this client nothing of the space");
        assert_eq!(lines[1], "n2 did not answer: timed out");
        assert!(lines[2].starts_with("n3 could not look: no"));
        assert!(!lines[2].contains('\r'));
    }
}
