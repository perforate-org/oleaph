//! What the apps of this node logged, for those who ask.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use oleaph_codec::Reader;
use oleaph_crypto::{Chain, VerifyingKey};

/// Who asks a node for what it logged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asker {
    /// A node of its cluster, for its operator.
    Node,
    /// Whoever holds this key, whom the node lets ask it something, and the
    /// chain whose last key said that they speak for its sender, if they
    /// showed one. Which logs they may see is for the node to tell, and
    /// whether the chain still holds.
    Client(Arc<VerifyingKey>, Option<Box<Chain>>),
}

/// What finds what the apps of this node logged.
pub trait Logging: Send + Sync + fmt::Debug {
    /// The answer to `question`, both in a form that whoever asks knows: this
    /// crate only carries them.
    fn answer(
        self: Arc<Self>,
        asker: Asker,
        question: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>>;
}

/// What `logging`, if a node has one, answers to what was `sent`, the word on
/// whom the asker speaks for and the question: `asking` tells who they are by
/// that word.
pub(crate) async fn logged(
    logging: Option<Arc<dyn Logging>>,
    sent: &[u8],
    asking: impl FnOnce(&[u8]) -> Asker,
) -> Vec<u8> {
    let mut reader = Reader::new(sent);
    match (reader.bytes(), logging) {
        (Ok(word), Some(logging)) => {
            let question = reader.rest().to_vec();
            logging.answer(asking(word), question).await
        }
        (Err(_), _) | (_, None) => Vec::new(),
    }
}
