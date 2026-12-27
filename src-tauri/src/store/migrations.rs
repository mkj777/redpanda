use rusqlite::Connection;

use crate::error::Result;

/// Ordered list of migrations. The index + 1 is the schema version stored in `user_version`.
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/0001_init.sql"),
    include_str!("migrations/0002_unsubscribe.sql"),
    include_str!("migrations/0003_aliases.sql"),
    include_str!("migrations/0004_settings.sql"),
    include_str!("migrations/0005_window.sql"),
    include_str!("migrations/0006_flag_resync.sql"),
    include_str!("migrations/0007_text_search.sql"),
    include_str!("migrations/0008_downloads.sql"),
    include_str!("migrations/0009_fast_lists.sql"),
];

pub fn apply(conn: &mut Connection) -> Result<()> {
    apply_up_to(conn, MIGRATIONS.len())
}

fn apply_up_to(conn: &mut Connection, version: usize) -> Result<()> {
    let current: usize = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    for (i, sql) in MIGRATIONS.iter().enumerate().take(version).skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
        tracing::info!(version = i + 1, "applied database migration");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{UnifiedView, View};
    use crate::store::queries;

    #[test]
    fn migrations_apply_and_are_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        apply(&mut conn).unwrap();
        apply(&mut conn).unwrap();
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        // FTS5 must be compiled in.
        conn.execute(
            "INSERT INTO messages_fts(rowid, subject, sender, recipients, preview, body) VALUES (1, 'hello', '', '', '', '')",
            [],
        )
        .unwrap();
    }

    /// A database of version 0.1.106 with accounts, mail, opened bodies, drafts and settings.
    #[test]
    fn a_filled_database_keeps_everything() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        apply_up_to(&mut conn, 8).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (id, email, provider, auth_type, username, imap_host, imap_port, imap_security,
                 smtp_host, smtp_port, smtp_security, color, created_at)
               VALUES ('a', 'a@example.com', 'custom', 'password', 'a', 'h', 993, 'tls', 'h', 465, 'tls', '#fff', 1),
                      ('b', 'b@example.com', 'custom', 'password', 'b', 'h', 993, 'tls', 'h', 465, 'tls', '#fff', 1);
             INSERT INTO folders (id, account_id, path, name, role, uidvalidity, uidnext, highestmodseq, unread_count,
                 total_count, fully_loaded)
               VALUES (1, 'a', 'INBOX', 'Inbox', 'inbox', 7, 300, 9, 50, 200, 1),
                      (2, 'b', 'INBOX', 'Inbox', 'inbox', 8, 300, NULL, 50, 200, 0);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
             INSERT INTO messages (id, account_id, folder_id, uid, message_id, thread_key, from_addr, subject, date,
                 seen, flagged, answered, preview, text_state)
               SELECT i, iif(i % 2, 'a', 'b'), 2 - i % 2, i, iif(i % 9, 'm' || i, NULL), 't' || (i / 3), 'x@example.com',
                 'Betreff ' || i, 1000 + i * 7 % 100, i % 4 > 0, i % 10 = 0, i % 7 = 0, 'Vorschau ' || i, i % 3
               FROM n;
             INSERT INTO messages_fts (rowid, subject, sender, recipients, preview, body, attachments)
               SELECT id, subject, from_addr, '', preview, 'Text ' || id, '' FROM messages;
             INSERT INTO bodies (message_id, text, raw) SELECT id, 'Text ' || id, x'00ff' FROM messages WHERE id < 50;
             INSERT INTO drafts (account_id, subject, updated_at) VALUES ('a', 'Entwurf', 1);
             INSERT INTO secrets (account_id, kind, nonce, ciphertext) VALUES ('a', 'password', x'01', x'02');
             INSERT INTO app_settings (key, value) VALUES ('k', 'v');",
        )
        .unwrap();
        // Every row of every table, as text.
        let content = |c: &Connection| -> Vec<(String, Vec<String>)> {
            let mut tables = c
                .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
                .unwrap();
            let names: Vec<String> = tables
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            names
                .into_iter()
                .map(|name| {
                    let mut stmt = c.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
                    let columns = stmt.column_count();
                    let rows = stmt
                        .query_map([], |r| {
                            (0..columns)
                                .map(|i| Ok(format!("{:?}", r.get_ref(i)?)))
                                .collect::<rusqlite::Result<Vec<_>>>()
                        })
                        .unwrap();
                    let mut rows: Vec<String> = rows.map(|r| r.unwrap().join("|")).collect();
                    rows.sort();
                    (name, rows)
                })
                .collect()
        };
        let before = content(&conn);
        assert_eq!(before.iter().find(|(n, _)| n == "messages").unwrap().1.len(), 400);
        apply(&mut conn).unwrap();
        assert_eq!(content(&conn), before);
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        // Every view finds its indexes.
        for which in [UnifiedView::Inbox, UnifiedView::Unread, UnifiedView::Starred] {
            let page = queries::list_messages(&conn, &View::Unified { which }, 0, 500, false).unwrap();
            let expected = match which {
                UnifiedView::Unread => 100,
                UnifiedView::Starred => 40,
                _ => 400,
            };
            assert_eq!(page.items.len(), expected);
        }
        queries::list_folders(&conn, true).unwrap();
        queries::unified_counts(&conn, false).unwrap();
    }
}
