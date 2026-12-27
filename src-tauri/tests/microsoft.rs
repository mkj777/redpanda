//! Adds an account of an organization on Microsoft 365, with small stand-ins for Microsoft's
//! sign-in, IMAP and SMTP servers on this computer. They answer as Exchange Online does.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use redpanda_lib::accounts::oauth::{ClientCreds, OAuthConfig, OAuthProvider};
use redpanda_lib::accounts::secrets::{Secrets, StoredSecret};
use redpanda_lib::accounts::{self, LoginSecret};
use redpanda_lib::core::{Core, NoEvents};
use redpanda_lib::error::{AppError, Result};
use redpanda_lib::model::{Security, ServerConfig};
use redpanda_lib::service::{AddedAccount, App, NewAccountInput, NewAuth};
use redpanda_lib::store::Db;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ADDRESS: &str = "ada.lovelace@stud.example.edu";
const LOGIN: &str = "al123@example.edu";
const SHARED_APP: &str = "11111111-1111-1111-1111-111111111111";
const OWN_APP: &str = "22222222-2222-2222-2222-222222222222";

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Copy, PartialEq)]
enum Mailbox {
    Open,
    NoSmtp,
    NoImap,
}

struct World {
    app: App,
    core: Arc<Core>,
    log: Log,
    imap: ServerConfig,
    smtp: ServerConfig,
}

fn plain(port: u16) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        security: Security::None,
    }
}

async fn serve<F>(handler: impl Fn(TcpStream) -> F + Send + 'static) -> u16
where
    F: std::future::Future<Output = std::io::Result<()>> + Send + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(handler(s));
        }
    });
    port
}

/// The token endpoint. Tokens carry the number of the request, so a refresh is visible.
async fn token_endpoint(s: TcpStream, log: Log) -> std::io::Result<()> {
    let mut s = BufReader::new(s);
    let mut request = String::new();
    s.read_line(&mut request).await?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        s.read_line(&mut line).await?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    s.read_exact(&mut body).await?;
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let n = {
        let mut log = log.lock().unwrap();
        log.push(format!(
            "token {} {} {}",
            request.split(' ').nth(1).unwrap(),
            form["grant_type"],
            form["client_id"]
        ));
        log.len()
    };
    let claims = format!(r#"{{"preferred_username":"{LOGIN}","tid":"some-organization"}}"#);
    let body = format!(
        r#"{{"access_token":"token{n}","refresh_token":"refresh{n}","expires_in":3600,"id_token":"h.{}.s"}}"#,
        URL_SAFE_NO_PAD.encode(claims)
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.get_mut().write_all((head + &body).as_bytes()).await
}

fn user_of(sasl: &str) -> String {
    let plain = String::from_utf8(STANDARD.decode(sasl.trim()).unwrap()).unwrap();
    let user = plain.strip_prefix("user=").unwrap();
    user.split('\u{1}').next().unwrap().to_string()
}

async fn imap(s: TcpStream, log: Log, mailbox: Mailbox) -> std::io::Result<()> {
    let mut s = BufReader::new(s);
    s.get_mut().write_all(b"* OK ready\r\n").await?;
    let mut line = String::new();
    while s.read_line(&mut line).await? > 0 {
        let (tag, command) = line.trim().split_once(' ').unwrap();
        let command = command.to_ascii_uppercase();
        let answer = if command.starts_with("AUTHENTICATE") {
            s.get_mut().write_all(b"+ \r\n").await?;
            let mut sasl = String::new();
            s.read_line(&mut sasl).await?;
            log.lock().unwrap().push(format!("imap {}", user_of(&sasl)));
            format!("{tag} OK AUTHENTICATE completed.\r\n")
        } else if command.starts_with("LOGOUT") {
            format!("* BYE bye\r\n{tag} OK done\r\n")
        } else if mailbox == Mailbox::NoImap {
            format!("{tag} BAD User is authenticated but not connected.\r\n")
        } else if command.starts_with("CAPABILITY") {
            format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n")
        } else if command.starts_with("EXAMINE") {
            format!("* 0 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n{tag} OK [READ-ONLY] done\r\n")
        } else {
            format!("{tag} OK done\r\n")
        };
        s.get_mut().write_all(answer.as_bytes()).await?;
        line.clear();
    }
    Ok(())
}

async fn smtp(s: TcpStream, log: Log, mailbox: Mailbox) -> std::io::Result<()> {
    let mut s = BufReader::new(s);
    s.get_mut().write_all(b"220 ready\r\n").await?;
    let mut line = String::new();
    while s.read_line(&mut line).await? > 0 {
        let answer = if line.starts_with("EHLO") {
            "250-hello\r\n250 AUTH XOAUTH2\r\n"
        } else if let Some(sasl) = line.strip_prefix("AUTH XOAUTH2 ") {
            log.lock().unwrap().push(format!("smtp {}", user_of(sasl)));
            if mailbox == Mailbox::NoSmtp {
                "535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Tenant. Visit https://aka.ms/smtp_auth_disabled for more information.\r\n"
            } else {
                "235 2.7.0 Authentication successful\r\n"
            }
        } else {
            "250 ok\r\n"
        };
        s.get_mut().write_all(answer.as_bytes()).await?;
        line.clear();
    }
    Ok(())
}

async fn world(mailbox: Mailbox) -> World {
    let log = Log::default();
    let l = log.clone();
    let login = serve(move |s| token_endpoint(s, l.clone())).await;
    let l = log.clone();
    let imap_port = serve(move |s| imap(s, l.clone(), mailbox)).await;
    let l = log.clone();
    let smtp_port = serve(move |s| smtp(s, l.clone(), mailbox)).await;
    let core = Arc::new(Core::new(
        Db::open_in_memory().unwrap(),
        Secrets::from_key(&[9u8; 32]).unwrap(),
        OAuthConfig {
            microsoft: Some(ClientCreds {
                client_id: SHARED_APP.into(),
                client_secret: None,
            }),
            microsoft_login: Some(format!("http://127.0.0.1:{login}")),
            ..Default::default()
        },
        Arc::new(NoEvents),
    ));
    World {
        app: App::new(core.clone()),
        core,
        log,
        imap: plain(imap_port),
        smtp: plain(smtp_port),
    }
}

/// Stands in for the browser: calls the redirect address with `answer` and the right state.
fn browser(answer: &'static str) -> impl FnOnce(&str) -> Result<()> {
    move |url| {
        let url = url::Url::parse(url).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let port = url::Url::parse(&q["redirect_uri"]).unwrap().port().unwrap();
        let state = q["state"].clone();
        tokio::spawn(async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET /?{answer}&state={state} HTTP/1.1\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let _ = s.read_to_end(&mut Vec::new()).await;
        });
        Ok(())
    }
}

impl World {
    async fn add(&self, client_id: Option<&str>, answer: &'static str) -> Result<AddedAccount> {
        self.app
            .add_account(
                NewAccountInput {
                    email: ADDRESS.into(),
                    display_name: "Ada".into(),
                    provider_id: Some("microsoft".into()),
                    username: ADDRESS.into(),
                    imap: self.imap.clone(),
                    smtp: self.smtp.clone(),
                    auth: NewAuth::Oauth {
                        provider: OAuthProvider::Microsoft,
                        client_id: client_id.map(String::from),
                    },
                },
                browser(answer),
            )
            .await
    }

    fn saw(&self, entry: &str) -> bool {
        self.log.lock().unwrap().iter().any(|l| l == entry)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn signs_in_with_the_login_name_and_stays_signed_in_with_its_own_app() {
    let w = world(Mailbox::Open).await;
    let added = w.add(Some(OWN_APP), "code=abc").await.unwrap();
    assert!(!added.sending_blocked);
    assert_eq!(added.account.email, ADDRESS);
    assert_eq!(added.account.username, LOGIN);
    assert!(w.saw(&format!("imap {LOGIN}")) && w.saw(&format!("smtp {LOGIN}")));
    let endpoint = "/stud.example.edu/oauth2/v2.0/token";
    assert!(w.saw(&format!("token {endpoint} authorization_code {OWN_APP}")));

    // Once the access token runs out, a new one comes from the same app and organization.
    let id = &added.account.id;
    accounts::invalidate_access_token(&w.core, id).unwrap();
    let before = w.log.lock().unwrap().len();
    assert!(matches!(
        accounts::login_secret(&w.core, &added.account).await.unwrap(),
        LoginSecret::XOAuth2(_)
    ));
    assert!(w.log.lock().unwrap().len() > before);
    assert!(w.saw(&format!("token {endpoint} refresh_token {OWN_APP}")));
    let stored = w.core.db.with(|c| w.core.secrets.load(c, id)).unwrap();
    assert!(matches!(stored, StoredSecret::Oauth { app: Some(a), .. } if a.client_id == OWN_APP));

    // Signing in again keeps the app.
    w.app.reauth_account(id, None, browser("code=abc")).await.unwrap();
    assert!(!w.log.lock().unwrap().iter().any(|l| l.contains(SHARED_APP)));
}

#[tokio::test(flavor = "multi_thread")]
async fn adds_an_account_that_can_only_read() {
    let w = world(Mailbox::NoSmtp).await;
    let added = w.add(None, "code=abc").await.unwrap();
    assert!(added.sending_blocked);
    assert_eq!(w.app.list_accounts().unwrap().len(), 1);
    assert!(w.saw(&format!(
        "token /common/oauth2/v2.0/token authorization_code {SHARED_APP}"
    )));

    let draft = serde_json::from_value(serde_json::json!({
        "accountId": added.account.id, "to": [{"name": null, "email": "x@example.org"}], "cc": [], "bcc": [],
        "subject": "s", "body": "b", "references": [], "attachments": []
    }))
    .unwrap();
    let sent = w.app.send(draft).await;
    assert!(matches!(sent, Err(AppError::SmtpDisabled(_))), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn says_what_the_organization_does_not_allow() {
    let w = world(Mailbox::NoImap).await;
    let r = w.add(None, "code=abc").await;
    assert!(matches!(r, Err(AppError::ImapDisabled(_))), "{r:?}");

    let r = w
        .add(None, "error=access_denied&error_description=AADSTS90094%3a+Admin")
        .await;
    assert!(matches!(r, Err(AppError::OrgConsent(_))), "{r:?}");
    let r = w.add(Some("not an id"), "code=abc").await;
    assert!(matches!(r, Err(AppError::OAuthClient(_))), "{r:?}");
    assert!(w.app.list_accounts().unwrap().is_empty());
}
