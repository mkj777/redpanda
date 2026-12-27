//! The rows of a list, newest first.
//!
//! A mailbox holds hundreds of thousands of messages, a list shows a hundred rows. So the
//! messages of a view are walked in order of date, along an index per folder, and only the
//! conversations met on the way are looked up. The walk ends once the list is full, whatever the
//! size of the mailbox.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use rusqlite::{params, CachedStatement, Connection, OptionalExtension, Row, Rows};

use super::queries::{self, VISIBLE_FOLDERS};
use crate::error::Result;
use crate::model::*;

/// The place of a row in the list: its date and id. The next page starts after the last row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
pub struct Place {
    pub date: i64,
    pub id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Only {
    All,
    Unread,
    Starred,
}

/// The messages a view covers.
enum Cover {
    Folders { ids: HashSet<i64>, only: Only },
    Picked(IdSet),
}

/// Message ids, one bit each: a search for a common word finds a good part of the mailbox.
#[derive(Default)]
struct IdSet {
    bits: Vec<u64>,
    len: usize,
}

impl IdSet {
    fn insert(&mut self, id: i64) {
        let (word, bit) = (id as usize / 64, 1u64 << (id % 64));
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        if self.bits[word] & bit == 0 {
            self.bits[word] |= bit;
            self.len += 1;
        }
    }

    fn contains(&self, id: i64) -> bool {
        self.bits
            .get(id as usize / 64)
            .is_some_and(|w| w & (1u64 << (id % 64)) != 0)
    }

    fn iter(&self) -> impl Iterator<Item = i64> + '_ {
        self.bits.iter().enumerate().flat_map(|(at, word)| {
            (0..64)
                .filter(move |bit| word & (1u64 << bit) != 0)
                .map(move |bit| at as i64 * 64 + bit)
        })
    }
}

struct Member {
    id: i64,
    folder_id: i64,
    message_id: Option<String>,
    date: i64,
    seen: bool,
    flagged: bool,
}

const MEMBER_COLS: &str = "id, folder_id, message_id, date, seen, flagged";

fn member(r: &Row) -> rusqlite::Result<Member> {
    Ok(Member {
        id: r.get(0)?,
        folder_id: r.get(1)?,
        message_id: r.get(2)?,
        date: r.get(3)?,
        seen: r.get(4)?,
        flagged: r.get(5)?,
    })
}

impl Cover {
    fn has(&self, m: &Member) -> bool {
        match self {
            Cover::Folders { ids, only } => {
                ids.contains(&m.folder_id)
                    && match only {
                        Only::All => true,
                        Only::Unread => !m.seen,
                        Only::Starred => m.flagged,
                    }
            }
            Cover::Picked(ids) => ids.contains(m.id),
        }
    }
}

fn folder_ids(c: &Connection, condition: &str) -> Result<HashSet<i64>> {
    let mut stmt = c.prepare_cached(&format!("SELECT id FROM folders WHERE {condition}"))?;
    let ids = stmt.query_map([], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// `None` for a search without a word to look for.
fn cover(c: &Connection, view: &View, server_hits: &[(i64, u32)]) -> Result<Option<Cover>> {
    let folders = |condition: &str, only| -> Result<Option<Cover>> {
        Ok(Some(Cover::Folders {
            ids: folder_ids(c, condition)?,
            only,
        }))
    };
    let visible = format!("id IN ({VISIBLE_FOLDERS})");
    match view {
        View::Folder { folder_id } => Ok(Some(Cover::Folders {
            ids: HashSet::from([*folder_id]),
            only: Only::All,
        })),
        View::Unified { which } => match which {
            UnifiedView::Inbox => folders("role = 'inbox'", Only::All),
            UnifiedView::Unread => folders(
                &format!("{visible} AND role NOT IN ('sent', 'drafts')"),
                Only::Unread,
            ),
            UnifiedView::Starred => folders(&visible, Only::Starred),
            UnifiedView::Sent => folders("role = 'sent'", Only::All),
            UnifiedView::Junk => folders("role = 'junk'", Only::All),
            UnifiedView::Trash => folders("role = 'trash'", Only::All),
        },
        View::Search { query } => {
            let Some(q) = queries::fts_query(query) else {
                return Ok(None);
            };
            let mut ids = IdSet::default();
            let mut stmt = c.prepare_cached("SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1")?;
            let mut rows = stmt.query([q])?;
            while let Some(r) = rows.next()? {
                ids.insert(r.get(0)?);
            }
            let mut stmt = c.prepare_cached("SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for (folder_id, uid) in server_hits {
                if let Some(id) = stmt.query_row(params![folder_id, uid], |r| r.get(0)).optional()? {
                    ids.insert(id);
                }
            }
            Ok(Some(Cover::Picked(ids)))
        }
        View::Sender { account_id, email } => {
            let mut ids = IdSet::default();
            let mut stmt = c.prepare_cached(&format!(
                "SELECT id FROM messages INDEXED BY messages_sender \
                 WHERE account_id = ?1 AND from_addr = ?2 COLLATE NOCASE AND folder_id IN ({VISIBLE_FOLDERS})"
            ))?;
            let mut rows = stmt.query([account_id, email])?;
            while let Some(r) = rows.next()? {
                ids.insert(r.get(0)?);
            }
            Ok(Some(Cover::Picked(ids)))
        }
    }
}

/// Above this many messages, walking every folder by date finds the newest ones sooner than
/// looking all of them up to sort them.
const SORT_AT_MOST: usize = 4000;

/// Calls `visit` with the messages of the view, newest first, until it returns `false`.
fn walk(
    c: &Connection,
    cover: &Cover,
    after: Option<Place>,
    mut visit: impl FnMut(i64) -> Result<bool>,
) -> Result<()> {
    let after = after.unwrap_or(Place {
        date: i64::MAX,
        id: i64::MAX,
    });
    let (folders, only, picked) = match cover {
        Cover::Folders { ids, only } => (ids.clone(), *only, None),
        Cover::Picked(ids) if ids.len > SORT_AT_MOST => (folder_ids(c, "1")?, Only::All, Some(ids)),
        Cover::Picked(ids) => {
            let mut stmt = c.prepare_cached("SELECT date FROM messages WHERE id = ?1")?;
            let mut places = Vec::with_capacity(ids.len);
            for id in ids.iter() {
                if let Some(date) = stmt.query_row([id], |r| r.get(0)).optional()? {
                    places.push(Place { date, id });
                }
            }
            places.sort_unstable_by_key(|p| Reverse(*p));
            for p in places.into_iter().filter(|p| *p < after) {
                if !visit(p.id)? {
                    break;
                }
            }
            return Ok(());
        }
    };

    let (index, condition) = match only {
        Only::All => ("messages_folder_date", ""),
        Only::Unread => ("messages_unread", "AND seen = 0"),
        Only::Starred => ("messages_starred", "AND flagged = 1"),
    };
    let sql = format!(
        "SELECT date, id FROM messages INDEXED BY {index} \
         WHERE folder_id = ?1 AND date <= ?2 {condition} ORDER BY date DESC, id DESC"
    );
    let mut stmts: Vec<CachedStatement> = folders
        .iter()
        .map(|_| c.prepare_cached(&sql))
        .collect::<rusqlite::Result<_>>()?;
    let mut lines: Vec<Rows> = stmts
        .iter_mut()
        .zip(&folders)
        .map(|(s, folder)| s.query(params![folder, after.date]))
        .collect::<rusqlite::Result<_>>()?;
    // Every folder is in order by itself: always take the newest of their next messages.
    let next = |line: &mut Rows| -> Result<Option<Place>> {
        Ok(match line.next()? {
            Some(r) => Some(Place {
                date: r.get(0)?,
                id: r.get(1)?,
            }),
            None => None,
        })
    };
    let mut heads = BinaryHeap::with_capacity(lines.len());
    for (i, line) in lines.iter_mut().enumerate() {
        heads.extend(next(line)?.map(|p| (p, i)));
    }
    while let Some((place, i)) = heads.pop() {
        heads.extend(next(&mut lines[i])?.map(|p| (p, i)));
        if place < after && picked.is_none_or(|ids| ids.contains(place.id)) && !visit(place.id)? {
            break;
        }
    }
    Ok(())
}

/// What a row shows of the messages it stands for.
struct Group {
    count: i64,
    seen: bool,
    flagged: bool,
}

/// The row that message `id` belongs to: the id of the message shown for it, and all messages it
/// stands for. Copies of one message (same Message-ID) count once, the oldest copy the view
/// covers. `None` when `id` is such a further copy itself and nothing else is in the row.
fn row_of(
    c: &Connection,
    cover: &Cover,
    id: i64,
    threads: bool,
    met: &mut HashSet<i64>,
) -> Result<Option<(i64, Group)>> {
    let mut stmt = c.prepare_cached("SELECT account_id, thread_key FROM messages WHERE id = ?1")?;
    let (account, thread): (String, String) = stmt.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let members: Vec<Member> = if threads {
        let mut stmt = c.prepare_cached(&format!(
            "SELECT {MEMBER_COLS} FROM messages INDEXED BY messages_thread \
             WHERE thread_key = ?1 AND account_id = ?2"
        ))?;
        let rows = stmt.query_map([&thread, &account], member)?;
        rows.collect::<rusqlite::Result<_>>()?
    } else {
        let mut stmt = c.prepare_cached(&format!("SELECT {MEMBER_COLS} FROM messages WHERE id = ?1"))?;
        vec![stmt.query_row([id], member)?]
    };
    let mut copies = c.prepare_cached(&format!(
        "SELECT {MEMBER_COLS} FROM messages INDEXED BY messages_message_id \
         WHERE message_id = ?1 AND account_id = ?2 AND id < ?3"
    ))?;
    let mut shown: Option<Place> = None;
    let mut group = Group {
        count: 0,
        seen: true,
        flagged: false,
    };
    for m in members.iter().filter(|m| cover.has(m)) {
        met.insert(m.id);
        if let Some(mid) = &m.message_id {
            let mut rows = copies.query(params![mid, account, m.id])?;
            let mut further_copy = false;
            while let Some(r) = rows.next()? {
                further_copy |= cover.has(&member(r)?);
            }
            if further_copy {
                continue;
            }
        }
        group.count += 1;
        group.seen &= m.seen;
        group.flagged |= m.flagged;
        shown = shown.max(Some(Place {
            date: m.date,
            id: m.id,
        }));
    }
    Ok(shown.map(|p| (p.id, group)))
}

/// Up to `limit` rows after `offset` further ones, or after the row at `after`. With `threads`
/// a row stands for a conversation, else for one message. A search also shows `server_hits`, the
/// messages a search on the server found, as folder and UID.
pub fn list_messages_with(
    c: &Connection,
    view: &View,
    after: Option<Place>,
    offset: u32,
    limit: u32,
    threads: bool,
    server_hits: &[(i64, u32)],
) -> Result<MessagePage> {
    let mut page = MessagePage {
        items: vec![],
        has_more: false,
    };
    let Some(cover) = cover(c, view, server_hits)? else {
        return Ok(page);
    };
    let mut summary = c.prepare_cached(&format!(
        "SELECT {} FROM messages WHERE id = ?1",
        queries::SUMMARY_SELECT
    ))?;
    // Messages whose conversation was looked up already, and the rows still to come: a
    // conversation takes its place in the list where its newest message is.
    let mut met: HashSet<i64> = HashSet::new();
    let mut ahead: HashMap<i64, Group> = HashMap::new();
    let mut skip = offset;
    walk(c, &cover, after, |id| {
        if !met.contains(&id) {
            if let Some((shown, group)) = row_of(c, &cover, id, threads, &mut met)? {
                ahead.insert(shown, group);
            }
        }
        let Some(group) = ahead.remove(&id) else {
            return Ok(true);
        };
        if skip > 0 {
            skip -= 1;
            return Ok(true);
        }
        if page.items.len() == limit as usize {
            page.has_more = true;
            return Ok(false);
        }
        let mut row = summary.query_row([id], |r| queries::summary_from_row(r, group.count))?;
        row.seen = group.seen;
        row.flagged = group.flagged;
        page.items.push(row);
        Ok(true)
    })?;
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::queries::{
        fts_query, insert_account, upsert_folder, upsert_message, FolderUpsert, NewMessage,
    };
    use crate::store::Db;
    use rusqlite::params_from_iter;

    /// The list as one query over the whole view, the way it was read before. Slow, but plainly
    /// right, so the fast one is held against it.
    fn by_one_query(
        c: &Connection,
        view: &View,
        threads: bool,
        hits: &[(i64, u32)],
    ) -> Vec<(i64, i64, bool, bool)> {
        let mut args = Vec::new();
        let filter = match view {
            View::Search { query } => {
                args.push(fts_query(query).unwrap().into());
                args.push(serde_json::to_string(hits).unwrap().into());
                "(m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1) \
                  OR m.id IN (SELECT h.id FROM json_each(?2) j JOIN messages h \
                    ON h.folder_id = json_extract(j.value, '$[0]') AND h.uid = json_extract(j.value, '$[1]')))"
                    .to_string()
            }
            view => queries::view_filter(view, &mut args),
        };
        let group = if threads { "account_id, thread_key" } else { "id" };
        let sql = format!(
            "WITH v AS ( \
               SELECT m.*, ROW_NUMBER() OVER ( \
                 PARTITION BY m.account_id, COALESCE(m.message_id, 'local:' || m.id) ORDER BY m.id) AS dup \
               FROM messages m WHERE {filter} \
             ), g AS ( \
               SELECT v.*, \
                 ROW_NUMBER() OVER (PARTITION BY {group} ORDER BY date DESC, id DESC) AS rn, \
                 COUNT(*) OVER (PARTITION BY {group}) AS cnt, \
                 MIN(seen) OVER (PARTITION BY {group}) AS all_seen, \
                 MAX(flagged) OVER (PARTITION BY {group}) AS any_flagged \
               FROM v WHERE dup = 1 \
             ) \
             SELECT id, cnt, all_seen, any_flagged FROM g WHERE rn = 1 ORDER BY date DESC, id DESC"
        );
        let mut stmt = c.prepare(&sql).unwrap();
        let rows = stmt
            .query_map(params_from_iter(args.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    /// Two accounts with folders of every kind, and messages with conversations, copies, equal
    /// dates and missing Message-IDs in all combinations.
    fn mailbox(seed: u64, messages: u32) -> (Db, Vec<i64>) {
        let mut state = seed;
        let mut below = move |n: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let db = Db::open_in_memory().unwrap();
        let folders = db
            .with(|c| {
                let mut folders = Vec::new();
                for account in ["a1", "a2"] {
                    insert_account(c, &crate::store::queries_test_account(account))?;
                    for (role, hidden) in [
                        ("inbox", false),
                        ("sent", false),
                        ("drafts", false),
                        ("other", false),
                        ("trash", false),
                        ("junk", false),
                        ("all", true),
                    ] {
                        let f = FolderUpsert {
                            path: role,
                            name: role,
                            depth: 0,
                            role,
                            hidden,
                        };
                        folders.push((account, upsert_folder(c, account, &f)?));
                    }
                }
                for uid in 1..=messages {
                    let (account, folder_id) = folders[below(folders.len() as u64) as usize];
                    let m = below(messages as u64 * 2 / 3);
                    let word = ["apfel", "birne", "apfelbaum"][below(3) as usize];
                    upsert_message(
                        c,
                        &NewMessage {
                            account_id: account.into(),
                            folder_id,
                            uid,
                            message_id: (below(10) > 0).then(|| format!("m{m}")),
                            in_reply_to: None,
                            references: vec![],
                            // Mostly the same for copies, but not always.
                            thread_key: format!("t{}", if below(12) == 0 { below(40) } else { m % 40 }),
                            from: Some(Address {
                                name: None,
                                email: ["x@y.example", "X@Y.example", "z@y.example"][below(3) as usize]
                                    .into(),
                            }),
                            to: vec![],
                            cc: vec![],
                            reply_to: vec![],
                            subject: word.into(),
                            date: 1000 + below(messages as u64 / 2) as i64,
                            seen: below(3) > 0,
                            flagged: below(6) == 0,
                            answered: false,
                            has_attachments: false,
                            preview: String::new(),
                            size: 1,
                            unsubscribe: None,
                        },
                        false,
                    )?;
                }
                Ok(folders.into_iter().map(|(_, id)| id).collect())
            })
            .unwrap();
        (db, folders)
    }

    fn views(folders: &[i64]) -> Vec<View> {
        let mut views: Vec<View> = folders.iter().map(|id| View::Folder { folder_id: *id }).collect();
        for which in [
            UnifiedView::Inbox,
            UnifiedView::Unread,
            UnifiedView::Starred,
            UnifiedView::Sent,
            UnifiedView::Junk,
            UnifiedView::Trash,
        ] {
            views.push(View::Unified { which });
        }
        for query in ["apfel", "birne", "nichts"] {
            views.push(View::Search { query: query.into() });
        }
        views.push(View::Sender {
            account_id: "a1".into(),
            email: "x@y.example".into(),
        });
        views
    }

    #[test]
    fn the_same_rows_as_one_query_over_everything() {
        for seed in 1..=6 {
            let (db, folders) = mailbox(seed, 400);
            db.with(|c| {
                let hits = [(folders[0], 3), (folders[1], 5), (folders[2], 7), (9999, 1)];
                for view in views(&folders) {
                    for threads in [true, false] {
                        let expected = by_one_query(c, &view, threads, &hits);
                        let shape = |p: &MessagePage| -> Vec<(i64, i64, bool, bool)> {
                            p.items
                                .iter()
                                .map(|m| (m.id, m.thread_count, m.seen, m.flagged))
                                .collect()
                        };
                        let all = list_messages_with(c, &view, None, 0, 500, threads, &hits)?;
                        assert_eq!(shape(&all), expected, "{view:?} threads={threads} seed={seed}");
                        assert!(!all.has_more);

                        // Page by page, by number and by place.
                        let (mut by_offset, mut by_place) = (Vec::new(), Vec::new());
                        let mut last = None;
                        loop {
                            let p = list_messages_with(
                                c,
                                &view,
                                None,
                                by_offset.len() as u32,
                                7,
                                threads,
                                &hits,
                            )?;
                            by_offset.extend(shape(&p));
                            assert_eq!(p.has_more, by_offset.len() < expected.len());
                            let q = list_messages_with(c, &view, last, 0, 7, threads, &hits)?;
                            by_place.extend(shape(&q));
                            assert_eq!(q.has_more, p.has_more);
                            last = q.items.last().map(|m| Place {
                                date: m.date,
                                id: m.id,
                            });
                            if !p.has_more {
                                break;
                            }
                        }
                        assert_eq!(by_offset, expected, "{view:?} threads={threads} seed={seed}");
                        assert_eq!(by_place, expected, "{view:?} threads={threads} seed={seed}");
                    }
                }
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn many_hits_are_walked_by_date() {
        let (db, _) = mailbox(7, SORT_AT_MOST as u32 * 2);
        db.with(|c| {
            let view = View::Search {
                query: "apfel".into(),
            };
            let expected = by_one_query(c, &view, false, &[]);
            assert!(expected.len() > SORT_AT_MOST / 2);
            let page = list_messages_with(c, &view, None, 0, 50, false, &[])?;
            let ids: Vec<i64> = page.items.iter().map(|m| m.id).collect();
            let wanted: Vec<i64> = expected[..50].iter().map(|r| r.0).collect();
            assert_eq!(ids, wanted);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn id_sets() {
        let mut s = IdSet::default();
        for id in [1, 63, 64, 200, 1] {
            s.insert(id);
        }
        assert_eq!(s.len, 4);
        assert_eq!(s.iter().collect::<Vec<_>>(), [1, 63, 64, 200]);
        assert!(s.contains(64) && !s.contains(65) && !s.contains(100_000));
    }
}
