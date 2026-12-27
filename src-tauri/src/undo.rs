//! Taking back what the user did to mail: marking, starring and every kind of moving, which
//! includes archiving, spam and deleting into the trash. Kept in memory, for as long as redpanda
//! runs.

use std::collections::VecDeque;
use std::sync::Arc;

use serde::Serialize;

use crate::error::Result;
use crate::service::{App, FlagKind};
use crate::store::queries::{self, StoredMessage};
use crate::sync::moves::{ComingBack, Moving, Recall};
use crate::sync::Job;

/// Actions that can be taken back, the oldest are forgotten first.
const KEPT: usize = 100;

/// What an action did to mails of one folder.
pub(crate) enum Change {
    Flag {
        account_id: String,
        folder_id: i64,
        uidvalidity: Option<u32>,
        /// Only those that were different before.
        uids: Vec<u32>,
        flag: FlagKind,
        value: bool,
    },
    Move {
        account_id: String,
        folder_id: i64,
        uidvalidity: Option<u32>,
        target_id: i64,
        messages: Vec<StoredMessage>,
        moving: Arc<Moving>,
    },
}

#[derive(Default)]
pub(crate) struct Log {
    actions: VecDeque<(u32, Vec<Change>)>,
    last: u32,
}

impl Log {
    /// Returns the number to take the action back with. `None` when there is nothing to take back.
    fn add(&mut self, changes: Vec<Change>) -> Option<u32> {
        if changes.is_empty() {
            return None;
        }
        self.last += 1;
        self.actions.push_back((self.last, changes));
        if self.actions.len() > KEPT {
            self.actions.pop_front();
        }
        Some(self.last)
    }

    fn take(&mut self, action: u32) -> Vec<Change> {
        let at = self.actions.iter().position(|(n, _)| *n == action);
        at.and_then(|i| self.actions.remove(i))
            .map(|(_, changes)| changes)
            .unwrap_or_default()
    }
}

/// What came of taking an action back.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Undone {
    /// Mails that are again as they were. None when all of them are gone.
    pub mails: usize,
    /// The ids of mails that were moved, before and now. They differ when another mail got the id
    /// meanwhile.
    pub ids: Vec<(i64, i64)>,
}

impl App {
    pub(crate) fn note(&self, changes: Vec<Change>) -> Option<u32> {
        self.undo_log.lock().ok()?.add(changes)
    }

    /// Takes back the action with this number, once. Mails that are gone or whose folder is gone
    /// are left out.
    pub fn undo(&self, action: u32) -> Result<Undone> {
        let changes = match self.undo_log.lock() {
            Ok(mut log) => log.take(action),
            Err(_) => Vec::new(),
        };
        let mut undone = Undone::default();
        for change in changes.into_iter().rev() {
            match change {
                Change::Flag {
                    account_id,
                    folder_id,
                    uidvalidity,
                    uids,
                    flag,
                    value,
                } => {
                    let Some(actions) = self.sync.actions(&account_id) else {
                        continue;
                    };
                    let refs = self.core.db.with(|c| {
                        if !same_folder(c, folder_id, uidvalidity)? {
                            return Ok(Vec::new());
                        }
                        let uids: Vec<u32> = uids
                            .iter()
                            .map(|uid| actions.returning.current(folder_id, *uid))
                            .collect();
                        queries::refs_by_uid(c, folder_id, &uids)
                    })?;
                    undone.mails += refs.len();
                    self.flag(refs, flag, !value)?;
                }
                Change::Move {
                    account_id,
                    folder_id,
                    uidvalidity,
                    target_id,
                    messages,
                    moving,
                } => {
                    let ids =
                        self.move_back(&account_id, folder_id, uidvalidity, target_id, messages, moving)?;
                    undone.mails += ids.len();
                    undone.ids.extend(ids);
                }
            }
        }
        Ok(undone)
    }

    /// Lists the mails in their folder again and has the server put them there.
    fn move_back(
        &self,
        account_id: &str,
        folder_id: i64,
        uidvalidity: Option<u32>,
        target_id: i64,
        messages: Vec<StoredMessage>,
        moving: Arc<Moving>,
    ) -> Result<Vec<(i64, i64)>> {
        let Some(actions) = self.sync.actions(account_id) else {
            return Ok(Vec::new());
        };
        let target = self.core.db.read(|c| {
            Ok(queries::folder_rows(c, account_id)?
                .into_iter()
                .find(|f| f.id == target_id))
        })?;
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        if !self.core.db.read(|c| same_folder(c, folder_id, uidvalidity))? {
            return Ok(Vec::new());
        }
        let recall = moving.recall();
        let left = match &recall {
            Recall::NotLeft => false,
            Recall::Left(uids) => {
                if target.role != "all" {
                    let there = self.core.db.read(|c| queries::refs_by_uid(c, target_id, uids))?;
                    self.remove_locally(account_id, target_id, &there)?;
                    actions.removing(target_id, uids.iter().copied());
                }
                true
            }
        };
        let ids = self.core.db.with(|c| {
            let tx = c.transaction()?;
            let (mut ids, mut back) = (Vec::new(), Vec::new());
            let mut unread = 0;
            for m in &messages {
                let uid = actions.returning.current(folder_id, m.uid);
                let provisional = left || actions.returning.is_expected(folder_id, uid);
                let (id, missing) = queries::put_back(&tx, m, uid, provisional)?;
                unread += i64::from(missing && !m.seen);
                ids.push((m.id, id));
                back.push(ComingBack {
                    moved_uid: m.uid,
                    uid,
                    message_id: m.message_id.clone(),
                    subject: m.subject.clone(),
                    date: m.date,
                    text_pending: m.text_pending,
                });
            }
            queries::adjust_unread(&tx, folder_id, unread)?;
            // Should redpanda be closed before the server has done its part.
            queries::recheck_folder(&tx, folder_id)?;
            if left {
                queries::recheck_folder(&tx, target_id)?;
            }
            tx.commit()?;
            // Still under the database lock, so a sync never sees the one without the other.
            if left {
                actions.returning.expect(folder_id, &back);
                self.sync.enqueue(
                    account_id,
                    Job::BringBack {
                        folder_id,
                        target_id,
                        mails: back,
                        moving,
                    },
                );
            } else {
                let uids: Vec<u32> = back.iter().map(|m| m.uid).collect();
                actions.restored(folder_id, &uids);
            }
            Ok(ids)
        })?;
        self.core.mail_changed(account_id, Some(folder_id));
        Ok(ids)
    }
}

/// Whether the folder is still there and its UIDs still mean the same mails.
fn same_folder(c: &rusqlite::Connection, folder_id: i64, uidvalidity: Option<u32>) -> Result<bool> {
    match queries::get_folder(c, folder_id) {
        Ok(f) => Ok(f.uidvalidity == uidvalidity),
        Err(crate::error::AppError::NotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_taken_back_once_and_old_ones_are_forgotten() {
        let change = || {
            vec![Change::Flag {
                account_id: "a".into(),
                folder_id: 1,
                uidvalidity: None,
                uids: vec![1],
                flag: FlagKind::Seen,
                value: true,
            }]
        };
        let mut log = Log::default();
        assert_eq!(log.add(Vec::new()), None);
        let first = log.add(change()).unwrap();
        let second = log.add(change()).unwrap();
        assert_eq!(log.take(second).len(), 1);
        assert!(log.take(second).is_empty());
        for _ in 0..KEPT {
            log.add(change());
        }
        assert!(log.take(first).is_empty());
        assert_eq!(log.actions.len(), KEPT);
    }
}
