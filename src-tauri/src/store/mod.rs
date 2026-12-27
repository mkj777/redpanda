//! SQLite storage. One connection writes, behind a mutex, and a few more only read. In WAL mode
//! neither waits for the other: a list opens at once while a sync stores its mail.

pub mod list;
mod migrations;
pub mod queries;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::{AppError, Result};

/// Connections kept for reading. More are opened when that many reads run at once.
const KEPT_READERS: usize = 4;
/// Statements a connection keeps compiled.
const KEPT_STATEMENTS: usize = 128;

#[derive(Clone)]
pub struct Db {
    writer: Arc<Mutex<Connection>>,
    /// Callers of `with` waiting to write.
    waiting: Arc<AtomicUsize>,
    /// Held by the one of `with_low_priority` whose turn is next, so they do not wait for each other
    /// the way they wait for a click.
    background: Arc<Mutex<()>>,
    /// `None` in memory, where only the one connection sees the data.
    readers: Option<Arc<Readers>>,
}

struct Readers {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| AppError::Other(e.to_string()))?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let mut db = Self::init(conn)?;
        db.readers = Some(Arc::new(Readers {
            path: path.to_path_buf(),
            idle: Mutex::new(Vec::new()),
        }));
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Db> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        set_up(&conn)?;
        migrations::apply(&mut conn)?;
        Ok(Db {
            writer: Arc::new(Mutex::new(conn)),
            waiting: Arc::default(),
            background: Arc::default(),
            readers: None,
        })
    }

    /// Runs `f` with exclusive access to the connection that writes.
    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let guard = self.writer.lock();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        let mut guard = guard.map_err(|_| AppError::Other("database lock poisoned".into()))?;
        f(&mut guard)
    }

    /// Like `with`, for one of many writes in a row, off the async threads. The lock is not fair:
    /// who takes it again right away wins over someone waiting, so others get their turn first.
    pub fn with_low_priority<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let _turn = self.background.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..20 {
            if self.waiting.load(Ordering::SeqCst) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| AppError::Other("database lock poisoned".into()))?;
        f(&mut guard)
    }

    /// Runs `f`, which only reads, without waiting for a write in progress. Everything `f` reads
    /// is from the same moment, with every write that ended before.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let Some(readers) = &self.readers else {
            return self.with(|c| f(c));
        };
        let kept = readers.idle.lock().ok().and_then(|mut idle| idle.pop());
        let mut conn = match kept {
            Some(c) => c,
            None => {
                let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
                let c = Connection::open_with_flags(&readers.path, flags)?;
                set_up(&c)?;
                c
            }
        };
        let tx = conn.transaction()?;
        let res = f(&tx);
        // Nothing to keep, this only ends the read.
        drop(tx);
        if let Ok(mut idle) = readers.idle.lock() {
            if idle.len() < KEPT_READERS {
                idle.push(conn);
            }
        }
        res
    }
}

fn set_up(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.set_prepared_statement_cache_capacity(KEPT_STATEMENTS);
    Ok(())
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
pub fn queries_test_account(id: &str) -> crate::model::Account {
    use crate::model::*;
    Account {
        id: id.into(),
        email: format!("{id}@example.com"),
        display_name: "Test".into(),
        provider: "custom".into(),
        auth_type: AuthType::Password,
        username: format!("{id}@example.com"),
        imap: ServerConfig {
            host: "imap.example.com".into(),
            port: 993,
            security: Security::Tls,
        },
        smtp: ServerConfig {
            host: "smtp.example.com".into(),
            port: 465,
            security: Security::Tls,
        },
        color: "#c2410c".into(),
        sent_saved_by_server: false,
        is_gmail: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_does_not_wait_for_a_write() {
        let dir = std::env::temp_dir().join(format!("redpanda-db-{}", uuid::Uuid::new_v4().simple()));
        let db = Db::open(&dir.join("test.db")).unwrap();
        let count = |c: &Connection| -> Result<i64> {
            Ok(c.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))?)
        };
        db.with(|c| {
            let tx = c.transaction()?;
            queries::insert_account(&tx, &queries_test_account("a"))?;
            // Still under the lock: the reader sees what was there before.
            assert_eq!(db.read(count)?, 0);
            tx.commit()?;
            assert_eq!(db.read(count)?, 1);
            Ok(())
        })
        .unwrap();
        assert!(db.read(|c| Ok(c.execute("DELETE FROM accounts", [])?)).is_err());
        assert_eq!(db.read(count).unwrap(), 1);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
