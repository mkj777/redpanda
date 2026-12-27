//! Taking a move back. A mail gets a new UID in every folder it is moved to, so a mail that comes
//! back is not found under its old one. Three things bridge that:
//!
//! - [`Moving`] is shared by a move and whoever may take it back. A move the server has not heard of
//!   is just called off; one that is done says which UIDs the mails got.
//! - A mail that is on its way back is listed at once, under its old UID. [`Returning`] keeps a sync
//!   from dropping it, or from storing it a second time, until its new UID is known.
//! - After that, [`Returning::current`] leads from the old UID to the new one, for actions that were
//!   queued before.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use async_imap::types::Fetch;

use super::engine::{self, Conn, HEADER_QUERY_NO_PREVIEW};
use super::imap_conn::{uid_set, Moved};
use crate::error::Result;
use crate::store::queries::{self, FolderRow};

/// Messages looked at besides those searched for, when a server does not say where it put them.
/// What was just moved is among the newest of its folder.
const NEWER: u32 = 50;

#[derive(Debug, Default)]
pub struct Moving(Mutex<Progress>);

#[derive(Debug, Default)]
struct Progress {
    state: State,
    /// Taken back, the mails only pass through the folder they were moved to.
    recalled: bool,
}

#[derive(Debug, Default)]
enum State {
    /// The server has not been asked yet.
    #[default]
    Queued,
    /// Asked, but it is not certain what the server did.
    Asked,
    Done(Moved),
    CalledOff,
}

/// Where the mails of a move are when it is taken back.
pub enum Recall {
    /// They never left.
    NotLeft,
    /// Moved, or on their way. With the UIDs they got, as far as they are known.
    Left(Vec<u32>),
}

impl Moving {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called right before the server is asked. `false` when the move was called off.
    pub fn start(&self) -> bool {
        let mut p = self.progress();
        if matches!(p.state, State::CalledOff) {
            return false;
        }
        p.state = State::Asked;
        true
    }

    /// The server moved the mails. Returns whether they were taken back meanwhile.
    pub fn done(&self, moved: Moved) -> bool {
        let mut p = self.progress();
        p.state = State::Done(moved);
        p.recalled
    }

    pub fn recall(&self) -> Recall {
        let mut p = self.progress();
        p.recalled = true;
        match &p.state {
            State::Queued | State::CalledOff => {
                p.state = State::CalledOff;
                Recall::NotLeft
            }
            State::Asked => Recall::Left(Vec::new()),
            State::Done(moved) => Recall::Left(moved.uids.values().copied().collect()),
        }
    }

    fn moved(&self) -> Moved {
        match &self.progress().state {
            State::Done(moved) => moved.clone(),
            _ => Moved::default(),
        }
    }
}

/// A mail to bring back.
#[derive(Clone)]
pub struct ComingBack {
    /// Its UID when it was moved, which the move goes by.
    pub moved_uid: u32,
    /// The UID it is stored under until the new one is known.
    pub uid: u32,
    pub message_id: Option<String>,
    pub subject: String,
    pub date: i64,
    /// Its text still has to be loaded for search, which has to wait for the new UID.
    pub text_pending: bool,
}

/// Without subject and Message-ID, a failed job is written to the log file.
impl std::fmt::Debug for ComingBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.uid)
    }
}

/// By folder and UID: the Message-ID, and whether the text still has to be loaded.
type Expected = HashMap<(i64, u32), (Option<String>, bool)>;

/// The mails of an account that are on their way back, by folder and UID.
#[derive(Default)]
pub struct Returning {
    expected: Mutex<Expected>,
    /// From the UID a mail had to the one it has now. A UID is never used again.
    renamed: Mutex<HashMap<(i64, u32), u32>>,
}

impl Returning {
    fn expected(&self) -> MutexGuard<'_, Expected> {
        self.expected.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn renamed(&self) -> MutexGuard<'_, HashMap<(i64, u32), u32>> {
        self.renamed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called under the database lock, as the mails are stored again.
    pub fn expect(&self, folder_id: i64, mails: &[ComingBack]) {
        let mut expected = self.expected();
        for m in mails {
            expected.insert((folder_id, m.uid), (m.message_id.clone(), m.text_pending));
        }
    }

    fn arrived(&self, folder_id: i64, uid: u32) {
        self.expected().remove(&(folder_id, uid));
    }

    /// Whether the message stored under this UID is not there on the server yet.
    pub fn is_expected(&self, folder_id: i64, uid: u32) -> bool {
        self.expected().contains_key(&(folder_id, uid))
    }

    /// Whether the message stored under this UID is on its way back with its text still to load.
    pub fn awaits_text(&self, folder_id: i64, uid: u32) -> bool {
        self.expected()
            .get(&(folder_id, uid))
            .is_some_and(|(_, pending)| *pending)
    }

    /// Whether a message new in the folder is one that is on its way back, and so stored already.
    pub fn is_stored(&self, folder_id: i64, message_id: Option<&str>) -> bool {
        let expected = self.expected();
        message_id.is_some_and(|id| {
            expected
                .iter()
                .any(|((folder, _), (m, _))| *folder == folder_id && m.as_deref() == Some(id))
        })
    }

    /// The UID a message has now.
    pub fn current(&self, folder_id: i64, uid: u32) -> u32 {
        let renamed = self.renamed();
        let mut uid = uid;
        while let Some(next) = renamed.get(&(folder_id, uid)) {
            uid = *next;
        }
        uid
    }

    /// The folder's UIDs are given out anew.
    pub fn forget(&self, folder_id: i64) {
        self.expected().retain(|(id, _), _| *id != folder_id);
        self.renamed().retain(|(id, _), _| *id != folder_id);
    }
}

/// Moves mails from the folder `away` back to the folder `home`, where they are stored already, and
/// gives them their new UIDs. Returns how many turned up in neither. Safe to run again after the
/// connection broke in between.
pub async fn bring_back(
    conn: &mut Conn,
    home: i64,
    away: i64,
    mails: &[ComingBack],
    moving: &Moving,
) -> Result<usize> {
    let core = conn.core.clone();
    let (home, away) = core
        .db
        .read(|c| Ok((queries::get_folder(c, home)?, queries::get_folder(c, away)?)))?;
    // The mails by their UID at home, with where they lie now and where they end up.
    let mut there: HashMap<u32, u32> = HashMap::new();
    let mut back: HashMap<u32, u32> = HashMap::new();

    let mut moved = moving.moved();
    let mb = conn.select(&away.path).await?;
    if moved.uidvalidity.is_some() && moved.uidvalidity != mb.uid_validity {
        moved.uids.clear();
    }
    for m in mails {
        if let Some(uid) = moved.uids.get(&m.moved_uid) {
            there.insert(m.uid, *uid);
        }
    }
    let missing = |found: &HashMap<u32, u32>| -> Vec<ComingBack> {
        let mut left: Vec<_> = mails
            .iter()
            .filter(|m| !found.contains_key(&m.uid))
            .cloned()
            .collect();
        left.sort_by_key(|m| m.uid);
        left
    };
    let mut unsure = missing(&there);
    if !unsure.is_empty() {
        // The server did not say, or it is not certain that it moved them at all.
        conn.select(&home.path).await?;
        let uids: Vec<u32> = unsure.iter().map(|m| m.uid).collect();
        let query = format!("UID {}", uid_set(&uids));
        let still: HashSet<u32> = conn.session().await?.uid_search(query).await?;
        back.extend(still.iter().map(|uid| (*uid, *uid)));
        unsure.retain(|m| !still.contains(&m.uid));
        there.extend(find(conn, &away, &unsure, 0).await?);
        // Should the connection break now, the next attempt has to know that they were there.
        moving.done(Moved {
            uidvalidity: mb.uid_validity,
            uids: mails
                .iter()
                .filter_map(|m| Some((m.moved_uid, *there.get(&m.uid)?)))
                .collect(),
        });
    }

    if !there.is_empty() {
        let uids: Vec<u32> = there.values().copied().collect();
        // Gmail's All Mail has every mail, whatever else it is in. Leaving it means the trash.
        let keep = away.role == "all";
        if !keep {
            engine::forget_uids(conn, &away, &uids)?;
        }
        conn.ensure_selected(&away.path, &uids).await?;
        let moved = engine::transfer(conn, &uids, &home.path, keep).await?;
        for (uid, away_uid) in &there {
            if let Some(new) = moved.uids.get(away_uid) {
                back.insert(*uid, *new);
            }
        }
    }
    let unsure: Vec<_> = missing(&back)
        .into_iter()
        .filter(|m| there.contains_key(&m.uid))
        .collect();
    if !unsure.is_empty() {
        let oldest = unsure[0].uid;
        back.extend(find(conn, &home, &unsure, oldest).await?);
    }

    let gone: Vec<u32> = missing(&back).iter().map(|m| m.uid).collect();
    core.db.with(|c| {
        let tx = c.transaction()?;
        let mut left_again = Vec::new();
        for m in mails {
            let Some(new) = back.get(&m.uid) else { continue };
            if !queries::renumber(&tx, home.id, m.uid, *new, m.text_pending)? {
                left_again.push(*new);
            }
        }
        queries::delete_by_uids(&tx, home.id, &gone)?;
        tx.commit()?;
        conn.actions.not_restored(home.id);
        conn.actions.not_restored(away.id);
        // Moved or deleted again meanwhile, under the UID it had here.
        conn.actions.removing(home.id, left_again.into_iter());
        for (old, new) in &back {
            if old == new {
                if queries::uids_for(c, home.id, &[*old])?.contains(old) {
                    conn.actions.restored(home.id, &[*old]);
                }
            } else {
                conn.actions.returning.renamed().insert((home.id, *old), *new);
            }
        }
        for m in mails {
            conn.actions.returning.arrived(home.id, m.uid);
        }
        Ok(())
    })?;
    core.mail_changed(&home.account_id, Some(home.id));
    core.mail_changed(&away.account_id, Some(away.id));
    Ok(gone.len())
}

/// The mails could not be brought back. Those known to have left are taken out of `home` again;
/// the next sync finds them where they are.
pub fn give_up(conn: &Conn, home: i64, away: i64, mails: &[ComingBack], moving: &Moving) -> Result<()> {
    let moved = moving.moved();
    let left: Vec<u32> = mails
        .iter()
        .filter(|m| moved.uids.contains_key(&m.moved_uid))
        .map(|m| m.uid)
        .collect();
    let there: Vec<u32> = moved.uids.values().copied().collect();
    conn.core.db.with(|c| {
        let tx = c.transaction()?;
        queries::delete_by_uids(&tx, home, &left)?;
        tx.commit()?;
        conn.actions.not_restored(home);
        conn.actions.not_restored(away);
        conn.actions.restored(away, &there);
        for m in mails {
            conn.actions.returning.arrived(home, m.uid);
            if !left.contains(&m.uid) {
                conn.actions.restored(home, &[m.uid]);
            }
        }
        Ok(())
    })?;
    conn.core.mail_changed(&conn.account_id, Some(home));
    Ok(())
}

/// Finds mails that were just put into a folder, for a server that does not say where. Of several
/// copies the newest is the one. `mails` are ordered by UID, which is the order they arrived in.
/// Returns the UIDs found by those the mails have in `mails`.
async fn find(
    conn: &mut Conn,
    folder: &FolderRow,
    mails: &[ComingBack],
    above: u32,
) -> Result<HashMap<u32, u32>> {
    let mut found = HashMap::new();
    if mails.is_empty() {
        return Ok(found);
    }
    let mb = conn.select(&folder.path).await?;
    if mb.exists == 0 {
        return Ok(found);
    }
    let start = mb.exists.saturating_sub(mails.len() as u32 + NEWER - 1).max(1);
    let fetches = conn
        .fetch_headers_once(&format!("{start}:*"), false, HEADER_QUERY_NO_PREVIEW)
        .await?;
    let mut newest: Vec<&Fetch> = fetches
        .iter()
        .filter(|f| f.uid.is_some_and(|u| u > above))
        .collect();
    newest.sort_by_key(|f| std::cmp::Reverse(f.uid));
    let newest: Vec<_> = newest
        .into_iter()
        .filter_map(|f| engine::new_message(&folder.account_id, folder.id, f))
        .collect();
    let mut taken = HashSet::new();
    for m in mails.iter().rev() {
        let hit = newest.iter().find(|n| {
            !taken.contains(&n.uid)
                && n.message_id == m.message_id
                && (m.message_id.is_some() || (n.date == m.date && n.subject == m.subject))
        });
        if let Some(hit) = hit {
            taken.insert(hit.uid);
            found.insert(m.uid, hit.uid);
        }
    }
    // A lot has arrived since.
    for m in mails.iter().rev() {
        let Some(id) = m.message_id.as_ref().filter(|_| !found.contains_key(&m.uid)) else {
            continue;
        };
        let id: String = id
            .chars()
            .filter(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\\'))
            .collect();
        let query = format!("HEADER Message-ID \"{id}\"");
        let hits: HashSet<u32> = conn.session().await?.uid_search(query).await?;
        let hit = hits
            .into_iter()
            .filter(|u| *u > above && !taken.contains(u))
            .max();
        if let Some(uid) = hit {
            taken.insert(uid);
            found.insert(m.uid, uid);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_is_called_off_only_before_the_server_hears_of_it() {
        let moving = Moving::default();
        assert!(matches!(moving.recall(), Recall::NotLeft));
        assert!(!moving.start(), "nothing left to do for the server");

        let moving = Moving::default();
        assert!(moving.start());
        assert!(matches!(moving.recall(), Recall::Left(uids) if uids.is_empty()));
        let moved = Moved {
            uidvalidity: Some(1),
            uids: HashMap::from([(5, 9)]),
        };
        assert!(moving.done(moved.clone()), "taken back while it ran");

        let moving = Moving::default();
        moving.start();
        assert!(!moving.done(moved));
        assert!(matches!(moving.recall(), Recall::Left(uids) if uids == [9]));
    }

    #[test]
    fn a_uid_leads_to_the_one_the_mail_has_now() {
        let r = Returning::default();
        r.renamed().insert((1, 5), 9);
        r.renamed().insert((1, 9), 12);
        assert_eq!(r.current(1, 5), 12);
        assert_eq!(r.current(1, 12), 12);
        assert_eq!(r.current(2, 5), 5);
        r.forget(1);
        assert_eq!(r.current(1, 5), 5);
    }
}
