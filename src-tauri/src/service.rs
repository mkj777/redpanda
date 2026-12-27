//! Application logic behind the Tauri commands. Kept free of Tauri types so it can be driven
//! from integration tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::accounts::discovery::{self, DiscoveryResult};
use crate::accounts::oauth::{self, OAuthConfig, OAuthProvider, OwnApp};
use crate::accounts::secrets::StoredSecret;
use crate::accounts::{providers, LoginSecret, ACCOUNT_COLORS};
use crate::core::Core;
use crate::error::{AppError, Result};
use crate::mime;
use crate::model::*;
use crate::send::{compose, smtp};
use crate::store::list::{list_messages_with, Place};
use crate::store::queries::{self, FolderRow, MessageRef, StoredMessage};
use crate::sync::engine::Hit;
use crate::sync::moves::Moving;
use crate::sync::{imap_conn, Job, RawMail, SyncManager};
use crate::undo;
use crate::unsubscribe::{self, Method as UnsubscribeMethod};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    #[serde(flatten)]
    pub account: Account,
    /// Further addresses the account can send from.
    pub aliases: Vec<Address>,
    pub status: SyncState,
    pub status_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NewAuth {
    Password {
        password: String,
    },
    Oauth {
        provider: OAuthProvider,
        /// A Microsoft client ID typed in the wizard, instead of the one redpanda has.
        #[serde(default, rename = "clientId")]
        client_id: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAccountInput {
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub provider_id: Option<String>,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub auth: NewAuth,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedAccount {
    #[serde(flatten)]
    pub account: Account,
    /// The organization allows reading but not sending over SMTP.
    pub sending_blocked: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderList {
    pub folders: Vec<Folder>,
    pub unified: UnifiedCounts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStatus {
    pub google: bool,
    pub microsoft: bool,
    /// Not a secret. The wizard names it in the request to an organization's IT.
    pub microsoft_client_id: Option<String>,
    pub config_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    Seen,
    Flagged,
}

/// File types that are never opened directly, only saved.
pub(crate) const BLOCKED_EXTENSIONS: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "scr",
    "pif",
    "msi",
    "msp",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "lnk",
    "jar",
    "cpl",
    "reg",
    "scf",
    "url",
    "application",
    "appref-ms",
];

pub struct App {
    pub core: Arc<Core>,
    pub sync: SyncManager,
    oauth_cancel: Mutex<Option<oneshot::Sender<()>>>,
    /// What the last few searches in the search box found on the servers, newest last.
    server_hits: Mutex<Vec<(String, Vec<Hit>)>>,
    /// Whether the window groups conversations, so the tray counts the same way.
    threads: AtomicBool,
    pub(crate) undo_log: Mutex<undo::Log>,
}

/// How long a search waits for the servers. A slow or offline account must not hold it up.
const SERVER_SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Searches in the search box whose server hits are kept, so going back to one still has them.
const KEPT_SEARCHES: usize = 8;

/// Microsoft just issued the token, so a mailbox that refuses it does not allow IMAP.
async fn verify_imap(
    auth_type: AuthType,
    cfg: &ServerConfig,
    username: &str,
    secret: &LoginSecret,
) -> Result<()> {
    match imap_conn::verify_login(cfg, username, secret).await {
        Err(AppError::Auth(msg)) if auth_type == AuthType::OauthMicrosoft => Err(AppError::ImapDisabled(msg)),
        r => r,
    }
}

impl App {
    pub fn new(core: Arc<Core>) -> App {
        App {
            sync: SyncManager::new(core.clone()),
            core,
            oauth_cancel: Mutex::new(None),
            server_hits: Mutex::new(Vec::new()),
            threads: AtomicBool::new(true),
            undo_log: Mutex::default(),
        }
    }

    /// Builds texts and previews again when [`crate::mime::parse::clean_preview`] or the way text
    /// is made from HTML changed since. In small batches, so the app keeps responding.
    pub fn refresh_previews(&self) -> Result<()> {
        let db = &self.core.db;
        let stored = db.with(|c| queries::get_setting(c, SETTING_PREVIEW_VERSION))?;
        if stored.as_deref() == Some(PREVIEW_VERSION) {
            return Ok(());
        }
        // Since version 3 texts come from the HTML; after that only script texts needed fixing.
        let since_html = stored.and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v >= 3);
        // Opened mails: their text is made again from the stored message.
        let mut after = 0;
        loop {
            let batch = db.read(|c| queries::stored_messages(c, after, 50))?;
            let Some(last) = batch.last() else { break };
            after = last.0;
            let texts: Vec<_> = batch
                .iter()
                .map(|(id, raw)| (*id, mime::parse::text_of(raw)))
                .collect();
            db.with(|c| {
                let tx = c.transaction()?;
                for (id, text) in &texts {
                    queries::set_body_text(&tx, *id, text.as_deref())?;
                    let preview = text.as_deref().map(mime::parse::clean_preview);
                    if let Some(p) = preview.filter(|p| !p.is_empty()) {
                        queries::set_preview(&tx, *id, &p)?;
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
        }
        // Mails whose text was only read ahead get it again from the server, newest first. Until
        // then their preview is cleaned as it is.
        if since_html {
            db.with(|c| queries::reload_script_texts(c))?;
        } else {
            db.with(|c| queries::reload_texts(c))?;
        }
        let mut after = 0;
        loop {
            let batch = db.read(|c| queries::preview_sources(c, after, 500))?;
            let Some(last) = batch.last() else { break };
            after = last.0;
            db.with(|c| {
                let tx = c.transaction()?;
                for (id, preview) in &batch {
                    let fresh = mime::parse::clean_preview(preview);
                    if fresh != *preview {
                        queries::set_preview(&tx, *id, &fresh)?;
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
        }
        db.with(|c| queries::set_setting(c, SETTING_PREVIEW_VERSION, PREVIEW_VERSION))?;
        self.core.mail_changed("", None);
        Ok(())
    }

    /// Notes that the update to `version` is being installed, so the start after it shows the
    /// window even though the installer passes on `--autostart`.
    pub fn note_update_install(&self, version: &str) -> Result<()> {
        self.core
            .db
            .with(|c| queries::set_setting(c, SETTING_INSTALLING_UPDATE, version))
    }

    /// Whether this start follows an update to `version`. Answers once.
    pub fn started_after_update(&self, version: &str) -> Result<bool> {
        self.core.db.with(|c| {
            let noted = queries::get_setting(c, SETTING_INSTALLING_UPDATE)?;
            if noted.is_some() {
                queries::set_setting(c, SETTING_INSTALLING_UPDATE, "")?;
            }
            Ok(noted.as_deref() == Some(version))
        })
    }

    /// Cleans the stored HTML of loaded mails again when the sanitizer rules changed since.
    pub fn refresh_stored_html(&self) -> Result<()> {
        let db = &self.core.db;
        if db
            .with(|c| queries::get_setting(c, SETTING_HTML_VERSION))?
            .as_deref()
            == Some(HTML_VERSION)
        {
            return Ok(());
        }
        let mut after = 0;
        while let Some((id, raw)) = db.read(|c| queries::next_html_body(c, after))? {
            after = id;
            let parsed = mime::parse::parse_body(&raw);
            db.with(|c| queries::update_html(c, id, parsed.html.as_deref(), parsed.has_remote))?;
        }
        db.with(|c| queries::set_setting(c, SETTING_HTML_VERSION, HTML_VERSION))
    }

    // -----------------------------------------------------------------------------------------
    // Accounts

    pub fn list_accounts(&self) -> Result<Vec<AccountView>> {
        self.core.db.read(|c| {
            let mut out = Vec::new();
            for account in queries::list_accounts(c)? {
                let status = self.sync.status(&account.id);
                out.push(AccountView {
                    aliases: queries::aliases(c, &account.id)?,
                    status: status.as_ref().map_or(SyncState::Syncing, |s| s.state),
                    status_error: status.and_then(|s| s.error),
                    account,
                });
            }
            Ok(out)
        })
    }

    pub async fn discover(&self, email: &str) -> DiscoveryResult {
        discovery::discover(&self.core.http, email).await
    }

    pub fn oauth_status(&self) -> OAuthStatus {
        // Re-read the file so users can add IDs without restarting.
        let cfg = OAuthConfig::load();
        let status = OAuthStatus {
            google: cfg.google.is_some(),
            microsoft: cfg.microsoft.is_some(),
            microsoft_client_id: cfg.microsoft.as_ref().map(|c| c.client_id.clone()),
            config_path: OAuthConfig::config_path().map(|p| p.display().to_string()),
        };
        if let Ok(mut c) = self.core.oauth.write() {
            *c = cfg;
        }
        status
    }

    pub fn cancel_oauth(&self) {
        if let Some(tx) = self.oauth_cancel.lock().ok().and_then(|mut c| c.take()) {
            let _ = tx.send(());
        }
    }

    async fn run_oauth(
        &self,
        provider: OAuthProvider,
        app: Option<&OwnApp>,
        login_hint: Option<&str>,
        open: impl FnOnce(&str) -> Result<()>,
    ) -> Result<oauth::TokenSet> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut c) = self.oauth_cancel.lock() {
            if let Some(old) = c.replace(tx) {
                let _ = old.send(());
            }
        }
        let config = self.core.oauth_config();
        oauth::authorize(&self.core.http, &config, provider, app, login_hint, open, rx).await
    }

    pub async fn add_account(
        &self,
        input: NewAccountInput,
        open: impl FnOnce(&str) -> Result<()>,
    ) -> Result<AddedAccount> {
        let mut email = input.email.trim().to_lowercase();
        if discovery::split_email(&email).is_none() {
            return Err(AppError::Invalid("invalid email address".into()));
        }
        let provider = input
            .provider_id
            .as_deref()
            .and_then(providers::by_id)
            .or_else(|| providers::by_imap_host(&input.imap.host));
        let mut username = input.username.trim().to_string();

        let (auth_type, secret, stored) = match &input.auth {
            NewAuth::Password { password } => {
                let auth_type = match provider.map(|p| p.auth) {
                    Some(AuthType::AppPassword) => AuthType::AppPassword,
                    _ => AuthType::Password,
                };
                (
                    auth_type,
                    LoginSecret::Password(password.clone()),
                    StoredSecret::Password {
                        password: password.clone(),
                    },
                )
            }
            NewAuth::Oauth {
                provider: p,
                client_id,
            } => {
                let app = client_id
                    .as_deref()
                    .filter(|id| *p == OAuthProvider::Microsoft && !id.trim().is_empty())
                    .map(|id| OwnApp::new(id, &email))
                    .transpose()?;
                let tokens = self.run_oauth(*p, app.as_ref(), Some(&email), open).await?;
                // The account the user picked in the browser wins over the typed address.
                let (signed_in, login) = tokens.identity(&email);
                if signed_in != email || tokens.login.is_some() {
                    email = signed_in;
                    username = login;
                }
                let auth_type = match p {
                    OAuthProvider::Google => AuthType::OauthGoogle,
                    OAuthProvider::Microsoft => AuthType::OauthMicrosoft,
                };
                (
                    auth_type,
                    LoginSecret::XOAuth2(tokens.access_token.clone()),
                    StoredSecret::Oauth {
                        access_token: tokens.access_token,
                        refresh_token: tokens.refresh_token.unwrap_or_default(),
                        expires_at: tokens.expires_at,
                        app,
                    },
                )
            }
        };
        if username.is_empty() {
            username = email.clone();
        }
        if self
            .core
            .db
            .read(|c| queries::account_exists_for_email(c, &email))?
        {
            return Err(AppError::Invalid(format!("{email} is already set up")));
        }

        verify_imap(auth_type, &input.imap, &username, &secret).await?;
        let sending_blocked = match smtp::verify_login(&input.smtp, &username, &secret).await {
            Ok(()) => false,
            Err(AppError::SmtpDisabled(msg)) => {
                tracing::warn!("the account can read but not send: {msg}");
                true
            }
            Err(e) => return Err(e),
        };

        let count = self.core.db.read(queries::list_accounts)?.len();
        let display_name = if input.display_name.trim().is_empty() {
            email.split('@').next().unwrap_or_default().to_string()
        } else {
            input.display_name.trim().to_string()
        };
        let account = Account {
            id: uuid::Uuid::new_v4().to_string(),
            email,
            display_name,
            provider: provider.map_or("custom", |p| p.id).to_string(),
            auth_type,
            username,
            imap: input.imap,
            smtp: input.smtp,
            color: ACCOUNT_COLORS[count % ACCOUNT_COLORS.len()].to_string(),
            sent_saved_by_server: provider.is_some_and(|p| p.sent_saved_by_server),
            is_gmail: provider.is_some_and(|p| p.is_gmail),
        };
        self.core.db.with(|c| {
            let tx = c.transaction()?;
            queries::insert_account(&tx, &account)?;
            self.core.secrets.store(&tx, &account.id, &stored)?;
            tx.commit()?;
            Ok(())
        })?;
        self.sync.start(&account.id);
        Ok(AddedAccount {
            account,
            sending_blocked,
        })
    }

    pub async fn reauth_account(
        &self,
        account_id: &str,
        password: Option<String>,
        open: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let account = self.core.db.read(|c| queries::get_account(c, account_id))?;
        let (secret, stored) = match OAuthProvider::from_auth_type(account.auth_type) {
            Some(p) => {
                // An unreadable old secret must not stop the sign-in that replaces it.
                let app = match self.core.db.with(|c| self.core.secrets.load(c, account_id)) {
                    Ok(StoredSecret::Oauth { app, .. }) => app,
                    _ => None,
                };
                let tokens = self
                    .run_oauth(p, app.as_ref(), Some(&account.username), open)
                    .await?;
                if !tokens.belongs_to(&account.email, &account.username) {
                    return Err(AppError::Invalid(format!(
                        "signed in as {}, expected {}",
                        tokens.email.or(tokens.login).unwrap_or_default(),
                        account.email
                    )));
                }
                (
                    LoginSecret::XOAuth2(tokens.access_token.clone()),
                    StoredSecret::Oauth {
                        access_token: tokens.access_token,
                        refresh_token: tokens.refresh_token.unwrap_or_default(),
                        expires_at: tokens.expires_at,
                        app,
                    },
                )
            }
            None => {
                let password = password.ok_or_else(|| AppError::Invalid("password required".into()))?;
                (
                    LoginSecret::Password(password.clone()),
                    StoredSecret::Password { password },
                )
            }
        };
        verify_imap(account.auth_type, &account.imap, &account.username, &secret).await?;
        self.core
            .db
            .with(|c| self.core.secrets.store(c, &account.id, &stored))?;
        self.sync.stop(&account.id);
        self.sync.start(&account.id);
        Ok(())
    }

    pub fn update_account(&self, account_id: &str, display_name: &str, color: &str) -> Result<()> {
        self.core
            .db
            .with(|c| queries::update_account_profile(c, account_id, display_name.trim(), color))
    }

    pub fn remove_account(&self, account_id: &str) -> Result<()> {
        self.sync.stop(account_id);
        self.core.db.with(|c| queries::delete_account(c, account_id))?;
        self.core.mail_changed(account_id, None);
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Folders and messages

    /// Remembers how the window counts. True if that changed, so the tray count is stale.
    pub fn set_threads(&self, threads: bool) -> bool {
        self.threads.swap(threads, Ordering::Relaxed) != threads
    }

    pub fn list_folders(&self, threads: bool) -> Result<FolderList> {
        self.core.db.read(|c| {
            Ok(FolderList {
                folders: queries::list_folders(c, threads)?,
                unified: queries::unified_counts(c, threads)?,
            })
        })
    }

    pub fn list_messages(&self, view: &View, offset: u32, limit: u32, threads: bool) -> Result<MessagePage> {
        self.list_messages_after(view, None, offset, limit, threads)
    }

    /// Like `list_messages`, for the rows after the one at `after`. Going on from there costs the
    /// same however far down the list is, and rows that came in on top do not shift the page.
    pub fn list_messages_after(
        &self,
        view: &View,
        after: Option<Place>,
        offset: u32,
        limit: u32,
        threads: bool,
    ) -> Result<MessagePage> {
        let hits = match view {
            View::Search { query } => self
                .server_hits
                .lock()
                .ok()
                .and_then(|kept| kept.iter().find(|(q, _)| q == query).map(|(_, h)| h.clone()))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.core
            .db
            .read(|c| list_messages_with(c, view, after, offset, limit.clamp(1, 500), threads, &hits))
    }

    /// Searches every account on its server, for the search box. The hits show up in the search
    /// view for this query from then on, next to what the local index finds. Returns how many
    /// messages the servers found.
    pub async fn search_server(&self, query: &str) -> Result<usize> {
        let hits = self.server_hits_for(query).await?;
        let n = hits.len();
        if let Ok(mut kept) = self.server_hits.lock() {
            kept.retain(|(q, _)| q != query);
            kept.push((query.to_string(), hits));
            if kept.len() > KEPT_SEARCHES {
                kept.remove(0);
            }
        }
        Ok(n)
    }

    /// A search over the local index and the servers, without touching what the search box
    /// keeps. For Claude.
    pub async fn search_everywhere(&self, query: &str, limit: u32) -> Result<MessagePage> {
        let hits = self.server_hits_for(query).await?;
        let view = View::Search {
            query: query.to_string(),
        };
        self.core
            .db
            .read(|c| list_messages_with(c, &view, None, 0, limit.clamp(1, 500), false, &hits))
    }

    /// What the servers of all accounts find, each on its own search connection. Accounts that
    /// fail or take too long add nothing.
    async fn server_hits_for(&self, query: &str) -> Result<Vec<Hit>> {
        let accounts = self.core.db.read(queries::list_accounts)?;
        let runs = accounts.iter().map(|a| async move {
            match tokio::time::timeout(SERVER_SEARCH_TIMEOUT, self.sync.search(&a.id, query)).await {
                Ok(Ok(hits)) => hits,
                Ok(Err(e)) => {
                    tracing::info!(account = %a.id, "search on the server failed: {e}");
                    Vec::new()
                }
                Err(_) => {
                    tracing::info!(account = %a.id, "search on the server took too long");
                    Vec::new()
                }
            }
        });
        Ok(futures::future::join_all(runs)
            .await
            .into_iter()
            .flatten()
            .collect())
    }

    pub fn open_folder(&self, folder_id: i64) -> Result<()> {
        let folder = self.core.db.read(|c| queries::get_folder(c, folder_id))?;
        self.sync
            .enqueue(&folder.account_id, Job::SyncFolder { folder_id });
        Ok(())
    }

    pub fn sync_now(&self, account_id: Option<&str>) {
        self.sync.sync_all(account_id);
    }

    pub async fn load_older(&self, folder_id: i64) -> Result<bool> {
        let folder = self.core.db.read(|c| queries::get_folder(c, folder_id))?;
        self.sync
            .run(&folder.account_id, Job::LoadOlder { folder_id })
            .await
    }

    pub async fn get_message(&self, id: i64) -> Result<MessageDetail> {
        if let Some(detail) = self.core.db.read(|c| stored_detail(c, id))? {
            return Ok(detail);
        }
        let account_id = self.core.db.read(|c| queries::get_summary(c, id))?.account_id;
        self.sync
            .run(&account_id, Job::FetchBody { message_id: id })
            .await?;
        self.core
            .db
            .read(|c| stored_detail(c, id))?
            .ok_or_else(|| AppError::NotFound(format!("message {id}")))
    }

    /// All messages of the conversation `id` belongs to, oldest first, one per Message-ID.
    pub fn get_thread(&self, id: i64) -> Result<Vec<MessageSummary>> {
        self.core.db.read(|c| {
            let m = queries::get_summary(c, id)?;
            let ids = queries::thread_messages(c, &m.account_id, &m.thread_key)?;
            let mut known = std::collections::HashMap::new();
            let mut out: Vec<MessageSummary> = Vec::new();
            for tid in ids {
                let s = queries::get_summary(c, tid)?;
                let extras = queries::header_extras(c, tid)?;
                let key = extras.message_id.unwrap_or_else(|| format!("local:{tid}"));
                match known.get(&key) {
                    None => {
                        known.insert(key, out.len());
                        out.push(s);
                    }
                    // The unread copy stands for the mail, so opening it marks it as read.
                    Some(&i) if out[i].seen && !s.seen => out[i] = s,
                    Some(_) => {}
                }
            }
            Ok(out)
        })
    }

    /// With `threads`, an id stands for every message of its conversation in the same folder.
    fn refs(&self, ids: &[i64], threads: bool) -> Result<Vec<MessageRef>> {
        self.core.db.read(|c| {
            let mut all = ids.to_vec();
            if threads {
                for m in queries::message_refs(c, ids)? {
                    let s = queries::get_summary(c, m.id)?;
                    let mut stmt = c.prepare_cached(
                        "SELECT id FROM messages INDEXED BY messages_thread WHERE account_id = ?1 AND thread_key = ?2 AND folder_id = ?3",
                    )?;
                    let more = stmt.query_map(rusqlite::params![m.account_id, s.thread_key, m.folder_id], |r| r.get::<_, i64>(0))?;
                    for id in more {
                        let id = id?;
                        if !all.contains(&id) {
                            all.push(id);
                        }
                    }
                }
            }
            queries::message_refs(c, &all)
        })
    }

    fn group(refs: Vec<MessageRef>) -> BTreeMap<(String, i64), Vec<MessageRef>> {
        let mut groups: BTreeMap<(String, i64), Vec<MessageRef>> = BTreeMap::new();
        for r in refs {
            groups
                .entry((r.account_id.clone(), r.folder_id))
                .or_default()
                .push(r);
        }
        groups
    }

    /// Sets or clears a flag. With `view`, each message stands for a conversation row there, and
    /// the flag also goes to the other mails of the conversation that the view covers.
    ///
    /// Like everything here that marks or moves mail, it returns the number to take it back with
    /// ([`App::undo`]), or `None` when nothing changed that can be taken back.
    pub fn set_flags(
        &self,
        ids: &[i64],
        flag: FlagKind,
        value: bool,
        view: Option<&View>,
    ) -> Result<Option<u32>> {
        let refs = self.core.db.read(|c| match view {
            Some(view) => queries::message_refs(c, &queries::row_messages(c, view, ids)?),
            // A mail that is read is read in every folder it lies in.
            None if value && matches!(flag, FlagKind::Seen) => {
                queries::message_refs(c, &queries::with_copies(c, ids)?)
            }
            None => queries::message_refs(c, ids),
        })?;
        let changes = self.flag(refs, flag, value)?;
        Ok(self.note(changes))
    }

    /// Sets or clears a flag on exactly these mails.
    pub(crate) fn flag(
        &self,
        refs: Vec<MessageRef>,
        flag: FlagKind,
        value: bool,
    ) -> Result<Vec<undo::Change>> {
        let mut changes = Vec::new();
        let listed: std::collections::HashSet<i64> = refs.iter().map(|r| r.id).collect();
        for ((account_id, folder_id), msgs) in Self::group(refs) {
            let account = self.core.db.read(|c| queries::get_account(c, &account_id))?;
            let changed: Vec<&MessageRef> = msgs
                .iter()
                .filter(|m| match flag {
                    FlagKind::Seen => m.seen != value,
                    FlagKind::Flagged => m.flagged != value,
                })
                .collect();
            if changed.is_empty() {
                continue;
            }
            let uids: Vec<u32> = changed.iter().map(|m| m.uid).collect();
            let uidvalidity = self.core.db.with(|c| {
                let tx = c.transaction()?;
                for m in &changed {
                    match flag {
                        FlagKind::Seen => queries::set_seen(&tx, m.id, value)?,
                        FlagKind::Flagged => queries::set_flagged(&tx, m.id, value)?,
                    }
                    if account.is_gmail {
                        // Gmail flags are per message, not per label: update the other copies.
                        for (id, folder) in queries::flag_copies(&tx, m.id, flag == FlagKind::Seen, value)? {
                            // Those listed here themselves count with their own folder.
                            if flag == FlagKind::Seen && !listed.contains(&id) {
                                queries::adjust_unread(&tx, folder, if value { -1 } else { 1 })?;
                            }
                        }
                    }
                }
                if matches!(flag, FlagKind::Seen) {
                    let delta = if value {
                        -(changed.len() as i64)
                    } else {
                        changed.len() as i64
                    };
                    queries::adjust_unread(&tx, folder_id, delta)?;
                }
                tx.commit()?;
                // Still under the database lock, so a sync never sees the one without the other.
                self.sync.enqueue(
                    &account_id,
                    Job::SetFlag {
                        folder_id,
                        uids: uids.clone(),
                        flag: match flag {
                            FlagKind::Seen => "\\Seen",
                            FlagKind::Flagged => "\\Flagged",
                        },
                        add: value,
                    },
                );
                Ok(queries::get_folder(c, folder_id)?.uidvalidity)
            })?;
            self.core.mail_changed(&account_id, Some(folder_id));
            changes.push(undo::Change::Flag {
                account_id,
                folder_id,
                uidvalidity,
                uids,
                flag,
                value,
            });
        }
        Ok(changes)
    }

    /// Takes mails out of the database that leave the folder, and returns them.
    pub(crate) fn remove_locally(
        &self,
        account_id: &str,
        folder_id: i64,
        msgs: &[MessageRef],
    ) -> Result<Vec<StoredMessage>> {
        let removed = self.core.db.with(|c| {
            let tx = c.transaction()?;
            let mut removed = Vec::with_capacity(msgs.len());
            for m in msgs {
                removed.extend(queries::stored_message(&tx, m.id)?);
            }
            // Before they are gone, so a sync under way does not bring them back.
            if let Some(actions) = self.sync.actions(account_id) {
                // On its way back the row does not say that its text is still to load.
                for m in &mut removed {
                    m.text_pending |= actions.returning.awaits_text(folder_id, m.uid);
                }
                actions.removing(folder_id, removed.iter().map(|m| m.uid));
            }
            queries::delete_messages(&tx, &removed.iter().map(|m| m.id).collect::<Vec<_>>())?;
            let unread = removed.iter().filter(|m| !m.seen).count() as i64;
            queries::adjust_unread(&tx, folder_id, -unread)?;
            tx.commit()?;
            Ok(removed)
        })?;
        self.core.mail_changed(account_id, Some(folder_id));
        Ok(removed)
    }

    /// Moves mails of one folder into another of the same account.
    fn move_group(
        &self,
        account_id: String,
        folder_id: i64,
        msgs: &[MessageRef],
        target: &FolderRow,
    ) -> Result<Option<undo::Change>> {
        let uidvalidity = self
            .core
            .db
            .read(|c| queries::get_folder(c, folder_id))?
            .uidvalidity;
        let messages = self.remove_locally(&account_id, folder_id, msgs)?;
        if messages.is_empty() {
            return Ok(None);
        }
        let moving = Arc::new(Moving::default());
        self.sync.enqueue(
            &account_id,
            Job::Move {
                folder_id,
                uids: messages.iter().map(|m| m.uid).collect(),
                target_id: target.id,
                target_path: target.path.clone(),
                moving: moving.clone(),
            },
        );
        if !target.hidden {
            self.sync
                .enqueue(&account_id, Job::SyncFolder { folder_id: target.id });
        }
        Ok(Some(undo::Change::Move {
            account_id,
            folder_id,
            uidvalidity,
            target_id: target.id,
            messages,
            moving,
        }))
    }

    pub fn move_messages(&self, ids: &[i64], target_folder_id: i64, threads: bool) -> Result<Option<u32>> {
        let target = self.core.db.read(|c| queries::get_folder(c, target_folder_id))?;
        let refs = self.refs(ids, threads)?;
        let mut changes = Vec::new();
        for ((account_id, folder_id), msgs) in Self::group(refs) {
            if account_id != target.account_id || folder_id == target.id {
                continue;
            }
            changes.extend(self.move_group(account_id, folder_id, &msgs, &target)?);
        }
        Ok(self.note(changes))
    }

    /// Moves to the trash. What lies there already is deleted for good, which cannot be taken back.
    pub fn delete_messages(&self, ids: &[i64], threads: bool) -> Result<Option<u32>> {
        let refs = self.refs(ids, threads)?;
        let mut changes = Vec::new();
        for ((account_id, folder_id), msgs) in Self::group(refs) {
            let (folder, trash) = self.core.db.with(|c| {
                Ok((
                    queries::get_folder(c, folder_id)?,
                    queries::folder_by_role(c, &account_id, "trash")?,
                ))
            })?;
            match trash {
                Some(t) if folder.role != "trash" => {
                    changes.extend(self.move_group(account_id, folder_id, &msgs, &t)?);
                }
                _ => {
                    let removed = self.remove_locally(&account_id, folder_id, &msgs)?;
                    let uids = removed.iter().map(|m| m.uid).collect();
                    self.sync.enqueue(&account_id, Job::Expunge { folder_id, uids });
                }
            }
        }
        Ok(self.note(changes))
    }

    pub fn archive_messages(&self, ids: &[i64], threads: bool) -> Result<Option<u32>> {
        self.move_to_role(
            ids,
            threads,
            |gmail| if gmail { "all" } else { "archive" },
            || AppError::NoArchiveFolder,
        )
    }

    /// Moves messages to their account's spam folder, or with `junk` off back to its inbox.
    pub fn mark_junk(&self, ids: &[i64], junk: bool, threads: bool) -> Result<Option<u32>> {
        let role = if junk { "junk" } else { "inbox" };
        self.move_to_role(
            ids,
            threads,
            |_| role,
            || AppError::Invalid(if junk { "no_junk_folder" } else { "no_inbox" }.into()),
        )
    }

    /// Moves messages to the folder with the role `role_of` names for their account (it gets
    /// whether the account is Gmail). Every account is checked first, so nothing is half moved
    /// when one has no such folder.
    fn move_to_role(
        &self,
        ids: &[i64],
        threads: bool,
        role_of: impl Fn(bool) -> &'static str,
        missing: impl Fn() -> AppError,
    ) -> Result<Option<u32>> {
        let refs = self.refs(ids, threads)?;
        let groups = Self::group(refs);
        let mut targets = BTreeMap::new();
        for (account_id, _) in groups.keys() {
            let account = self.core.db.read(|c| queries::get_account(c, account_id))?;
            let role = role_of(account.is_gmail);
            let target = self
                .core
                .db
                .read(|c| queries::folder_by_role(c, account_id, role))?
                .ok_or_else(&missing)?;
            targets.insert(account_id.clone(), target);
        }
        let mut changes = Vec::new();
        for ((account_id, folder_id), msgs) in groups {
            let target = &targets[&account_id];
            if target.id == folder_id {
                continue;
            }
            changes.extend(self.move_group(account_id, folder_id, &msgs, target)?);
        }
        Ok(self.note(changes))
    }

    pub async fn create_archive_folder(&self, account_id: &str) -> Result<()> {
        let path = "Archive";
        self.sync
            .run(account_id, Job::CreateFolder { path: path.into() })
            .await?;
        self.core.db.with(|c| {
            queries::upsert_folder(
                c,
                account_id,
                &queries::FolderUpsert {
                    path,
                    name: path,
                    depth: 0,
                    role: "archive",
                    hidden: false,
                },
            )
        })?;
        self.core.mail_changed(account_id, None);
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Reading pane helpers

    pub fn allow_remote_content(&self, sender: &str) -> Result<()> {
        self.core.db.with(|c| queries::allow_remote_content(c, sender))
    }

    /// Name, MIME type and content of an attachment, from the stored raw message.
    pub(crate) fn attachment(&self, message_id: i64, index: u32) -> Result<(String, String, Vec<u8>)> {
        let raw = self
            .core
            .db
            .read(|c| queries::get_raw(c, message_id))?
            .ok_or_else(|| AppError::NotFound("message body".into()))?;
        mime::parse::attachment(&raw, index).ok_or_else(|| AppError::NotFound("attachment".into()))
    }

    /// Writes the attachment to a temporary file, to open it with the default app or drag it
    /// out of the window. A copy from before is used again while it is unchanged: a PDF open in
    /// a viewer is locked against writing, and dragging it out should still work. Each
    /// attachment gets its own folder, since two of one mail can carry the same name.
    pub fn attachment_temp_file(&self, message_id: i64, index: u32) -> Result<PathBuf> {
        let (name, _, bytes) = self.attachment(message_id, index)?;
        let dir = std::env::temp_dir()
            .join("redpanda")
            .join(format!("{message_id}-{index}"));
        std::fs::create_dir_all(&dir).map_err(|e| AppError::Other(e.to_string()))?;
        let path = dir.join(name);
        // One copy at a time: a second click on Open would otherwise find the first copy half
        // written and start it over, under the program that is already opening it.
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        if !std::fs::read(&path).is_ok_and(|old| old == bytes) {
            std::fs::write(&path, bytes).map_err(|e| AppError::Other(e.to_string()))?;
        }
        mark_from_internet(&path);
        Ok(path)
    }

    // -----------------------------------------------------------------------------------------
    // Downloads

    /// Saves an attachment into `dir`, the Downloads folder, without asking: under its own name,
    /// or "name (1).pdf" when that is taken. It then heads the download list.
    pub fn download_attachment(&self, message_id: i64, index: u32, dir: &Path) -> Result<Download> {
        let (name, _, bytes) = self.attachment(message_id, index)?;
        let (account_id, message_key) = self.core.db.read(|c| queries::message_identity(c, message_id))?;
        let path = write_new_file(dir, &name, &bytes)?;
        mark_from_internet(&path);
        let path_str = path.to_string_lossy().into_owned();
        let size = bytes.len() as i64;
        let id = self.core.db.with(|c| {
            queries::add_download(c, &account_id, message_key.as_deref(), index, &path_str, size)
        })?;
        Ok(Download {
            id,
            account_id,
            message_key,
            index,
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size,
            created_at: crate::store::now(),
            exists: true,
            path: path_str,
        })
    }

    /// The download list, newest first, with whether each file is still there.
    pub fn list_downloads(&self) -> Result<Vec<Download>> {
        let mut list = self.core.db.read(queries::list_downloads)?;
        for d in &mut list {
            d.exists = Path::new(&d.path).is_file();
        }
        Ok(list)
    }

    /// The file of a download list entry, while it still exists.
    pub fn download_file(&self, id: i64) -> Result<PathBuf> {
        let path = self
            .core
            .db
            .read(|c| queries::download_path(c, id))?
            .ok_or_else(|| AppError::NotFound("download".into()))?;
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(AppError::Invalid("file_gone".into()));
        }
        Ok(path)
    }

    pub fn remove_download(&self, id: i64) -> Result<()> {
        self.core.db.with(|c| queries::remove_download(c, id))
    }

    pub fn clear_downloads(&self) -> Result<()> {
        self.core.db.with(|c| queries::clear_downloads(c))
    }

    // -----------------------------------------------------------------------------------------
    // Newsletters

    pub fn list_subscriptions(&self) -> Result<Vec<Subscription>> {
        let now = crate::store::now();
        let (recent, active) = (now - 30 * 86_400, now - 183 * 86_400);
        self.core
            .db
            .read(|c| queries::list_subscriptions(c, recent, active))
    }

    /// Unsubscribes from the newsletter `message_id` came from, the best way its sender offers.
    /// With `page` it opens the unsubscribe page instead, the fallback when the other ways fail.
    pub async fn unsubscribe(
        &self,
        message_id: i64,
        page: bool,
        open_url: impl FnOnce(&str) -> Result<()>,
    ) -> Result<UnsubscribeMethod> {
        let row = self
            .core
            .db
            .read(|c| queries::unsubscribe_row(c, message_id))?
            .ok_or_else(|| AppError::NotFound("unsubscribe".into()))?;
        // Answering spam would only confirm the address.
        if row.folder_role == "junk" {
            return Err(AppError::Invalid("unsubscribe_junk".into()));
        }
        let u = &row.unsubscribe;
        let method = if page {
            UnsubscribeMethod::Web
        } else {
            u.method()
                .ok_or_else(|| AppError::NotFound("unsubscribe".into()))?
        };
        match method {
            UnsubscribeMethod::OneClick => {
                unsubscribe::one_click(u.url.as_deref().unwrap_or_default()).await?
            }
            UnsubscribeMethod::Mail => {
                let mailto = u
                    .mailto
                    .as_deref()
                    .and_then(unsubscribe::parse_mailto)
                    .ok_or_else(|| AppError::NotFound("unsubscribe".into()))?;
                let account = self.core.db.read(|c| queries::get_account(c, &row.account_id))?;
                // From the address the newsletter went to, lists may go by the sender.
                let from = match self.core.db.read(|c| queries::get_summary(c, message_id)) {
                    Ok(m) => self.own_recipient(&account, &m.to)?,
                    Err(_) => None,
                };
                let draft = Draft {
                    account_id: account.id.clone(),
                    from_email: from,
                    to: vec![Address {
                        name: None,
                        email: mailto.to,
                    }],
                    subject: mailto
                        .subject
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Unsubscribe".into()),
                    body: mailto.body.unwrap_or_else(|| "Unsubscribe".into()),
                    ..Default::default()
                };
                // Sent directly: the list address belongs neither in the contacts nor in Sent.
                let sender = self.sender(&account, draft.from_email.as_deref())?;
                let message = compose::build_message(&sender, &draft, vec![])?;
                smtp::send(&self.core, &account, &message).await?;
            }
            UnsubscribeMethod::Web => {
                let url = u
                    .url
                    .as_deref()
                    .ok_or_else(|| AppError::NotFound("unsubscribe".into()))?;
                open_url(url)?;
            }
        }
        self.core
            .db
            .with(|c| queries::mark_unsubscribed(c, &row.account_id, &row.sender, method))?;
        self.core.mail_changed(&row.account_id, None);
        Ok(method)
    }

    // -----------------------------------------------------------------------------------------
    // Compose

    /// The address to send from: the account's own or one of its aliases, nothing else.
    fn sender(&self, account: &Account, from_email: Option<&str>) -> Result<Address> {
        let own = Address {
            name: Some(account.display_name.clone()),
            email: account.email.clone(),
        };
        let Some(email) = from_email
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case(&account.email))
        else {
            return Ok(own);
        };
        let alias = self
            .core
            .db
            .read(|c| queries::aliases(c, &account.id))?
            .into_iter()
            .find(|a| a.email.eq_ignore_ascii_case(email))
            .ok_or_else(|| AppError::Invalid("unknown_sender".into()))?;
        Ok(Address {
            name: alias.name.or(own.name),
            email: alias.email,
        })
    }

    /// The account `email` belongs to, and the alias to send from when it is not the account's
    /// own address. Fails for addresses that are neither.
    pub fn resolve_sender(&self, email: &str) -> Result<(String, Option<String>)> {
        let email = email.trim();
        self.core.db.read(|c| {
            for account in queries::list_accounts(c)? {
                if account.email.eq_ignore_ascii_case(email) {
                    return Ok((account.id, None));
                }
                if let Some(alias) = queries::aliases(c, &account.id)?
                    .into_iter()
                    .find(|a| a.email.eq_ignore_ascii_case(email))
                {
                    return Ok((account.id, Some(alias.email)));
                }
            }
            Err(AppError::Invalid("unknown_sender".into()))
        })
    }

    /// The first alias of the account among `recipients`. `None` for the own address or none.
    fn own_recipient(&self, account: &Account, recipients: &[Address]) -> Result<Option<String>> {
        let aliases = self.core.db.read(|c| queries::aliases(c, &account.id))?;
        Ok(recipients
            .iter()
            .find_map(|r| {
                if r.email.eq_ignore_ascii_case(&account.email) {
                    return Some(None);
                }
                aliases
                    .iter()
                    .find(|a| a.email.eq_ignore_ascii_case(&r.email))
                    .map(|a| Some(a.email.clone()))
            })
            .flatten())
    }

    pub async fn send(&self, draft: Draft) -> Result<()> {
        let account = self
            .core
            .db
            .read(|c| queries::get_account(c, &draft.account_id))?;
        let mut attachments = draft
            .attachments
            .iter()
            .map(|p| compose::read_attachment_file(p))
            .collect::<Result<Vec<_>>>()?;
        if let Some(fwd) = draft.forward_from_message_id {
            if self.core.db.read(|c| queries::get_raw(c, fwd))?.is_none() {
                let s = self.core.db.read(|c| queries::get_summary(c, fwd))?;
                self.sync
                    .run(&s.account_id, Job::FetchBody { message_id: fwd })
                    .await?;
            }
            let raw = self
                .core
                .db
                .read(|c| queries::get_raw(c, fwd))?
                .unwrap_or_default();
            let parsed = mime::parse::parse_body(&raw);
            for a in parsed.attachments.iter().filter(|a| !a.inline) {
                if let Some((filename, mime_type, bytes)) = mime::parse::attachment(&raw, a.index) {
                    attachments.push(compose::AttachmentData {
                        filename,
                        mime_type,
                        bytes,
                    });
                }
            }
        }
        let sender = self.sender(&account, draft.from_email.as_deref())?;
        let message = compose::build_message(&sender, &draft, attachments)?;
        smtp::send(&self.core, &account, &message).await?;

        let raw = message.formatted();
        let now = crate::store::now();
        let sent_folder = self.core.db.with(|c| {
            let tx = c.transaction()?;
            for a in draft.to.iter().chain(&draft.cc).chain(&draft.bcc) {
                queries::bump_contact(&tx, a, 5, now)?;
            }
            if let Some(id) = draft.id {
                queries::delete_draft(&tx, id)?;
            }
            let sent = queries::folder_by_role(&tx, &account.id, "sent")?;
            tx.commit()?;
            Ok(sent)
        })?;

        if let Some(reply_id) = draft.reply_to_message_id {
            if let Some(m) = self
                .core
                .db
                .read(|c| queries::message_refs(c, &[reply_id]))?
                .into_iter()
                .next()
            {
                self.core.db.with(|c| queries::set_answered(c, reply_id))?;
                self.sync.enqueue(
                    &m.account_id,
                    Job::SetFlag {
                        folder_id: m.folder_id,
                        uids: vec![m.uid],
                        flag: "\\Answered",
                        add: true,
                    },
                );
            }
        }

        if let Some(sent) = sent_folder {
            if !account.sent_saved_by_server {
                self.sync.enqueue(
                    &account.id,
                    Job::Append {
                        folder_path: sent.path.clone(),
                        raw: RawMail(raw),
                        flags: "(\\Seen)".into(),
                    },
                );
                self.sync
                    .enqueue(&account.id, Job::SyncFolder { folder_id: sent.id });
            } else {
                // The server files the copy itself, give it a moment before syncing.
                let core = self.core.clone();
                let account_id = account.id.clone();
                let jobs = self.sync.sender(&account.id);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    if let Some(jobs) = jobs {
                        jobs(Job::SyncFolder { folder_id: sent.id });
                    }
                    core.mail_changed(&account_id, Some(sent.id));
                });
            }
        }
        self.core.mail_changed(&account.id, None);
        Ok(())
    }

    pub fn save_draft(&self, draft: &Draft) -> Result<i64> {
        self.core.db.with(|c| queries::save_draft(c, draft))
    }

    pub fn list_drafts(&self) -> Result<Vec<Draft>> {
        self.core.db.read(queries::list_drafts)
    }

    pub fn get_draft(&self, id: i64) -> Result<Draft> {
        self.core.db.read(|c| queries::get_draft(c, id))
    }

    pub fn delete_draft(&self, id: i64) -> Result<()> {
        self.core.db.with(|c| queries::delete_draft(c, id))
    }

    pub fn suggest_contacts(&self, prefix: &str) -> Result<Vec<Address>> {
        if prefix.trim().is_empty() {
            return Ok(vec![]);
        }
        self.core
            .db
            .read(|c| queries::suggest_contacts(c, prefix.trim(), 8))
    }

    // -----------------------------------------------------------------------------------------
    // App settings

    pub fn app_settings(&self) -> Result<AppSettings> {
        self.core.db.read(|c| {
            Ok(AppSettings {
                close_to_tray: queries::get_setting(c, SETTING_CLOSE_TO_TRAY)?.as_deref() != Some("0"),
                autostart: queries::get_setting(c, SETTING_AUTOSTART)?.as_deref() != Some("0"),
            })
        })
    }

    pub fn set_close_to_tray(&self, value: bool) -> Result<()> {
        self.core
            .db
            .with(|c| queries::set_setting(c, SETTING_CLOSE_TO_TRAY, if value { "1" } else { "0" }))
    }

    pub fn set_autostart(&self, value: bool) -> Result<()> {
        self.core
            .db
            .with(|c| queries::set_setting(c, SETTING_AUTOSTART, if value { "1" } else { "0" }))
    }

    /// Whether redpanda may ask at start to become the default mail app.
    pub fn ask_default_mail(&self) -> Result<bool> {
        Ok(self
            .core
            .db
            .with(|c| queries::get_setting(c, SETTING_ASK_DEFAULT_MAIL))?
            .as_deref()
            != Some("0"))
    }

    pub fn set_ask_default_mail(&self, value: bool) -> Result<()> {
        self.core
            .db
            .with(|c| queries::set_setting(c, SETTING_ASK_DEFAULT_MAIL, if value { "1" } else { "0" }))
    }

    /// True the first time it is called, so the hint that redpanda keeps running shows once.
    pub fn take_tray_hint(&self) -> Result<bool> {
        self.core.db.with(|c| {
            let shown = queries::get_setting(c, SETTING_TRAY_HINT_SHOWN)?.is_some();
            if !shown {
                queries::set_setting(c, SETTING_TRAY_HINT_SHOWN, "1")?;
            }
            Ok(!shown)
        })
    }

    /// Unread mail in all inboxes, for the tray tooltip.
    pub fn inbox_unread(&self) -> Result<i64> {
        let threads = self.threads.load(Ordering::Relaxed);
        self.core.db.read(|c| queries::inbox_unread(c, threads))
    }
}

/// A message with its body, or `None` when only its header is stored.
fn stored_detail(c: &rusqlite::Connection, id: i64) -> Result<Option<MessageDetail>> {
    let summary = queries::get_summary(c, id)?;
    let Some(body) = queries::get_body(c, id)? else {
        return Ok(None);
    };
    let extras = queries::header_extras(c, id)?;
    let remote_allowed = match &summary.from {
        Some(a) => queries::is_remote_allowed(c, &a.email)?,
        None => false,
    };
    let delivered_to = queries::raw_head(c, id)?.and_then(|head| mime::parse::delivered_to(&head));
    let unsubscribe = queries::unsubscribe_row(c, id)?
        .filter(|row| row.folder_role != "junk")
        .and_then(|row| row.unsubscribe.info(row.unsubscribed_at));
    Ok(Some(MessageDetail {
        summary,
        cc: extras.cc,
        reply_to: extras.reply_to,
        delivered_to,
        message_id: extras.message_id,
        references: extras.references,
        text: body.text,
        html: body.html,
        has_remote_content: body.has_remote,
        remote_allowed,
        attachments: body.attachments,
        unsubscribe,
    }))
}

const SETTING_CLOSE_TO_TRAY: &str = "close_to_tray";
const SETTING_TRAY_HINT_SHOWN: &str = "tray_hint_shown";
const SETTING_AUTOSTART: &str = "autostart";
const SETTING_ASK_DEFAULT_MAIL: &str = "ask_default_mail";
const SETTING_HTML_VERSION: &str = "html_version";
/// Raise when the sanitizer changes its output, so stored bodies get cleaned again.
const HTML_VERSION: &str = "4";
const SETTING_PREVIEW_VERSION: &str = "preview_version";
/// Raise when `clean_preview` changes its output, so stored previews are built again.
const PREVIEW_VERSION: &str = "4";
const SETTING_INSTALLING_UPDATE: &str = "installing_update";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Closing the window hides it and redpanda keeps running in the notification area.
    pub close_to_tray: bool,
    /// Starts with Windows, straight into the notification area.
    pub autostart: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The JSON shapes below are exactly what `src/lib/ipc.ts` sends.
    #[test]
    fn frontend_payloads_deserialize() {
        let v: View = serde_json::from_str(r#"{"kind":"folder","folderId":4}"#).unwrap();
        assert!(matches!(v, View::Folder { folder_id: 4 }));
        let v: View = serde_json::from_str(r#"{"kind":"unified","which":"starred"}"#).unwrap();
        assert!(matches!(
            v,
            View::Unified {
                which: UnifiedView::Starred
            }
        ));
        let v: View = serde_json::from_str(r#"{"kind":"search","query":"x"}"#).unwrap();
        assert!(matches!(v, View::Search { .. }));
        let v: View = serde_json::from_str(r#"{"kind":"sender","accountId":"a","email":"n@x.de"}"#).unwrap();
        assert!(matches!(v, View::Sender { .. }));

        let input: NewAccountInput = serde_json::from_str(
            r#"{"email":"a@b.de","displayName":"A","providerId":null,"username":"a@b.de",
                "imap":{"host":"i","port":993,"security":"tls"},
                "smtp":{"host":"s","port":587,"security":"start_tls"},
                "auth":{"type":"oauth","provider":"microsoft","clientId":"id"}}"#,
        )
        .unwrap();
        assert_eq!(input.smtp.security, Security::StartTls);
        assert!(matches!(
            input.auth,
            NewAuth::Oauth {
                provider: OAuthProvider::Microsoft,
                client_id: Some(_),
            }
        ));

        let d: Draft = serde_json::from_str(
            r#"{"accountId":"a","to":[{"name":null,"email":"x@y.z"}],"cc":[],"bcc":[],"subject":"s",
                "body":"b","references":[],"attachments":[],"replyToMessageId":3,"inReplyTo":"m@x"}"#,
        )
        .unwrap();
        assert_eq!(d.reply_to_message_id, Some(3));
        let f: FlagKind = serde_json::from_str(r#""flagged""#).unwrap();
        assert!(matches!(f, FlagKind::Flagged));
    }

    #[test]
    fn views_serialize_like_the_frontend_types() {
        let a = AccountView {
            account: crate::store::queries_test_account("x"),
            aliases: vec![],
            status: SyncState::AuthRequired,
            status_error: None,
        };
        let json = serde_json::to_value(&a).unwrap();
        assert_eq!(json["status"], "auth_required");
        assert_eq!(json["authType"], "password");
        assert_eq!(json["imap"]["security"], "tls");
        assert_eq!(json["sentSavedByServer"], false);

        let sub = Subscription {
            account_id: "a".into(),
            sender: Address {
                name: None,
                email: "n@x.de".into(),
            },
            latest_id: 7,
            last_date: 1,
            total: 2,
            recent: 1,
            active: true,
            since_unsubscribed: 0,
            unsubscribe: UnsubscribeInfo {
                method: UnsubscribeMethod::OneClick,
                target: "x.de".into(),
                has_page: true,
                unsubscribed_at: None,
            },
        };
        let json = serde_json::to_value(&sub).unwrap();
        assert_eq!(json["latestId"], 7);
        assert_eq!(json["sinceUnsubscribed"], 0);
        assert_eq!(json["method"], "one_click");
        assert_eq!(json["hasPage"], true);
        assert!(json["unsubscribedAt"].is_null());
    }
}

/// Refuses files that run code when opened, see [`BLOCKED_EXTENSIONS`]. Saving them is fine.
/// The extension is the one Windows goes by: what follows the last dot, also when that dot starts
/// the name (".bat" is a batch file, while `Path::extension` sees none), after the trailing dots
/// and spaces Windows drops.
pub fn check_openable(path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ext = name
        .trim_end_matches(['.', ' '])
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext);
    if BLOCKED_EXTENSIONS.contains(&ext) {
        return Err(AppError::Invalid("blocked_file_type".into()));
    }
    Ok(())
}

/// Marks a file as coming from the internet (Mark-of-the-Web), as browsers and Outlook do with
/// attachments: SmartScreen then asks before a program runs, and Office opens documents in
/// Protected View. Best effort: a drive without alternate data streams (FAT) can't carry it.
pub fn mark_from_internet(path: &Path) {
    #[cfg(windows)]
    {
        const MARK: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let stream = PathBuf::from(stream);
        // Writing the mark again would change the date of the file, and a program that has it
        // open would take it for edited.
        if std::fs::read(&stream).is_ok_and(|old| old == MARK.as_bytes()) {
            return;
        }
        if let Err(e) = std::fs::write(stream, MARK) {
            tracing::warn!(error = %e.kind(), "could not mark a saved attachment as from the internet");
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Writes `bytes` to a new file in `dir` named `name`, or "name (1).ext" and so on when that is
/// taken. Never overwrites: the name is claimed with `create_new`, so two downloads at once can't
/// end up in the same file.
pub fn write_new_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    let io = |e: std::io::Error| AppError::Other(e.to_string());
    std::fs::create_dir_all(dir).map_err(io)?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    for n in 0..1000 {
        let path = if n == 0 {
            dir.join(name)
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        if path.exists() {
            continue;
        }
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io(e)),
        };
        if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(io(e));
        }
        return Ok(path);
    }
    Err(AppError::Other(format!("no free file name for {name}")))
}

#[cfg(test)]
mod download_tests {
    use super::*;

    #[test]
    fn downloads_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("redpanda-dl-{}", uuid::Uuid::new_v4().simple()));
        let first = write_new_file(&dir, "bill.pdf", b"one").unwrap();
        assert_eq!(first, dir.join("bill.pdf"));
        let second = write_new_file(&dir, "bill.pdf", b"two").unwrap();
        assert_eq!(second, dir.join("bill (1).pdf"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        // A folder of that name is taken too.
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        assert_eq!(
            write_new_file(&dir, "notes", b"x").unwrap(),
            dir.join("notes (1)")
        );
        assert_eq!(
            write_new_file(&dir, ".profile", b"x").unwrap(),
            dir.join(".profile")
        );
        assert_eq!(
            write_new_file(&dir, ".profile", b"x").unwrap(),
            dir.join(".profile (1)")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn saved_files_are_marked_as_from_the_internet() {
        let dir = std::env::temp_dir().join(format!("redpanda-motw-{}", uuid::Uuid::new_v4().simple()));
        let path = write_new_file(&dir, "bill.pdf", b"%PDF").unwrap();
        mark_from_internet(&path);
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let mark = std::fs::read_to_string(PathBuf::from(stream)).unwrap();
        assert!(mark.contains("ZoneId=3"), "{mark}");
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF");
        // Marking a file that is marked already leaves its date alone.
        let date = || std::fs::metadata(&path).unwrap().modified().unwrap();
        let before = date();
        std::thread::sleep(Duration::from_millis(50));
        mark_from_internet(&path);
        assert_eq!(date(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn programs_are_saved_but_not_opened() {
        assert!(check_openable(Path::new(r"C:\tmp\bill.pdf")).is_ok());
        assert!(check_openable(Path::new(r"C:\tmp\setup.EXE")).is_err());
        assert!(check_openable(Path::new(r"C:\tmp\x.lnk")).is_err());
        // Windows reads ".bat" as a batch file, and drops trailing dots and spaces.
        assert!(check_openable(Path::new(r"C:\tmp\.bat")).is_err());
        assert!(check_openable(Path::new(r"C:\tmp\.LNK")).is_err());
        assert!(check_openable(Path::new(r"C:\tmp\bill.exe. ")).is_err());
        assert!(check_openable(Path::new(r"C:\tmp\.profile")).is_ok());
        assert!(check_openable(Path::new(r"C:\tmp\notes")).is_ok());
    }
}
