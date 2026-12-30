//! How the calls of a shard's apps that only read are answered.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::command::app::AppName;
use crate::command::install::{Install, Reads};

/// How many nodes answer the calls of each app that only read, for the apps
/// that chose another than [`Reads::Agreed`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Readings(BTreeMap<AppName, Reads>);

impl Readings {
    /// What `app` chose.
    pub(super) fn of(&self, app: &AppName) -> Reads {
        self.0.get(app).copied().unwrap_or_default()
    }

    /// `app` chooses `reads`.
    pub(super) fn choose(&mut self, app: &AppName, reads: Reads) {
        let _was = match reads {
            Reads::Agreed => self.0.remove(app),
            chosen @ Reads::OneNode => self.0.insert(app.clone(), chosen),
        };
    }

    /// Appends each choice, as the [`Install::Reads`] that made it, in app
    /// name order.
    pub(super) fn encode_all(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.0.iter().try_for_each(|(app, reads)| {
            let install = Install::Reads {
                app: app.clone(),
                reads: *reads,
            };
            install.encode(out).map_err(io::Error::other)
        })
    }

    /// Appends `count u32`, and what [`Readings::encode_all`] does.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        self.encode_all(out)
    }

    /// Reads what [`Readings::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut chosen: BTreeMap<AppName, Reads> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let Install::Reads { app, reads } = Install::decode(reader)? else {
                return Err(DecodeError::Invalid);
            };
            let in_order = chosen
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || reads == Reads::Agreed {
                return Err(DecodeError::Invalid);
            }
            let _new = chosen.insert(app, reads);
        }
        Ok(Self(chosen))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Readings;
    use crate::command::app::AppName;
    use crate::command::install::{Install, Reads};

    fn named(name: &str) -> AppName {
        name.parse().unwrap()
    }

    #[test]
    fn an_app_s_reads_are_agreed_unless_it_chose_otherwise() {
        let mut readings = Readings::default();
        assert_eq!(readings.of(&named("shop")), Reads::Agreed);
        readings.choose(&named("shop"), Reads::OneNode);
        assert_eq!(readings.of(&named("shop")), Reads::OneNode);
        assert_eq!(readings.of(&named("cart")), Reads::Agreed, "another's");
        readings.choose(&named("shop"), Reads::Agreed);
        assert_eq!(readings, Readings::default(), "as if it never had");
    }

    #[test]
    fn choices_decode_only_in_order_and_never_the_default() {
        let read = |chosen: &[(&str, Reads)]| {
            let mut out = u32::try_from(chosen.len()).unwrap().to_le_bytes().to_vec();
            for (app, reads) in chosen {
                let (app, reads) = (named(app), *reads);
                Install::Reads { app, reads }.encode(&mut out).unwrap();
            }
            Readings::decode(&mut Reader::new(&out)).map(|readings| (readings, out))
        };
        let one = Reads::OneNode;
        let (readings, written) = read(&[("cart", one), ("shop", one)]).unwrap();
        assert_eq!(readings.of(&named("shop")), one);
        let mut out = Vec::new();
        readings.encode(&mut out).unwrap();
        assert_eq!(out, written);
        for bad in [
            &[("shop", one), ("cart", one)][..],
            &[("shop", one), ("shop", one)],
            &[("shop", Reads::Agreed)],
        ] {
            assert_eq!(read(bad).err(), Some(DecodeError::Invalid), "{bad:?}");
        }
        let mut other = 1_u32.to_le_bytes().to_vec();
        Install::Removal(named("shop")).encode(&mut other).unwrap();
        assert_eq!(
            Readings::decode(&mut Reader::new(&other)),
            Err(DecodeError::Invalid)
        );
    }
}
