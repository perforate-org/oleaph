//! GRIP over `WebSocket`-over-HTTP, as Pushpin speaks it: a handler that
//! accepts a connection with `Sec-WebSocket-Extensions: grip` tells the
//! node, in text messages that begin `c:`, which channels the connection
//! listens on; the messages it sends the client begin with a prefix,
//! `m:` unless it names another.
//!
//! ```text
//! c:{"type": "subscribe", "channel": "room"}
//! c:{"type": "unsubscribe", "channel": "room"}
//! c:{"type": "publish", "channel": "room", "content": "hi"}
//! c:{"type": "publish", "channel": "room", "content-bin": "aGk="}
//! ```
//!
//! `publish`, which hands a message to each connection that listens on a
//! channel of the same app, is Oleaph's own: Pushpin's backends publish
//! out of band.

use base64::Engine as _;
use oleaph_storage::Header;
use serde::Deserialize;

use super::events::Event;

/// The extension a handler accepts a connection with to speak GRIP.
const GRIP: &str = "grip";

/// What begins a control message.
const CONTROL: &[u8] = b"c:";

/// What begins a message unless the handler names another prefix.
const MESSAGE: &[u8] = b"m:";

/// How a connection's handler speaks GRIP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Grip {
    /// What begins each message to send the client.
    prefix: Box<[u8]>,
}

/// What a text message from a handler that speaks GRIP says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Said {
    /// A message for the client, without its prefix.
    Message(Vec<u8>),
    /// What the node is to do.
    Control(Control),
    /// Nothing the node knows: it is dropped.
    Nothing,
}

/// What the node is to do for a connection, as a control message says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(super) enum Control {
    /// The connection listens on a channel.
    Subscribe {
        /// The channel.
        channel: String,
    },
    /// It listens on it no more.
    Unsubscribe {
        /// The channel.
        channel: String,
    },
    /// A message goes to each connection that listens on a channel.
    Publish(Published),
    /// Something else, which the node does not do.
    #[serde(other)]
    Other,
}

/// A message to publish, as a control message gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(super) struct Published {
    channel: String,
    /// Text, sent as a text message.
    content: Option<String>,
    /// Bytes in base64, sent as a binary message.
    #[serde(rename = "content-bin")]
    bytes: Option<String>,
}

impl Published {
    /// The channel, and the message it carries if it carries one.
    pub(super) fn into_parts(self) -> (String, Option<Event>) {
        let message = match (self.content, self.bytes) {
            (Some(text), None) => Some(Event::Text(text.into_bytes())),
            (None, Some(bytes)) => base64::engine::general_purpose::STANDARD
                .decode(bytes)
                .ok()
                .map(Event::Binary),
            _ => None,
        };
        (self.channel, message)
    }
}

impl Grip {
    /// How the handler that accepted a connection with `headers` speaks
    /// GRIP, if it does.
    pub(super) fn of(headers: &[Header]) -> Option<Self> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-extensions"))
            .filter_map(|(_, value)| std::str::from_utf8(value).ok())
            .flat_map(|value| value.split(','))
            .find_map(Self::offered)
    }

    /// How `extension`, one of the list, speaks GRIP, if it names it.
    fn offered(extension: &str) -> Option<Self> {
        let mut parts = extension.split(';').map(str::trim);
        if !parts.next()?.eq_ignore_ascii_case(GRIP) {
            return None;
        }
        let prefix = parts
            .filter_map(|part| part.split_once('='))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("message-prefix"))
            .map_or(MESSAGE, |(_, value)| {
                let value = value.trim();
                value
                    .strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .unwrap_or(value)
                    .as_bytes()
            });
        Some(Self {
            prefix: prefix.into(),
        })
    }

    /// The channels that `events` have the connection listen on before they do
    /// anything else.
    pub(super) fn first_channels(&self, events: &[Event]) -> Vec<String> {
        let subscribed = events.iter().map_while(|event| {
            if let Event::Text(text) = event
                && let Said::Control(Control::Subscribe { channel }) = self.read(text)
            {
                return Some(channel);
            }
            None
        });
        subscribed.collect()
    }

    /// What `text`, a message from the handler, says.
    pub(super) fn read(&self, text: &[u8]) -> Said {
        if let Some(control) = text.strip_prefix(CONTROL) {
            return serde_json::from_slice(control).map_or(Said::Nothing, Said::Control);
        }
        text.strip_prefix(&*self.prefix)
            .map_or(Said::Nothing, |message| Said::Message(message.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, Grip, Said};
    use crate::socket::events::Event;

    fn grip(value: &str) -> Option<Grip> {
        Grip::of(&[("Sec-WebSocket-Extensions".into(), value.as_bytes().to_vec())])
    }

    #[test]
    fn a_handler_speaks_grip_when_it_accepts_with_it() {
        assert_eq!(grip("permessage-deflate"), None);
        let plain = grip("grip").unwrap();
        assert_eq!(plain.read(b"m:hi"), Said::Message(b"hi".to_vec()));
        assert_eq!(plain.read(b"hi"), Said::Nothing, "no prefix");
        let bare = grip("deflate, grip; message-prefix=\"\"").unwrap();
        assert_eq!(bare.read(b"hi"), Said::Message(b"hi".to_vec()));
        let named = grip("GRIP; message-prefix=say:").unwrap();
        assert_eq!(named.read(b"say:hi"), Said::Message(b"hi".to_vec()));
    }

    #[test]
    fn the_first_channels_are_those_before_anything_else() {
        let grip = grip("grip").unwrap();
        let text = |text: &str| Event::Text(text.as_bytes().to_vec());
        let [room, hall] = ["room", "hall"]
            .map(|name| text(&format!(r#"c:{{"type":"subscribe","channel":"{name}"}}"#)));
        let both = [room.clone(), hall.clone()];
        assert_eq!(grip.first_channels(&both), ["room", "hall"]);
        let said = r#"c:{"type":"publish","channel":"hall","content":"hi"}"#;
        for other in [text("m:hi"), text(said), text("hi"), Event::Open] {
            let events = [room.clone(), other, hall.clone()];
            assert_eq!(grip.first_channels(&events), ["room"]);
        }
    }

    #[test]
    fn control_messages_say_what_to_do() {
        let grip = grip("grip").unwrap();
        assert_eq!(
            grip.read(br#"c:{"type":"subscribe","channel":"room"}"#),
            Said::Control(Control::Subscribe {
                channel: "room".into()
            })
        );
        assert_eq!(
            grip.read(br#"c:{"type":"unsubscribe","channel":"room"}"#),
            Said::Control(Control::Unsubscribe {
                channel: "room".into()
            })
        );
        assert_eq!(
            grip.read(br#"c:{"type":"keep-alive","timeout":30}"#),
            Said::Control(Control::Other)
        );
        assert_eq!(grip.read(b"c:{"), Said::Nothing, "not JSON");
        let published = |control: &[u8]| match grip.read(control) {
            Said::Control(Control::Publish(published)) => published.into_parts(),
            other @ (Said::Message(_) | Said::Control(_) | Said::Nothing) => {
                panic!("not a publish: {other:?}")
            }
        };
        assert_eq!(
            published(br#"c:{"type":"publish","channel":"room","content":"hi"}"#),
            ("room".into(), Some(Event::Text(b"hi".to_vec())))
        );
        assert_eq!(
            published(br#"c:{"type":"publish","channel":"room","content-bin":"aGk="}"#),
            ("room".into(), Some(Event::Binary(b"hi".to_vec())))
        );
        assert_eq!(
            published(br#"c:{"type":"publish","channel":"room"}"#),
            ("room".into(), None)
        );
    }
}
