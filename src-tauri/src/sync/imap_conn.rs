//! Connecting and logging in to IMAP servers over TLS, STARTTLS or (local only) plain TCP.

use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use async_imap::imap_proto::{MailboxDatum, Response, ResponseCode, Status, UidSetMember};
use async_imap::types::Mailbox;
use futures::TryStreamExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::accounts::{self, LoginSecret};
use crate::core::Core;
use crate::error::{AppError, Result};
use crate::model::{Account, Security, ServerConfig};

pub trait ImapIo: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> ImapIo for T {}

pub type Stream = Box<dyn ImapIo>;
pub type Session = async_imap::Session<Stream>;
pub type Client = async_imap::Client<Stream>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            Arc::new(
                ClientConfig::builder_with_provider(Arc::new(
                    tokio_rustls::rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .expect("TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
            )
        })
        .clone()
}

async fn tls_wrap(tcp: TcpStream, host: &str) -> Result<Stream> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| AppError::Invalid(format!("invalid host name: {host}")))?;
    let tls = timeout(
        CONNECT_TIMEOUT,
        TlsConnector::from(tls_config()).connect(name, tcp),
    )
    .await?
    .map_err(|e| AppError::Network(format!("TLS: {e}")))?;
    Ok(Box::new(tls))
}

async fn read_greeting<T: ImapIo>(client: &mut async_imap::Client<T>) -> Result<()> {
    match timeout(CONNECT_TIMEOUT, client.read_response()).await? {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(e.into()),
        None => Err(AppError::Network("server closed the connection".into())),
    }
}

/// Probes a quiet connection after a minute. One the network dropped without a word (a router
/// that forgot it, a new IP address, sleep) then fails within about 90 seconds, instead of an
/// IDLE that never hears of new mail again or a read that waits forever. The probes also keep
/// routers from forgetting a connection that is only waiting for IDLE news.
fn keep_alive(tcp: &TcpStream) {
    let params = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    if let Err(e) = socket2::SockRef::from(tcp).set_tcp_keepalive(&params) {
        tracing::warn!("could not enable TCP keepalive: {e}");
    }
}

/// Reports a connection the server closed as an error. The library takes the end of the stream for
/// the end of the answer: a SEARCH would have found nothing and a SELECT an empty folder, and mail
/// that is still there would count as gone.
#[derive(Debug)]
struct EndIsError(Stream);

impl AsyncRead for EndIsError {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (before, room) = (buf.filled().len(), buf.remaining());
        let res = Pin::new(&mut self.0).poll_read(cx, buf);
        if matches!(res, Poll::Ready(Ok(()))) && room > 0 && buf.filled().len() == before {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed the connection",
            )));
        }
        res
    }
}

impl AsyncWrite for EndIsError {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Sends a command as one packet. The library writes tag, command and line end one by one.
fn buffered(stream: Stream) -> Stream {
    Box::new(tokio::io::BufWriter::new(EndIsError(stream)))
}

pub async fn connect(cfg: &ServerConfig) -> Result<Client> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((cfg.host.as_str(), cfg.port))).await??;
    tcp.set_nodelay(true).ok();
    keep_alive(&tcp);
    match cfg.security {
        Security::Tls => {
            let mut client = Client::new(buffered(tls_wrap(tcp, &cfg.host).await?));
            read_greeting(&mut client).await?;
            Ok(client)
        }
        Security::StartTls => {
            let mut plain = async_imap::Client::new(tcp);
            read_greeting(&mut plain).await?;
            plain.run_command_and_check_ok("STARTTLS", None).await?;
            // The server sends no new greeting after the handshake.
            Ok(Client::new(buffered(
                tls_wrap(plain.into_inner(), &cfg.host).await?,
            )))
        }
        Security::None => {
            let mut client = Client::new(buffered(Box::new(tcp)));
            read_greeting(&mut client).await?;
            Ok(client)
        }
    }
}

struct XOAuth2 {
    payload: String,
    calls: u32,
}

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;

    fn process(&mut self, _challenge: &[u8]) -> String {
        self.calls += 1;
        // A second challenge carries the error details; answering with an empty line makes
        // the server finish with NO instead of waiting.
        if self.calls == 1 {
            self.payload.clone()
        } else {
            String::new()
        }
    }
}

fn login_error(e: async_imap::error::Error) -> AppError {
    use async_imap::error::Error as E;
    match e {
        E::No(msg) | E::Bad(msg) => AppError::Auth(msg),
        other => other.into(),
    }
}

pub async fn login(client: Client, user: &str, secret: &LoginSecret) -> Result<Session> {
    let fut = async {
        match secret {
            LoginSecret::Password(p) => client.login(user, p).await.map_err(|(e, _)| login_error(e)),
            LoginSecret::XOAuth2(token) => client
                .authenticate(
                    "XOAUTH2",
                    XOAuth2 {
                        payload: accounts::oauth::xoauth2_payload(user, token),
                        calls: 0,
                    },
                )
                .await
                .map_err(|(e, _)| login_error(e)),
        }
    };
    timeout(CONNECT_TIMEOUT, fut).await?
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Caps {
    pub idle: bool,
    pub condstore: bool,
    pub move_: bool,
    pub uidplus: bool,
    /// Gmail's extensions, among them its own search syntax.
    pub gmail: bool,
    /// Literals that need no round trip (LITERAL+ or LITERAL-).
    pub literal_plus: bool,
    /// LIST can bring the numbers of every folder along (RFC 5819).
    pub list_status: bool,
}

pub async fn capabilities(session: &mut Session) -> Result<Caps> {
    let caps = session.capabilities().await?;
    Ok(Caps {
        idle: caps.has_str("IDLE"),
        condstore: caps.has_str("CONDSTORE") || caps.has_str("QRESYNC"),
        move_: caps.has_str("MOVE"),
        uidplus: caps.has_str("UIDPLUS"),
        gmail: caps.has_str("X-GM-EXT-1"),
        literal_plus: caps.has_str("LITERAL+") || caps.has_str("LITERAL-"),
        list_status: caps.has_str("LIST-STATUS"),
    })
}

/// Connects and logs in with the stored credentials. A rejected OAuth token is refreshed once.
pub async fn open_session(core: &Core, account: &Account) -> Result<(Session, Caps)> {
    let secret = accounts::login_secret(core, account).await?;
    let client = connect(&account.imap).await?;
    let mut session = match login(client, &account.username, &secret).await {
        Ok(s) => s,
        Err(AppError::Auth(msg)) if matches!(secret, LoginSecret::XOAuth2(_)) => {
            tracing::info!(account = %account.id, "token rejected, refreshing: {msg}");
            accounts::invalidate_access_token(core, &account.id)?;
            let secret = accounts::login_secret(core, account).await?;
            let client = connect(&account.imap).await?;
            login(client, &account.username, &secret).await.map_err(|e| {
                if e.is_auth_error() {
                    AppError::AuthRequired
                } else {
                    e
                }
            })?
        }
        Err(e) => return Err(e),
    };
    let caps = capabilities(&mut session).await?;
    Ok((session, caps))
}

/// Logs in with explicit credentials to check them before an account is saved.
pub async fn verify_login(cfg: &ServerConfig, user: &str, secret: &LoginSecret) -> Result<()> {
    let client = connect(cfg).await?;
    let mut session = login(client, user, secret).await?;
    // Exchange Online accepts the token of a mailbox without IMAP and only refuses what follows.
    if matches!(secret, LoginSecret::XOAuth2(_)) {
        timeout(CONNECT_TIMEOUT, session.examine("INBOX"))
            .await?
            .map_err(login_error)?;
    }
    let _ = session.logout().await;
    Ok(())
}

pub async fn select(session: &mut Session, path: &str, condstore: bool) -> Result<Mailbox> {
    let mb = if condstore {
        session.select_condstore(path).await?
    } else {
        session.select(path).await?
    };
    drain_unsolicited(session);
    Ok(mb)
}

pub fn drain_unsolicited(session: &mut Session) -> usize {
    let mut n = 0;
    while session.unsolicited_responses.try_recv().is_ok() {
        n += 1;
    }
    n
}

/// Collects a FETCH/STORE response stream fully so the connection is ready for the next command.
pub async fn collect<S, T>(stream: S) -> Result<Vec<T>>
where
    S: futures::Stream<Item = async_imap::error::Result<T>>,
{
    Ok(stream.try_collect::<Vec<T>>().await?)
}

/// The UIDs for each of several searches in the selected folder, in one round trip: all commands go
/// out at once. The server answers them one after the other, as RFC 3501 5.5 asks for commands
/// whose answers could be mixed up.
pub async fn uid_searches<const N: usize>(
    session: &mut Session,
    queries: [&str; N],
) -> Result<[HashSet<u32>; N]> {
    let mut tags = Vec::with_capacity(N);
    for query in queries {
        tags.push(session.run_command(format!("UID SEARCH {query}")).await?);
    }
    let mut found = std::array::from_fn(|_| HashSet::new());
    let mut refused = None;
    for (tag, uids) in tags.iter().zip(&mut found) {
        loop {
            let response = session
                .read_response()
                .await
                .ok_or_else(|| AppError::Network("server closed the connection".into()))??;
            match response.parsed() {
                Response::MailboxData(MailboxDatum::Search(list)) => uids.extend(list),
                Response::Done {
                    tag: done,
                    status,
                    information,
                    ..
                } if done == tag => {
                    // The other answers still have to be read.
                    if *status != Status::Ok {
                        let why = information.as_deref().unwrap_or("search refused");
                        refused = Some(AppError::Imap(why.to_string()));
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    refused.map_or(Ok(found), Err)
}

/// What a server says about messages it moved or copied (COPYUID, RFC 4315).
#[derive(Debug, Clone, Default)]
pub struct Moved {
    /// Of the folder they are in now.
    pub uidvalidity: Option<u32>,
    /// From the UID each message had to the one it got. Empty when the server does not say.
    pub uids: HashMap<u32, u32>,
}

/// Moves or copies messages of the selected folder and reads where they went.
pub async fn transfer(session: &mut Session, uids: &[u32], target: &str, copy: bool) -> Result<Moved> {
    if target.contains(['\r', '\n']) {
        return Err(AppError::Invalid("folder name".into()));
    }
    let name = target.replace('\\', "\\\\").replace('"', "\\\"");
    let command = if copy { "COPY" } else { "MOVE" };
    let tag = session
        .run_command(format!("UID {command} {} \"{name}\"", uid_set(uids)))
        .await?;
    let mut moved = Moved::default();
    loop {
        let response = session
            .read_response()
            .await
            .ok_or_else(|| AppError::Network("server closed the connection".into()))??;
        let (code, end) = match response.parsed() {
            Response::Data { code, .. } => (code, None),
            Response::Done {
                tag: done,
                status,
                code,
                information,
            } if *done == tag => (code, Some((status, information))),
            _ => continue,
        };
        if let Some(ResponseCode::CopyUid(uidvalidity, from, to)) = code {
            let (from, to) = (uid_list(from), uid_list(to));
            if from.len() == to.len() {
                moved.uidvalidity = Some(*uidvalidity);
                moved.uids.extend(from.into_iter().zip(to));
            }
        }
        match end {
            Some((Status::Ok, _)) => return Ok(moved),
            Some((_, why)) => {
                return Err(AppError::Imap(
                    why.as_deref().unwrap_or("move refused").to_string(),
                ));
            }
            None => {}
        }
    }
}

fn uid_list(set: &[UidSetMember]) -> Vec<u32> {
    let mut out = Vec::new();
    for member in set {
        match member {
            UidSetMember::Uid(uid) => out.push(*uid),
            UidSetMember::UidRange(range) => out.extend(range.clone()),
        }
    }
    out
}

/// Formats UIDs as a compact IMAP sequence set, e.g. `1:3,7,9:12`.
pub fn uid_set(uids: &[u32]) -> String {
    let mut sorted: Vec<u32> = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        parts.push(if start == end {
            start.to_string()
        } else {
            format!("{start}:{end}")
        });
        i += 1;
    }
    parts.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_uid_sets() {
        assert_eq!(uid_set(&[3, 1, 2, 7, 9, 10, 11, 11]), "1:3,7,9:11");
        assert_eq!(uid_set(&[5]), "5");
        assert_eq!(uid_set(&[]), "");
    }
}
