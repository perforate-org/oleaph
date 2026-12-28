//! What the name system says of the domains apps are served at.

use std::io;
use std::net::SocketAddr;

use hickory_resolver::TokioResolver;
use hickory_resolver::config::{ConnectionConfig, NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::RData;
use oleaph_http::Untold;

/// The records of domain names, as one name server tells them.
#[derive(Clone)]
pub(in crate::client) struct Names(TokioResolver);

impl std::fmt::Debug for Names {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Names").finish_non_exhaustive()
    }
}

impl Names {
    /// Those the name server at `server` tells.
    ///
    /// # Errors
    ///
    /// When what asks it cannot be made.
    pub(in crate::client) fn told_by(server: SocketAddr) -> io::Result<Self> {
        let connections = [ConnectionConfig::udp(), ConnectionConfig::tcp()]
            .into_iter()
            .map(|mut connection| {
                connection.port = server.port();
                connection
            })
            .collect();
        let server = NameServerConfig::new(server.ip(), true, connections);
        let config = ResolverConfig::from_name_servers(vec![server]);
        let mut builder =
            TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
        // The server keeps what it was told, and `oleaph_http` what each
        // domain was found to be.
        builder.options_mut().cache_size = 0;
        builder.build().map(Self).map_err(io::Error::other)
    }

    /// What the `TXT` records of `name` say, each whole, and none when it
    /// has none.
    ///
    /// # Errors
    ///
    /// [`Untold`] when the server does not tell.
    pub(in crate::client) async fn texts(&self, name: &str) -> Result<Vec<String>, Untold> {
        // The name ends there, in no domain of the machine's.
        let told = match self.0.txt_lookup(format!("{name}.")).await {
            Ok(told) => told,
            Err(none) if none.is_no_records_found() => return Ok(Vec::new()),
            Err(_) => return Err(Untold),
        };
        let texts = told.answers().iter().filter_map(|record| {
            let RData::TXT(text) = &record.data else {
                return None;
            };
            Some(String::from_utf8_lossy(&text.txt_data.concat()).into_owned())
        });
        Ok(texts.collect())
    }
}

#[cfg(test)]
mod tests {
    use std::net::{SocketAddr, UdpSocket};

    use oleaph_http::Untold;

    use super::Names;

    /// A name server that answers every question by `code`, with no record.
    fn answering(code: u8) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        drop(std::thread::spawn(move || {
            let mut asked = [0; 512];
            while let Ok((_, from)) = socket.recv_from(&mut asked) {
                let (id, rest) = asked.split_first_chunk::<2>().unwrap();
                let (_, rest) = rest.split_first_chunk::<10>().unwrap();
                let name = rest.split(|byte| *byte == 0).next().unwrap();
                let head = [&[0x81, 0x80 | code, 0, 1], [0; 6].as_slice()].concat();
                let answer = [id.as_slice(), &head, name, b"\0\0\x10\0\x01"].concat();
                let _sent = socket.send_to(&answer, from).unwrap();
            }
        }));
        addr
    }

    #[tokio::test]
    async fn a_name_without_records_is_told_from_a_server_that_fails() {
        let (no_records, no_such_name, failure, refusal) = (0, 3, 2, 5);
        for (code, told) in [
            (no_records, Ok(Vec::new())),
            (no_such_name, Ok(Vec::new())),
            (failure, Err(Untold)),
            (refusal, Err(Untold)),
        ] {
            let names = Names::told_by(answering(code)).unwrap();
            assert_eq!(names.texts("_oleaph.shop.example").await, told, "{code}");
            assert_eq!(format!("{names:?}"), "Names { .. }");
        }
    }
}
