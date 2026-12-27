//! IMAP synchronisation of one account: folder sync, lazy bodies and server-side actions.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_imap::types::{Fetch, Flag};

use super::folders;
use super::imap_conn::{self, collect, uid_set, Caps, Moved, Session};
use super::moves::Returning;
use super::text::FillIn;
use super::Job;
use crate::core::Core;
use crate::error::{AppError, Result};
use crate::mime::parse::{parse_body, parse_header, thread_key};
use crate::model::Account;
use crate::store::queries::{self, BodyRow, FolderRow, FolderSyncState, Mark, NewMessage};
use crate::unsubscribe;

/// Messages fetched per folder on first sync.
pub const INITIAL_WINDOW: u32 = 500;
/// The first of them, stored on their own: what a list shows before anyone scrolls.
const FIRST_LOOK: u32 = 50;
/// Unread messages older than the loaded range, stored per folder and sync at most.
const MAX_OLD_UNREAD: usize = 500;
/// Messages missing inside the loaded range, fetched again per folder and sync at most.
const MAX_LOST: usize = 500;
/// Messages fetched per "load older" request.
pub const OLDER_BATCH: usize = 200;
/// Messages fetched per step when the background loads the rest of a folder.
const BACKFILL_BATCH: usize = 1000;
/// Messages stored in one go. Between two of these, a click that writes gets its turn.
const STORE_BATCH: usize = 100;
/// How often every folder is compared message by message, even when the server's numbers say that
/// nothing changed. Repairs what an earlier sync missed. First a while after the start, which is
/// busy enough.
const COMPARE_EVERY: Duration = Duration::from_secs(60 * 60);
const FIRST_COMPARE: Duration = Duration::from_secs(10 * 60);
/// Messages per request when reading the unsubscribe headers of already synced mail.
const UNSUBSCRIBE_BATCH: usize = 500;

/// The header fields `parse_header` reads. A whole header is mostly delivery notes and signatures,
/// often ten times as long.
macro_rules! header_fields {
    () => {
        "BODY.PEEK[HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES FROM TO CC REPLY-TO SUBJECT DATE \
         MIME-VERSION CONTENT-TYPE CONTENT-TRANSFER-ENCODING CONTENT-DISPOSITION CONTENT-ID LIST-UNSUBSCRIBE \
         LIST-UNSUBSCRIBE-POST AUTHENTICATION-RESULTS DKIM-SIGNATURE)]"
    };
}
const HEADER_QUERY: &str = concat!(
    "(UID FLAGS INTERNALDATE RFC822.SIZE ",
    header_fields!(),
    " BODY.PEEK[TEXT]<0.3072>)"
);
/// Without the start of the text, which the preview is made from. For older mail loaded in the
/// background, whose text follows shortly and brings the preview along, and for servers whose
/// partial FETCH responses do not parse (GreenMail, some appliances).
pub(super) const HEADER_QUERY_NO_PREVIEW: &str =
    concat!("(UID FLAGS INTERNALDATE RFC822.SIZE ", header_fields!(), ")");

/// The user's actions on the interactive connection of one account.
#[derive(Default)]
pub struct Actions {
    /// All of them. A sync uses it to tell whether a message missing here was dropped by mistake
    /// or by an action still on its way.
    pub all: Tracker,
    /// Only what changes flags or unread counts. What a sync read meanwhile is older than what is
    /// set here.
    pub flags: Tracker,
    /// Messages the user moved or deleted, by folder and UID. Until the server has done so they
    /// look like new mail to a sync. They stay in here after that, since a sync may have read the
    /// folder before; a UID is never used again.
    removed: Mutex<HashSet<(i64, u32)>>,
    /// Folders where a failed move or deletion could not be taken back. The server still has the
    /// messages but its numbers do not show that they are missing here, so the next sync compares
    /// these folders message by message. Also those a move was undone between.
    unrestored: Mutex<HashSet<i64>>,
    /// Messages the user moved and then took back.
    pub returning: Returning,
}

impl Actions {
    /// Called before the messages are removed from the database.
    pub fn removing(&self, folder_id: i64, uids: impl Iterator<Item = u32>) {
        self.removed().extend(uids.map(|uid| (folder_id, uid)));
    }

    /// The server did not do it, the messages are still there.
    pub fn restored(&self, folder_id: i64, uids: &[u32]) {
        let mut removed = self.removed();
        for uid in uids {
            removed.remove(&(folder_id, *uid));
        }
    }

    fn removed(&self) -> MutexGuard<'_, HashSet<(i64, u32)>> {
        self.removed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Fetching the messages back failed. Called while the failed action is still pending.
    pub fn not_restored(&self, folder_id: i64) {
        self.unrestored().insert(folder_id);
    }

    fn unrestored(&self) -> MutexGuard<'_, HashSet<i64>> {
        self.unrestored.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn queued(&self, job: &Job) {
        self.all.queued();
        if changes_flags(job) {
            self.flags.queued();
        }
    }

    pub fn done(&self, job: &Job) {
        self.all.done();
        if changes_flags(job) {
            self.flags.done();
        }
    }
}

fn changes_flags(job: &Job) -> bool {
    matches!(
        job,
        Job::SetFlag { .. } | Job::Move { .. } | Job::BringBack { .. } | Job::Expunge { .. }
    )
}

#[derive(Default)]
pub struct Tracker {
    pending: AtomicUsize,
    epoch: AtomicU64,
}

impl Tracker {
    fn queued(&self) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn done(&self) {
        self.pending.fetch_sub(1, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Taken before reading the server. `None` while an action is pending.
    pub fn mark(&self) -> Option<u64> {
        (self.pending.load(Ordering::SeqCst) == 0).then(|| self.epoch.load(Ordering::SeqCst))
    }

    /// Whether no action was queued or finished since `mark`.
    pub fn unchanged_since(&self, mark: Option<u64>) -> bool {
        mark.is_some_and(|m| {
            self.pending.load(Ordering::SeqCst) == 0 && self.epoch.load(Ordering::SeqCst) == m
        })
    }
}

/// A lazily (re)connected IMAP session for one account.
pub struct Conn {
    pub core: Arc<Core>,
    pub account_id: String,
    pub actions: Arc<Actions>,
    session: Option<Session>,
    caps: Caps,
    selected: Option<String>,
    /// The session knows every message of the selected folder below this UID.
    knows_below: u32,
    partial_fetch: bool,
    /// The messages of a folder still to load, newest last, so they are not searched for again
    /// with every batch.
    older: Option<Older>,
    next_compare: Instant,
}

struct Older {
    folder_id: i64,
    uidvalidity: Option<u32>,
    uids: Vec<u32>,
}

impl Conn {
    pub fn new(core: Arc<Core>, account_id: &str, actions: Arc<Actions>) -> Conn {
        Conn {
            core,
            account_id: account_id.to_string(),
            actions,
            session: None,
            caps: Caps::default(),
            selected: None,
            knows_below: 0,
            partial_fetch: true,
            older: None,
            next_compare: Instant::now() + FIRST_COMPARE,
        }
    }

    pub fn account(&self) -> Result<Account> {
        self.core.db.read(|c| queries::get_account(c, &self.account_id))
    }

    pub async fn session(&mut self) -> Result<&mut Session> {
        if self.session.is_none() {
            let account = self.account()?;
            let (session, caps) = imap_conn::open_session(&self.core, &account).await?;
            self.session = Some(session);
            self.caps = caps;
            self.selected = None;
        }
        Ok(self.session.as_mut().expect("session set above"))
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// Drops the connection; the next call reconnects.
    pub fn reset(&mut self) {
        self.session = None;
        self.selected = None;
    }

    pub async fn logout(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.logout().await;
        }
    }

    /// Fetches headers of `set` (UIDs or sequence numbers) from the selected folder. A server
    /// whose partial answers do not parse gets the request once more without previews.
    async fn fetch_headers(&mut self, set: String, by_uid: bool) -> Result<Vec<Fetch>> {
        let query = if self.partial_fetch {
            HEADER_QUERY
        } else {
            HEADER_QUERY_NO_PREVIEW
        };
        let res = self.fetch_headers_once(&set, by_uid, query).await;
        match res {
            Err(e) if self.partial_fetch && e.is_unreadable_answer() => {
                tracing::info!(account = %self.account_id, "server sends unparsable partial fetches, disabling previews");
                self.partial_fetch = false;
                // The stream is out of step after a parse error.
                let path = self.selected.clone();
                self.reset();
                let Some(path) = path else { return Err(e) };
                self.select(&path).await?;
                self.fetch_headers_once(&set, by_uid, HEADER_QUERY_NO_PREVIEW)
                    .await
            }
            res => res,
        }
    }

    pub(super) async fn fetch_headers_once(
        &mut self,
        set: &str,
        by_uid: bool,
        query: &str,
    ) -> Result<Vec<Fetch>> {
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| AppError::Network("not connected".into()))?;
        if by_uid {
            match session.uid_fetch(set, query).await {
                Ok(stream) => collect(stream).await,
                Err(e) => Err(e.into()),
            }
        } else {
            match session.fetch(set, query).await {
                Ok(stream) => collect(stream).await,
                Err(e) => Err(e.into()),
            }
        }
    }

    pub(super) async fn select(&mut self, path: &str) -> Result<async_imap::types::Mailbox> {
        self.session().await?;
        let condstore = self.caps.condstore;
        let session = self.session.as_mut().expect("connected");
        let mb = imap_conn::select(session, path, condstore).await?;
        self.selected = Some(path.to_string());
        self.knows_below = mb.uid_next.unwrap_or(0);
        Ok(mb)
    }

    /// Selects the folder for a command on `uids`, unless it is selected already.
    pub(super) async fn ensure_selected(&mut self, path: &str, uids: &[u32]) -> Result<&mut Session> {
        let newest = uids.iter().copied().max().unwrap_or(u32::MAX);
        match self.session.as_mut() {
            Some(session) if self.selected.as_deref() == Some(path) => {
                // A session only learns about messages that arrived after it selected the
                // folder when the server tells it. Until then Gmail answers a FETCH or STORE for
                // a new UID with nothing, so the message looks deleted and a flag change is lost.
                if newest >= self.knows_below {
                    session.noop().await?;
                    imap_conn::drain_unsolicited(session);
                    // Without UIDs to go by, nothing says how far the session knows now.
                    if let Some(n) = uids.iter().max() {
                        self.knows_below = n.saturating_add(1);
                    }
                }
            }
            _ => {
                self.select(path).await?;
            }
        }
        Ok(self.session.as_mut().expect("connected"))
    }
}

// ---------------------------------------------------------------------------------------------
// Sync

/// Syncs the folder list and then every visible folder, inbox first. Folders whose numbers on the
/// server are still those of the last sync are left alone.
pub async fn sync_account(conn: &mut Conn) -> Result<()> {
    let account = conn.account()?;
    let core = conn.core.clone();
    conn.session().await?;
    let caps = conn.caps();
    let compare = Instant::now() >= conn.next_compare;
    let session = conn.session.as_mut().expect("connected");
    if conn.selected.is_some() {
        // A session may count the folder it has open as it last saw it. This brings it up to date.
        session.noop().await?;
        imap_conn::drain_unsolicited(session);
    }
    let listed = folders::sync_folder_list(&core, session, &account, caps).await?;
    if listed.changed {
        core.mail_changed(&account.id, None);
    }
    let (hidden, mut folders): (Vec<FolderRow>, Vec<FolderRow>) =
        listed.folders.into_iter().partition(|f| f.hidden);
    folders.sort_by_key(|f| sync_rank(&f.role));
    let mut complete = true;
    for folder in folders {
        let res = async {
            let unrestored = conn.actions.unrestored().contains(&folder.id);
            if !compare && !unrestored && caps.condstore && folder.may_be_skipped() {
                let status = match listed.status.get(&folder.path) {
                    Some(s) => Some(*s),
                    None if conn.selected.as_deref() == Some(folder.path.as_str()) => None,
                    None => folders::status(conn.session().await?, &folder.path).await?,
                };
                if status.is_some_and(|s| s.is_unchanged(&folder)) {
                    return Ok(false);
                }
            }
            sync_folder_with(conn, &folder, compare).await
        }
        .await;
        match res {
            Ok(_) => {}
            // A single broken folder (no permission, odd name) must not stop the rest.
            Err(AppError::Imap(msg)) => {
                tracing::warn!(folder = %folder.path, "folder sync failed: {msg}");
                conn.reset();
                complete = false;
            }
            Err(e) => return Err(e),
        }
    }
    for folder in hidden {
        match sync_stored(conn, &folder).await {
            Ok(true) => core.mail_changed(&account.id, Some(folder.id)),
            Ok(false) => {}
            Err(AppError::Imap(msg)) => {
                tracing::warn!(folder = %folder.path, "folder sync failed: {msg}");
                conn.reset();
            }
            Err(e) => return Err(e),
        }
    }
    if compare && complete {
        conn.next_compare = Instant::now() + COMPARE_EVERY;
    }
    Ok(())
}

/// The order folders are synced and filled in, inbox first.
pub(super) fn sync_rank(role: &str) -> u8 {
    match role {
        "inbox" => 0,
        "sent" => 1,
        "drafts" => 2,
        "archive" => 3,
        _ => 4,
    }
}

pub async fn sync_folder_by_id(conn: &mut Conn, folder_id: i64) -> Result<bool> {
    let folder = conn.core.db.read(|c| queries::get_folder(c, folder_id))?;
    sync_folder(conn, &folder).await
}

/// Brings one folder up to date. Returns `true` if anything changed.
pub async fn sync_folder(conn: &mut Conn, folder: &FolderRow) -> Result<bool> {
    sync_folder_with(conn, folder, false).await
}

/// With `compare`, the list of messages is compared even when the server's numbers show that none
/// can be gone.
async fn sync_folder_with(conn: &mut Conn, folder: &FolderRow, compare: bool) -> Result<bool> {
    let core = conn.core.clone();
    let account = conn.account()?;
    let actions = conn.actions.all.mark();
    let mb = conn.select(&folder.path).await?;
    let condstore = conn.caps().condstore && mb.highest_modseq.is_some_and(|m| m > 0);
    let mut changed = false;

    let uidvalidity = mb.uid_validity;
    let mut highestmodseq = mb.highest_modseq;
    let mut known_max = core.db.read(|c| queries::max_uid(c, folder.id))?;
    let reset = folder.uidvalidity.is_some() && folder.uidvalidity != uidvalidity;
    if reset {
        tracing::info!(folder = %folder.path, "UIDVALIDITY changed, resetting folder");
        core.db.with(|c| queries::reset_folder(c, folder.id))?;
        // The UIDs are given out anew.
        conn.actions.removed().retain(|(id, _)| *id != folder.id);
        conn.actions.returning.forget(folder.id);
        known_max = None;
        changed = true;
    }

    // Read before the flags of all stored messages, see `apply_flags`.
    let flags = conn.actions.flags.mark();
    let mut unseen: Option<HashSet<u32>> = None;
    if mb.exists == 0 {
        unseen = Some(HashSet::new());
        core.db.with(|c| queries::set_window_start(c, folder.id, None))?;
        let mut stored = core
            .db
            .read(|c| queries::uids_in_range(c, folder.id, 0, u32::MAX))?;
        // One that came back since the folder was selected is newer than the answer.
        stored.retain(|u| mb.uid_next.is_none_or(|next| *u < next));
        changed |= drop_missing(conn, folder.id, stored)?;
    } else if let Some(max) = known_max {
        // New messages. They are announced at once, the rest of the sync takes a few more round
        // trips.
        let mut arrived = 0;
        if mb.uid_next.is_none_or(|next| next > max + 1) {
            let fetches = conn.fetch_headers(format!("{}:*", max + 1), true).await?;
            let is_new =
                |uid: u32| folder.uidnext.is_some_and(|n| uid >= n) && mb.uid_next.is_some_and(|n| uid < n);
            arrived = fetches
                .iter()
                .filter_map(|f| f.uid)
                .filter(|u| is_new(*u))
                .count() as i64;
            if store_fetches(&core, &conn.actions, &account, folder, fetches, Some(max + 1)).await? > 0 {
                core.mail_changed(&account.id, Some(folder.id));
                changed = true;
            }
        }

        // Flag changes and deletions within the synced window.
        let oldest = core
            .db
            .read(|c| queries::window_start(c, folder.id))?
            .unwrap_or(1);
        if let (true, Some(since)) = (condstore, folder.highestmodseq.filter(|m| *m > 0)) {
            if mb.highest_modseq != folder.highestmodseq {
                let session = conn.session.as_mut().expect("selected");
                let query = format!("(UID FLAGS) (CHANGEDSINCE {since})");
                let fetches = collect(session.uid_fetch(format!("{oldest}:{max}"), query).await?).await?;
                match apply_flags(&core, &conn.actions, flags, folder, &fetches)? {
                    Some(c) => changed |= c,
                    // Asked for again by the next sync.
                    None => highestmodseq = folder.highestmodseq,
                }
            }
        } else {
            let (c, found) = compare_flags(conn, folder).await?;
            changed |= c;
            unseen = Some(found);
        }

        // As many messages as after the last sync, plus those that arrived since: none is gone.
        let none_gone = !reset
            && mb.uid_next.is_some()
            && folder.uidnext.is_some()
            && mb.exists as i64 == folder.total + arrived;
        let unrestored = conn.actions.unrestored().contains(&folder.id);
        if compare || unrestored || !none_gone {
            let session = conn.session.as_mut().expect("selected");
            let present = session.uid_search(format!("UID {oldest}:{max}")).await?;
            let local = core
                .db
                .read(|c| queries::uids_in_range(c, folder.id, oldest, max))?;
            let local: HashSet<u32> = local.into_iter().collect();
            // One that came back while the folder was read may be newer than the answer.
            let gone = local
                .iter()
                .copied()
                .filter(|u| !present.contains(u) && mb.uid_next.is_none_or(|next| *u < next))
                .collect();
            changed |= drop_missing(conn, folder.id, gone)?;
            // Messages inside the window that are missing here, dropped by mistake before. A
            // message the user just moved or deleted is missing too until the action reaches the
            // server, so this only runs when no action was queued while the folder was read.
            let lost: Vec<u32> = present.iter().copied().filter(|u| !local.contains(u)).collect();
            if conn.actions.all.unchanged_since(actions) {
                changed |= fetch_newest(conn, folder, lost, MAX_LOST).await?;
                conn.actions.unrestored().remove(&folder.id);
            }
        }
    } else {
        // First sync: the newest messages by sequence number, a list full of them first.
        let start = mb.exists.saturating_sub(INITIAL_WINDOW - 1).max(1);
        let first_look = mb.exists.saturating_sub(FIRST_LOOK - 1).max(start);
        let mut sets = vec![format!("{first_look}:*")];
        if first_look > start {
            sets.push(format!("{start}:{}", first_look - 1));
        }
        for set in sets {
            let fetches = conn.fetch_headers(set, false).await?;
            let lowest = fetches.iter().filter_map(|f| f.uid).min();
            if store_fetches(&core, &conn.actions, &account, folder, fetches, None).await? > 0 {
                core.mail_changed(&account.id, Some(folder.id));
                changed = true;
            }
            if let Some(uid) = lowest {
                core.db.with(|c| queries::lower_window_start(c, folder.id, uid))?;
            }
        }
        if start == 1 {
            core.db.with(|c| queries::set_fully_loaded(c, folder.id, true))?;
        }
    }

    let (flags, unseen) = match unseen {
        Some(found) => (flags, found),
        None => {
            let flags = conn.actions.flags.mark();
            let session = conn.session.as_mut().expect("selected");
            (flags, session.uid_search("UNSEEN").await?)
        }
    };
    let unread = unseen.len() as i64;
    if mb.exists > 0 {
        changed |= sync_old_unread(conn, folder, &unseen).await?;
    }
    if let Some(session) = conn.session.as_mut() {
        imap_conn::drain_unsolicited(session);
    }
    core.db.with(|c| {
        // The count kept here is newer when a mail was marked meanwhile, see `apply_flags`.
        let newest = known_max.is_none() || conn.actions.flags.unchanged_since(flags);
        queries::update_folder_sync_state(
            c,
            folder.id,
            &FolderSyncState {
                uidvalidity,
                uidnext: mb.uid_next,
                highestmodseq,
                unread: newest.then_some(unread),
                total: mb.exists as i64,
            },
        )?;
        changed |= newest && unread != folder.unread || mb.exists as i64 != folder.total;
        Ok(())
    })?;
    if !folder.unsub_scanned {
        changed |= backfill_unsubscribe(conn, folder).await?;
    }
    if changed {
        core.mail_changed(&account.id, Some(folder.id));
    }
    Ok(changed)
}

/// For a server that does not say what changed since the last sync: asks which messages are
/// unread, starred and answered, and reads the flags of those that are stored differently. Returns
/// whether any changed, and the unread ones on the server. Runs with the folder selected.
async fn compare_flags(conn: &mut Conn, folder: &FolderRow) -> Result<(bool, HashSet<u32>)> {
    let core = conn.core.clone();
    let flags = conn.actions.flags.mark();
    let session = conn.session.as_mut().expect("selected");
    let [unseen, flagged, answered] =
        imap_conn::uid_searches(session, ["UNSEEN", "FLAGGED", "ANSWERED"]).await?;
    let differ = core.db.read(|c| {
        let mut differ = HashSet::new();
        for (mark, server) in [
            (Mark::Unread, &unseen),
            (Mark::Starred, &flagged),
            (Mark::Answered, &answered),
        ] {
            let stored = queries::marked_uids(c, folder.id, mark)?;
            differ.extend(stored.symmetric_difference(server).copied());
        }
        // Not every message on the server is stored here.
        queries::uids_for(c, folder.id, &differ.into_iter().collect::<Vec<_>>())
    })?;
    let mut changed = false;
    for chunk in differ.chunks(BACKFILL_BATCH) {
        let session = conn.session.as_mut().expect("selected");
        let fetches = collect(session.uid_fetch(uid_set(chunk), "(UID FLAGS)").await?).await?;
        changed |= apply_flags(&core, &conn.actions, flags, folder, &fetches)?.unwrap_or(false);
    }
    Ok((changed, unseen))
}

/// Keeps the unread messages older than the loaded range in step with the server, so the
/// unread views show what the folder's unread count says. Runs with the folder selected.
async fn sync_old_unread(conn: &mut Conn, folder: &FolderRow, unseen: &HashSet<u32>) -> Result<bool> {
    let core = conn.core.clone();
    let Some(window) = core.db.read(|c| queries::window_start(c, folder.id))? else {
        return Ok(false);
    };
    // Pin the range before anything below it is stored.
    core.db
        .with(|c| queries::set_window_start(c, folder.id, Some(window)))?;
    let stored: HashSet<u32> = core
        .db
        .read(|c| queries::uids_below(c, folder.id, window))?
        .into_iter()
        .collect();
    let mut changed = false;

    let missing: Vec<u32> = unseen
        .iter()
        .copied()
        .filter(|u| *u < window && !stored.contains(u))
        .collect();
    changed |= fetch_newest(conn, folder, missing, MAX_OLD_UNREAD).await?;

    // Stored ones that are no longer unread were read or deleted elsewhere (or read here).
    // Without a modification sequence to go by, all of their flags are read again.
    let full = folder.highestmodseq.is_none();
    let check: Vec<u32> = stored
        .into_iter()
        .filter(|u| full || !unseen.contains(u))
        .collect();
    if !check.is_empty() {
        let flags = conn.actions.flags.mark();
        let session = conn.session.as_mut().expect("selected");
        let fetches = collect(session.uid_fetch(uid_set(&check), "(UID FLAGS)").await?).await?;
        changed |= apply_flags(&core, &conn.actions, flags, folder, &fetches)?.unwrap_or(false);
        let present: HashSet<u32> = fetches.iter().filter_map(|f| f.uid).collect();
        let gone = check.into_iter().filter(|u| !present.contains(u)).collect();
        changed |= drop_missing(conn, folder.id, gone)?;
    }
    Ok(changed)
}

/// Drops messages the server no longer has, except those the user took back that are still on
/// their way there. Returns whether any was dropped.
fn drop_missing(conn: &Conn, folder_id: i64, mut uids: Vec<u32>) -> Result<bool> {
    if uids.is_empty() {
        return Ok(false);
    }
    conn.core.db.with(|c| {
        uids.retain(|uid| !conn.actions.returning.is_expected(folder_id, *uid));
        Ok(queries::delete_by_uids(c, folder_id, &uids)? > 0)
    })
}

/// Fetches and stores the headers of the newest `cap` of `uids`. Returns `true` if any was new.
async fn fetch_newest(conn: &mut Conn, folder: &FolderRow, mut uids: Vec<u32>, cap: usize) -> Result<bool> {
    if uids.is_empty() {
        return Ok(false);
    }
    uids.sort_unstable_by(|a, b| b.cmp(a));
    uids.truncate(cap);
    let core = conn.core.clone();
    let account = conn.account()?;
    let fetches = conn.fetch_headers(uid_set(&uids), true).await?;
    if fetches.iter().filter(|f| f.uid.is_some()).count() < uids.len() {
        tracing::warn!(folder = %folder.path, asked = uids.len(), got = fetches.len(), "server left out messages");
    }
    Ok(store_fetches(&core, &conn.actions, &account, folder, fetches, None).await? > 0)
}

fn flags_of(f: &Fetch) -> (bool, bool, bool) {
    let (mut seen, mut flagged, mut answered) = (false, false, false);
    for flag in f.flags() {
        match flag {
            Flag::Seen => seen = true,
            Flag::Flagged => flagged = true,
            Flag::Answered => answered = true,
            _ => {}
        }
    }
    (seen, flagged, answered)
}

/// Stores the flags read from the server and returns whether any changed. `None` when the user
/// marked or starred a mail since `mark`, so what was read may be older than what is stored: a
/// later sync reads them again. `set_flags` stores and queues in one go under the database lock,
/// so this sees either both or neither.
fn apply_flags(
    core: &Core,
    actions: &Actions,
    mark: Option<u64>,
    folder: &FolderRow,
    fetches: &[Fetch],
) -> Result<Option<bool>> {
    core.db.with(|c| {
        if !actions.flags.unchanged_since(mark) {
            return Ok(None);
        }
        let tx = c.transaction()?;
        let mut changed = false;
        for f in fetches {
            if let Some(uid) = f.uid {
                let (seen, flagged, answered) = flags_of(f);
                changed |= queries::update_flags(&tx, folder.id, uid, seen, flagged, answered)?;
            }
        }
        tx.commit()?;
        Ok(Some(changed))
    })
}

/// Parses header fetches and stores them. Returns the number of new messages.
async fn store_fetches(
    core: &Arc<Core>,
    actions: &Arc<Actions>,
    account: &Account,
    folder: &FolderRow,
    fetches: Vec<Fetch>,
    min_uid: Option<u32>,
) -> Result<usize> {
    let (core, account_id, folder) = (core.clone(), account.id.clone(), folder.clone());
    let actions = actions.clone();
    tokio::task::spawn_blocking(move || {
        let is_sent = folder.role == "sent";
        let mut inserted = 0;
        for chunk in fetches.chunks(STORE_BATCH) {
            // Parsed before the database is asked for, which others wait for.
            let messages: Vec<NewMessage> = chunk
                .iter()
                .filter(|f| f.uid.is_some_and(|uid| min_uid.is_none_or(|min| uid >= min)))
                .filter_map(|f| new_message(&account_id, folder.id, f))
                .collect();
            inserted += core.db.with_low_priority(|c| {
                let tx = c.transaction()?;
                let (mut inserted, mut unread) = (0, 0);
                for m in &messages {
                    // Asked under the lock: what is removed after this is removed from the
                    // database as well.
                    if actions.removed().contains(&(folder.id, m.uid))
                        || actions.returning.is_stored(folder.id, m.message_id.as_deref())
                    {
                        continue;
                    }
                    if queries::upsert_message(&tx, m, is_sent)? {
                        inserted += 1;
                        unread += i64::from(!m.seen);
                    }
                }
                // New mail counts right away. The end of the sync sets the server's own count.
                if min_uid.is_some() {
                    queries::adjust_unread(&tx, folder.id, unread)?;
                }
                tx.commit()?;
                Ok(inserted)
            })?;
        }
        Ok(inserted)
    })
    .await
    .map_err(|e| AppError::Other(e.to_string()))?
}

pub(super) fn new_message(account_id: &str, folder_id: i64, f: &Fetch) -> Option<NewMessage> {
    let uid = f.uid?;
    let h = parse_header(f.header().unwrap_or_default(), f.text());
    let (seen, flagged, answered) = flags_of(f);
    let date = h
        .date
        .or_else(|| f.internal_date().map(|d| d.timestamp()))
        .unwrap_or_else(crate::store::now);
    let key = thread_key(
        h.message_id.as_deref(),
        h.in_reply_to.as_deref(),
        &h.references,
        &format!("local:{account_id}:{folder_id}:{uid}"),
    );
    Some(NewMessage {
        account_id: account_id.to_string(),
        folder_id,
        uid,
        message_id: h.message_id,
        in_reply_to: h.in_reply_to,
        references: h.references,
        thread_key: key,
        from: h.from,
        to: h.to,
        cc: h.cc,
        reply_to: h.reply_to,
        subject: h.subject,
        date,
        seen,
        flagged,
        answered,
        has_attachments: h.has_attachments,
        preview: h.preview,
        size: f.size.unwrap_or(0),
        unsubscribe: h.unsubscribe,
    })
}

/// Reads the unsubscribe headers of messages synced before they were stored, once per folder.
/// Returns `true` if a newsletter turned up. Runs at the end of a folder sync, with the folder
/// still selected.
async fn backfill_unsubscribe(conn: &mut Conn, folder: &FolderRow) -> Result<bool> {
    let core = conn.core.clone();
    let uids = core
        .db
        .read(|c| queries::uids_in_range(c, folder.id, 0, u32::MAX))?;
    let mut found = false;
    for chunk in uids.chunks(UNSUBSCRIBE_BATCH) {
        let session = conn.session.as_mut().expect("selected");
        let res = match session.uid_fetch(uid_set(chunk), unsubscribe::FETCH_QUERY).await {
            Ok(stream) => collect(stream).await,
            Err(e) => Err(e.into()),
        };
        let fetches = match res {
            Ok(f) => f,
            Err(e @ AppError::Network(_)) => return Err(e),
            Err(e) => {
                // A server that cannot answer this must not hold up the sync, the messages just
                // stay without unsubscribe data.
                tracing::warn!(folder = %folder.path, "reading unsubscribe headers failed: {e}");
                conn.reset();
                break;
            }
        };
        let news: Vec<_> = fetches
            .iter()
            .filter_map(|f| Some((f.uid?, unsubscribe::from_header(f.header()?)?)))
            .collect();
        found |= !news.is_empty();
        core.db.with(|c| {
            let tx = c.transaction()?;
            queries::set_unsubscribe(&tx, folder.id, &news)?;
            tx.commit()?;
            Ok(())
        })?;
    }
    if let Some(session) = conn.session.as_mut() {
        imap_conn::drain_unsolicited(session);
    }
    core.db.with(|c| queries::set_unsub_scanned(c, folder.id))?;
    Ok(found)
}

/// Fetches the next `batch` older messages. Returns `true` if more remain on the server. Without
/// `previews`, those come later with the text of the messages.
pub async fn load_older(conn: &mut Conn, folder_id: i64, batch: usize, previews: bool) -> Result<bool> {
    let core = conn.core.clone();
    let account = conn.account()?;
    let folder = core.db.read(|c| queries::get_folder(c, folder_id))?;
    if folder.fully_loaded {
        return Ok(false);
    }
    let oldest = core.db.read(|c| queries::window_start(c, folder.id))?;
    if oldest == Some(1) {
        core.db.with(|c| queries::set_fully_loaded(c, folder.id, true))?;
        return Ok(false);
    }
    let known = conn
        .older
        .take()
        .filter(|o| o.folder_id == folder.id && o.uidvalidity == folder.uidvalidity);
    let mut uids = match known {
        Some(o) => o.uids,
        None => {
            let query = match oldest {
                Some(min) => format!("UID 1:{}", min - 1),
                None => "ALL".to_string(),
            };
            let session = conn.ensure_selected(&folder.path, &[]).await?;
            let mut uids: Vec<u32> = session.uid_search(query).await?.into_iter().collect();
            uids.sort_unstable();
            uids
        }
    };
    // Someone scrolling loads the same folder on another connection.
    while uids.last().is_some_and(|u| oldest.is_some_and(|o| *u >= o)) {
        uids.pop();
    }
    let next = uids.split_off(uids.len().saturating_sub(batch));
    let more = !uids.is_empty();
    if let Some(&lowest) = next.first() {
        let fetches = fetch_headers_each(conn, &folder, &next, previews).await?;
        store_fetches(&core, &conn.actions, &account, &folder, fetches, None).await?;
        // The batch is contiguous with the range above it, so the range now starts here. The
        // background and a scroll in the list can load the same folder at once, so the range
        // only ever grows.
        core.db
            .with(|c| queries::lower_window_start(c, folder.id, lowest))?;
        core.mail_changed(&account.id, Some(folder.id));
    }
    if more {
        conn.older = Some(Older {
            folder_id: folder.id,
            uidvalidity: folder.uidvalidity,
            uids,
        });
    } else {
        core.db.with(|c| queries::set_fully_loaded(c, folder.id, true))?;
    }
    Ok(more)
}

/// Fetches headers, leaving out only the messages whose answer the parser cannot read. A batch
/// whose answer cannot be read is tried again (without previews, which are the usual cause) and
/// then message by message.
async fn fetch_headers_each(
    conn: &mut Conn,
    folder: &FolderRow,
    uids: &[u32],
    previews: bool,
) -> Result<Vec<Fetch>> {
    for _ in 0..2 {
        conn.ensure_selected(&folder.path, uids).await?;
        let res = if previews {
            conn.fetch_headers(uid_set(uids), true).await
        } else {
            conn.fetch_headers_once(&uid_set(uids), true, HEADER_QUERY_NO_PREVIEW)
                .await
        };
        match res {
            Ok(f) => return Ok(f),
            Err(e) if !e.is_unreadable_answer() => return Err(e),
            Err(_) => conn.reset(),
        }
    }
    let mut out = Vec::new();
    let mut left_out = 0;
    for uid in uids {
        conn.ensure_selected(&folder.path, &[*uid]).await?;
        match conn.fetch_headers(uid.to_string(), true).await {
            Ok(f) => out.extend(f),
            Err(e) if !e.is_unreadable_answer() => return Err(e),
            Err(_) => {
                left_out += 1;
                conn.reset();
            }
        }
    }
    tracing::info!(folder = %folder.path, count = left_out, "messages left out, the server's answer could not be read");
    Ok(out)
}

/// Loads the next batch of older headers into the first visible folder that still has some on
/// the server, so lists and search cover the whole mailbox and not just its newest messages.
/// Message numbers do not follow dates everywhere: in some mailboxes mail from last month sits
/// far below the newest numbers. Folders in `skip` are left out. Returns `false` once every
/// folder is complete.
pub async fn backfill_step(conn: &mut Conn, skip: &mut HashSet<i64>) -> Result<bool> {
    let account_id = conn.account_id.clone();
    let mut folders = conn.core.db.read(|c| queries::folder_rows(c, &account_id))?;
    folders.retain(|f| !f.hidden && !f.fully_loaded && !skip.contains(&f.id));
    folders.sort_by_key(|f| sync_rank(&f.role));
    let Some(folder) = folders.first() else {
        return Ok(false);
    };
    match load_older(conn, folder.id, BACKFILL_BATCH, false).await {
        Ok(_) => {}
        // A folder that cannot be read must not stop the others.
        Err(AppError::Imap(msg)) => {
            tracing::warn!(folder = %folder.path, "loading older mail failed: {msg}");
            skip.insert(folder.id);
            conn.reset();
        }
        Err(e) => return Err(e),
    }
    Ok(true)
}

/// One step of filling in the mailbox in the background: the headers of older mail first, then
/// the text of every message for search. Returns `false` once everything is in.
pub async fn fill_in_step(conn: &mut Conn, state: &mut FillIn) -> Result<bool> {
    if backfill_step(conn, &mut state.skip).await? {
        return Ok(true);
    }
    super::text::text_step(conn, state).await
}

/// A message a search on the server found: its folder and UID.
pub type Hit = (i64, u32);

/// Hits fetched per folder when they are not stored yet.
const MAX_SEARCH_FETCH: usize = 200;
/// Gmail hits in All Mail that are looked up per search, the newest.
const MAX_ALL_MAIL_HITS: usize = 300;

/// The SEARCH criteria for what someone typed, or `None` when it cannot go to this server.
/// Gmail gets its own search syntax (X-GM-RAW), so the hits match the web; other servers look
/// for every word in the text. Control characters never reach the server, they would end the
/// command. Text beyond ASCII only goes as a literal, and only where the server takes one without
/// a round trip (LITERAL+ or LITERAL-), since a quoted string must be 7-bit.
pub fn search_criteria(query: &str, caps: Caps) -> Option<String> {
    let query: String = query
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let ascii = query.is_ascii();
    if query.is_empty() || (!ascii && (!caps.literal_plus || query.len() > 4096)) {
        return None;
    }
    let string = |s: &str| {
        if ascii {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            format!("{{{}+}}\r\n{s}", s.len())
        }
    };
    let criteria = if caps.gmail {
        format!("X-GM-RAW {}", string(&query))
    } else {
        // As in the local search: quotes and a trailing `*` are search syntax, not text.
        let words: Vec<String> = query
            .split_whitespace()
            .map(|w| w.replace('"', "").trim_end_matches('*').to_string())
            .filter(|w| !w.is_empty())
            .map(|w| format!("TEXT {}", string(&w)))
            .collect();
        if words.is_empty() {
            return None;
        }
        words.join(" ")
    };
    Some(if ascii {
        criteria
    } else {
        format!("CHARSET UTF-8 {criteria}")
    })
}

/// Searches the account on the server and returns what it found. Gmail searches All Mail, so
/// archived mail turns up too, other servers every visible folder. Messages found that are not
/// stored yet are fetched, as long as the user changed nothing meanwhile. A folder the server
/// cannot search is left out. `cancelled` stops between folders once nobody waits any more.
pub async fn search_server(
    conn: &mut Conn,
    query: &str,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Hit>> {
    let core = conn.core.clone();
    let account = conn.account()?;
    conn.session().await?;
    let caps = conn.caps();
    let Some(criteria) = search_criteria(query, caps) else {
        return Ok(Vec::new());
    };
    let folders = core.db.read(|c| queries::folder_rows(c, &account.id))?;
    if caps.gmail {
        if let Some(all) = folders.iter().find(|f| f.role == "all") {
            return search_all_mail(conn, &account, all, &criteria).await;
        }
    }
    let mut visible: Vec<FolderRow> = folders.into_iter().filter(|f| !f.hidden).collect();
    visible.sort_by_key(|f| sync_rank(&f.role));
    let mut hits = Vec::new();
    for folder in visible {
        if cancelled() {
            break;
        }
        match search_folder(conn, &account, &folder, &criteria).await {
            Ok(h) => hits.extend(h),
            // No rights, or gone since the folder list was read. The query stays out of the log.
            Err(AppError::Imap(msg)) => {
                tracing::info!(folder = %folder.path, "search on the server failed: {msg}");
                conn.reset();
            }
            Err(e) => return Err(e),
        }
    }
    Ok(hits)
}

async fn search_folder(
    conn: &mut Conn,
    account: &Account,
    folder: &FolderRow,
    criteria: &str,
) -> Result<Vec<Hit>> {
    let core = conn.core.clone();
    let actions = conn.actions.all.mark();
    let mb = conn.select(&folder.path).await?;
    // The numbers only mean the stored messages after the first sync, and while the server
    // keeps them.
    if folder.uidvalidity.is_none() || folder.uidvalidity != mb.uid_validity {
        return Ok(Vec::new());
    }
    let session = conn.session.as_mut().expect("selected");
    let found: Vec<u32> = session.uid_search(criteria).await?.into_iter().collect();
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let known: HashSet<u32> = core
        .db
        .read(|c| queries::uids_for(c, folder.id, &found))?
        .into_iter()
        .collect();
    // Older mail that is still loading is fetched now. Anything else missing here is new, or was
    // just moved or deleted; the sync takes care of that, and storing it would confuse it.
    let window = core.db.read(|c| queries::window_start(c, folder.id))?;
    let mut missing: Vec<u32> = found
        .iter()
        .copied()
        .filter(|u| !known.contains(u) && window.is_some_and(|w| *u < w))
        .collect();
    if !missing.is_empty() && conn.actions.all.unchanged_since(actions) {
        missing.sort_unstable_by(|a, b| b.cmp(a));
        missing.truncate(MAX_SEARCH_FETCH);
        let fetches = conn.fetch_headers(uid_set(&missing), true).await?;
        if store_fetches(&core, &conn.actions, account, folder, fetches, None).await? > 0 {
            core.mail_changed(&account.id, Some(folder.id));
        }
    }
    let stored = core.db.read(|c| queries::uids_for(c, folder.id, &found))?;
    Ok(stored.into_iter().map(|u| (folder.id, u)).collect())
}

/// Gmail: one search over All Mail. Hits are matched to the stored messages by Message-ID,
/// since Gmail shows one message in several folders. Archived mail, which is in no folder
/// redpanda shows, is stored with the hidden All Mail folder, where only search finds it.
async fn search_all_mail(
    conn: &mut Conn,
    account: &Account,
    all: &FolderRow,
    criteria: &str,
) -> Result<Vec<Hit>> {
    let core = conn.core.clone();
    let actions = conn.actions.all.mark();
    let mb = conn.select(&all.path).await?;
    if all.uidvalidity != mb.uid_validity {
        core.db.with(|c| {
            queries::reset_folder(c, all.id)?;
            queries::set_uidvalidity(c, all.id, mb.uid_validity)
        })?;
    }
    let session = conn.session.as_mut().expect("selected");
    let mut found: Vec<u32> = session.uid_search(criteria).await?.into_iter().collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.truncate(MAX_ALL_MAIL_HITS);
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let envelopes = collect(session.uid_fetch(uid_set(&found), "(UID ENVELOPE)").await?).await?;
    let ids: Vec<(u32, Option<String>)> = envelopes
        .iter()
        .filter_map(|f| {
            let mid = f
                .envelope()
                .and_then(|e| e.message_id.as_ref())
                .map(|m| {
                    String::from_utf8_lossy(m)
                        .trim()
                        .trim_matches(['<', '>'])
                        .to_string()
                })
                .filter(|m| !m.is_empty());
            Some((f.uid?, mid))
        })
        .collect();
    let mids: Vec<String> = ids.iter().filter_map(|(_, m)| m.clone()).collect();
    let local = core
        .db
        .read(|c| queries::hits_by_message_id(c, &account.id, &mids))?;
    let mut hits = Vec::new();
    let mut missing = Vec::new();
    for (uid, mid) in ids {
        match mid.as_ref().and_then(|m| local.get(m)) {
            Some(hit) => hits.push(*hit),
            None => missing.push(uid),
        }
    }
    if !missing.is_empty() && conn.actions.all.unchanged_since(actions) {
        missing.sort_unstable_by(|a, b| b.cmp(a));
        missing.truncate(MAX_SEARCH_FETCH);
        let fetches = conn.fetch_headers(uid_set(&missing), true).await?;
        if store_fetches(&core, &conn.actions, account, all, fetches, None).await? > 0 {
            core.mail_changed(&account.id, Some(all.id));
        }
        let stored = core.db.read(|c| queries::uids_for(c, all.id, &missing))?;
        hits.extend(stored.into_iter().map(|u| (all.id, u)));
    }
    Ok(hits)
}

/// Keeps what a search stored in a hidden folder (Gmail's All Mail) in step with the server:
/// flags, and dropping what is gone. Nothing else of such a folder is loaded.
async fn sync_stored(conn: &mut Conn, folder: &FolderRow) -> Result<bool> {
    let core = conn.core.clone();
    let stored = core
        .db
        .read(|c| queries::uids_in_range(c, folder.id, 0, u32::MAX))?;
    if stored.is_empty() {
        return Ok(false);
    }
    let mb = conn.select(&folder.path).await?;
    if folder.uidvalidity != mb.uid_validity {
        core.db.with(|c| {
            queries::reset_folder(c, folder.id)?;
            queries::set_uidvalidity(c, folder.id, mb.uid_validity)
        })?;
        return Ok(true);
    }
    let mut changed = false;
    for chunk in stored.chunks(UNSUBSCRIBE_BATCH) {
        let flags = conn.actions.flags.mark();
        let session = conn.session.as_mut().expect("selected");
        let fetches = collect(session.uid_fetch(uid_set(chunk), "(UID FLAGS)").await?).await?;
        changed |= apply_flags(&core, &conn.actions, flags, folder, &fetches)?.unwrap_or(false);
        let present: HashSet<u32> = session.uid_search(format!("UID {}", uid_set(chunk))).await?;
        let gone = chunk.iter().copied().filter(|u| !present.contains(u)).collect();
        changed |= drop_missing(conn, folder.id, gone)?;
    }
    Ok(changed)
}

/// Re-fetches headers for UIDs, used to undo an optimistic local change after a failed action.
pub async fn refetch_uids(conn: &mut Conn, folder_id: i64, uids: &[u32]) -> Result<()> {
    let core = conn.core.clone();
    let account = conn.account()?;
    let folder = core.db.read(|c| queries::get_folder(c, folder_id))?;
    let uids = &current(conn, folder_id, uids);
    conn.ensure_selected(&folder.path, uids).await?;
    let fetches = conn.fetch_headers(uid_set(uids), true).await?;
    store_fetches(&core, &conn.actions, &account, &folder, fetches, None).await?;
    core.mail_changed(&account.id, Some(folder.id));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Bodies

pub async fn fetch_body(conn: &mut Conn, message_id: i64) -> Result<()> {
    let core = conn.core.clone();
    // Asked for twice while the first download ran (the reader reloads on every list refresh).
    if core.db.read(|c| queries::has_body(c, message_id))? {
        return Ok(());
    }
    let msg = core
        .db
        .read(|c| queries::message_refs(c, &[message_id]))?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::NotFound(format!("message {message_id}")))?;
    let folder = core.db.read(|c| queries::get_folder(c, msg.folder_id))?;
    let session = conn.ensure_selected(&folder.path, &[msg.uid]).await?;
    let fetches = collect(
        session
            .uid_fetch(msg.uid.to_string(), "(UID BODY.PEEK[])")
            .await?,
    )
    .await?;
    let Some(raw) = fetches
        .iter()
        .find(|f| f.uid == Some(msg.uid))
        .and_then(|f| f.body())
        .map(<[u8]>::to_vec)
    else {
        // Only drop the row when the server confirms the message is gone.
        let session = conn.session.as_mut().expect("selected");
        if session
            .uid_search(format!("UID {}", msg.uid))
            .await?
            .contains(&msg.uid)
        {
            return Err(AppError::Other(format!("no body for message {message_id}")));
        }
        core.db.with(|c| queries::delete_messages(c, &[message_id]))?;
        core.mail_changed(&msg.account_id, Some(msg.folder_id));
        return Err(AppError::NotFound(format!("message {message_id}")));
    };
    let parsed = tokio::task::spawn_blocking({
        let raw = raw.clone();
        move || parse_body(&raw)
    })
    .await
    .map_err(|e| AppError::Other(e.to_string()))?;
    let has_attachments = parsed.attachments.iter().any(|a| !a.inline);
    // The preview so far may come from the first bytes of the message. Now that all of it is here,
    // the background no longer reads its text, so this is the last chance to set it right.
    let preview = parsed
        .text
        .as_deref()
        .map(crate::mime::parse::clean_preview)
        .unwrap_or_default();
    let changed = core.db.with(|c| {
        queries::save_body(
            c,
            message_id,
            &BodyRow {
                text: parsed.text,
                html: parsed.html,
                has_remote: parsed.has_remote,
                attachments: parsed.attachments,
            },
            &raw,
        )?;
        queries::set_has_attachments(c, message_id, has_attachments)?;
        queries::set_preview(c, message_id, &preview)
    })?;
    if changed {
        core.mail_changed(&msg.account_id, Some(msg.folder_id));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Actions

/// The UIDs messages have now. An action may have been queued while they were on their way back.
pub(super) fn current(conn: &Conn, folder_id: i64, uids: &[u32]) -> Vec<u32> {
    let returning = &conn.actions.returning;
    uids.iter()
        .map(|uid| returning.current(folder_id, *uid))
        .collect()
}

pub async fn store_flag(conn: &mut Conn, folder_id: i64, uids: &[u32], flag: &str, add: bool) -> Result<()> {
    let folder = conn.core.db.read(|c| queries::get_folder(c, folder_id))?;
    let uids = &current(conn, folder_id, uids);
    let session = conn.ensure_selected(&folder.path, uids).await?;
    let op = if add { "+FLAGS.SILENT" } else { "-FLAGS.SILENT" };
    collect(session.uid_store(uid_set(uids), format!("{op} ({flag})")).await?).await?;
    imap_conn::drain_unsolicited(session);
    Ok(())
}

/// Moves messages and returns the UIDs they got, by those in `uids`.
pub async fn move_uids(conn: &mut Conn, folder_id: i64, uids: &[u32], target_path: &str) -> Result<Moved> {
    let folder = conn.core.db.read(|c| queries::get_folder(c, folder_id))?;
    let now = current(conn, folder_id, uids);
    conn.ensure_selected(&folder.path, &now).await?;
    let mut moved = transfer(conn, &now, target_path, false).await?;
    moved.uids = uids
        .iter()
        .zip(&now)
        .filter_map(|(uid, now)| Some((*uid, *moved.uids.get(now)?)))
        .collect();
    Ok(moved)
}

/// Moves messages out of the selected folder, or with `keep` copies them.
pub(super) async fn transfer(conn: &mut Conn, uids: &[u32], target_path: &str, keep: bool) -> Result<Moved> {
    conn.session().await?;
    let caps = conn.caps();
    let session = conn.session.as_mut().expect("connected");
    let copy = keep || !caps.move_;
    let moved = imap_conn::transfer(session, uids, target_path, copy).await?;
    if copy && !keep {
        let set = uid_set(uids);
        collect(session.uid_store(&set, "+FLAGS.SILENT (\\Deleted)").await?).await?;
        expunge(session, &set, caps).await?;
    }
    imap_conn::drain_unsolicited(session);
    Ok(moved)
}

/// Takes messages out of the database that are about to leave the folder.
pub(super) fn forget_uids(conn: &Conn, folder: &FolderRow, uids: &[u32]) -> Result<()> {
    conn.actions.removing(folder.id, uids.iter().copied());
    conn.core.db.with(|c| {
        let refs = queries::refs_by_uid(c, folder.id, uids)?;
        let tx = c.transaction()?;
        queries::delete_messages(&tx, &refs.iter().map(|m| m.id).collect::<Vec<_>>())?;
        let unread = refs.iter().filter(|m| !m.seen).count() as i64;
        queries::adjust_unread(&tx, folder.id, -unread)?;
        tx.commit()?;
        Ok(())
    })
}

/// Permanently deletes messages (used inside Trash).
pub async fn expunge_uids(conn: &mut Conn, folder_id: i64, uids: &[u32]) -> Result<()> {
    let folder = conn.core.db.read(|c| queries::get_folder(c, folder_id))?;
    let caps = {
        conn.session().await?;
        conn.caps()
    };
    let uids = &current(conn, folder_id, uids);
    let session = conn.ensure_selected(&folder.path, uids).await?;
    let set = uid_set(uids);
    collect(session.uid_store(&set, "+FLAGS.SILENT (\\Deleted)").await?).await?;
    expunge(session, &set, caps).await?;
    imap_conn::drain_unsolicited(session);
    Ok(())
}

async fn expunge(session: &mut Session, set: &str, caps: Caps) -> Result<()> {
    if caps.uidplus {
        collect(session.uid_expunge(set).await?).await?;
    } else {
        collect(session.expunge().await?).await?;
    }
    Ok(())
}

pub async fn append(conn: &mut Conn, folder_path: &str, raw: &[u8], flags: &str) -> Result<()> {
    let session = conn.session().await?;
    session.append(folder_path, Some(flags), None, raw).await?;
    imap_conn::drain_unsolicited(session);
    Ok(())
}

pub async fn create_folder(conn: &mut Conn, path: &str) -> Result<()> {
    let session = conn.session().await?;
    session.create(path).await?;
    let _ = session.subscribe(path).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_criteria_per_server() {
        let plain = Caps::default();
        let gmail = Caps {
            gmail: true,
            literal_plus: true,
            ..Caps::default()
        };
        assert_eq!(search_criteria("  ", plain), None);
        assert_eq!(
            search_criteria("macbook air", plain).unwrap(),
            r#"TEXT "macbook" TEXT "air""#
        );
        // Gmail gets the whole query in its own syntax.
        assert_eq!(
            search_criteria(r#"from:apple "air""#, gmail).unwrap(),
            r#"X-GM-RAW "from:apple \"air\"""#
        );
        // Beyond ASCII: a literal where the server takes one without a round trip.
        assert_eq!(
            search_criteria("Rückgabe", gmail).unwrap(),
            "CHARSET UTF-8 X-GM-RAW {9+}\r\nRückgabe"
        );
        // A quoted string must be 7-bit: without literals there is no server search.
        assert_eq!(search_criteria("Rückgabe", plain), None);
        let dovecot = Caps {
            literal_plus: true,
            ..Caps::default()
        };
        assert_eq!(
            search_criteria("Rückgabe", dovecot).unwrap(),
            "CHARSET UTF-8 TEXT {9+}\r\nRückgabe"
        );
        // Line breaks would end the command and start a new one.
        assert_eq!(
            search_criteria("x\r\nA1 UID MOVE 1:* Trash", gmail).unwrap(),
            r#"X-GM-RAW "x A1 UID MOVE 1:* Trash""#
        );
        assert_eq!(search_criteria("\r\n\t", gmail), None);
        // Quotes and a trailing star are search syntax elsewhere.
        assert_eq!(
            search_criteria(r#""MacBook Air" rech*"#, plain).unwrap(),
            r#"TEXT "MacBook" TEXT "Air" TEXT "rech""#
        );
        assert_eq!(search_criteria(r#"" *"#, plain), None);
    }

    #[test]
    fn actions_block_repairs_while_pending_or_after_a_change() {
        let a = Tracker::default();
        let mark = a.mark();
        assert!(a.unchanged_since(mark));

        // Queued while the folder was read.
        a.queued();
        assert!(!a.unchanged_since(mark));
        // Pending when the sync starts.
        assert!(a.mark().is_none());
        assert!(!a.unchanged_since(a.mark()));
        // Finished while the folder was read.
        a.done();
        assert!(!a.unchanged_since(mark));
        assert!(a.unchanged_since(a.mark()));
    }

    #[test]
    fn only_reading_and_starring_hold_back_flags() {
        let a = Actions::default();
        let mark = a.flags.mark();
        let open = Job::FetchBody { message_id: 1 };
        a.queued(&open);
        a.done(&open);
        assert!(a.flags.unchanged_since(mark), "opening a mail changes no flag");

        let star = Job::SetFlag {
            folder_id: 1,
            uids: vec![1],
            flag: "\\Flagged",
            add: true,
        };
        a.queued(&star);
        assert!(!a.flags.unchanged_since(mark));
        a.done(&star);
        assert!(!a.flags.unchanged_since(mark));
        assert!(a.flags.unchanged_since(a.flags.mark()));
    }
}
