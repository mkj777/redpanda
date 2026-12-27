//! Per-account sync workers.
//!
//! Every account runs four tasks, each with its own IMAP connection:
//! - **interactive**: body fetches and user actions, so they never wait behind a long sync
//! - **search**: searches on the server, so typing never holds up opening a mail
//! - **background**: full sync on start, every 5 minutes and when IDLE reports changes, and in
//!   between loads the headers of older mail and then the text of every message for search
//! - **idle**: IDLE on INBOX (or polling if the server has no IDLE)

pub mod engine;
pub mod folders;
pub mod imap_conn;
pub mod moves;
pub mod text;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::accounts;
use crate::core::Core;
use crate::error::{AppError, Result};
use crate::model::{SyncState, SyncStatus};
use crate::store::queries;
use engine::{Actions, Conn, Hit};
use moves::{ComingBack, Moving};
use text::FillIn;

const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
const IDLE_TIMEOUT: Duration = Duration::from_secs(25 * 60);
/// The second inbox sync after IDLE reported a change.
const FOLLOW_UP: Duration = Duration::from_secs(15);
const NO_IDLE_POLL: Duration = Duration::from_secs(2 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60);
/// The first wait before the IDLE connection is opened again after it ended.
const IDLE_RETRY: Duration = Duration::from_secs(10);
/// An IDLE connection that lasted this long counts as working, the next drop retries quickly.
const IDLE_STABLE: Duration = Duration::from_secs(60);
/// Starting, ending and checking an IDLE round, each a short command with a short answer.
const IDLE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a Gmail account re-reads its send-as addresses, after a full sync.
const ALIAS_REFRESH: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
pub enum Job {
    FetchBody {
        message_id: i64,
    },
    SetFlag {
        folder_id: i64,
        uids: Vec<u32>,
        flag: &'static str,
        add: bool,
    },
    Move {
        folder_id: i64,
        uids: Vec<u32>,
        target_id: i64,
        target_path: String,
        moving: Arc<Moving>,
    },
    /// Takes a move to `target_id` back.
    BringBack {
        folder_id: i64,
        target_id: i64,
        mails: Vec<ComingBack>,
        moving: Arc<Moving>,
    },
    Expunge {
        folder_id: i64,
        uids: Vec<u32>,
    },
    LoadOlder {
        folder_id: i64,
    },
    SyncFolder {
        folder_id: i64,
    },
    CreateFolder {
        path: String,
    },
    Append {
        folder_path: String,
        raw: RawMail,
        flags: String,
    },
}

/// What someone searched for. Shows only its length when debug-printed, so it never ends up in
/// the log file.
pub struct SearchQuery(pub String);

/// A search on the server for an account's search connection.
struct SearchRequest {
    query: SearchQuery,
    reply: oneshot::Sender<Result<Vec<Hit>>>,
}

impl std::fmt::Debug for SearchQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

/// A whole message to upload. Shows only its size when debug-printed, so a failed job never
/// writes a mail into the log file.
pub struct RawMail(pub Vec<u8>);

impl std::fmt::Debug for RawMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} bytes>", self.0.len())
    }
}

struct JobMsg {
    job: Job,
    reply: Option<oneshot::Sender<Result<bool>>>,
}

#[derive(Debug)]
enum BgCmd {
    SyncAll,
    SyncFolder(i64),
}

struct Workers {
    jobs: mpsc::UnboundedSender<JobMsg>,
    actions: Arc<Actions>,
    bg: mpsc::UnboundedSender<BgCmd>,
    search: mpsc::UnboundedSender<SearchRequest>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Workers {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

pub struct SyncManager {
    core: Arc<Core>,
    workers: Mutex<HashMap<String, Workers>>,
    statuses: Arc<Mutex<HashMap<String, SyncStatus>>>,
}

impl SyncManager {
    pub fn new(core: Arc<Core>) -> SyncManager {
        SyncManager {
            core,
            workers: Mutex::new(HashMap::new()),
            statuses: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn start_all(&self) -> Result<()> {
        let accounts = self.core.db.read(queries::list_accounts)?;
        for a in accounts {
            self.start(&a.id);
        }
        Ok(())
    }

    /// Starts (or restarts) the workers of an account. Must run inside a Tokio runtime.
    pub fn start(&self, account_id: &str) {
        let (jobs_tx, jobs_rx) = mpsc::unbounded_channel();
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        let (search_tx, search_rx) = mpsc::unbounded_channel();
        let status = StatusHandle {
            core: self.core.clone(),
            statuses: self.statuses.clone(),
            account_id: account_id.to_string(),
        };
        let actions = Arc::new(Actions::default());
        let tasks = vec![
            tokio::spawn(interactive_worker(
                Conn::new(self.core.clone(), account_id, actions.clone()),
                jobs_rx,
                bg_tx.clone(),
                status.clone(),
            )),
            tokio::spawn(background_worker(
                self.core.clone(),
                Conn::new(self.core.clone(), account_id, actions.clone()),
                bg_rx,
                status.clone(),
            )),
            tokio::spawn(idle_worker(
                self.core.clone(),
                account_id.to_string(),
                bg_tx.clone(),
            )),
            // It sees the account's actions only to leave alone what the user just moved.
            tokio::spawn(search_worker(
                Conn::new(self.core.clone(), account_id, actions.clone()),
                search_rx,
            )),
        ];
        let workers = Workers {
            jobs: jobs_tx,
            actions,
            bg: bg_tx,
            search: search_tx,
            tasks,
        };
        if let Ok(mut map) = self.workers.lock() {
            map.insert(account_id.to_string(), workers);
        }
    }

    pub fn stop(&self, account_id: &str) {
        if let Ok(mut map) = self.workers.lock() {
            map.remove(account_id);
        }
        if let Ok(mut s) = self.statuses.lock() {
            s.remove(account_id);
        }
    }

    pub fn status(&self, account_id: &str) -> Option<SyncStatus> {
        self.statuses.lock().ok()?.get(account_id).cloned()
    }

    pub fn sync_all(&self, account_id: Option<&str>) {
        if let Ok(map) = self.workers.lock() {
            for (id, w) in map.iter() {
                if account_id.is_none_or(|a| a == id) {
                    let _ = w.bg.send(BgCmd::SyncAll);
                }
            }
        }
    }

    /// Searches an account on its server, on the account's own search connection. A newer search
    /// for the same account replaces one still waiting. Accounts that need signing in again or
    /// are offline are left out: a login that fails again and again can get an account locked.
    pub async fn search(&self, account_id: &str, query: &str) -> Result<Vec<Hit>> {
        if self
            .status(account_id)
            .is_some_and(|s| matches!(s.state, SyncState::AuthRequired | SyncState::Offline))
        {
            return Ok(Vec::new());
        }
        let tx = {
            let map = self
                .workers
                .lock()
                .map_err(|_| AppError::Other("sync workers".into()))?;
            map.get(account_id)
                .map(|w| w.search.clone())
                .ok_or_else(|| AppError::NotFound(format!("account {account_id}")))?
        };
        let (reply, rx) = oneshot::channel();
        tx.send(SearchRequest {
            query: SearchQuery(query.to_string()),
            reply,
        })
        .map_err(|_| AppError::Other("sync worker stopped".into()))?;
        rx.await
            .map_err(|_| AppError::Other("sync worker stopped".into()))?
    }

    /// Queues a job without waiting for the result. Failures are reported via `action:failed`.
    pub fn enqueue(&self, account_id: &str, job: Job) {
        if let Some(send) = self.sender(account_id) {
            send(job);
        }
    }

    /// Runs a job on the interactive connection and waits for it.
    pub async fn run(&self, account_id: &str, job: Job) -> Result<bool> {
        let (tx, actions) = self
            .jobs_tx(account_id)
            .ok_or_else(|| AppError::NotFound(format!("account {account_id}")))?;
        let (reply, rx) = oneshot::channel();
        actions.queued(&job);
        tx.send(JobMsg {
            job,
            reply: Some(reply),
        })
        .map_err(|_| AppError::Other("sync worker stopped".into()))?;
        tokio::time::timeout(Duration::from_secs(120), rx)
            .await?
            .map_err(|_| AppError::Other("sync worker stopped".into()))?
    }

    /// What the user is doing to the mail of an account.
    pub fn actions(&self, account_id: &str) -> Option<Arc<Actions>> {
        self.jobs_tx(account_id).map(|(_, actions)| actions)
    }

    /// A handle for queueing jobs from a spawned task.
    pub fn sender(&self, account_id: &str) -> Option<impl Fn(Job) + Send + 'static> {
        let (tx, actions) = self.jobs_tx(account_id)?;
        Some(move |job| {
            actions.queued(&job);
            let _ = tx.send(JobMsg { job, reply: None });
        })
    }

    fn jobs_tx(&self, account_id: &str) -> Option<(mpsc::UnboundedSender<JobMsg>, Arc<Actions>)> {
        let map = self.workers.lock().ok()?;
        let w = map.get(account_id)?;
        Some((w.jobs.clone(), w.actions.clone()))
    }
}

#[derive(Clone)]
struct StatusHandle {
    core: Arc<Core>,
    statuses: Arc<Mutex<HashMap<String, SyncStatus>>>,
    account_id: String,
}

impl StatusHandle {
    fn set(&self, state: SyncState, error: Option<String>) {
        let status = SyncStatus {
            account_id: self.account_id.clone(),
            state,
            error,
        };
        if let Ok(mut map) = self.statuses.lock() {
            map.insert(self.account_id.clone(), status.clone());
        }
        self.core.sync_status(&status);
    }

    fn set_error(&self, e: &AppError) {
        match e {
            AppError::Auth(_) | AppError::AuthRequired | AppError::OAuthNotConfigured(_) => {
                self.set(SyncState::AuthRequired, Some(e.to_string()))
            }
            AppError::Network(_) => self.set(SyncState::Offline, Some(e.to_string())),
            _ => self.set(SyncState::Error, Some(e.to_string())),
        }
    }
}

async fn run_job(conn: &mut Conn, job: &Job) -> Result<bool> {
    match job {
        Job::FetchBody { message_id } => engine::fetch_body(conn, *message_id).await.map(|_| true),
        Job::SetFlag {
            folder_id,
            uids,
            flag,
            add,
        } => engine::store_flag(conn, *folder_id, uids, flag, *add)
            .await
            .map(|_| true),
        Job::Move {
            folder_id,
            uids,
            target_id,
            target_path,
            moving,
        } => {
            if !moving.start() {
                return Ok(false);
            }
            let moved = engine::move_uids(conn, *folder_id, uids, target_path).await?;
            let there: Vec<u32> = moved.uids.values().copied().collect();
            // Gmail's All Mail keeps the mail under this UID when it comes back, see `bring_back`.
            let leaves = || {
                let target = conn.core.db.read(|c| queries::get_folder(c, *target_id));
                target.is_ok_and(|f| f.role != "all")
            };
            if moving.done(moved) && leaves() {
                // On their way back already, no need to list them there in between.
                conn.actions.removing(*target_id, there.into_iter());
            }
            Ok(true)
        }
        Job::BringBack {
            folder_id,
            target_id,
            mails,
            moving,
        } => {
            let gone = moves::bring_back(conn, *folder_id, *target_id, mails, moving).await?;
            if gone > 0 {
                let e = AppError::NotFound(format!("{gone} messages to bring back"));
                conn.core.action_failed(&conn.account_id, &e);
            }
            Ok(true)
        }
        Job::Expunge { folder_id, uids } => engine::expunge_uids(conn, *folder_id, uids).await.map(|_| true),
        Job::LoadOlder { folder_id } => engine::load_older(conn, *folder_id, engine::OLDER_BATCH, true).await,
        Job::SyncFolder { folder_id } => engine::sync_folder_by_id(conn, *folder_id).await,
        Job::CreateFolder { path } => engine::create_folder(conn, path).await.map(|_| true),
        Job::Append {
            folder_path,
            raw,
            flags,
        } => engine::append(conn, folder_path, &raw.0, flags)
            .await
            .map(|_| true),
    }
}

async fn interactive_worker(
    mut conn: Conn,
    mut rx: mpsc::UnboundedReceiver<JobMsg>,
    bg: mpsc::UnboundedSender<BgCmd>,
    status: StatusHandle,
) {
    let core = conn.core.clone();
    let account_id = conn.account_id.clone();
    while let Some(JobMsg { job, reply }) = rx.recv().await {
        let mut res = run_job(&mut conn, &job).await;
        if res.as_ref().is_err_and(AppError::is_connection_error) {
            // Stale connection (server timeout): reconnect once.
            conn.reset();
            res = run_job(&mut conn, &job).await;
        }
        // Folders to look at once the job no longer counts as pending: a sync leaves flags alone
        // while a change to them is.
        let mut look_at = Vec::new();
        if let Job::BringBack {
            folder_id, target_id, ..
        } = &job
        {
            look_at.extend([*folder_id, *target_id]);
        }
        if let Err(e) = &res {
            tracing::warn!(account = %account_id, ?job, "job failed: {e}");
            if e.is_auth_error() {
                status.set_error(e);
            }
            if reply.is_none() {
                core.action_failed(&account_id, e);
                // Undo the optimistic local change.
                match &job {
                    Job::Move { folder_id, uids, .. } | Job::Expunge { folder_id, uids } => {
                        conn.actions
                            .restored(*folder_id, &engine::current(&conn, *folder_id, uids));
                        if engine::refetch_uids(&mut conn, *folder_id, uids).await.is_err() {
                            conn.actions.not_restored(*folder_id);
                        }
                    }
                    Job::SetFlag { folder_id, .. } => look_at.push(*folder_id),
                    Job::BringBack {
                        folder_id,
                        target_id,
                        mails,
                        moving,
                    } => {
                        let _ = moves::give_up(&conn, *folder_id, *target_id, mails, moving);
                    }
                    _ => {}
                }
            }
        }
        conn.actions.done(&job);
        for folder_id in look_at {
            // Hidden folders only hold what a search found, a sync would load all of them.
            let folder = core.db.read(|c| queries::get_folder(c, folder_id));
            if folder.is_ok_and(|f| !f.hidden) {
                let _ = bg.send(BgCmd::SyncFolder(folder_id));
            }
        }
        if let Some(reply) = reply {
            let _ = reply.send(res);
        }
    }
    conn.logout().await;
}

async fn background_worker(
    core: Arc<Core>,
    mut conn: Conn,
    mut rx: mpsc::UnboundedReceiver<BgCmd>,
    status: StatusHandle,
) {
    let account_id = conn.account_id.clone();
    let mut backoff = Duration::from_secs(5);
    let mut next = Some(BgCmd::SyncAll);
    let mut aliases_read: Option<Instant> = None;
    // Older mail is loaded after a full sync, one batch at a time, so a sync never waits long.
    let mut backfill = false;
    let mut fill = FillIn::default();
    let mut last_full = Instant::now();
    loop {
        let cmd = match next.take() {
            Some(c) => c,
            // A long fill-in must not hold up the regular full sync.
            None if backfill && last_full.elapsed() >= POLL_INTERVAL => BgCmd::SyncAll,
            None if backfill => match rx.try_recv() {
                Ok(c) => c,
                Err(mpsc::error::TryRecvError::Empty) => {
                    match engine::fill_in_step(&mut conn, &mut fill).await {
                        Ok(more) => backfill = more,
                        Err(e) => {
                            // Tried again after the next full sync.
                            tracing::info!(account = %account_id, "loading older mail paused: {e}");
                            conn.reset();
                            backfill = false;
                        }
                    }
                    continue;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            },
            None => match tokio::time::timeout(POLL_INTERVAL, rx.recv()).await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(_) => BgCmd::SyncAll,
            },
        };
        // Collapse a burst of queued commands into one run.
        let mut full = matches!(cmd, BgCmd::SyncAll);
        let mut folders = match cmd {
            BgCmd::SyncFolder(id) => vec![id],
            BgCmd::SyncAll => vec![],
        };
        while let Ok(c) = rx.try_recv() {
            match c {
                BgCmd::SyncAll => full = true,
                BgCmd::SyncFolder(id) if !folders.contains(&id) => folders.push(id),
                BgCmd::SyncFolder(_) => {}
            }
        }

        status.set(SyncState::Syncing, None);
        let mut res = run_bg(&mut conn, full, &folders).await;
        if res.as_ref().is_err_and(AppError::is_connection_error) {
            conn.reset();
            res = run_bg(&mut conn, full, &folders).await;
        }
        match res {
            Ok(()) => {
                status.set(SyncState::Idle, None);
                backoff = Duration::from_secs(5);
                // New mail from this sync gets its text right away, not only after the next
                // full sync, so search finds it and the sidebar's progress does not linger.
                backfill = true;
                if full {
                    last_full = Instant::now();
                    fill.skip.clear();
                }
                if full && aliases_read.is_none_or(|t| t.elapsed() >= ALIAS_REFRESH) {
                    aliases_read = Some(Instant::now());
                    refresh_aliases(&core, &account_id).await;
                }
            }
            Err(e) => {
                tracing::warn!(account = %account_id, "sync failed: {e}");
                status.set_error(&e);
                backfill = false;
                conn.reset();
                if e.is_auth_error() {
                    // Wait for an explicit trigger (re-login restarts the workers anyway).
                    match rx.recv().await {
                        Some(c) => next = Some(c),
                        None => break,
                    }
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => next = Some(BgCmd::SyncAll),
                        c = rx.recv() => match c {
                            Some(_) => next = Some(BgCmd::SyncAll),
                            None => break,
                        },
                    }
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
        }
    }
    conn.logout().await;
}

async fn search_worker(mut conn: Conn, mut rx: mpsc::UnboundedReceiver<SearchRequest>) {
    let account_id = conn.account_id.clone();
    // After a failed login the account is not searched again until it signs in, which starts
    // new workers.
    let mut auth_failed = false;
    while let Some(mut req) = rx.recv().await {
        // Only the newest search matters, older ones waiting behind it get nothing.
        while let Ok(newer) = rx.try_recv() {
            let _ = req.reply.send(Ok(Vec::new()));
            req = newer;
        }
        if auth_failed || req.reply.is_closed() {
            let _ = req.reply.send(Ok(Vec::new()));
            continue;
        }
        let reply = &req.reply;
        let cancelled = move || reply.is_closed();
        let mut res = engine::search_server(&mut conn, &req.query.0, &cancelled).await;
        if res.as_ref().is_err_and(|e| matches!(e, AppError::Network(_))) && !cancelled() {
            // The server closed the connection while it sat unused: once more on a fresh one.
            conn.reset();
            res = engine::search_server(&mut conn, &req.query.0, &cancelled).await;
        }
        if let Err(e) = &res {
            tracing::info!(account = %account_id, "search on the server failed: {e}");
            auth_failed = e.is_auth_error();
            conn.reset();
        }
        let _ = req.reply.send(res);
    }
    conn.logout().await;
}

async fn refresh_aliases(core: &Core, account_id: &str) {
    let res = match core.db.read(|c| queries::get_account(c, account_id)) {
        Ok(account) => accounts::aliases::refresh(core, &account).await,
        Err(e) => Err(e),
    };
    if let Err(e) = res {
        tracing::warn!(account = %account_id, "could not read the send-as addresses: {e}");
    }
}

async fn run_bg(conn: &mut Conn, full: bool, folders: &[i64]) -> Result<()> {
    if full {
        return engine::sync_account(conn).await;
    }
    for id in folders {
        match engine::sync_folder_by_id(conn, *id).await {
            Ok(_) | Err(AppError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn idle_worker(core: Arc<Core>, account_id: String, bg: mpsc::UnboundedSender<BgCmd>) {
    let mut backoff = IDLE_RETRY;
    loop {
        let started = Instant::now();
        match idle_session(&core, &account_id, &bg).await {
            Ok(()) => return,
            Err(e) => {
                tracing::info!(account = %account_id, "idle connection ended: {e}");
                // A connection that held for a while dropped for the usual reasons (network
                // change, server timeout), not because the server refuses it. Without this the
                // wait grew with every drop since the start and stayed at five minutes.
                if started.elapsed() >= IDLE_STABLE {
                    backoff = IDLE_RETRY;
                }
                let wait = if e.is_auth_error() { MAX_BACKOFF } else { backoff };
                tokio::time::sleep(wait).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
        if bg.is_closed() {
            return;
        }
    }
}

async fn idle_session(core: &Arc<Core>, account_id: &str, bg: &mpsc::UnboundedSender<BgCmd>) -> Result<()> {
    // Wait for the first full sync to create the inbox row.
    let inbox = loop {
        if let Some(f) = core
            .db
            .read(|c| queries::folder_by_role(c, account_id, "inbox"))?
        {
            break f;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        if bg.is_closed() {
            return Ok(());
        }
    };
    let account = core.db.read(|c| queries::get_account(c, account_id))?;
    let (mut session, caps) = imap_conn::open_session(core, &account).await?;
    if !caps.idle {
        let _ = session.logout().await;
        loop {
            tokio::time::sleep(NO_IDLE_POLL).await;
            if bg.send(BgCmd::SyncFolder(inbox.id)).is_err() {
                return Ok(());
            }
        }
    }
    imap_conn::select(&mut session, &inbox.path, false).await?;
    tracing::info!(account = %account_id, "idle connected");
    // The server only reports news to a session already watching. Mail that arrived while this
    // connection was down (or before it was first opened) would wait for the next full sync.
    if bg.send(BgCmd::SyncFolder(inbox.id)).is_err() {
        return Ok(());
    }
    loop {
        // Changes the server reported while redpanda was not idling (a message expunged right
        // after a new one arrived) would be lost otherwise, and the stale copy stayed in the list
        // until the next full sync.
        if imap_conn::drain_unsolicited(&mut session) > 0 && bg.send(BgCmd::SyncFolder(inbox.id)).is_err() {
            return Ok(());
        }
        let mut idle = session.idle();
        tokio::time::timeout(IDLE_COMMAND_TIMEOUT, idle.init()).await??;
        let (wait, stop) = idle.wait_with_timeout(IDLE_TIMEOUT);
        let response = wait.await;
        // Dropping the stop source early would interrupt the wait, so keep it alive until here.
        drop(stop);
        let response = response?;
        session = tokio::time::timeout(IDLE_COMMAND_TIMEOUT, idle.done()).await??;
        imap_conn::drain_unsolicited(&mut session);
        if let async_imap::extensions::idle::IdleResponse::NewData(_) = response {
            if bg.send(BgCmd::SyncFolder(inbox.id)).is_err() {
                return Ok(());
            }
            // Let the rest of a burst arrive. What does so before the next round is reported on
            // its first command, see above.
            tokio::time::sleep(Duration::from_millis(500)).await;
            // Some servers replace a new message shortly after delivering it (a filter or label
            // applied late). A second look catches that even when the change arrives between two
            // IDLE rounds, where its notification is not seen.
            let later = bg.clone();
            let folder_id = inbox.id;
            tokio::spawn(async move {
                tokio::time::sleep(FOLLOW_UP).await;
                let _ = later.send(BgCmd::SyncFolder(folder_id));
            });
        } else if !matches!(
            tokio::time::timeout(IDLE_COMMAND_TIMEOUT, session.noop()).await,
            Ok(Ok(_))
        ) {
            return Err(AppError::Network("idle keepalive failed".into()));
        }
    }
}
