//! Syncing with the made-up mail server of the benchmark: whatever happens on the server, redpanda
//! ends up with the same mails and flags. Runs without anything else installed.

#[allow(dead_code)]
#[path = "../bench/mailbox.rs"]
mod mailbox;
#[allow(dead_code)]
#[path = "../bench/server.rs"]
mod server;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mailbox::{ANSWERED, FLAGGED, SEEN};
use redpanda_lib::accounts::oauth::OAuthConfig;
use redpanda_lib::accounts::secrets::{Secrets, StoredSecret};
use redpanda_lib::core::{Core, EventSink};
use redpanda_lib::model::*;
use redpanda_lib::service::{App, FlagKind};
use redpanda_lib::store::{queries, Db};
use server::Server;

/// Account 0 has CONDSTORE and LIST-STATUS, account 1 neither.
const ACCOUNTS: usize = 2;

#[derive(Default)]
struct Events {
    synced: Mutex<HashMap<String, usize>>,
    changed: Mutex<usize>,
    /// Codes of failed actions, in a test that expects some.
    failed: Mutex<Option<Vec<String>>>,
}

impl EventSink for Events {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        match event {
            "mail:changed" => *self.changed.lock().unwrap() += 1,
            "sync:status" if payload["state"] == "idle" => {
                let id = payload["accountId"].as_str().unwrap().to_string();
                *self.synced.lock().unwrap().entry(id).or_default() += 1;
            }
            "action:failed" => match &mut *self.failed.lock().unwrap() {
                Some(failed) => failed.push(payload["error"]["code"].as_str().unwrap().into()),
                None => panic!("{payload}"),
            },
            _ => {}
        }
    }
}

struct Setup {
    server: Arc<Server>,
    app: App,
    events: Arc<Events>,
    dir: std::path::PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn setup(mails: usize) -> Setup {
    setup_with(mails, 1).await
}

async fn setup_with(mails: usize, round_trip_ms: u64) -> Setup {
    let server = Server::new(ACCOUNTS, mails, Duration::from_millis(round_trip_ms));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(server.clone().serve(listener));

    let dir = std::env::temp_dir().join(format!("redpanda-sync-{}", uuid::Uuid::new_v4().simple()));
    let events = Arc::new(Events::default());
    let core = Core::new(
        Db::open(&dir.join("test.db")).unwrap(),
        Secrets::from_key(&[7; 32]).unwrap(),
        OAuthConfig::default(),
        events.clone(),
    );
    let app = App::new(Arc::new(core));
    for i in 0..ACCOUNTS {
        let server = ServerConfig {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
        };
        let account = Account {
            id: format!("k{i}"),
            email: mailbox::address(i),
            display_name: String::new(),
            provider: "custom".into(),
            auth_type: AuthType::Password,
            username: mailbox::address(i),
            imap: server.clone(),
            smtp: server,
            color: "#000000".into(),
            sent_saved_by_server: false,
            is_gmail: false,
        };
        app.core
            .db
            .with(|c| {
                queries::insert_account(c, &account)?;
                let password = "x".into();
                app.core
                    .secrets
                    .store(c, &account.id, &StoredSecret::Password { password })
            })
            .unwrap();
    }
    app.sync.start_all().unwrap();
    Setup {
        server,
        app,
        events,
        dir,
    }
}

/// Folder, UID, then read, starred and answered.
type Mails = BTreeMap<(String, u32), (bool, bool, bool)>;

impl Setup {
    fn on_server(&self, account: usize) -> Mails {
        self.server.look(account, |a| {
            let mut all = Mails::new();
            for f in &a.folders {
                for m in &f.mails {
                    let flags = (
                        m.flags & SEEN != 0,
                        m.flags & FLAGGED != 0,
                        m.flags & ANSWERED != 0,
                    );
                    all.insert((f.path.clone(), m.uid), flags);
                }
            }
            all
        })
    }

    /// Every mail on the server by folder and what it is, whatever its UID.
    fn mails(&self, account: usize) -> BTreeMap<(String, u32), u8> {
        self.server.look(account, |a| {
            let mails = a
                .folders
                .iter()
                .flat_map(|f| f.mails.iter().map(|m| ((f.path.clone(), m.no), m.flags)));
            mails.collect()
        })
    }

    fn folder(&self, account: usize, role: &str) -> Folder {
        let folders = self.app.list_folders(false).unwrap().folders;
        let id = format!("k{account}");
        folders
            .into_iter()
            .find(|f| f.role == role && f.account_id == id)
            .unwrap()
    }

    fn list(&self, folder: &Folder, limit: u32) -> Vec<MessageSummary> {
        let view = View::Folder { folder_id: folder.id };
        self.app.list_messages(&view, 0, limit, false).unwrap().items
    }

    fn stored(&self, account: usize) -> Mails {
        self.app
            .core
            .db
            .read(|c| {
                let mut stmt = c.prepare(
                    "SELECT f.path, m.uid, m.seen, m.flagged, m.answered \
                     FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.account_id = ?1",
                )?;
                let rows = stmt.query_map([format!("k{account}")], |r| {
                    Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?, r.get(4)?)))
                })?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.app
            .core
            .db
            .read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .unwrap()
    }

    /// Waits until everything on the server is here, with its flags and counts.
    async fn same(&self, what: &str) {
        for _ in 0..400 {
            if (0..ACCOUNTS).all(|a| self.stored(a) == self.on_server(a) && self.unread_differ(a).is_empty())
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for a in 0..ACCOUNTS {
            let (server, here) = (self.on_server(a), self.stored(a));
            let differ: Vec<_> = server
                .iter()
                .filter(|(k, v)| here.get(k) != Some(v))
                .take(5)
                .collect();
            let extra: Vec<_> = here.keys().filter(|k| !server.contains_key(k)).take(5).collect();
            eprintln!(
                "account {a}: {} on the server, {} here; differ {differ:?}; extra {extra:?}; unread {:?}",
                server.len(),
                here.len(),
                self.unread_differ(a)
            );
        }
        panic!("not the same as on the server: {what}");
    }

    /// Folders whose unread count is not the server's.
    fn unread_differ(&self, account: usize) -> Vec<(String, i64, i64)> {
        let server = self.on_server(account);
        let folders = self.app.list_folders(false).unwrap().folders;
        folders
            .into_iter()
            .filter(|f| f.account_id == format!("k{account}"))
            .filter_map(|f| {
                let unread = server
                    .iter()
                    .filter(|((path, _), (seen, ..))| *path == f.path && !seen)
                    .count() as i64;
                (unread != f.unread_count).then_some((f.path, unread, f.unread_count))
            })
            .collect()
    }

    async fn sync(&self) {
        let before = self.events.synced.lock().unwrap().clone();
        self.app.sync_now(None);
        for _ in 0..400 {
            {
                let now = self.events.synced.lock().unwrap();
                if now.len() == ACCOUNTS
                    && now
                        .iter()
                        .all(|(id, n)| *n > before.get(id).copied().unwrap_or(0))
                {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the sync did not end");
    }

    /// Waits as long as it goes on: a slow computer takes a while for the texts, with every other
    /// test beside it.
    async fn texts_loaded(&self) {
        let missing = || self.count("SELECT COUNT(*) FROM messages WHERE text_state = 0");
        let (mut left, mut since) = (missing(), Instant::now());
        while left > 0 {
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "{left} texts did not load"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = missing();
            if now != left {
                (left, since) = (now, Instant::now());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_arrives_and_stays_in_step() {
    // The larger inbox has more mails than the first sync and one batch of older mail load.
    let s = setup(9000).await;
    s.same("first sync").await;
    s.texts_loaded().await;
    // Older mail loads without a preview, its text brings one.
    assert_eq!(s.count("SELECT COUNT(*) FROM messages WHERE preview = ''"), 0);
    assert_eq!(
        s.count("SELECT COUNT(*) FROM messages"),
        s.count("SELECT COUNT(*) FROM messages_fts")
    );
    assert_eq!(
        s.count(
            "SELECT COUNT(*) FROM messages WHERE message_id IS NULL OR subject = '' OR from_addr IS NULL"
        ),
        0
    );
    s.sync().await;

    // Read here, unread there: the number of unread mails stays the same.
    for account in 0..ACCOUNTS {
        s.server.change(account, |a| {
            for f in &mut a.folders {
                let unread = f.mails.iter().position(|m| m.flags & SEEN == 0);
                let read = f.mails.iter().position(|m| m.flags & SEEN != 0);
                f.modseq += 1;
                for (at, flags) in [
                    (unread, SEEN),
                    (read, SEEN),
                    (Some(0), FLAGGED),
                    (Some(1), ANSWERED),
                ] {
                    if let Some(at) = at {
                        f.mails[at].flags ^= flags;
                        f.mails[at].modseq = f.modseq;
                    }
                }
            }
        });
    }
    s.sync().await;
    s.same("flags changed elsewhere").await;

    // One gone and one new: the number of mails stays the same.
    for account in 0..ACCOUNTS {
        s.server.change(account, |a| {
            for f in &mut a.folders {
                f.modseq += 1;
                let mut m = f.mails.remove(f.mails.len() / 2);
                m.uid = f.uidnext;
                m.modseq = f.modseq;
                f.uidnext += 1;
                f.mails.push(m);
            }
        });
    }
    s.sync().await;
    s.same("one deleted and one new in every folder").await;

    // Only deletions, among them the newest mail.
    for account in 0..ACCOUNTS {
        s.server.change(account, |a| {
            for f in &mut a.folders {
                f.modseq += 1;
                f.mails.remove(0);
                f.mails.pop();
            }
        });
    }
    s.sync().await;
    s.same("deletions").await;

    // New mail arrives by itself.
    for account in 0..ACCOUNTS {
        s.server.deliver(account, 3);
    }
    s.same("new mail").await;

    // A folder numbered anew.
    s.server.change(0, |a| {
        let f = &mut a.folders[4];
        f.uidvalidity += 1;
        for m in &mut f.mails {
            m.uid += 5;
        }
        f.uidnext += 5;
    });
    s.sync().await;
    s.same("new UIDVALIDITY").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn marking_here_reaches_the_server() {
    let s = setup(600).await;
    s.same("first sync").await;
    let folders = s.app.list_folders(false).unwrap().folders;
    let inboxes: Vec<_> = folders.iter().filter(|f| f.role == "inbox").collect();
    // Quickly one after the other, while a sync runs.
    s.app.sync_now(None);
    for f in &inboxes {
        let view = View::Folder { folder_id: f.id };
        let rows = s.app.list_messages(&view, 0, 20, false).unwrap().items;
        for m in &rows {
            s.app.set_flags(&[m.id], FlagKind::Seen, !m.seen, None).unwrap();
            s.app.set_flags(&[m.id], FlagKind::Flagged, true, None).unwrap();
        }
        for m in &rows[..5] {
            s.app.set_flags(&[m.id], FlagKind::Seen, m.seen, None).unwrap();
        }
        let now = s.app.list_messages(&view, 0, 20, false).unwrap().items;
        for (i, (was, is)) in rows.iter().zip(&now).enumerate() {
            assert_eq!((is.id, is.seen, is.flagged), (was.id, was.seen == (i < 5), true));
        }
    }
    s.same("marked here").await;
    s.sync().await;
    s.same("after the next sync").await;

    // Moving out of the inbox.
    let trash = |account: &str| {
        folders
            .iter()
            .find(|f| f.role == "trash" && f.account_id == account)
            .unwrap()
            .id
    };
    for f in &inboxes {
        let view = View::Folder { folder_id: f.id };
        let ids: Vec<i64> = s
            .app
            .list_messages(&view, 0, 4, false)
            .unwrap()
            .items
            .iter()
            .map(|m| m.id)
            .collect();
        s.app.move_messages(&ids, trash(&f.account_id), false).unwrap();
        let left = s.app.list_messages(&view, 0, 4, false).unwrap().items;
        assert!(left.iter().all(|m| !ids.contains(&m.id)));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.sync().await;
    s.same("moved").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_mail_does_not_come_back_with_a_sync_under_way() {
    let s = setup_with(300, 15).await;
    s.same("first sync").await;
    let folders = s.app.list_folders(false).unwrap().folders;
    let inbox = folders.iter().find(|f| f.role == "inbox").unwrap();
    let trash = folders
        .iter()
        .find(|f| f.role == "trash" && f.account_id == inbox.account_id)
        .unwrap();
    let view = View::Folder { folder_id: inbox.id };
    for round in 0..12 {
        // The newest one: for a sync that looks at the folder now, it is news.
        let newest = s.app.list_messages(&view, 0, 1, false).unwrap().items[0].id;
        let uid = s
            .app
            .core
            .db
            .read(|c| Ok(queries::message_refs(c, &[newest])?[0].uid))
            .unwrap();
        s.app.sync_now(None);
        tokio::time::sleep(Duration::from_millis(round * 9)).await;
        s.app.move_messages(&[newest], trash.id, false).unwrap();
        for _ in 0..40 {
            let back = s.count(&format!(
                "SELECT COUNT(*) FROM messages WHERE folder_id = {} AND uid = {uid}",
                inbox.id
            ));
            assert_eq!(back, 0, "round {round}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    s.sync().await;
    s.same("moved").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_without_news_is_cheap_and_silent() {
    let s = setup(600).await;
    s.same("first sync").await;
    s.texts_loaded().await;
    // The IDLE connections sync the inbox once more after they connect.
    tokio::time::sleep(Duration::from_secs(6)).await;
    s.sync().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.server.take_stats();
    *s.events.changed.lock().unwrap() = 0;
    s.sync().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stats: serde_json::Value = serde_json::from_str(&s.server.take_stats()).unwrap();
    let commands = &stats["commands"];
    // Only the account without CONDSTORE has its twelve folders opened, none reads all flags.
    assert_eq!(commands["SELECT"], 12, "{stats}");
    assert!(commands["UID FETCH"].is_null(), "{stats}");
    assert_eq!(
        *s.events.changed.lock().unwrap(),
        0,
        "nothing changed, so nothing to draw"
    );
}

/// What a list shows of a mail besides its id.
fn shown(rows: &[MessageSummary]) -> Vec<(String, i64, bool, bool)> {
    rows.iter()
        .map(|m| (m.subject.clone(), m.date, m.seen, m.flagged))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_is_taken_back_whenever_the_user_asks() {
    let s = setup_with(600, 15).await;
    s.same("first sync").await;
    // Read and unread ones in turn.
    for account in 0..ACCOUNTS {
        for (i, m) in s.list(&s.folder(account, "inbox"), 20).iter().enumerate() {
            s.app
                .set_flags(&[m.id], FlagKind::Seen, i % 2 == 0, None)
                .unwrap();
        }
    }
    s.same("marked").await;
    let before: Vec<_> = (0..ACCOUNTS).map(|a| s.mails(a)).collect();
    // Before the server hears of the move, while it works on it, while the trash is read, and long
    // after.
    for (round, wait) in [0, 5, 12, 20, 28, 36, 45, 60, 90, 400].into_iter().enumerate() {
        for (account, before) in before.iter().enumerate() {
            let (inbox, trash) = (s.folder(account, "inbox"), s.folder(account, "trash"));
            let rows = s.list(&inbox, 30);
            let in_trash = s.list(&trash, 500).len();
            let picked = &rows[round..round + 6];
            assert_eq!(picked.iter().filter(|m| m.seen).count(), 3);
            let ids: Vec<i64> = picked.iter().map(|m| m.id).collect();
            if round % 2 == 0 {
                s.app.sync_now(None);
            }
            let action = s.app.delete_messages(&ids, false).unwrap().unwrap();
            assert!(s.list(&inbox, 30).iter().all(|m| !ids.contains(&m.id)));
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let undone = s.app.undo(action).unwrap();
            assert_eq!(undone.mails, 6);
            // At once, and then without a gap and never twice.
            for _ in 0..60 {
                assert_eq!(
                    shown(&s.list(&inbox, 30)),
                    shown(&rows),
                    "round {round}, {account}"
                );
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
            assert_eq!(s.app.undo(action).unwrap().mails, 0, "only once");
            s.sync().await;
            s.same(&format!("taken back after {wait} ms")).await;
            assert_eq!(&s.mails(account), before, "round {round}, {account}");
            assert_eq!(s.list(&trash, 500).len(), in_trash);
        }
    }
    s.texts_loaded().await;
    assert_eq!(
        s.count("SELECT COUNT(*) FROM messages"),
        s.count("SELECT COUNT(*) FROM messages_fts")
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM messages WHERE text_state = 2"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn several_actions_are_taken_back_one_after_the_other() {
    let s = setup_with(600, 15).await;
    s.same("first sync").await;
    let before: Vec<_> = (0..ACCOUNTS).map(|a| s.mails(a)).collect();
    for pause in [0, 30, 300] {
        for (account, before) in before.iter().enumerate() {
            let (inbox, junk) = (s.folder(account, "inbox"), s.folder(account, "junk"));
            let rows = s.list(&inbox, 30);
            let ids: Vec<i64> = rows[..8].iter().map(|m| m.id).collect();
            let mut steps = Vec::new();
            let pause = Duration::from_millis(pause);
            steps.extend(s.app.set_flags(&ids, FlagKind::Seen, true, None).unwrap());
            tokio::time::sleep(pause).await;
            steps.extend(s.app.set_flags(&ids[..3], FlagKind::Flagged, true, None).unwrap());
            tokio::time::sleep(pause).await;
            steps.extend(s.app.mark_junk(&ids[1..5], true, false).unwrap());
            tokio::time::sleep(pause).await;
            steps.extend(s.app.delete_messages(&[ids[0], ids[6]], false).unwrap());
            tokio::time::sleep(pause).await;
            steps.extend(s.app.set_flags(&ids[7..], FlagKind::Seen, false, None).unwrap());
            assert_eq!(steps.len(), 5);
            // Marking what is marked already is nothing to take back.
            assert_eq!(
                s.app.set_flags(&ids[7..], FlagKind::Seen, false, None).unwrap(),
                None
            );
            for action in steps.into_iter().rev() {
                assert!(s.app.undo(action).unwrap().mails > 0);
                tokio::time::sleep(pause / 2).await;
            }
            assert_eq!(shown(&s.list(&inbox, 30)), shown(&rows));
            s.sync().await;
            s.same("all taken back").await;
            assert_eq!(&s.mails(account), before);
            assert_eq!(
                s.list(&junk, 500).len(),
                before.keys().filter(|(f, _)| *f == junk.path).count()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mail_on_its_way_back_can_be_marked_and_moved() {
    let s = setup_with(600, 15).await;
    s.same("first sync").await;
    for wait in [0, 25, 200] {
        for account in 0..ACCOUNTS {
            let (inbox, trash) = (s.folder(account, "inbox"), s.folder(account, "trash"));
            let before = s.mails(account);
            let rows = s.list(&inbox, 3);
            let action = s
                .app
                .delete_messages(&[rows[0].id, rows[1].id], false)
                .unwrap()
                .unwrap();
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let undone = s.app.undo(action).unwrap();
            let now = |id: i64| undone.ids.iter().find(|(was, _)| *was == id).unwrap().1;
            let (first, second) = (now(rows[0].id), now(rows[1].id));
            let starred = s
                .app
                .set_flags(&[first], FlagKind::Flagged, !rows[0].flagged, None)
                .unwrap();
            let again = s.app.move_messages(&[second], trash.id, false).unwrap();
            // Reading waits until the mail is back.
            let detail = s.app.get_message(first).await.unwrap();
            assert_eq!(detail.summary.subject, rows[0].subject);
            s.sync().await;
            s.same("marked and moved").await;
            let after = s.mails(account);
            assert_eq!(after.len(), before.len());
            assert_eq!(
                after.iter().filter(|(k, v)| before.get(*k) != Some(*v)).count(),
                2
            );
            s.app.undo(again.unwrap()).unwrap();
            s.app.undo(starred.unwrap()).unwrap();
            s.sync().await;
            s.same("and back").await;
            assert_eq!(s.mails(account), before);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mail_that_is_gone_does_not_come_back() {
    let s = setup(600).await;
    s.same("first sync").await;
    *s.events.failed.lock().unwrap() = Some(Vec::new());
    for account in 0..ACCOUNTS {
        let (inbox, trash) = (s.folder(account, "inbox"), s.folder(account, "trash"));
        let rows = s.list(&inbox, 3);
        let action = s
            .app
            .delete_messages(&[rows[0].id, rows[1].id], false)
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        s.same("deleted").await;
        // Someone else empties the trash, except for one of the two.
        s.server.change(account, |a| {
            let f = a.folders.iter_mut().find(|f| f.path == trash.path).unwrap();
            let last = f.mails.pop().unwrap();
            f.mails.clear();
            f.mails.push(last);
            f.modseq += 1;
        });
        s.app.undo(action).unwrap();
        for _ in 0..100 {
            if s.events.failed.lock().unwrap().as_ref().unwrap().len() > account {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            s.events.failed.lock().unwrap().as_ref().unwrap()[account],
            "not_found"
        );
        s.sync().await;
        s.same("one is back, one is gone").await;
        assert_eq!(s.list(&trash, 10).len(), 0);
    }
    // Deleting in the trash is for good, so there is nothing to take back.
    let (inbox, trash) = (s.folder(0, "inbox"), s.folder(0, "trash"));
    let id = s.list(&inbox, 1)[0].id;
    s.app.delete_messages(&[id], false).unwrap().unwrap();
    s.same("in the trash").await;
    let id = s.list(&trash, 1)[0].id;
    assert_eq!(s.app.delete_messages(&[id], false).unwrap(), None);
    s.same("deleted for good").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_when_the_server_cannot_be_reached() {
    let s = setup(600).await;
    s.same("first sync").await;
    *s.events.failed.lock().unwrap() = Some(Vec::new());
    // Until nothing fails any more: a move brings a sync of the other folder along.
    let failed = || async {
        for _ in 0..200 {
            let n = |s: &Setup| s.events.failed.lock().unwrap().as_ref().unwrap().len();
            let before = n(&s);
            tokio::time::sleep(Duration::from_millis(300)).await;
            if before > 0 && n(&s) == before {
                let codes = s.events.failed.lock().unwrap().replace(Vec::new()).unwrap();
                assert!(codes.iter().all(|c| c == "network"), "{codes:?}");
                return;
            }
        }
        panic!("no failure reported");
    };
    let offline = |on: bool| s.server.offline.store(on, std::sync::atomic::Ordering::Relaxed);
    for account in 0..ACCOUNTS {
        let (inbox, trash) = (s.folder(account, "inbox"), s.folder(account, "trash"));
        let before = s.mails(account);
        let rows = s.list(&inbox, 30);
        let ids: Vec<i64> = rows[..4].iter().map(|m| m.id).collect();

        // The move gets through, taking it back does not: the mails stay in the trash.
        let action = s.app.delete_messages(&ids, false).unwrap().unwrap();
        s.same("deleted").await;
        let deleted = s.mails(account);
        assert_ne!(deleted, before);
        offline(true);
        s.app.undo(action).unwrap();
        failed().await;
        offline(false);
        s.same("still deleted").await;
        assert_eq!(s.mails(account), deleted);
        let back: Vec<i64> = s.list(&trash, 4).iter().map(|m| m.id).collect();
        s.app.move_messages(&back, inbox.id, false).unwrap();
        s.same("moved back by hand").await;

        // Neither gets through: the mails never left.
        let rows = s.list(&inbox, 30);
        let ids: Vec<i64> = rows[..4].iter().map(|m| m.id).collect();
        offline(true);
        let action = s.app.delete_messages(&ids, false).unwrap().unwrap();
        failed().await;
        s.app.undo(action).unwrap();
        assert_eq!(shown(&s.list(&inbox, 30)), shown(&rows));
        failed().await;
        assert_eq!(shown(&s.list(&inbox, 30)), shown(&rows));
        offline(false);
        s.same("never left").await;
        assert_eq!(shown(&s.list(&inbox, 30)), shown(&rows));
    }
}

/// What only the start of a message or the hidden part of its HTML says. See `plain_part` and
/// `html` in the mailbox.
const NOT_SEEN: &str = "SELECT COUNT(*) FROM messages \
    WHERE preview LIKE '%=20%' OR preview LIKE '%logo%' OR preview LIKE '96%' OR preview LIKE '%4711%'";

#[tokio::test(flavor = "multi_thread")]
async fn previews_show_what_the_mail_shows() {
    let s = setup(300).await;
    s.same("first sync").await;
    s.texts_loaded().await;
    assert_eq!(s.count(NOT_SEEN), 0);
    assert_eq!(s.count("SELECT COUNT(*) FROM messages WHERE preview = ''"), 0);

    let db = &s.app.core.db;
    let previews = || -> BTreeMap<i64, String> {
        db.read(|c| {
            let mut stmt = c.prepare("SELECT id, preview FROM messages")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
    };
    let right = previews();
    // An older version left something else behind, in mails opened since and in others.
    let spoil = |version: &str| {
        db.with(|c| {
            c.execute("UPDATE messages SET preview = '96 =20 =20 (${logo})'", [])?;
            queries::set_setting(c, "preview_version", version)
        })
        .unwrap()
    };
    let inbox = s.app.list_folders(false).unwrap().folders;
    let inbox = inbox.iter().find(|f| f.role == "inbox").unwrap().id;
    let page = s
        .app
        .list_messages(&View::Folder { folder_id: inbox }, 0, 5, false)
        .unwrap();
    spoil("5");
    for m in &page.items {
        s.app.get_message(m.id).await.unwrap();
        assert_eq!(
            previews()[&m.id],
            right[&m.id],
            "opening a mail sets its preview right"
        );
    }
    spoil("4");
    s.app.refresh_previews().unwrap();
    for m in &page.items {
        assert_eq!(previews()[&m.id], right[&m.id], "opened mails are here already");
    }
    s.sync().await;
    s.texts_loaded().await;
    let own = s.count(
        "SELECT COUNT(*) FROM messages m JOIN folders f ON f.id = m.folder_id \
         WHERE f.role IN ('sent', 'drafts') AND NOT EXISTS (SELECT 1 FROM bodies b WHERE b.message_id = m.id)",
    );
    assert_eq!(
        s.count(NOT_SEEN),
        own,
        "the others are read again, but not the user's own"
    );
}
