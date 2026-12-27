//! Reading the commands about channels.

use super::{Words, is};
use crate::command::{Channel, Command, Listened};
use crate::pattern::Pattern;
use crate::refusal::Refusal;

/// `SUBSCRIBE channel ...` and `PSUBSCRIBE pattern ...`.
pub(super) fn subscribe(words: Words, listened: Listened) -> Result<Command, Refusal> {
    Ok(Command::Channel(Channel::Subscribe(
        listened,
        words.rest()?,
    )))
}

/// `UNSUBSCRIBE [channel ...]` and `PUNSUBSCRIBE [pattern ...]`.
pub(super) fn unsubscribe(words: Words, listened: Listened) -> Command {
    Command::Channel(Channel::Unsubscribe(listened, words.words.collect()))
}

/// `PUBLISH channel message`.
pub(super) fn publish(mut words: Words) -> Result<Command, Refusal> {
    let channel = words.next()?;
    Ok(Command::Channel(Channel::Publish(channel, words.last()?)))
}

/// `PUBSUB CHANNELS [pattern]`, `PUBSUB NUMSUB [channel ...]` and
/// `PUBSUB NUMPAT`.
pub(super) fn pubsub(mut words: Words) -> Result<Command, Refusal> {
    let asked = words.next()?;
    let channel = if is(&asked, "channels") {
        let pattern = words.words.next().map(|text| Pattern::new(&text));
        words.end()?;
        Channel::Channels(pattern)
    } else if is(&asked, "numsub") {
        Channel::NumSub(words.words.collect())
    } else if is(&asked, "numpat") {
        words.end()?;
        Channel::NumPat
    } else {
        return Err(Refusal::Syntax);
    };
    Ok(Command::Channel(channel))
}
