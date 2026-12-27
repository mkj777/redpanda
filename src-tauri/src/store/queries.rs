//! All SQL lives here. Functions take `&Connection` so callers decide about transactions.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use super::now;
use crate::error::{AppError, Result};
use crate::model::*;
use crate::unsubscribe::{Method, Unsubscribe};

/// Like `Connection::execute`, with the statement kept compiled. A sync runs the same few
/// statements for every mail.
fn execute(c: &Connection, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<usize> {
    c.prepare_cached(sql)?.execute(params)
}

/// Like `Connection::query_row`, with the statement kept compiled.
fn query_row<T>(
    c: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    f: impl FnOnce(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    c.prepare_cached(sql)?.query_row(params, f)
}

// ---------------------------------------------------------------------------------------------
// Accounts

const ACCOUNT_COLS: &str = "id, email, display_name, provider, auth_type, username, imap_host, imap_port, \
     imap_security, smtp_host, smtp_port, smtp_security, color, sent_saved_by_server, is_gmail";

fn account_from_row(r: &Row) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get(0)?,
        email: r.get(1)?,
        display_name: r.get(2)?,
        provider: r.get(3)?,
        auth_type: AuthType::parse(&r.get::<_, String>(4)?),
        username: r.get(5)?,
        imap: ServerConfig {
            host: r.get(6)?,
            port: r.get(7)?,
            security: Security::parse(&r.get::<_, String>(8)?),
        },
        smtp: ServerConfig {
            host: r.get(9)?,
            port: r.get(10)?,
            security: Security::parse(&r.get::<_, String>(11)?),
        },
        color: r.get(12)?,
        sent_saved_by_server: r.get(13)?,
        is_gmail: r.get(14)?,
    })
}

pub fn insert_account(c: &Connection, a: &Account) -> Result<()> {
    let order: i64 = query_row(
        c,
        "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM accounts",
        [],
        |r| r.get(0),
    )?;
    execute(
        c,
        &format!(
            "INSERT INTO accounts ({ACCOUNT_COLS}, sort_order, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
        ),
        params![
            a.id,
            a.email,
            a.display_name,
            a.provider,
            a.auth_type.as_str(),
            a.username,
            a.imap.host,
            a.imap.port,
            a.imap.security.as_str(),
            a.smtp.host,
            a.smtp.port,
            a.smtp.security.as_str(),
            a.color,
            a.sent_saved_by_server,
            a.is_gmail,
            order,
            now()
        ],
    )?;
    Ok(())
}

pub fn list_accounts(c: &Connection) -> Result<Vec<Account>> {
    let mut stmt = c.prepare_cached(&format!(
        "SELECT {ACCOUNT_COLS} FROM accounts ORDER BY sort_order, created_at"
    ))?;
    let rows = stmt.query_map([], account_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn get_account(c: &Connection, id: &str) -> Result<Account> {
    query_row(
        c,
        &format!("SELECT {ACCOUNT_COLS} FROM accounts WHERE id = ?1"),
        [id],
        account_from_row,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("account {id}")))
}

pub fn account_exists_for_email(c: &Connection, email: &str) -> Result<bool> {
    Ok(query_row(
        c,
        "SELECT 1 FROM accounts WHERE email = ?1 COLLATE NOCASE",
        [email],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

pub fn update_account_profile(c: &Connection, id: &str, display_name: &str, color: &str) -> Result<()> {
    execute(
        c,
        "UPDATE accounts SET display_name = ?2, color = ?3 WHERE id = ?1",
        params![id, display_name, color],
    )?;
    Ok(())
}

pub fn update_account_servers(c: &Connection, a: &Account) -> Result<()> {
    execute(
        c,
        "UPDATE accounts SET username = ?2, imap_host = ?3, imap_port = ?4, imap_security = ?5, \
         smtp_host = ?6, smtp_port = ?7, smtp_security = ?8 WHERE id = ?1",
        params![
            a.id,
            a.username,
            a.imap.host,
            a.imap.port,
            a.imap.security.as_str(),
            a.smtp.host,
            a.smtp.port,
            a.smtp.security.as_str()
        ],
    )?;
    Ok(())
}

pub fn delete_account(c: &Connection, id: &str) -> Result<()> {
    execute(c, "DELETE FROM accounts WHERE id = ?1", [id])?;
    Ok(())
}

pub fn aliases(c: &Connection, account_id: &str) -> Result<Vec<Address>> {
    let mut stmt =
        c.prepare_cached("SELECT name, email FROM aliases WHERE account_id = ?1 ORDER BY sort_order, email")?;
    let rows = stmt.query_map([account_id], |r| {
        Ok(Address {
            name: r.get(0)?,
            email: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Replaces the account's aliases. Returns whether anything changed.
pub fn replace_aliases(c: &mut Connection, account_id: &str, list: &[Address]) -> Result<bool> {
    if aliases(c, account_id)? == list {
        return Ok(false);
    }
    let tx = c.transaction()?;
    tx.execute("DELETE FROM aliases WHERE account_id = ?1", [account_id])?;
    for (i, a) in list.iter().enumerate() {
        tx.execute(
            "INSERT OR IGNORE INTO aliases (account_id, email, name, sort_order) VALUES (?1, ?2, ?3, ?4)",
            params![account_id, a.email, a.name, i as i64],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

// ---------------------------------------------------------------------------------------------
// App settings

pub fn get_setting(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(
        query_row(c, "SELECT value FROM app_settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?,
    )
}

pub fn set_setting(c: &Connection, key: &str, value: &str) -> Result<()> {
    execute(
        c,
        "INSERT INTO app_settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Secrets

pub fn put_secret(
    c: &Connection,
    account_id: &str,
    kind: &str,
    ciphertext: &[u8],
    nonce: &[u8],
) -> Result<()> {
    execute(
        c,
        "INSERT INTO secrets (account_id, kind, ciphertext, nonce) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (account_id, kind) DO UPDATE SET ciphertext = excluded.ciphertext, nonce = excluded.nonce",
        params![account_id, kind, ciphertext, nonce],
    )?;
    Ok(())
}

pub fn get_secret(c: &Connection, account_id: &str, kind: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    Ok(query_row(
        c,
        "SELECT ciphertext, nonce FROM secrets WHERE account_id = ?1 AND kind = ?2",
        params![account_id, kind],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

// ---------------------------------------------------------------------------------------------
// Folders

/// Folder with its sync state, used by the sync engine.
#[derive(Debug, Clone)]
pub struct FolderRow {
    pub id: i64,
    pub account_id: String,
    pub path: String,
    pub role: String,
    pub hidden: bool,
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highestmodseq: Option<u64>,
    pub fully_loaded: bool,
    /// The unsubscribe headers of all stored messages have been read.
    pub unsub_scanned: bool,
    /// Messages on the server, as of the last sync.
    pub total: i64,
    pub unread: i64,
}

impl FolderRow {
    /// Everything on the server is stored here, so a sync has nothing to do unless the server's
    /// numbers changed.
    pub fn may_be_skipped(&self) -> bool {
        self.fully_loaded && self.unsub_scanned && self.uidvalidity.is_some()
    }
}

const FOLDER_ROW_COLS: &str =
    "id, account_id, path, role, hidden, uidvalidity, uidnext, highestmodseq, fully_loaded, unsub_scanned, \
     total_count, unread_count";

fn folder_row(r: &Row) -> rusqlite::Result<FolderRow> {
    Ok(FolderRow {
        id: r.get(0)?,
        account_id: r.get(1)?,
        path: r.get(2)?,
        role: r.get(3)?,
        hidden: r.get(4)?,
        uidvalidity: r.get::<_, Option<i64>>(5)?.map(|v| v as u32),
        uidnext: r.get::<_, Option<i64>>(6)?.map(|v| v as u32),
        highestmodseq: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
        fully_loaded: r.get(8)?,
        unsub_scanned: r.get(9)?,
        total: r.get(10)?,
        unread: r.get(11)?,
    })
}

pub fn folder_rows(c: &Connection, account_id: &str) -> Result<Vec<FolderRow>> {
    let mut stmt = c.prepare_cached(&format!(
        "SELECT {FOLDER_ROW_COLS} FROM folders WHERE account_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt.query_map([account_id], folder_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether the account has exactly these folders.
pub fn folders_are(c: &Connection, account_id: &str, wanted: &[FolderUpsert]) -> Result<bool> {
    let mut stmt = c.prepare_cached(
        "SELECT path, name, depth, role, hidden FROM folders WHERE account_id = ?1 ORDER BY path",
    )?;
    let mut rows = stmt.query([account_id])?;
    let mut wanted: Vec<&FolderUpsert> = wanted.iter().collect();
    wanted.sort_by_key(|f| f.path);
    let mut wanted = wanted.into_iter();
    while let Some(r) = rows.next()? {
        let (path, name, role): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(3)?);
        let (depth, hidden): (u32, bool) = (r.get(2)?, r.get(4)?);
        let same = wanted.next().is_some_and(|f| {
            f.path == path && f.name == name && f.role == role && f.depth == depth && f.hidden == hidden
        });
        if !same {
            return Ok(false);
        }
    }
    Ok(wanted.next().is_none())
}

pub fn get_folder(c: &Connection, id: i64) -> Result<FolderRow> {
    query_row(
        c,
        &format!("SELECT {FOLDER_ROW_COLS} FROM folders WHERE id = ?1"),
        [id],
        folder_row,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("folder {id}")))
}

pub fn folder_by_role(c: &Connection, account_id: &str, role: &str) -> Result<Option<FolderRow>> {
    Ok(query_row(
        c,
        &format!(
            "SELECT {FOLDER_ROW_COLS} FROM folders WHERE account_id = ?1 AND role = ?2 ORDER BY id LIMIT 1"
        ),
        params![account_id, role],
        folder_row,
    )
    .optional()?)
}

pub fn folder_by_path(c: &Connection, account_id: &str, path: &str) -> Result<Option<FolderRow>> {
    Ok(query_row(
        c,
        &format!("SELECT {FOLDER_ROW_COLS} FROM folders WHERE account_id = ?1 AND path = ?2"),
        params![account_id, path],
        folder_row,
    )
    .optional()?)
}

pub struct FolderUpsert<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub depth: u32,
    pub role: &'a str,
    pub hidden: bool,
}

pub fn upsert_folder(c: &Connection, account_id: &str, f: &FolderUpsert) -> Result<i64> {
    execute(
        c,
        "INSERT INTO folders (account_id, path, name, depth, role, hidden) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (account_id, path) DO UPDATE SET name = excluded.name, depth = excluded.depth, \
         role = excluded.role, hidden = excluded.hidden",
        params![account_id, f.path, f.name, f.depth, f.role, f.hidden],
    )?;
    Ok(query_row(
        c,
        "SELECT id FROM folders WHERE account_id = ?1 AND path = ?2",
        params![account_id, f.path],
        |r| r.get(0),
    )?)
}

/// Removes folders that no longer exist on the server.
pub fn delete_folders_except(c: &Connection, account_id: &str, keep: &[i64]) -> Result<usize> {
    let existing: Vec<i64> = {
        let mut stmt = c.prepare_cached("SELECT id FROM folders WHERE account_id = ?1")?;
        let rows = stmt.query_map([account_id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut removed = 0;
    for id in existing.into_iter().filter(|id| !keep.contains(id)) {
        removed += execute(c, "DELETE FROM folders WHERE id = ?1", [id])?;
    }
    Ok(removed)
}

pub struct FolderSyncState {
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highestmodseq: Option<u64>,
    /// None keeps the count.
    pub unread: Option<i64>,
    pub total: i64,
}

pub fn update_folder_sync_state(c: &Connection, id: i64, s: &FolderSyncState) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET uidvalidity = ?2, uidnext = ?3, highestmodseq = ?4, \
         unread_count = COALESCE(?5, unread_count), \
         total_count = ?6, last_sync = ?7 WHERE id = ?1",
        params![
            id,
            s.uidvalidity.map(|v| v as i64),
            s.uidnext.map(|v| v as i64),
            s.highestmodseq.map(|v| v as i64),
            s.unread,
            s.total,
            now()
        ],
    )?;
    Ok(())
}

pub fn set_fully_loaded(c: &Connection, id: i64, value: bool) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET fully_loaded = ?2 WHERE id = ?1",
        params![id, value],
    )?;
    Ok(())
}

/// Drops all cached messages of a folder (UIDVALIDITY changed).
pub fn reset_folder(c: &Connection, id: i64) -> Result<()> {
    execute(c, "DELETE FROM messages WHERE folder_id = ?1", [id])?;
    execute(
        c,
        "UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highestmodseq = NULL, fully_loaded = 0,          window_start = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

pub fn adjust_unread(c: &Connection, folder_id: i64, delta: i64) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET unread_count = MAX(0, unread_count + ?2) WHERE id = ?1",
        params![folder_id, delta],
    )?;
    Ok(())
}

/// What the unread mails of one row of a list have in common: the conversation, or the mail
/// itself, whose copies show as one.
fn unread_row_key(threads: bool) -> &'static str {
    if threads {
        "m.thread_key"
    } else {
        "COALESCE(m.message_id, 'local:' || m.id)"
    }
}

/// The unread rows of folder `f`: the server's count of mails, less those that share a row.
fn folder_unread(threads: bool) -> String {
    let key = unread_row_key(threads);
    format!(
        "MAX(0, f.unread_count - (SELECT COUNT(*) - COUNT(DISTINCT {key}) \
           FROM messages m INDEXED BY messages_unread_rows WHERE m.folder_id = f.id AND m.seen = 0))"
    )
}

/// With `threads`, unread counts are of conversations, as the list shows them.
pub fn list_folders(c: &Connection, threads: bool) -> Result<Vec<Folder>> {
    let unread = folder_unread(threads);
    let mut stmt = c.prepare_cached(&format!(
        "SELECT f.id, f.account_id, f.path, f.name, f.depth, f.role, {unread}, f.total_count, \
           CASE WHEN f.fully_loaded AND NOT EXISTS ( \
               SELECT 1 FROM messages m WHERE m.folder_id = f.id AND m.text_state = 0) THEN f.total_count \
             ELSE MIN(f.total_count, \
               (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id) \
               - (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id AND m.text_state = 0)) END \
         FROM folders f JOIN accounts a ON a.id = f.account_id WHERE f.hidden = 0 \
         ORDER BY a.sort_order, \
           CASE f.role WHEN 'inbox' THEN 0 WHEN 'drafts' THEN 1 WHEN 'sent' THEN 2 WHEN 'archive' THEN 3 \
             WHEN 'junk' THEN 4 WHEN 'trash' THEN 5 ELSE 6 END, \
           f.path COLLATE NOCASE"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(Folder {
            id: r.get(0)?,
            account_id: r.get(1)?,
            path: r.get(2)?,
            name: r.get(3)?,
            depth: r.get(4)?,
            role: r.get(5)?,
            unread_count: r.get(6)?,
            total_count: r.get(7)?,
            loaded_count: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// ---------------------------------------------------------------------------------------------
// Messages

pub struct NewMessage {
    pub account_id: String,
    pub folder_id: i64,
    pub uid: u32,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub thread_key: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    pub preview: String,
    pub size: u32,
    pub unsubscribe: Option<Unsubscribe>,
}

fn addresses_text(list: &[Address]) -> String {
    list.iter()
        .map(|a| match &a.name {
            Some(n) => format!("{n} {}", a.email),
            None => a.email.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Inserts a message (or refreshes its flags if the UID is already known). Returns `true` when
/// a new row was created.
pub fn upsert_message(c: &Connection, m: &NewMessage, collect_recipients: bool) -> Result<bool> {
    let added = execute(
        c,
        "INSERT INTO messages (account_id, folder_id, uid, message_id, in_reply_to, refs, thread_key, \
         from_name, from_addr, to_json, cc_json, reply_to_json, subject, date, seen, flagged, answered, \
         has_attachments, preview, size, unsubscribe) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21) \
         ON CONFLICT (folder_id, uid) DO NOTHING",
        params![
            m.account_id,
            m.folder_id,
            m.uid,
            m.message_id,
            m.in_reply_to,
            serde_json::to_string(&m.references)?,
            m.thread_key,
            m.from.as_ref().and_then(|a| a.name.clone()),
            m.from.as_ref().map(|a| a.email.clone()),
            serde_json::to_string(&m.to)?,
            serde_json::to_string(&m.cc)?,
            serde_json::to_string(&m.reply_to)?,
            m.subject,
            m.date,
            m.seen,
            m.flagged,
            m.answered,
            m.has_attachments,
            m.preview,
            m.size,
            m.unsubscribe.as_ref().map(serde_json::to_string).transpose()?
        ],
    )?;
    if added == 0 {
        update_flags(c, m.folder_id, m.uid, m.seen, m.flagged, m.answered)?;
        return Ok(false);
    }
    let id = c.last_insert_rowid();
    let mut recipients = m.to.clone();
    recipients.extend(m.cc.iter().cloned());
    execute(
        c,
        "INSERT INTO messages_fts (rowid, subject, sender, recipients, preview, body, attachments) \
         VALUES (?1, ?2, ?3, ?4, ?5, '', '')",
        params![
            id,
            m.subject,
            m.from
                .as_ref()
                .map(|a| addresses_text(std::slice::from_ref(a)))
                .unwrap_or_default(),
            addresses_text(&recipients),
            m.preview
        ],
    )?;
    if let Some(from) = &m.from {
        bump_contact(c, from, 1, m.date)?;
    }
    if collect_recipients {
        for a in &recipients {
            bump_contact(c, a, 3, m.date)?;
        }
    }
    Ok(true)
}

pub fn max_uid(c: &Connection, folder_id: i64) -> Result<Option<u32>> {
    Ok(query_row(
        c,
        "SELECT MAX(uid) FROM messages WHERE folder_id = ?1",
        [folder_id],
        |r| r.get::<_, Option<i64>>(0),
    )?
    .map(|v| v as u32))
}

/// Where the folder's contiguous range of loaded messages begins, see `0005_window.sql`.
pub fn window_start(c: &Connection, folder_id: i64) -> Result<Option<u32>> {
    Ok(query_row(
        c,
        "SELECT COALESCE(window_start, (SELECT MIN(uid) FROM messages WHERE folder_id = ?1))          FROM folders WHERE id = ?1",
        [folder_id],
        |r| r.get::<_, Option<i64>>(0),
    )?
    .map(|v| v as u32))
}

pub fn set_window_start(c: &Connection, folder_id: i64, uid: Option<u32>) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET window_start = ?2 WHERE id = ?1",
        params![folder_id, uid],
    )?;
    Ok(())
}

/// Moves the start of the loaded range down to `uid`, never up.
pub fn lower_window_start(c: &Connection, folder_id: i64, uid: u32) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET window_start = MIN(COALESCE(window_start, ?2), ?2) WHERE id = ?1",
        params![folder_id, uid],
    )?;
    Ok(())
}

/// Stored UIDs below the loaded range, the unread messages fetched on their own.
pub fn uids_below(c: &Connection, folder_id: i64, below: u32) -> Result<Vec<u32>> {
    let mut stmt = c.prepare_cached("SELECT uid FROM messages WHERE folder_id = ?1 AND uid < ?2")?;
    let rows = stmt.query_map(params![folder_id, below], |r| r.get::<_, i64>(0))?;
    Ok(rows
        .map(|r| r.map(|v| v as u32))
        .collect::<rusqlite::Result<_>>()?)
}

pub fn uids_in_range(c: &Connection, folder_id: i64, from: u32, to: u32) -> Result<Vec<u32>> {
    let mut stmt =
        c.prepare_cached("SELECT uid FROM messages WHERE folder_id = ?1 AND uid BETWEEN ?2 AND ?3")?;
    let rows = stmt.query_map(params![folder_id, from, to], |r| r.get::<_, i64>(0))?;
    Ok(rows
        .map(|r| r.map(|v| v as u32))
        .collect::<rusqlite::Result<_>>()?)
}

/// Applies server flags. Returns `true` if anything changed.
pub fn update_flags(
    c: &Connection,
    folder_id: i64,
    uid: u32,
    seen: bool,
    flagged: bool,
    answered: bool,
) -> Result<bool> {
    let n = execute(
        c,
        "UPDATE messages SET seen = ?3, flagged = ?4, answered = ?5 \
         WHERE folder_id = ?1 AND uid = ?2 AND (seen != ?3 OR flagged != ?4 OR answered != ?5)",
        params![folder_id, uid, seen, flagged, answered],
    )?;
    Ok(n > 0)
}

pub fn delete_by_uids(c: &Connection, folder_id: i64, uids: &[u32]) -> Result<usize> {
    let mut n = 0;
    for uid in uids {
        n += execute(
            c,
            "DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder_id, uid],
        )?;
    }
    Ok(n)
}

pub fn delete_messages(c: &Connection, ids: &[i64]) -> Result<()> {
    for id in ids {
        execute(c, "DELETE FROM messages WHERE id = ?1", [id])?;
    }
    Ok(())
}

/// Makes the next sync compare the folder with the server message by message.
pub fn recheck_folder(c: &Connection, id: i64) -> Result<()> {
    execute(c, "UPDATE folders SET uidnext = NULL WHERE id = ?1", [id])?;
    Ok(())
}

/// A message taken out of the database, with what search knows of it. Its stored source is not
/// kept, it can be large and is on the server.
#[derive(Debug, Clone)]
pub struct StoredMessage {
    pub id: i64,
    pub uid: u32,
    pub message_id: Option<String>,
    pub subject: String,
    pub date: i64,
    pub seen: bool,
    pub text_pending: bool,
    row: Vec<(String, Value)>,
    index: Vec<(String, Value)>,
}

fn whole_row(c: &Connection, sql: &str, id: i64) -> Result<Option<Vec<(String, Value)>>> {
    let mut stmt = c.prepare_cached(sql)?;
    let columns: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
    let values = stmt
        .query_row([id], |r| {
            (0..columns.len())
                .map(|i| r.get(i))
                .collect::<rusqlite::Result<Vec<Value>>>()
        })
        .optional()?;
    Ok(values.map(|v| columns.into_iter().zip(v).collect()))
}

pub fn stored_message(c: &Connection, id: i64) -> Result<Option<StoredMessage>> {
    let Some(row) = whole_row(c, "SELECT * FROM messages WHERE id = ?1", id)? else {
        return Ok(None);
    };
    let index = whole_row(c, "SELECT * FROM messages_fts WHERE rowid = ?1", id)?.unwrap_or_default();
    let (uid, message_id, subject, date, seen, text_state) = query_row(
        c,
        "SELECT uid, message_id, subject, date, seen, text_state FROM messages WHERE id = ?1",
        [id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get::<_, i64>(5)?,
            ))
        },
    )?;
    Ok(Some(StoredMessage {
        id,
        uid,
        message_id,
        subject,
        date,
        seen,
        text_pending: text_state == 0,
        row,
        index,
    }))
}

/// Stores a message again as it was, under `uid`. It keeps its id unless another message got that
/// one meanwhile. While its UID is `provisional` its text is not loaded, see [`renumber`]. Returns
/// the id, and whether the message was missing.
pub fn put_back(c: &Connection, m: &StoredMessage, uid: u32, provisional: bool) -> Result<(i64, bool)> {
    let folder_id = m.row.iter().find(|(name, _)| name == "folder_id").map(|(_, v)| v);
    let there = query_row(
        c,
        "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
        params![folder_id, uid],
        |r| r.get(0),
    )
    .optional()?;
    if let Some(id) = there {
        return Ok((id, false));
    }
    let taken = query_row(c, "SELECT 1 FROM messages WHERE id = ?1", [m.id], |_| Ok(()))
        .optional()?
        .is_some();
    let row = m.row.iter().map(|(name, value)| {
        let value = match name.as_str() {
            "id" if taken => Value::Null,
            "uid" => Value::from(i64::from(uid)),
            // Not over the 1 of a mail that was opened meanwhile.
            "text_state" if m.text_pending && *value != Value::from(1) => {
                Value::from(if provisional { 2 } else { 0 })
            }
            _ => value.clone(),
        };
        (name.as_str(), value)
    });
    insert_row(c, "messages", row.collect())?;
    let id = c.last_insert_rowid();
    let mut index: Vec<(&str, Value)> = m.index.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
    index.push(("rowid", id.into()));
    insert_row(c, "messages_fts", index)?;
    Ok((id, true))
}

fn insert_row(c: &Connection, table: &str, row: Vec<(&str, Value)>) -> Result<()> {
    let (names, values): (Vec<&str>, Vec<Value>) = row.into_iter().unzip();
    let marks = vec!["?"; names.len()].join(", ");
    execute(
        c,
        &format!("INSERT INTO {table} ({}) VALUES ({marks})", names.join(", ")),
        params_from_iter(values),
    )?;
    Ok(())
}

/// Gives a stored message the UID it has now, in place of a copy a sync may have stored under that
/// one. `false` when the message is not there.
pub fn renumber(c: &Connection, folder_id: i64, uid: u32, new: u32, text_pending: bool) -> Result<bool> {
    let there = query_row(
        c,
        "SELECT 1 FROM messages WHERE folder_id = ?1 AND uid = ?2",
        params![folder_id, uid],
        |_| Ok(()),
    )
    .optional()?;
    if there.is_none() {
        return Ok(false);
    }
    if uid != new {
        delete_by_uids(c, folder_id, &[new])?;
    }
    execute(
        c,
        "UPDATE messages SET uid = ?3, text_state = iif(?4 AND text_state = 2, 0, text_state) \
         WHERE folder_id = ?1 AND uid = ?2",
        params![folder_id, uid, new, text_pending],
    )?;
    Ok(true)
}

/// The messages stored under these UIDs, in no order.
pub fn refs_by_uid(c: &Connection, folder_id: i64, uids: &[u32]) -> Result<Vec<MessageRef>> {
    let mut stmt = c.prepare_cached("SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
    let mut ids = Vec::with_capacity(uids.len());
    for uid in uids {
        ids.extend(
            stmt.query_row(params![folder_id, uid], |r| r.get::<_, i64>(0))
                .optional()?,
        );
    }
    message_refs(c, &ids)
}

/// Minimal reference to a message for actions.
#[derive(Debug, Clone)]
pub struct MessageRef {
    pub id: i64,
    pub account_id: String,
    pub folder_id: i64,
    pub uid: u32,
    pub seen: bool,
    pub flagged: bool,
    pub from_addr: Option<String>,
}

pub fn message_refs(c: &Connection, ids: &[i64]) -> Result<Vec<MessageRef>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut stmt = c.prepare_cached(
        "SELECT id, account_id, folder_id, uid, seen, flagged, from_addr FROM messages WHERE id = ?1",
    )?;
    for id in ids {
        if let Some(r) = stmt
            .query_row([id], |r| {
                Ok(MessageRef {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    folder_id: r.get(2)?,
                    uid: r.get::<_, i64>(3)? as u32,
                    seen: r.get(4)?,
                    flagged: r.get(5)?,
                    from_addr: r.get(6)?,
                })
            })
            .optional()?
        {
            out.push(r);
        }
    }
    Ok(out)
}

pub fn set_seen(c: &Connection, id: i64, value: bool) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET seen = ?2 WHERE id = ?1",
        params![id, value],
    )?;
    Ok(())
}

pub fn set_flagged(c: &Connection, id: i64, value: bool) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET flagged = ?2 WHERE id = ?1",
        params![id, value],
    )?;
    Ok(())
}

/// Reads or stars the other copies of a message in its account. Returns those that changed, as
/// message and folder.
pub fn flag_copies(c: &Connection, id: i64, seen: bool, value: bool) -> Result<Vec<(i64, i64)>> {
    let col = if seen { "seen" } else { "flagged" };
    let (account_id, message_id) = message_identity(c, id)?;
    let Some(message_id) = message_id else {
        return Ok(Vec::new());
    };
    let mut stmt = c.prepare_cached(&format!(
        "UPDATE messages INDEXED BY messages_message_id SET {col} = ?4 \
         WHERE message_id = ?1 AND account_id = ?2 AND id != ?3 AND {col} != ?4 RETURNING id, folder_id"
    ))?;
    let rows = stmt.query_map(params![message_id, account_id, id, value], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn set_answered(c: &Connection, id: i64) -> Result<()> {
    execute(c, "UPDATE messages SET answered = 1 WHERE id = ?1", [id])?;
    Ok(())
}

/// Messages after `after_id` that were not opened, with their preview.
pub fn preview_sources(c: &Connection, after_id: i64, limit: u32) -> Result<Vec<(i64, String)>> {
    let mut stmt = c.prepare_cached(
        "SELECT m.id, m.preview FROM messages m \
         WHERE m.id > ?1 AND NOT EXISTS (SELECT 1 FROM bodies b WHERE b.message_id = m.id) \
         ORDER BY m.id LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![after_id, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Opened messages after `after_id` with the whole message as stored.
pub fn stored_messages(c: &Connection, after_id: i64, limit: u32) -> Result<Vec<(i64, Vec<u8>)>> {
    let mut stmt = c.prepare_cached(
        "SELECT message_id, raw FROM bodies WHERE message_id > ?1 ORDER BY message_id LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![after_id, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Replaces the text of an opened message, in the search index too.
pub fn set_body_text(c: &Connection, message_id: i64, text: Option<&str>) -> Result<()> {
    execute(
        c,
        "UPDATE bodies SET text = ?2 WHERE message_id = ?1",
        params![message_id, text],
    )?;
    execute(
        c,
        "UPDATE messages_fts SET body = ?2 WHERE rowid = ?1",
        params![message_id, text.map(index_text).unwrap_or_default()],
    )?;
    Ok(())
}

/// Has the background loader read the text of every message that was not opened again.
pub fn reload_texts(c: &Connection) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET text_state = 0 WHERE text_state != 0 \
         AND NOT EXISTS (SELECT 1 FROM bodies b WHERE b.message_id = messages.id)",
        [],
    )?;
    Ok(())
}

/// Like [`reload_texts`], but only for mails whose text took in the JSON of a script.
pub fn reload_script_texts(c: &Connection) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET text_state = 0 WHERE text_state != 0 \
         AND NOT EXISTS (SELECT 1 FROM bodies b WHERE b.message_id = messages.id) \
         AND (length(preview) < 3 OR id IN \
             (SELECT rowid FROM messages_fts WHERE body LIKE '%\"@context\"%'))",
        [],
    )?;
    Ok(())
}

pub fn set_preview(c: &Connection, id: i64, preview: &str) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET preview = ?2 WHERE id = ?1",
        params![id, preview],
    )?;
    execute(
        c,
        "UPDATE messages_fts SET preview = ?2 WHERE rowid = ?1",
        params![id, preview],
    )?;
    Ok(())
}

pub fn set_preview_if_empty(c: &Connection, id: i64, preview: &str) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET preview = ?2 WHERE id = ?1 AND preview = ''",
        params![id, preview],
    )?;
    execute(
        c,
        "UPDATE messages_fts SET preview = ?2 WHERE rowid = ?1 AND preview = ''",
        params![id, preview],
    )?;
    Ok(())
}

pub fn set_has_attachments(c: &Connection, id: i64, value: bool) -> Result<()> {
    execute(
        c,
        "UPDATE messages SET has_attachments = ?2 WHERE id = ?1",
        params![id, value],
    )?;
    Ok(())
}

pub(super) const SUMMARY_SELECT: &str =
    "id, account_id, folder_id, thread_key, from_name, from_addr, to_json, subject, \
     date, seen, flagged, answered, has_attachments, preview";

pub(super) fn summary_from_row(r: &Row, thread_count: i64) -> rusqlite::Result<MessageSummary> {
    let from_name: Option<String> = r.get(4)?;
    let from_addr: Option<String> = r.get(5)?;
    let to_json: String = r.get(6)?;
    Ok(MessageSummary {
        id: r.get(0)?,
        account_id: r.get(1)?,
        folder_id: r.get(2)?,
        thread_key: r.get(3)?,
        from: from_addr.map(|email| Address {
            name: from_name,
            email,
        }),
        to: serde_json::from_str(&to_json).unwrap_or_default(),
        subject: r.get(7)?,
        date: r.get(8)?,
        seen: r.get(9)?,
        flagged: r.get(10)?,
        answered: r.get(11)?,
        has_attachments: r.get(12)?,
        preview: r.get(13)?,
        thread_count,
    })
}

/// Builds an FTS5 query that matches every word as a prefix.
pub fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

pub(super) const VISIBLE_FOLDERS: &str =
    "SELECT id FROM folders WHERE hidden = 0 AND role NOT IN ('trash', 'junk')";

pub fn list_messages(
    c: &Connection,
    view: &View,
    offset: u32,
    limit: u32,
    threads: bool,
) -> Result<MessagePage> {
    super::list::list_messages_with(c, view, None, offset, limit, threads, &[])
}

/// The condition that picks a view's messages from `messages m`. Its values go to the empty
/// `args`, so they count from ?1. A search has no rows of conversations to ask this for.
pub(super) fn view_filter(view: &View, args: &mut Vec<rusqlite::types::Value>) -> String {
    match view {
        View::Folder { folder_id } => {
            args.push((*folder_id).into());
            "m.folder_id = ?1".to_string()
        }
        View::Unified { which } => match which {
            UnifiedView::Inbox => "m.folder_id IN (SELECT id FROM folders WHERE role = 'inbox')".to_string(),
            UnifiedView::Unread => format!(
                "m.seen = 0 AND m.folder_id IN ({VISIBLE_FOLDERS} AND role NOT IN ('sent', 'drafts'))"
            ),
            UnifiedView::Starred => format!("m.flagged = 1 AND m.folder_id IN ({VISIBLE_FOLDERS})"),
            UnifiedView::Sent => "m.folder_id IN (SELECT id FROM folders WHERE role = 'sent')".to_string(),
            UnifiedView::Junk => "m.folder_id IN (SELECT id FROM folders WHERE role = 'junk')".to_string(),
            UnifiedView::Trash => "m.folder_id IN (SELECT id FROM folders WHERE role = 'trash')".to_string(),
        },
        View::Search { .. } => "0".to_string(),
        View::Sender { account_id, email } => {
            args.push(account_id.clone().into());
            args.push(email.clone().into());
            format!("m.account_id = ?1 AND m.from_addr = ?2 COLLATE NOCASE AND m.folder_id IN ({VISIBLE_FOLDERS})")
        }
    }
}

/// The messages that conversation rows of a view stand for: `ids`, plus the other messages of
/// their conversations that the view covers. Unread and Starred reach across folders.
pub fn row_messages(c: &Connection, view: &View, ids: &[i64]) -> Result<Vec<i64>> {
    let mut all = ids.to_vec();
    let mut args = Vec::new();
    let filter = view_filter(view, &mut args);
    args.push(serde_json::to_string(ids)?.into());
    let mut stmt = c.prepare_cached(&format!(
        "SELECT m.id FROM json_each(?{}) j JOIN messages r ON r.id = j.value \
           JOIN messages m INDEXED BY messages_thread ON m.account_id = r.account_id AND m.thread_key = r.thread_key \
         WHERE {filter} ORDER BY m.date DESC, m.id DESC",
        args.len()
    ))?;
    let covered = stmt.query_map(params_from_iter(args.iter()), |r| r.get::<_, i64>(0))?;
    for id in covered {
        let id = id?;
        if !all.contains(&id) {
            all.push(id);
        }
    }
    Ok(all)
}

pub fn get_summary(c: &Connection, id: i64) -> Result<MessageSummary> {
    query_row(
        c,
        &format!("SELECT {SUMMARY_SELECT} FROM messages WHERE id = ?1"),
        [id],
        |r| summary_from_row(r, 1),
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("message {id}")))
}

/// `ids`, plus the other messages of their accounts with the same Message-ID.
pub fn with_copies(c: &Connection, ids: &[i64]) -> Result<Vec<i64>> {
    let mut all = ids.to_vec();
    let mut stmt = c.prepare_cached(
        "SELECT m.id FROM json_each(?1) j JOIN messages r ON r.id = j.value \
           JOIN messages m INDEXED BY messages_thread ON m.account_id = r.account_id AND m.thread_key = r.thread_key \
             AND m.message_id = r.message_id",
    )?;
    let copies = stmt.query_map([serde_json::to_string(ids)?], |r| r.get::<_, i64>(0))?;
    for id in copies {
        let id = id?;
        if !all.contains(&id) {
            all.push(id);
        }
    }
    Ok(all)
}

/// Messages of the same conversation, oldest first.
pub fn thread_messages(c: &Connection, account_id: &str, thread_key: &str) -> Result<Vec<i64>> {
    let mut stmt = c.prepare_cached(
        "SELECT id FROM messages INDEXED BY messages_thread \
         WHERE account_id = ?1 AND thread_key = ?2 ORDER BY date, id",
    )?;
    let rows = stmt.query_map(params![account_id, thread_key], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub struct HeaderExtras {
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub message_id: Option<String>,
    pub references: Vec<String>,
}

pub fn header_extras(c: &Connection, id: i64) -> Result<HeaderExtras> {
    let (cc, reply_to, message_id, refs): (String, String, Option<String>, String) = query_row(
        c,
        "SELECT cc_json, reply_to_json, message_id, refs FROM messages WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(HeaderExtras {
        cc: serde_json::from_str(&cc).unwrap_or_default(),
        reply_to: serde_json::from_str(&reply_to).unwrap_or_default(),
        message_id,
        references: serde_json::from_str(&refs).unwrap_or_default(),
    })
}

/// Unread rows in all inboxes, also what the tray shows.
pub fn inbox_unread(c: &Connection, threads: bool) -> Result<i64> {
    let folder_unread = folder_unread(threads);
    let mut stmt = c.prepare_cached(&format!(
        "SELECT COALESCE(SUM({folder_unread}), 0) FROM folders f WHERE f.role = 'inbox'"
    ))?;
    Ok(stmt.query_row([], |r| r.get(0))?)
}

pub fn unified_counts(c: &Connection, threads: bool) -> Result<UnifiedCounts> {
    let inbox_unread = inbox_unread(c, threads)?;
    let count = |sql: &str| -> Result<i64> { Ok(c.prepare_cached(sql)?.query_row([], |r| r.get(0))?) };
    let key = unread_row_key(threads);
    let unread = count(&format!(
        "SELECT COUNT(*) FROM (SELECT DISTINCT f.account_id, {key} \
           FROM folders f CROSS JOIN messages m INDEXED BY messages_unread_rows \
             ON m.folder_id = f.id AND m.seen = 0 \
           WHERE f.id IN ({VISIBLE_FOLDERS} AND role NOT IN ('sent', 'drafts')))"
    ))?;
    let starred = count(&format!(
        "SELECT COUNT(*) FROM (SELECT DISTINCT f.account_id, COALESCE(m.message_id, m.id) \
           FROM folders f CROSS JOIN messages m INDEXED BY messages_starred \
             ON m.folder_id = f.id AND m.flagged = 1 \
           WHERE f.id IN ({VISIBLE_FOLDERS}))"
    ))?;
    let drafts = count("SELECT COUNT(*) FROM drafts")?;
    Ok(UnifiedCounts {
        inbox_unread,
        unread,
        starred,
        drafts,
    })
}

// ---------------------------------------------------------------------------------------------
// Bodies

pub struct BodyRow {
    pub text: Option<String>,
    pub html: Option<String>,
    pub has_remote: bool,
    pub attachments: Vec<AttachmentInfo>,
}

pub fn save_body(c: &Connection, message_id: i64, body: &BodyRow, raw: &[u8]) -> Result<()> {
    execute(
        c,
        "INSERT INTO bodies (message_id, text, html, has_remote, attachments_json, raw) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (message_id) DO UPDATE SET text = excluded.text, html = excluded.html, \
         has_remote = excluded.has_remote, attachments_json = excluded.attachments_json, raw = excluded.raw",
        params![
            message_id,
            body.text,
            body.html,
            body.has_remote,
            serde_json::to_string(&body.attachments)?,
            raw
        ],
    )?;
    execute(
        c,
        "UPDATE messages_fts SET body = ?2, attachments = ?3 WHERE rowid = ?1",
        params![
            message_id,
            body.text.as_deref().map(index_text).unwrap_or_default(),
            attachment_names(
                body.attachments
                    .iter()
                    .filter(|a| !a.inline && !is_generated_name(&a.filename))
                    .map(|a| a.filename.as_str())
            ),
        ],
    )?;
    execute(
        c,
        "UPDATE messages SET text_state = 1 WHERE id = ?1",
        [message_id],
    )?;
    Ok(())
}

/// Characters of a message's text kept in the search index.
const MAX_INDEXED_CHARS: usize = 100_000;

fn index_text(text: &str) -> String {
    text.chars().take(MAX_INDEXED_CHARS).collect()
}

/// The names redpanda makes up for attachments that came without one (`attachment-2.ics`,
/// `message-1.eml`).
fn is_generated_name(name: &str) -> bool {
    let generated = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(n, ext)| {
                !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !ext.contains('.')
            })
    };
    generated("attachment-") || generated("message-")
}

/// Attachment names as one searchable string.
pub fn attachment_names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.collect::<Vec<_>>().join(" ")
}

/// Messages of a folder whose text is not in the search index yet, newest first.
pub fn pending_text(c: &Connection, folder_id: i64, limit: usize) -> Result<Vec<(i64, u32)>> {
    let mut stmt = c.prepare_cached(
        "SELECT id, uid FROM messages WHERE folder_id = ?1 AND text_state = 0 ORDER BY date DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![folder_id, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// What the background read of a message's text found, ready to store.
pub struct LoadedText {
    message_id: i64,
    /// What the search index gets. `None` when the message has no readable text or could not be
    /// read.
    text: Option<String>,
    preview: Option<String>,
    attachments: String,
}

impl LoadedText {
    /// Does the slow part, so nobody has to wait for the database meanwhile.
    pub fn new(message_id: i64, text: Option<&str>, attachments: String) -> LoadedText {
        let text = text.map(str::trim).filter(|s| !s.is_empty());
        LoadedText {
            message_id,
            text: text.map(index_text),
            preview: text
                .map(crate::mime::parse::clean_preview)
                .filter(|p| !p.is_empty()),
            attachments,
        }
    }
}

/// Puts loaded texts into the search index. A message opened in the meantime keeps the text from
/// its full body. The preview is taken from the text as well, since the one made from the first
/// bytes of a message is often raw HTML.
pub fn save_texts(c: &Connection, texts: &[LoadedText]) -> Result<()> {
    for t in texts {
        let updated = execute(
            c,
            "UPDATE messages SET text_state = ?2, preview = COALESCE(?3, preview), \
               has_attachments = has_attachments OR ?4 \
             WHERE id = ?1 AND text_state = 0",
            params![
                t.message_id,
                if t.text.is_some() { 1 } else { 2 },
                t.preview,
                !t.attachments.is_empty()
            ],
        )?;
        if updated > 0 {
            execute(
                c,
                "UPDATE messages_fts SET body = ?2, attachments = ?3, preview = COALESCE(?4, preview) \
                 WHERE rowid = ?1",
                params![
                    t.message_id,
                    t.text.as_deref().unwrap_or_default(),
                    t.attachments,
                    t.preview
                ],
            )?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum Mark {
    Unread,
    Starred,
    Answered,
}

/// The stored messages of a folder that carry a mark.
pub fn marked_uids(c: &Connection, folder_id: i64, mark: Mark) -> Result<HashSet<u32>> {
    let from = match mark {
        Mark::Unread => "messages INDEXED BY messages_unread WHERE seen = 0",
        Mark::Starred => "messages INDEXED BY messages_starred WHERE flagged = 1",
        Mark::Answered => "messages INDEXED BY messages_answered WHERE answered = 1",
    };
    let mut stmt = c.prepare_cached(&format!("SELECT uid FROM {from} AND folder_id = ?1"))?;
    let uids = stmt.query_map([folder_id], |r| r.get(0))?;
    Ok(uids.collect::<rusqlite::Result<_>>()?)
}

/// Which of `uids` are stored in the folder.
pub fn uids_for(c: &Connection, folder_id: i64, uids: &[u32]) -> Result<Vec<u32>> {
    let list = serde_json::to_string(uids)?;
    let mut stmt = c.prepare_cached(
        "SELECT uid FROM messages WHERE folder_id = ?1 AND uid IN (SELECT value FROM json_each(?2))",
    )?;
    let rows = stmt
        .query_map(params![folder_id, list], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The stored message for each Message-ID, as folder and UID. A copy in a visible folder wins
/// over one in a hidden folder (Gmail's All Mail).
pub fn hits_by_message_id(
    c: &Connection,
    account_id: &str,
    message_ids: &[String],
) -> Result<HashMap<String, (i64, u32)>> {
    let list = serde_json::to_string(message_ids)?;
    let mut stmt = c.prepare_cached(
        "SELECT m.message_id, m.folder_id, m.uid FROM messages m INDEXED BY messages_message_id JOIN folders f ON f.id = m.folder_id \
         WHERE m.account_id = ?1 AND m.message_id IN (SELECT value FROM json_each(?2)) \
         ORDER BY f.hidden DESC, m.id DESC",
    )?;
    let rows = stmt
        .query_map(params![account_id, list], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Later rows win, so the order above leaves the visible, oldest copy.
    Ok(rows.into_iter().collect())
}

pub fn set_uidvalidity(c: &Connection, folder_id: i64, uidvalidity: Option<u32>) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET uidvalidity = ?2 WHERE id = ?1",
        params![folder_id, uidvalidity],
    )?;
    Ok(())
}

pub fn has_body(c: &Connection, message_id: i64) -> Result<bool> {
    Ok(query_row(
        c,
        "SELECT 1 FROM bodies WHERE message_id = ?1",
        [message_id],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

/// The next stored raw message after `after_id` that has HTML, for re-sanitizing after the rules
/// changed. One at a time: with their attachments they do not all fit into memory.
pub fn next_html_body(c: &Connection, after_id: i64) -> Result<Option<(i64, Vec<u8>)>> {
    Ok(query_row(
        c,
        "SELECT message_id, raw FROM bodies \
         WHERE message_id > ?1 AND html IS NOT NULL AND raw IS NOT NULL ORDER BY message_id LIMIT 1",
        [after_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

pub fn update_html(c: &Connection, message_id: i64, html: Option<&str>, has_remote: bool) -> Result<()> {
    execute(
        c,
        "UPDATE bodies SET html = ?2, has_remote = ?3 WHERE message_id = ?1",
        params![message_id, html, has_remote],
    )?;
    Ok(())
}

pub fn get_body(c: &Connection, message_id: i64) -> Result<Option<BodyRow>> {
    Ok(query_row(
        c,
        "SELECT text, html, has_remote, attachments_json FROM bodies WHERE message_id = ?1",
        [message_id],
        |r| {
            let att: String = r.get(3)?;
            Ok(BodyRow {
                text: r.get(0)?,
                html: r.get(1)?,
                has_remote: r.get(2)?,
                attachments: serde_json::from_str(&att).unwrap_or_default(),
            })
        },
    )
    .optional()?)
}

/// The start of the stored raw message, enough for its header. Reads only that part, a message
/// can carry many megabytes of attachments.
pub fn raw_head(c: &Connection, message_id: i64) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    if !has_body(c, message_id)? {
        return Ok(None);
    }
    let raw = c.blob_open(rusqlite::DatabaseName::Main, "bodies", "raw", message_id, true)?;
    let mut head = Vec::new();
    raw.take(65_536)
        .read_to_end(&mut head)
        .map_err(|e| AppError::Other(e.to_string()))?;
    Ok(Some(head))
}

pub fn get_raw(c: &Connection, message_id: i64) -> Result<Option<Vec<u8>>> {
    Ok(query_row(
        c,
        "SELECT raw FROM bodies WHERE message_id = ?1",
        [message_id],
        |r| r.get(0),
    )
    .optional()?)
}

// ---------------------------------------------------------------------------------------------
// Newsletters

/// Stores unsubscribe data read for already synced messages, by UID.
pub fn set_unsubscribe(c: &Connection, folder_id: i64, found: &[(u32, Unsubscribe)]) -> Result<()> {
    let mut stmt =
        c.prepare_cached("UPDATE messages SET unsubscribe = ?3 WHERE folder_id = ?1 AND uid = ?2")?;
    for (uid, u) in found {
        stmt.execute(params![folder_id, uid, serde_json::to_string(u)?])?;
    }
    Ok(())
}

pub fn set_unsub_scanned(c: &Connection, folder_id: i64) -> Result<()> {
    execute(
        c,
        "UPDATE folders SET unsub_scanned = 1 WHERE id = ?1",
        [folder_id],
    )?;
    Ok(())
}

/// A message's unsubscribe data, and whether its sender was left already.
pub struct UnsubscribeRow {
    pub account_id: String,
    pub sender: String,
    pub unsubscribe: Unsubscribe,
    pub folder_role: String,
    pub unsubscribed_at: Option<i64>,
}

pub fn unsubscribe_row(c: &Connection, message_id: i64) -> Result<Option<UnsubscribeRow>> {
    let row = query_row(
        c,
        "SELECT m.account_id, m.from_addr, m.unsubscribe, f.role, u.at FROM messages m \
             JOIN folders f ON f.id = m.folder_id \
             LEFT JOIN unsubscribed u ON u.account_id = m.account_id AND u.sender = m.from_addr \
             WHERE m.id = ?1 AND m.unsubscribe IS NOT NULL AND m.from_addr IS NOT NULL",
        [message_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        },
    )
    .optional()?;
    Ok(
        row.and_then(|(account_id, sender, json, folder_role, unsubscribed_at)| {
            Some(UnsubscribeRow {
                account_id,
                sender,
                unsubscribe: serde_json::from_str(&json).ok()?,
                folder_role,
                unsubscribed_at,
            })
        }),
    )
}

pub fn mark_unsubscribed(c: &Connection, account_id: &str, sender: &str, method: Method) -> Result<()> {
    execute(
        c,
        "INSERT INTO unsubscribed (account_id, sender, method, at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (account_id, sender) DO UPDATE SET method = excluded.method, at = excluded.at",
        params![account_id, sender, method.as_str(), now()],
    )?;
    Ok(())
}

/// Newsletter senders per account: the ones that sent since `active_since` first, the busiest
/// of those on top, then the quiet ones, newest first. `recent_since` starts the window for
/// [`Subscription::recent`].
pub fn list_subscriptions(c: &Connection, recent_since: i64, active_since: i64) -> Result<Vec<Subscription>> {
    #[derive(Default)]
    struct Sender {
        /// Date and id of the newest mail.
        latest: (i64, i64),
        total: i64,
        recent: i64,
        since: i64,
        unsubscribed_at: Option<i64>,
    }
    let mut unsubscribed: HashMap<(String, String), i64> = HashMap::new();
    let mut stmt = c.prepare_cached("SELECT account_id, sender, at FROM unsubscribed")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let sender = r.get::<_, String>(1)?.to_ascii_lowercase();
        unsubscribed.insert((r.get(0)?, sender), r.get(2)?);
    }

    // Everything but the newest mail of a sender comes from the index alone.
    let mut senders: Vec<Sender> = Vec::new();
    for account in list_accounts(c)? {
        let mut stmt = c.prepare_cached(&format!(
            "SELECT id, from_addr, date, message_id FROM messages INDEXED BY messages_newsletters \
             WHERE unsubscribe IS NOT NULL AND account_id = ?1 AND from_addr IS NOT NULL \
               AND folder_id IN ({VISIBLE_FOLDERS} AND role NOT IN ('sent', 'drafts'))"
        ))?;
        let mut rows = stmt.query([&account.id])?;
        let mut index: HashMap<String, usize> = HashMap::new();
        // Copies of one message in several folders (Gmail labels) count once, as in the list: the
        // first one stored.
        let mut copies: HashMap<String, usize> = HashMap::new();
        let mut mails: Vec<(i64, i64, usize)> = Vec::new();
        let mut last: Option<(String, usize)> = None;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let address = r.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
            let sender = match &last {
                Some((a, i)) if a == address => *i,
                _ => {
                    let next = senders.len();
                    let i = *index.entry(address.to_ascii_lowercase()).or_insert(next);
                    if i == next {
                        let key = (account.id.clone(), address.to_ascii_lowercase());
                        senders.push(Sender {
                            unsubscribed_at: unsubscribed.get(&key).copied(),
                            ..Sender::default()
                        });
                    }
                    last = Some((address.to_string(), i));
                    i
                }
            };
            let mail = (id, r.get(2)?, sender);
            if let Some(message_id) = r.get::<_, Option<String>>(3)? {
                match copies.entry(message_id) {
                    Entry::Occupied(e) => {
                        let known = &mut mails[*e.get()];
                        if id < known.0 {
                            *known = mail;
                        }
                        continue;
                    }
                    Entry::Vacant(e) => e.insert(mails.len()),
                };
            }
            mails.push(mail);
        }
        for (id, date, sender) in mails {
            let s = &mut senders[sender];
            s.latest = if s.total == 0 {
                (date, id)
            } else {
                s.latest.max((date, id))
            };
            s.total += 1;
            s.recent += i64::from(date >= recent_since);
            s.since += i64::from(s.unsubscribed_at.is_some_and(|at| date > at));
        }
    }
    senders.retain(|s| s.total > 0);
    senders.sort_by_key(|s| {
        let (date, id) = s.latest;
        std::cmp::Reverse((date >= active_since, s.recent, date, id))
    });

    let mut out = Vec::new();
    let mut stmt =
        c.prepare_cached("SELECT account_id, from_name, from_addr, unsubscribe FROM messages WHERE id = ?1")?;
    for s in senders {
        let (last_date, latest_id) = s.latest;
        let (account_id, name, email, json) = stmt.query_row([latest_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?))
        })?;
        let Some(info) = serde_json::from_str::<Unsubscribe>(&json)
            .ok()
            .and_then(|u| u.info(s.unsubscribed_at))
        else {
            continue;
        };
        out.push(Subscription {
            account_id,
            sender: Address { name, email },
            latest_id,
            last_date,
            total: s.total,
            recent: s.recent,
            active: last_date >= active_since,
            since_unsubscribed: s.since,
            unsubscribe: info,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Drafts

pub fn save_draft(c: &Connection, d: &Draft) -> Result<i64> {
    let (to, cc, bcc) = (
        serde_json::to_string(&d.to)?,
        serde_json::to_string(&d.cc)?,
        serde_json::to_string(&d.bcc)?,
    );
    let (refs, attachments) = (
        serde_json::to_string(&d.references)?,
        serde_json::to_string(&d.attachments)?,
    );
    let ts = now();
    if let Some(id) = d.id {
        let n = execute(
            c,
            "UPDATE drafts SET account_id = ?1, to_json = ?2, cc_json = ?3, bcc_json = ?4, subject = ?5, \
             body = ?6, in_reply_to = ?7, refs = ?8, attachments_json = ?9, reply_to_message_id = ?10, \
             forward_from_message_id = ?11, updated_at = ?12, from_email = ?14 WHERE id = ?13",
            params![
                d.account_id,
                to,
                cc,
                bcc,
                d.subject,
                d.body,
                d.in_reply_to,
                refs,
                attachments,
                d.reply_to_message_id,
                d.forward_from_message_id,
                ts,
                id,
                d.from_email
            ],
        )?;
        if n > 0 {
            return Ok(id);
        }
    }
    let values = params![
        d.account_id,
        to,
        cc,
        bcc,
        d.subject,
        d.body,
        d.in_reply_to,
        refs,
        attachments,
        d.reply_to_message_id,
        d.forward_from_message_id,
        ts,
        d.from_email,
    ];
    execute(
        c,
        "INSERT INTO drafts (account_id, to_json, cc_json, bcc_json, subject, body, in_reply_to, refs, \
         attachments_json, reply_to_message_id, forward_from_message_id, updated_at, from_email) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        values,
    )?;
    Ok(c.last_insert_rowid())
}

fn draft_from_row(r: &Row) -> rusqlite::Result<Draft> {
    let j = |i: usize| -> rusqlite::Result<String> { r.get(i) };
    Ok(Draft {
        id: Some(r.get(0)?),
        account_id: r.get(1)?,
        to: serde_json::from_str(&j(2)?).unwrap_or_default(),
        cc: serde_json::from_str(&j(3)?).unwrap_or_default(),
        bcc: serde_json::from_str(&j(4)?).unwrap_or_default(),
        subject: r.get(5)?,
        body: r.get(6)?,
        in_reply_to: r.get(7)?,
        references: serde_json::from_str(&j(8)?).unwrap_or_default(),
        attachments: serde_json::from_str(&j(9)?).unwrap_or_default(),
        reply_to_message_id: r.get(10)?,
        forward_from_message_id: r.get(11)?,
        updated_at: r.get(12)?,
        from_email: r.get(13)?,
    })
}

const DRAFT_COLS: &str = "id, account_id, to_json, cc_json, bcc_json, subject, body, in_reply_to, refs, \
     attachments_json, reply_to_message_id, forward_from_message_id, updated_at, from_email";

pub fn list_drafts(c: &Connection) -> Result<Vec<Draft>> {
    let mut stmt = c.prepare_cached(&format!(
        "SELECT {DRAFT_COLS} FROM drafts ORDER BY updated_at DESC"
    ))?;
    let rows = stmt.query_map([], draft_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn get_draft(c: &Connection, id: i64) -> Result<Draft> {
    query_row(
        c,
        &format!("SELECT {DRAFT_COLS} FROM drafts WHERE id = ?1"),
        [id],
        draft_from_row,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("draft {id}")))
}

pub fn delete_draft(c: &Connection, id: i64) -> Result<()> {
    execute(c, "DELETE FROM drafts WHERE id = ?1", [id])?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Contacts and remote content

pub fn bump_contact(c: &Connection, a: &Address, weight: i64, seen_at: i64) -> Result<()> {
    if a.email.is_empty() || !a.email.contains('@') {
        return Ok(());
    }
    execute(
        c,
        "INSERT INTO contacts (email, name, weight, last_seen) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (email) DO UPDATE SET name = COALESCE(excluded.name, contacts.name), \
         weight = contacts.weight + excluded.weight, last_seen = MAX(contacts.last_seen, excluded.last_seen)",
        params![a.email, a.name, weight, seen_at],
    )?;
    Ok(())
}

pub fn suggest_contacts(c: &Connection, prefix: &str, limit: u32) -> Result<Vec<Address>> {
    let pattern = format!(
        "{}%",
        prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let word = format!("% {pattern}");
    let mut stmt = c.prepare_cached(
        "SELECT email, name FROM contacts \
         WHERE email LIKE ?1 ESCAPE '\\' OR name LIKE ?1 ESCAPE '\\' OR name LIKE ?2 ESCAPE '\\' \
         ORDER BY weight DESC, last_seen DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![pattern, word, limit], |r| {
        Ok(Address {
            email: r.get(0)?,
            name: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn allow_remote_content(c: &Connection, sender: &str) -> Result<()> {
    execute(
        c,
        "INSERT OR IGNORE INTO remote_content_allowed (sender) VALUES (?1)",
        [sender],
    )?;
    Ok(())
}

pub fn is_remote_allowed(c: &Connection, sender: &str) -> Result<bool> {
    Ok(query_row(
        c,
        "SELECT 1 FROM remote_content_allowed WHERE sender = ?1",
        [sender],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

// ---------------------------------------------------------------------------------------------
// Downloads

/// How many entries the download list keeps.
pub const KEPT_DOWNLOADS: i64 = 20;

/// Lists a saved attachment and drops the entries beyond the newest [`KEPT_DOWNLOADS`]. Newest
/// goes by id, not by `created_at`: a clock set back would otherwise drop the new entry at once.
pub fn add_download(
    c: &Connection,
    account_id: &str,
    message_key: Option<&str>,
    index: u32,
    path: &str,
    size: i64,
) -> Result<i64> {
    // Downloads never overwrite, so an entry with this path is one whose file was deleted since;
    // left in place, it would now show this file as its own. Compared here, since NOCASE only
    // knows ASCII while Windows also takes upper and lower case umlauts for the same.
    let taken = path.to_lowercase();
    for d in list_downloads(c)? {
        if d.path.to_lowercase() == taken {
            remove_download(c, d.id)?;
        }
    }
    execute(
        c,
        "INSERT INTO downloads (account_id, message_key, att_index, path, size, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![account_id, message_key, index, path, size, now()],
    )?;
    let id = c.last_insert_rowid();
    execute(
        c,
        "DELETE FROM downloads WHERE id NOT IN (SELECT id FROM downloads ORDER BY id DESC LIMIT ?1)",
        [KEPT_DOWNLOADS],
    )?;
    Ok(id)
}

/// The download list, newest first. Whether each file still exists is up to the caller.
pub fn list_downloads(c: &Connection) -> Result<Vec<Download>> {
    let mut stmt = c.prepare_cached(
        "SELECT id, account_id, message_key, att_index, path, size, created_at FROM downloads ORDER BY id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        let path: String = r.get(4)?;
        Ok(Download {
            id: r.get(0)?,
            account_id: r.get(1)?,
            message_key: r.get(2)?,
            index: r.get(3)?,
            name: std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: r.get(5)?,
            created_at: r.get(6)?,
            exists: false,
            path,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The account and Message-ID header of a stored message, which identify it across folders.
pub fn message_identity(c: &Connection, id: i64) -> Result<(String, Option<String>)> {
    query_row(
        c,
        "SELECT account_id, message_id FROM messages WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound("message".into()))
}

pub fn download_path(c: &Connection, id: i64) -> Result<Option<String>> {
    Ok(query_row(c, "SELECT path FROM downloads WHERE id = ?1", [id], |r| r.get(0)).optional()?)
}

pub fn remove_download(c: &Connection, id: i64) -> Result<()> {
    execute(c, "DELETE FROM downloads WHERE id = ?1", [id])?;
    Ok(())
}

pub fn clear_downloads(c: &Connection) -> Result<()> {
    execute(c, "DELETE FROM downloads", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Db;

    fn msg(account: &str, folder: i64, uid: u32, mid: &str, thread: &str, date: i64) -> NewMessage {
        NewMessage {
            account_id: account.into(),
            folder_id: folder,
            uid,
            message_id: Some(mid.into()),
            in_reply_to: None,
            references: vec![],
            thread_key: thread.into(),
            from: Some(Address {
                name: Some("Anna Schmidt".into()),
                email: "anna@example.org".into(),
            }),
            to: vec![],
            cc: vec![],
            reply_to: vec![],
            subject: format!("Subject {uid}"),
            date,
            seen: false,
            flagged: false,
            answered: false,
            has_attachments: false,
            preview: "Quarterly report attached".into(),
            size: 100,
            unsubscribe: None,
        }
    }

    fn newsletter(folder: i64, uid: u32, mid: &str, sender: &str, date: i64) -> NewMessage {
        let mut m = msg("a1", folder, uid, mid, mid, date);
        m.from = Some(Address {
            name: Some(sender.split('@').nth(1).unwrap().into()),
            email: sender.into(),
        });
        m.unsubscribe = Some(Unsubscribe {
            url: Some(format!("https://{}/u", sender.split('@').nth(1).unwrap())),
            mailto: None,
            one_click: true,
        });
        m
    }

    fn setup() -> (Db, i64, i64) {
        let db = Db::open_in_memory().unwrap();
        let ids = db
            .with(|c| {
                insert_account(c, &crate::store::queries_test_account("a1"))?;
                let inbox = upsert_folder(
                    c,
                    "a1",
                    &FolderUpsert {
                        path: "INBOX",
                        name: "Inbox",
                        depth: 0,
                        role: "inbox",
                        hidden: false,
                    },
                )?;
                let label = upsert_folder(
                    c,
                    "a1",
                    &FolderUpsert {
                        path: "Work",
                        name: "Work",
                        depth: 0,
                        role: "other",
                        hidden: false,
                    },
                )?;
                Ok((inbox, label))
            })
            .unwrap();
        (db, ids.0, ids.1)
    }

    #[test]
    fn folders_tell_how_much_is_loaded() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            for uid in 1..=3 {
                upsert_message(
                    c,
                    &msg("a1", inbox, uid, &format!("m{uid}"), &format!("t{uid}"), 100),
                    false,
                )?;
            }
            let ids: Vec<i64> = pending_text(c, inbox, 10)?
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            let state = |total| FolderSyncState {
                uidvalidity: Some(1),
                uidnext: Some(4),
                highestmodseq: None,
                unread: Some(0),
                total,
            };
            let loaded = |c: &Connection| -> Result<(i64, i64)> {
                let f = list_folders(c, false)?
                    .into_iter()
                    .find(|f| f.id == inbox)
                    .unwrap();
                Ok((f.loaded_count, f.total_count))
            };
            let text = |id: i64, text: Option<&str>| LoadedText::new(id, text, String::new());
            update_folder_sync_state(c, inbox, &state(10))?;
            // A message counts once its text is in, or turned out to have none.
            assert_eq!(loaded(c)?, (0, 10));
            save_texts(c, &[text(ids[0], Some("Hallo")), text(ids[1], None)])?;
            assert_eq!(loaded(c)?, (2, 10));
            // Never more than the server has, e.g. right after a deletion elsewhere.
            update_folder_sync_state(c, inbox, &state(1))?;
            assert_eq!(loaded(c)?, (1, 1));
            update_folder_sync_state(c, inbox, &state(10))?;
            set_fully_loaded(c, inbox, true)?;
            assert_eq!(loaded(c)?, (2, 10));
            save_texts(c, &[text(ids[2], Some("Tschüss"))])?;
            assert_eq!(loaded(c)?, (10, 10));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn loaded_texts_and_attachment_names_are_searchable() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            for uid in 1..=2 {
                upsert_message(
                    c,
                    &msg("a1", inbox, uid, &format!("m{uid}"), &format!("t{uid}"), 100),
                    false,
                )?;
            }
            let pending = pending_text(c, inbox, 10)?;
            let ids: Vec<i64> = pending.iter().map(|(id, _)| *id).collect();
            save_texts(
                c,
                &[LoadedText::new(
                    ids[0],
                    Some("Dein neues MacBook Air ist da."),
                    "BD85386379.pdf".into(),
                )],
            )?;
            let search = |c: &Connection, q: &str, hits: &[(i64, u32)]| -> Result<Vec<i64>> {
                let view = View::Search { query: q.into() };
                Ok(
                    crate::store::list::list_messages_with(c, &view, None, 0, 10, false, hits)?
                        .items
                        .into_iter()
                        .map(|m| m.id)
                        .collect(),
                )
            };
            assert_eq!(search(c, "macbook air", &[])?, [ids[0]]);
            assert_eq!(search(c, "BD85386379", &[])?, [ids[0]]);
            // The preview now comes from the text.
            assert_eq!(get_summary(c, ids[0])?.preview, "Dein neues MacBook Air ist da.");
            // What the server found shows up next to the local hits.
            let mut both = search(c, "macbook", &[(inbox, pending[1].1)])?;
            both.sort();
            let mut expected = ids.clone();
            expected.sort();
            assert_eq!(both, expected);
            // A text from the background never replaces the full body of an opened message.
            save_texts(c, &[LoadedText::new(ids[0], Some("anders"), String::new())])?;
            assert_eq!(search(c, "anders", &[])?, Vec::<i64>::new());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn made_up_attachment_names_stay_out_of_search() {
        assert!(is_generated_name("attachment-2.ics"));
        assert!(is_generated_name("message-1.eml"));
        assert!(!is_generated_name("attachment-final.pdf"));
        assert!(!is_generated_name("attachment-2.tar.gz"));
        assert!(!is_generated_name("BD85386379.pdf"));
    }

    #[test]
    fn the_loaded_range_only_grows() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            lower_window_start(c, inbox, 300)?;
            assert_eq!(window_start(c, inbox)?, Some(300));
            lower_window_start(c, inbox, 100)?;
            // A slower load of a batch further up arrives after the lower one.
            lower_window_start(c, inbox, 200)?;
            assert_eq!(window_start(c, inbox)?, Some(100));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn unread_counts_match_the_list() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            for (uid, thread) in [(1, "t1"), (2, "t1"), (3, "t2")] {
                upsert_message(c, &msg("a1", inbox, uid, &format!("m{uid}"), thread, 100), false)?;
            }
            // The server counts mails, and one more than is stored here.
            adjust_unread(c, inbox, 4)?;
            let rows = list_messages(c, &View::Folder { folder_id: inbox }, 0, 50, true)?;
            assert_eq!(rows.items.len(), 2);
            let shown = |threads| -> Result<(i64, i64, i64)> {
                let folder = list_folders(c, threads)?.into_iter().find(|f| f.id == inbox);
                let unified = unified_counts(c, threads)?;
                Ok((folder.unwrap().unread_count, unified.inbox_unread, unified.unread))
            };
            // Two rows and the mail not stored here, the unread view only has what is stored.
            assert_eq!(shown(true)?, (3, 3, 2));
            assert_eq!(shown(false)?, (4, 4, 3));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn upsert_list_and_threads() {
        let (db, inbox, label) = setup();
        db.with(|c| {
            assert!(upsert_message(c, &msg("a1", inbox, 1, "m1", "t1", 100), false)?);
            assert!(upsert_message(c, &msg("a1", inbox, 2, "m2", "t1", 200), false)?);
            assert!(upsert_message(c, &msg("a1", inbox, 3, "m3", "t2", 300), false)?);
            // Same message id in a second folder (Gmail label) must not duplicate unified views.
            assert!(upsert_message(c, &msg("a1", label, 7, "m3", "t2", 300), false)?);
            // Second insert of the same UID only refreshes flags.
            let mut again = msg("a1", inbox, 1, "m1", "t1", 100);
            again.seen = true;
            assert!(!upsert_message(c, &again, false)?);

            let flat = list_messages(c, &View::Folder { folder_id: inbox }, 0, 50, false)?;
            assert_eq!(flat.items.len(), 3);
            assert_eq!(flat.items[0].subject, "Subject 3");

            let threaded = list_messages(c, &View::Folder { folder_id: inbox }, 0, 50, true)?;
            assert_eq!(threaded.items.len(), 2);
            let t1 = threaded.items.iter().find(|m| m.thread_key == "t1").unwrap();
            assert_eq!(t1.thread_count, 2);
            assert!(!t1.seen, "thread with an unread message is unread");

            let unread = list_messages(
                c,
                &View::Unified {
                    which: UnifiedView::Unread,
                },
                0,
                50,
                false,
            )?;
            assert_eq!(unread.items.len(), 2, "m3 deduplicated, m1 is read");

            let page = list_messages(c, &View::Folder { folder_id: inbox }, 0, 2, false)?;
            assert!(page.has_more);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_conversation_row_stands_for_the_mails_its_view_covers() {
        let (db, inbox, work) = setup();
        db.with(|c| {
            let sent = upsert_folder(
                c,
                "a1",
                &FolderUpsert {
                    path: "Sent",
                    name: "Sent",
                    depth: 0,
                    role: "sent",
                    hidden: false,
                },
            )?;
            let trash = upsert_folder(
                c,
                "a1",
                &FolderUpsert {
                    path: "Trash",
                    name: "Trash",
                    depth: 0,
                    role: "trash",
                    hidden: false,
                },
            )?;
            // (folder, uid, thread, seen, flagged), oldest first.
            for (folder, uid, thread, seen, flagged) in [
                (inbox, 1, "t1", false, false),
                (work, 1, "t1", false, true),
                (sent, 1, "t1", false, true),
                (trash, 1, "t1", false, true),
                (inbox, 2, "t1", true, true),
                (inbox, 3, "t2", false, true),
            ] {
                let mut m = msg(
                    "a1",
                    folder,
                    uid,
                    &format!("m{folder}-{uid}"),
                    thread,
                    100 * uid as i64,
                );
                (m.seen, m.flagged) = (seen, flagged);
                upsert_message(c, &m, false)?;
            }
            let id = |folder: i64, uid: u32| {
                c.query_row(
                    "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                    params![folder, uid],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
            };
            let covers = |view: View, row: i64| {
                let mut ids = row_messages(c, &view, &[row]).unwrap();
                ids.sort();
                ids
            };
            let sorted = |mut ids: Vec<i64>| {
                ids.sort();
                ids
            };
            let unified = |which| View::Unified { which };
            let newest = id(inbox, 2);
            assert_eq!(
                covers(View::Folder { folder_id: inbox }, newest),
                sorted(vec![id(inbox, 1), newest]),
                "a folder only covers its own mails"
            );
            assert_eq!(
                covers(unified(UnifiedView::Inbox), newest),
                sorted(vec![id(inbox, 1), newest])
            );
            assert_eq!(
                covers(unified(UnifiedView::Starred), newest),
                sorted(vec![id(work, 1), id(sent, 1), newest]),
                "every starred mail of the conversation, not the ones in the trash"
            );
            assert_eq!(
                covers(unified(UnifiedView::Unread), id(inbox, 1)),
                sorted(vec![id(inbox, 1), id(work, 1)]),
                "unread mails, not sent ones"
            );
            assert_eq!(
                covers(unified(UnifiedView::Unread), newest),
                sorted(vec![id(inbox, 1), id(work, 1), newest]),
                "the row's own mail always counts"
            );
            assert_eq!(
                covers(unified(UnifiedView::Starred), id(inbox, 3)),
                vec![id(inbox, 3)]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn search_and_contacts() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            upsert_message(c, &msg("a1", inbox, 1, "m1", "t1", 100), false)?;
            let found = list_messages(
                c,
                &View::Search {
                    query: "quart".into(),
                },
                0,
                10,
                false,
            )?;
            assert_eq!(found.items.len(), 1);
            let found = list_messages(
                c,
                &View::Search {
                    query: "schmidt".into(),
                },
                0,
                10,
                false,
            )?;
            assert_eq!(found.items.len(), 1);
            let none = list_messages(
                c,
                &View::Search {
                    query: "nothing".into(),
                },
                0,
                10,
                false,
            )?;
            assert!(none.items.is_empty());

            let s = suggest_contacts(c, "sch", 5)?;
            assert_eq!(s[0].email, "anna@example.org");
            let s = suggest_contacts(c, "ann", 5)?;
            assert_eq!(s.len(), 1);

            // Deleting the message removes it from the index too.
            delete_by_uids(c, inbox, &[1])?;
            let gone = list_messages(
                c,
                &View::Search {
                    query: "quart".into(),
                },
                0,
                10,
                false,
            )?;
            assert!(gone.items.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn previews_can_be_rebuilt() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            upsert_message(c, &msg("a1", inbox, 1, "p1", "p1", 10), false)?;
            let id = list_messages(c, &View::Folder { folder_id: inbox }, 0, 10, false)?.items[0].id;
            let rows = preview_sources(c, 0, 10)?;
            assert_eq!(rows, vec![(id, "Quarterly report attached".to_string())]);
            set_preview(c, id, "Report")?;
            assert_eq!(get_summary(c, id)?.preview, "Report");
            assert!(preview_sources(c, id, 10)?.is_empty());

            // A text read ahead is read again; an opened mail keeps its own and leaves the list.
            let state = |c: &Connection| -> Result<i64> {
                Ok(
                    c.query_row("SELECT text_state FROM messages WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })?,
                )
            };
            c.execute("UPDATE messages SET text_state = 1 WHERE id = ?1", [id])?;
            reload_texts(c)?;
            assert_eq!(state(c)?, 0);
            let body = BodyRow {
                text: Some("old".into()),
                html: None,
                has_remote: false,
                attachments: vec![],
            };
            save_body(c, id, &body, b"raw")?;
            c.execute("UPDATE messages SET text_state = 1 WHERE id = ?1", [id])?;
            reload_texts(c)?;
            assert_eq!(state(c)?, 1);
            assert!(preview_sources(c, 0, 10)?.is_empty());
            assert_eq!(stored_messages(c, 0, 10)?, vec![(id, b"raw".to_vec())]);
            set_body_text(c, id, Some("new text"))?;
            let text: String = c.query_row("SELECT text FROM bodies WHERE message_id = ?1", [id], |r| {
                r.get(0)
            })?;
            assert_eq!(text, "new text");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn subscriptions() {
        let (db, inbox, label) = setup();
        db.with(|c| {
            let junk = upsert_folder(
                c,
                "a1",
                &FolderUpsert {
                    path: "Junk",
                    name: "Junk",
                    depth: 0,
                    role: "junk",
                    hidden: false,
                },
            )?;
            let day = 86_400;
            let today = 100 * day;
            upsert_message(
                c,
                &newsletter(inbox, 1, "s1", "news@shop.example", today - 40 * day),
                false,
            )?;
            upsert_message(
                c,
                &newsletter(inbox, 2, "s2", "News@Shop.example", today - 2 * day),
                false,
            )?;
            // A Gmail label copy of s2 counts once.
            upsert_message(
                c,
                &newsletter(label, 3, "s2", "news@shop.example", today - 2 * day),
                false,
            )?;
            upsert_message(
                c,
                &newsletter(inbox, 4, "c1", "club@verein.example", today - 60 * day),
                false,
            )?;
            upsert_message(c, &newsletter(junk, 5, "j1", "deals@spam.example", today), false)?;
            upsert_message(c, &msg("a1", inbox, 6, "p1", "p1", today), false)?;

            let subs = list_subscriptions(c, today - 30 * day, today - 50 * day)?;
            let senders: Vec<_> = subs.iter().map(|s| s.sender.email.to_lowercase()).collect();
            assert_eq!(
                senders,
                ["news@shop.example", "club@verein.example"],
                "no spam, no ordinary mail"
            );
            assert_eq!((subs[0].total, subs[0].recent), (2, 1));
            assert!(subs[0].active);
            assert!(!subs[1].active, "quiet for longer than the window");
            assert_eq!(subs[0].unsubscribe.method, Method::OneClick);
            assert_eq!(subs[0].unsubscribe.target, "shop.example");
            let latest = subs[0].latest_id;
            assert_eq!(get_summary(c, latest)?.date, today - 2 * day);

            // Unsubscribed senders that still send stay with the active ones and count what
            // still arrives.
            let row = unsubscribe_row(c, latest)?.unwrap();
            assert_eq!(row.folder_role, "inbox");
            mark_unsubscribed(c, "a1", &row.sender, Method::OneClick)?;
            c.execute("UPDATE unsubscribed SET at = ?1", [today - 3 * day])?;
            let subs = list_subscriptions(c, today - 30 * day, today - 50 * day)?;
            assert_eq!(subs[1].sender.email, "club@verein.example");
            assert_eq!(subs[0].unsubscribe.unsubscribed_at, Some(today - 3 * day));
            assert_eq!(subs[0].since_unsubscribed, 1);
            // Among active senders the busier one comes first.
            let subs = list_subscriptions(c, today - 30 * day, today - 70 * day)?;
            assert!(subs.iter().all(|s| s.active));
            assert_eq!(subs[1].sender.email, "club@verein.example");
            assert!(unsubscribe_row(c, latest)?.unwrap().unsubscribed_at.is_some());

            let mail = list_messages(
                c,
                &View::Sender {
                    account_id: "a1".into(),
                    email: "NEWS@shop.example".into(),
                },
                0,
                10,
                false,
            )?;
            assert_eq!(mail.items.len(), 2);

            let spam = c.query_row("SELECT id FROM messages WHERE uid = 5", [], |r| {
                r.get::<_, i64>(0)
            })?;
            assert_eq!(unsubscribe_row(c, spam)?.unwrap().folder_role, "junk");
            let plain = c.query_row("SELECT id FROM messages WHERE uid = 6", [], |r| {
                r.get::<_, i64>(0)
            })?;
            assert!(unsubscribe_row(c, plain)?.is_none());

            // The backfill for messages synced before the column existed.
            set_unsubscribe(
                c,
                inbox,
                &[(
                    6,
                    Unsubscribe {
                        url: None,
                        mailto: Some("mailto:x@y.example".into()),
                        one_click: false,
                    },
                )],
            )?;
            assert_eq!(
                unsubscribe_row(c, plain)?.unwrap().unsubscribe.method(),
                Some(Method::Mail)
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn drafts_round_trip() {
        let (db, _, _) = setup();
        db.with(|c| {
            let mut d = Draft {
                account_id: "a1".into(),
                subject: "Hi".into(),
                to: vec![Address {
                    name: None,
                    email: "x@y.z".into(),
                }],
                ..Default::default()
            };
            let id = save_draft(c, &d)?;
            d.id = Some(id);
            d.subject = "Hi again".into();
            d.from_email = Some("alias@y.z".into());
            assert_eq!(save_draft(c, &d)?, id);
            let back = get_draft(c, id)?;
            assert_eq!(back.subject, "Hi again");
            assert_eq!(back.from_email.as_deref(), Some("alias@y.z"));
            assert_eq!(back.to.len(), 1);
            assert_eq!(list_drafts(c)?.len(), 1);
            delete_draft(c, id)?;
            assert!(list_drafts(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn aliases_are_replaced_and_report_changes() {
        let (db, _, _) = setup();
        db.with(|c| {
            let list = vec![
                Address {
                    name: Some("Max".into()),
                    email: "z@gmail.com".into(),
                },
                Address {
                    name: None,
                    email: "a@own.example".into(),
                },
            ];
            assert!(replace_aliases(c, "a1", &list)?);
            assert_eq!(aliases(c, "a1")?, list, "keeps the order it was given");
            assert!(!replace_aliases(c, "a1", &list)?);
            assert!(replace_aliases(c, "a1", &list[1..])?);
            assert_eq!(aliases(c, "a1")?.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn account_delete_cascades() {
        let (db, inbox, _) = setup();
        db.with(|c| {
            upsert_message(c, &msg("a1", inbox, 1, "m1", "t1", 100), false)?;
            replace_aliases(
                c,
                "a1",
                &[Address {
                    name: None,
                    email: "x@y.z".into(),
                }],
            )?;
            delete_account(c, "a1")?;
            assert!(aliases(c, "a1")?.is_empty());
            let n: i64 = c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
            assert_eq!(n, 0);
            let n: i64 = c.query_row("SELECT COUNT(*) FROM messages_fts", [], |r| r.get(0))?;
            assert_eq!(n, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn settings_are_replaced() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            assert_eq!(get_setting(c, "k")?, None);
            set_setting(c, "k", "1")?;
            set_setting(c, "k", "0")?;
            assert_eq!(get_setting(c, "k")?.as_deref(), Some("0"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_download_list_keeps_the_newest() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            for i in 0..KEPT_DOWNLOADS + 3 {
                add_download(
                    c,
                    "a",
                    Some("m7@x"),
                    0,
                    &format!(r"C:\Users\x\Downloads\bill ({i}).pdf"),
                    100,
                )?;
            }
            let list = list_downloads(c)?;
            assert_eq!(list.len() as i64, KEPT_DOWNLOADS);
            let newest = format!("bill ({}).pdf", KEPT_DOWNLOADS + 2);
            assert_eq!(list[0].name, newest);
            assert_eq!(list.last().unwrap().name, "bill (3).pdf");
            assert_eq!(
                download_path(c, list[0].id)?.as_deref(),
                Some(list[0].path.as_str())
            );

            remove_download(c, list[0].id)?;
            assert_eq!(download_path(c, list[0].id)?, None);
            assert_eq!(list_downloads(c)?.len() as i64, KEPT_DOWNLOADS - 1);
            clear_downloads(c)?;
            assert!(list_downloads(c)?.is_empty());

            // A new download into the path of a deleted one replaces that entry.
            add_download(c, "a", Some("m7@x"), 0, r"C:\Users\x\Downloads\invoice.pdf", 100)?;
            add_download(c, "a", None, 0, r"C:\Users\x\Downloads\Invoice.pdf", 200)?;
            let list = list_downloads(c)?;
            assert_eq!(list.len(), 1);
            assert_eq!((list[0].message_key.as_deref(), list[0].size), (None, 200));
            add_download(
                c,
                "a",
                None,
                0,
                "C:\\Users\\x\\Downloads\\\u{dc}bersicht.pdf",
                100,
            )?;
            add_download(
                c,
                "a",
                None,
                0,
                "C:\\Users\\x\\Downloads\\\u{fc}bersicht.pdf",
                300,
            )?;
            let sizes: Vec<i64> = list_downloads(c)?.iter().map(|d| d.size).collect();
            assert_eq!(sizes, [300, 200]);
            Ok(())
        })
        .unwrap();
    }
}
