//! A connection to a `PostgreSQL` database, by version 3 of its protocol.

pub(crate) mod address;
pub(crate) mod change;
pub(crate) mod log;

use std::fmt::Display;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::BytesMut;
use fallible_iterator::FallibleIterator as _;
use oleaph_fetch::Authorities;
use postgres_protocol::authentication::md5_hash;
use postgres_protocol::authentication::sasl::{ChannelBinding, SCRAM_SHA_256, ScramSha256};
use postgres_protocol::message::backend::{
    AuthenticationSaslBody, DataRowBody, ErrorFields, Header, Message,
};
use postgres_protocol::message::frontend;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use self::address::{Address, Privacy};
use self::log::{Lsn, Sent, acknowledgement};
use crate::trouble::{IN_USE, Trouble};

/// How long the database may take to let one in.
const ENTRY: Duration = Duration::from_secs(20);

/// How long a connection may be silent before the system asks whether the
/// other end is still there.
const SILENCE: Duration = Duration::from_secs(30);

/// How the values of rows are written: the same way as rows are read and as
/// they are told of in the log.
const MANNERS: &str = "-c datestyle=ISO -c intervalstyle=iso_8601 -c timezone=UTC \
     -c extra_float_digits=1 -c bytea_output=hex -c wal_sender_timeout=60000 \
     -c statement_timeout=0 -c search_path=";

/// What bytes go through.
trait Stream: AsyncRead + AsyncWrite + Send + Sync + Unpin {}

impl<S: AsyncRead + AsyncWrite + Send + Sync + Unpin> Stream for S {}

/// What a connection is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    /// Statements.
    Asking,
    /// The log, and statements until it starts.
    Following,
}

/// The rows that a statement answers, each value as text.
pub(crate) type Rows = Vec<Vec<Option<String>>>;

/// A connection that was let in.
pub(crate) struct Connection {
    stream: Box<dyn Stream>,
    /// What came and is not read.
    inbound: BytesMut,
    outbound: BytesMut,
}

impl Connection {
    /// One that takes statements.
    pub(crate) async fn asking(address: &Address) -> Result<Self, Trouble> {
        Self::open(address, For::Asking).await
    }

    async fn open(address: &Address, purpose: For) -> Result<Self, Trouble> {
        let opening = async {
            let stream = reach(address).await?;
            let mut connection = Self {
                stream,
                inbound: BytesMut::new(),
                outbound: BytesMut::new(),
            };
            connection.enter(address, purpose).await?;
            Ok(connection)
        };
        let opened = timeout(ENTRY, opening).await;
        opened.unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut).into()))
    }

    /// Says who one is, and proves it.
    async fn enter(&mut self, address: &Address, purpose: For) -> Result<(), Trouble> {
        let mut parameters = vec![
            ("user", address.user()),
            ("database", address.database()),
            ("client_encoding", "UTF8"),
            ("application_name", "oleaph search"),
            ("options", MANNERS),
        ];
        if purpose == For::Following {
            parameters.push(("replication", "database"));
        }
        frontend::startup_message(parameters, &mut self.outbound)?;
        self.send().await?;
        loop {
            let message = self.receive().await?;
            if matches!(message, Message::ReadyForQuery(_)) {
                return Ok(());
            }
            if !matches!(
                message,
                Message::AuthenticationOk | Message::BackendKeyData(_)
            ) {
                let password = address.password().ok_or(Trouble::Entry("a password"))?;
                self.show(password, message, address).await?;
            }
        }
    }

    /// Shows that one knows `password`, in the way `asked` for.
    async fn show(
        &mut self,
        password: &str,
        asked: Message,
        address: &Address,
    ) -> Result<(), Trouble> {
        if let Message::AuthenticationSasl(ways) = asked {
            return self.prove(&ways, password).await;
        }
        if let Message::AuthenticationMd5Password(way) = asked {
            let hashed = md5_hash(address.user().as_bytes(), password.as_bytes(), way.salt());
            frontend::password_message(hashed.as_bytes(), &mut self.outbound)?;
        } else if !matches!(asked, Message::AuthenticationCleartextPassword) {
            return Err(Trouble::Entry("a proof that is not known here"));
        } else if *address.privacy() == Privacy::Plain {
            return Err(Trouble::Entry("the password itself, without TLS"));
        } else {
            frontend::password_message(password.as_bytes(), &mut self.outbound)?;
        }
        Ok(self.send().await?)
    }

    /// Proves by SCRAM that one knows `password`, and has the database do so.
    async fn prove(
        &mut self,
        ways: &AuthenticationSaslBody,
        password: &str,
    ) -> Result<(), Trouble> {
        if !ways.mechanisms().any(|name| Ok(name == SCRAM_SHA_256))? {
            return Err(Trouble::Entry("a proof that is not known here"));
        }
        let mut scram = ScramSha256::new(password.as_bytes(), ChannelBinding::unsupported());
        frontend::sasl_initial_response(SCRAM_SHA_256, scram.message(), &mut self.outbound)?;
        self.send().await?;
        let Message::AuthenticationSaslContinue(challenge) = self.receive().await? else {
            return Err(Trouble::Unexpected("no challenge"));
        };
        scram.update(challenge.data())?;
        frontend::sasl_response(scram.message(), &mut self.outbound)?;
        self.send().await?;
        let Message::AuthenticationSaslFinal(proof) = self.receive().await? else {
            return Err(Trouble::Unexpected("no proof of its own"));
        };
        Ok(scram.finish(proof.data())?)
    }

    async fn send(&mut self) -> io::Result<()> {
        self.stream.write_all(&self.outbound).await?;
        self.outbound.clear();
        self.stream.flush().await
    }

    /// Reads on until `take` finds what it looks for in what came. A call
    /// dropped before it answers loses nothing.
    async fn read<T>(
        &mut self,
        mut take: impl FnMut(&mut BytesMut) -> io::Result<Option<T>> + Send,
    ) -> io::Result<T> {
        loop {
            if let Some(taken) = take(&mut self.inbound)? {
                return Ok(taken);
            }
            if self.stream.read_buf(&mut self.inbound).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    /// The next message that says anything. After a refusal, the connection
    /// is good for nothing. A call dropped before it answers loses nothing.
    async fn receive(&mut self) -> Result<Message, Trouble> {
        loop {
            let message = self.read(Message::parse).await?;
            if let Message::ErrorResponse(body) = &message {
                return Err(refused(body.fields()));
            }
            if !matches!(
                message,
                Message::NoticeResponse(_) | Message::ParameterStatus(_)
            ) {
                return Ok(message);
            }
        }
    }

    async fn state(&mut self, statements: &str) -> io::Result<()> {
        frontend::query(statements, &mut self.outbound)?;
        self.send().await
    }

    /// Sends `data`, where both sides may.
    async fn copy(&mut self, data: BytesMut) -> Result<(), Trouble> {
        frontend::CopyData::new(data)?.write(&mut self.outbound);
        Ok(self.send().await?)
    }

    /// Waits until both sides may send.
    async fn both(&mut self) -> Result<(), Trouble> {
        match self.read(begins).await? {
            Begins::Both => Ok(()),
            Begins::Other => {
                let _other = self.receive().await?;
                Err(Trouble::Unexpected("no log"))
            }
        }
    }

    /// What each of `statements` answers.
    pub(crate) async fn ask(&mut self, statements: &str) -> Result<Vec<Rows>, Trouble> {
        self.state(statements).await?;
        let (mut answers, mut rows) = (Vec::new(), Rows::new());
        loop {
            let message = self.receive().await?;
            if let Message::DataRow(row) = &message {
                rows.push(values(row)?);
            } else if matches!(message, Message::CommandComplete(_)) {
                answers.push(std::mem::take(&mut rows));
            } else if matches!(message, Message::ReadyForQuery(_)) {
                return Ok(answers);
            } else if !matches!(
                message,
                Message::RowDescription(_) | Message::EmptyQueryResponse
            ) {
                return Err(Trouble::Unexpected("something else than rows"));
            }
        }
    }

    /// The rows that the one statement `statement` answers.
    pub(crate) async fn rows(&mut self, statement: &str) -> Result<Rows, Trouble> {
        let answers = self.ask(statement).await?;
        Ok(answers.into_iter().next_back().unwrap_or_default())
    }
}

/// The log of a database, from where a slot of it has got to.
pub(crate) struct Following {
    connection: Connection,
    done: Lsn,
}

/// The message by which both sides begin to send: `W`.
const BOTH: u8 = b'W';

impl Following {
    /// One that tells who it follows, before it starts.
    pub(crate) async fn open(address: &Address) -> Result<Connection, Trouble> {
        Connection::open(address, For::Following).await
    }

    /// Starts to send what `publication` publishes after `done`, up to where
    /// `slot` was told that nothing is needed again.
    pub(crate) async fn start(
        mut connection: Connection,
        slot: &str,
        publication: &str,
        done: Lsn,
    ) -> Result<Self, Trouble> {
        // Both names are of letters that need no more quoting than this.
        let statement = format!(
            "START_REPLICATION SLOT \"{slot}\" LOGICAL 0/0 \
             (proto_version '1', publication_names '\"{publication}\"')"
        );
        connection.state(&statement).await?;
        connection.both().await?;
        Ok(Self { connection, done })
    }

    /// What it sends next. A call dropped before it answers loses nothing.
    pub(crate) async fn next(&mut self) -> Result<Sent, Trouble> {
        let Message::CopyData(body) = self.connection.receive().await? else {
            return Err(Trouble::Unexpected("the end of the log"));
        };
        Sent::read(body.into_bytes()).ok_or(Trouble::Unexpected("a log laid out otherwise"))
    }

    /// From now on, nothing before `done` is needed again.
    pub(crate) fn finish(&mut self, done: Lsn) {
        self.done = self.done.max(done);
    }

    /// Up to where nothing is needed again.
    pub(crate) const fn done(&self) -> Lsn {
        self.done
    }

    /// Tells the database what is done, and that one is still there.
    pub(crate) async fn acknowledge(&mut self) -> Result<(), Trouble> {
        let told = acknowledgement(self.done, SystemTime::now());
        self.connection.copy(told).await
    }
}

/// Connects to the machine of `address`.
async fn reach(address: &Address) -> Result<Box<dyn Stream>, Trouble> {
    let mut stream = TcpStream::connect((address.host(), address.port())).await?;
    stream.set_nodelay(true)?;
    let alive = socket2::TcpKeepalive::new()
        .with_time(SILENCE)
        .with_interval(SILENCE);
    socket2::SockRef::from(&stream).set_tcp_keepalive(&alive)?;
    let Privacy::Tls(root) = address.privacy() else {
        return Ok(Box::new(stream));
    };
    let mut asked = BytesMut::new();
    frontend::ssl_request(&mut asked);
    stream.write_all(&asked).await?;
    if stream.read_u8().await? != b'S' {
        return Err(Trouble::Unfit(
            "the database speaks no TLS; sslmode=disable goes without".to_owned(),
        ));
    }
    let trusted = root.as_deref().map(authorities).transpose()?;
    let tls = trusted.unwrap_or_default().tls()?;
    let name = ServerName::try_from(address.host().to_owned())
        .map_err(|error| Trouble::Unfit(error.to_string()))?;
    let stream = TlsConnector::from(Arc::new(tls))
        .connect(name, stream)
        .await?;
    Ok(Box::new(stream))
}

/// What follows when the log is asked for.
enum Begins {
    /// The message by which both sides begin to send.
    Both,
    /// Another one.
    Other,
}

/// Takes the message by which both sides begin to send, which the parser does
/// not know, out of `inbound` once it is all there. It leaves another.
fn begins(inbound: &mut BytesMut) -> io::Result<Option<Begins>> {
    let Some(header) = Header::parse(inbound)? else {
        return Ok(None);
    };
    if header.tag() != BOTH {
        return Ok(Some(Begins::Other));
    }
    // Its length does not count its tag.
    let whole = usize::try_from(header.len()).ok();
    let whole = whole.and_then(|counted| counted.checked_add(1));
    let Some(whole) = whole.filter(|&whole| inbound.len() >= whole) else {
        return Ok(None);
    };
    let _message = inbound.split_to(whole);
    Ok(Some(Begins::Both))
}

/// The authorities that are trusted besides those of the web: those of the
/// file at `path`.
fn authorities(path: &Path) -> Result<Authorities, Trouble> {
    let unread = |error: &dyn Display| Trouble::Unfit(format!("{}: {error}", path.display()));
    let pem = std::fs::read(path).map_err(|error| unread(&error))?;
    let known = Authorities::default().and(&pem);
    known.map_err(|error| unread(&error))
}

fn values(row: &DataRowBody) -> io::Result<Vec<Option<String>>> {
    let garbled = || io::Error::from(io::ErrorKind::InvalidData);
    let mut ranges = row.ranges();
    let mut values = Vec::new();
    while let Some(range) = ranges.next()? {
        let value = range.map(|range| {
            let bytes = row.buffer().get(range).ok_or_else(garbled)?;
            String::from_utf8(bytes.to_vec()).map_err(|_| garbled())
        });
        values.push(value.transpose()?);
    }
    Ok(values)
}

/// What the database refuses with, as `fields` tell.
fn refused(mut fields: ErrorFields<'_>) -> Trouble {
    let (mut code, mut message) = (String::new(), String::new());
    while let Ok(Some(field)) = fields.next() {
        let value = String::from_utf8_lossy(field.value_bytes()).into_owned();
        match field.type_() {
            b'C' => code = value,
            b'M' => message = value,
            _ => {}
        }
    }
    if code == IN_USE {
        return Trouble::Held(message);
    }
    Trouble::Refused { code, message }
}

#[cfg(test)]
mod tests {
    use super::{Begins, BytesMut, begins};

    #[test]
    fn the_log_begins_once_the_message_is_all_there() {
        let mut inbound = BytesMut::from(&b"W\0\0\0\x07\0\0"[..]);
        assert!(begins(&mut inbound).unwrap().is_none());
        inbound.extend_from_slice(b"\0");
        assert!(matches!(begins(&mut inbound), Ok(Some(Begins::Both))));
        assert!(begins(&mut inbound).unwrap().is_none(), "it is taken");
        inbound.extend_from_slice(b"E\0\0\0\x04");
        assert!(matches!(begins(&mut inbound), Ok(Some(Begins::Other))));
        assert_eq!(inbound.len(), 5, "it is left");
    }
}
