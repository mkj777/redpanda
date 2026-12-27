//! An IMAP server with a made-up mailbox, for measurements and tests on this computer only. It
//! knows the commands redpanda sends, answers each after a set delay like a server on the
//! internet, and counts what goes over the wire.
//!
//! Even accounts speak CONDSTORE, LIST-STATUS and UIDPLUS like Gmail or Dovecot, odd ones do not,
//! like several large providers.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};

use super::mailbox::{self, Account, Folder, Mail, ANSWERED, DELETED, FLAGGED, SEEN};

pub struct Server {
    accounts: Vec<Mutex<Account>>,
    news: Vec<broadcast::Sender<()>>,
    rtt: Duration,
    /// Bytes sent, bytes received, and how often each command came.
    sent: AtomicU64,
    received: AtomicU64,
    commands: Mutex<BTreeMap<String, u64>>,
    /// Open connections per account now, and the most there were at once.
    open: Vec<AtomicUsize>,
    most_open: AtomicUsize,
    /// Hangs up on everyone who asks for something.
    pub offline: AtomicBool,
}

impl Server {
    pub fn new(accounts: usize, mails: usize, rtt: Duration) -> Arc<Server> {
        Arc::new(Server {
            accounts: (0..accounts)
                .map(|i| Mutex::new(mailbox::account(i, mails)))
                .collect(),
            news: (0..accounts).map(|_| broadcast::channel(16).0).collect(),
            rtt,
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
            commands: Mutex::new(BTreeMap::new()),
            open: (0..accounts).map(|_| AtomicUsize::new(0)).collect(),
            most_open: AtomicUsize::new(0),
            offline: AtomicBool::new(false),
        })
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        while let Ok((stream, _)) = listener.accept().await {
            let server = self.clone();
            tokio::spawn(async move {
                let _ = server.connection(stream).await;
            });
        }
    }

    /// What went over the wire since the last call, as JSON.
    pub fn take_stats(&self) -> String {
        let commands = std::mem::take(&mut *self.commands.lock().unwrap());
        serde_json::json!({
            "sent": self.sent.swap(0, Ordering::Relaxed),
            "received": self.received.swap(0, Ordering::Relaxed),
            "roundtrips": commands.values().sum::<u64>(),
            "commands": commands,
            "mostConnections": self.most_open.load(Ordering::Relaxed),
        })
        .to_string()
    }

    /// Runs `change` on an account and tells its IDLE connections.
    pub fn change<T>(&self, account: usize, change: impl FnOnce(&mut Account) -> T) -> T {
        let res = change(&mut self.accounts[account].lock().unwrap());
        let _ = self.news[account].send(());
        res
    }

    #[allow(dead_code)] // Only the tests look.
    pub fn look<T>(&self, account: usize, look: impl FnOnce(&Account) -> T) -> T {
        look(&self.accounts[account].lock().unwrap())
    }

    /// Puts `n` new unread mails into an inbox and returns their UIDs.
    pub fn deliver(&self, account: usize, n: usize) -> Vec<u32> {
        self.change(account, |a| {
            (0..n)
                .map(|i| {
                    let no = a.next_no;
                    a.next_no += 1;
                    let f = &mut a.folders[0];
                    f.modseq += 1;
                    let uid = f.uidnext;
                    f.uidnext += 1;
                    f.mails.push(Mail {
                        uid,
                        no,
                        date: mailbox::NEWEST + 60 * (no as i64) + i as i64,
                        flags: 0,
                        modseq: f.modseq,
                        root: no,
                        pos: 0,
                    });
                    uid
                })
                .collect()
        })
    }

    async fn connection(self: Arc<Self>, stream: TcpStream) -> std::io::Result<()> {
        stream.set_nodelay(true)?;
        let (read, mut write) = stream.into_split();
        // Read ahead, so commands sent in one go wait for the delay only once, as on a real line.
        let (tx, mut lines) = mpsc::unbounded_channel::<(Instant, String)>();
        let (go_tx, mut go_ahead) = mpsc::unbounded_channel::<()>();
        let me = self.clone();
        tokio::spawn(async move {
            let mut read = BufReader::with_capacity(64 * 1024, read);
            loop {
                let mut command = String::new();
                loop {
                    let mut line = Vec::new();
                    match read.read_until(b'\n', &mut line).await {
                        Ok(n) if n > 0 => me.received.fetch_add(n as u64, Ordering::Relaxed),
                        _ => return,
                    };
                    let line = String::from_utf8_lossy(&line).trim_end().to_string();
                    let literal =
                        line.strip_suffix('}')
                            .and_then(|l| l.rsplit_once('{'))
                            .and_then(|(_, n)| {
                                Some((n.ends_with('+'), n.trim_end_matches('+').parse::<usize>().ok()?))
                            });
                    command.push_str(&line);
                    let Some((no_wait, len)) = literal else { break };
                    if !no_wait && go_tx.send(()).is_err() {
                        return;
                    }
                    let mut data = vec![0; len];
                    if read.read_exact(&mut data).await.is_err() {
                        return;
                    }
                    me.received.fetch_add(len as u64, Ordering::Relaxed);
                    command.push('\n');
                    command.push_str(&String::from_utf8_lossy(&data));
                }
                if tx.send((Instant::now(), command)).is_err() {
                    return;
                }
            }
        });

        let mut s = Session::default();
        self.send(&mut write, "* OK bench ready\r\n").await?;
        let result = loop {
            let (arrived, command) = tokio::select! {
                biased;
                c = lines.recv() => match c { Some(c) => c, None => break Ok(()) },
                Some(()) = go_ahead.recv() => {
                    tokio::time::sleep(self.rtt).await;
                    self.send(&mut write, "+ go ahead\r\n").await?;
                    continue;
                }
            };
            let (tag, rest) = command.split_once(' ').unwrap_or((command.as_str(), ""));
            let (tag, rest) = (tag.to_string(), rest.to_string());
            let name = command_name(&rest);
            *self.commands.lock().unwrap().entry(name.clone()).or_default() += 1;
            tokio::time::sleep_until((arrived + self.rtt).into()).await;
            if self.offline.load(Ordering::Relaxed) {
                break Ok(());
            }
            if name == "IDLE" {
                if let Err(e) = self.idle(&mut s, &mut write, &mut lines, &tag).await {
                    break Err(e);
                }
                continue;
            }
            // Building an answer can take a while, other connections should not wait for it.
            let me = self.clone();
            let (session, answer) = tokio::task::spawn_blocking(move || {
                let answer = me.answer(&mut s, &tag, &name, &rest);
                (s, answer)
            })
            .await
            .expect("answer");
            s = session;
            if let Err(e) = self.send(&mut write, &answer).await {
                break Err(e);
            }
            if s.bye {
                break Ok(());
            }
        };
        if let Some(a) = s.account {
            self.open[a].fetch_sub(1, Ordering::Relaxed);
        }
        result
    }

    async fn send(&self, write: &mut (impl AsyncWriteExt + Unpin), text: &str) -> std::io::Result<()> {
        self.sent.fetch_add(text.len() as u64, Ordering::Relaxed);
        write.write_all(text.as_bytes()).await
    }

    async fn idle(
        &self,
        s: &mut Session,
        write: &mut (impl AsyncWriteExt + Unpin),
        lines: &mut mpsc::UnboundedReceiver<(Instant, String)>,
        tag: &str,
    ) -> std::io::Result<()> {
        let account = s.account.unwrap_or_default();
        let mut news = self.news[account].subscribe();
        self.send(write, "+ idling\r\n").await?;
        loop {
            let fresh = self.untold(s);
            if !fresh.is_empty() {
                self.send(write, &fresh).await?;
            }
            tokio::select! {
                line = lines.recv() => {
                    if line.is_none() {
                        return Ok(());
                    }
                    return self.send(write, &format!("{tag} OK idle done\r\n")).await;
                }
                _ = news.recv() => {}
            }
        }
    }

    /// EXISTS for a selected folder that has grown or shrunk since the session last heard of it.
    fn untold(&self, s: &mut Session) -> String {
        let (Some(a), Some(f)) = (s.account, s.selected) else {
            return String::new();
        };
        let now = self.accounts[a].lock().unwrap().folders[f].mails.len();
        if now == s.exists {
            return String::new();
        }
        s.exists = now;
        format!("* {now} EXISTS\r\n")
    }

    fn answer(&self, s: &mut Session, tag: &str, name: &str, rest: &str) -> String {
        let args = rest[name.len().min(rest.len())..].trim();
        let ok = |body: String| format!("{body}{tag} OK done\r\n");
        let no = |why: &str| format!("{tag} NO {why}\r\n");
        if name == "LOGIN" {
            let user = args
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_matches('"');
            let Some(a) = (0..self.accounts.len()).find(|i| mailbox::address(*i) == user) else {
                return no("[AUTHENTICATIONFAILED] unknown user");
            };
            s.account = Some(a);
            let open = self.open[a].fetch_add(1, Ordering::Relaxed) + 1;
            self.most_open.fetch_max(open, Ordering::Relaxed);
            return ok(String::new());
        }
        if name == "CAPABILITY" {
            let more = match s.account {
                Some(a) if a % 2 == 0 => " UIDPLUS CONDSTORE LIST-EXTENDED LIST-STATUS",
                _ => "",
            };
            return ok(format!(
                "* CAPABILITY IMAP4rev1 IDLE MOVE LITERAL+ SPECIAL-USE{more}\r\n"
            ));
        }
        if name == "LOGOUT" {
            s.bye = true;
            return ok("* BYE\r\n".into());
        }
        let Some(a) = s.account else {
            return no("log in first");
        };
        let condstore = a % 2 == 0;
        let mut account = self.accounts[a].lock().unwrap();
        match name {
            "NOOP" => {
                drop(account);
                ok(self.untold(s))
            }
            "SUBSCRIBE" => ok(String::new()),
            "LIST" => {
                let mut out = String::new();
                for f in &account.folders {
                    write!(
                        out,
                        "* LIST (\\HasNoChildren{}) \"/\" \"{}\"\r\n",
                        f.attr.map(|x| format!(" {x}")).unwrap_or_default(),
                        f.path
                    )
                    .unwrap();
                    if args.contains("STATUS") {
                        out.push_str(&status(f, condstore));
                    }
                }
                ok(out)
            }
            "CREATE" => {
                let path = args.trim_matches('"').to_string();
                account.folders.push(Folder {
                    path,
                    attr: None,
                    uidvalidity: 5000,
                    uidnext: 1,
                    modseq: 1,
                    mails: vec![],
                });
                ok(String::new())
            }
            "STATUS" => match account.folders.iter().find(|f| f.path == quoted(args)) {
                Some(f) => ok(status(f, condstore)),
                None => no("no such folder"),
            },
            "SELECT" | "EXAMINE" => {
                let Some(i) = account.folders.iter().position(|f| f.path == quoted(args)) else {
                    s.selected = None;
                    return no("no such folder");
                };
                let f = &account.folders[i];
                s.selected = Some(i);
                s.exists = f.mails.len();
                let modseq = if condstore {
                    format!("* OK [HIGHESTMODSEQ {}] ok\r\n", f.modseq)
                } else {
                    String::new()
                };
                format!(
                    "* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n* {} EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n{modseq}{tag} OK [READ-WRITE] done\r\n",
                    f.mails.len(),
                    f.uidvalidity,
                    f.uidnext
                )
            }
            "APPEND" => {
                let path = quoted(args);
                let no_ = account.next_no;
                account.next_no += 1;
                let Some(f) = account.folders.iter_mut().find(|f| f.path == path) else {
                    return no("[TRYCREATE] no such folder");
                };
                f.modseq += 1;
                f.mails.push(Mail {
                    uid: f.uidnext,
                    no: no_,
                    date: mailbox::NEWEST,
                    flags: SEEN,
                    modseq: f.modseq,
                    root: no_,
                    pos: 0,
                });
                f.uidnext += 1;
                ok(String::new())
            }
            _ => {
                let Some(i) = s.selected else {
                    return no("select a folder first");
                };
                let by_uid = name.starts_with("UID ");
                match name.trim_start_matches("UID ") {
                    "FETCH" => {
                        let f = &account.folders[i];
                        let (set, items) = args.split_once(' ').unwrap_or((args, ""));
                        let since = items
                            .split_once("CHANGEDSINCE ")
                            .and_then(|(_, n)| n.trim_end_matches(')').parse::<u64>().ok());
                        let wanted: Vec<(usize, Mail)> = pick(f, set, by_uid)
                            .into_iter()
                            .map(|n| (n, f.mails[n].clone()))
                            .filter(|(_, m)| since.is_none_or(|x| m.modseq > x))
                            .collect();
                        let sent = f.attr == Some("\\Sent");
                        drop(account);
                        let mut out = String::new();
                        for (n, m) in &wanted {
                            fetch(&mut out, a, sent, *n, m, items, since.is_some());
                        }
                        ok(out)
                    }
                    "SEARCH" => {
                        let f = &account.folders[i];
                        let mut out = String::from("* SEARCH");
                        for n in search(a, f, args) {
                            write!(out, " {}", if by_uid { f.mails[n].uid as usize } else { n + 1 }).unwrap();
                        }
                        ok(out + "\r\n")
                    }
                    "STORE" => {
                        let f = &mut account.folders[i];
                        let (set, change) = args.split_once(' ').unwrap_or((args, ""));
                        let flags = flags_in(change);
                        let picked = pick(f, set, by_uid);
                        f.modseq += 1;
                        for n in picked {
                            let m = &mut f.mails[n];
                            if change.starts_with('+') {
                                m.flags |= flags;
                            } else {
                                m.flags &= !flags;
                            }
                            m.modseq = f.modseq;
                        }
                        drop(account);
                        let _ = self.news[a].send(());
                        ok(String::new())
                    }
                    "EXPUNGE" => {
                        let f = &mut account.folders[i];
                        let set = if by_uid { args } else { "1:*" };
                        let gone: Vec<usize> = pick(f, set, by_uid)
                            .into_iter()
                            .filter(|n| f.mails[*n].flags & DELETED != 0)
                            .collect();
                        ok(take(f, s, &gone).1)
                    }
                    "MOVE" | "COPY" => {
                        let (set, target) = args.split_once(' ').unwrap_or((args, ""));
                        let target = quoted(target);
                        let Some(t) = account.folders.iter().position(|f| f.path == target) else {
                            return no("[TRYCREATE] no such folder");
                        };
                        let picked = pick(&account.folders[i], set, by_uid);
                        let (mails, out) = if name.ends_with("MOVE") {
                            take(&mut account.folders[i], s, &picked)
                        } else {
                            let f = &account.folders[i];
                            (
                                picked.iter().map(|n| f.mails[*n].clone()).collect(),
                                String::new(),
                            )
                        };
                        let f = &mut account.folders[t];
                        f.modseq += 1;
                        let first = f.uidnext;
                        // Only a server with UIDPLUS says where the mails went.
                        let copied = if condstore && !mails.is_empty() {
                            let from: Vec<String> = mails.iter().map(|m| m.uid.to_string()).collect();
                            format!(
                                "* OK [COPYUID {} {} {first}:{}] moved\r\n",
                                f.uidvalidity,
                                from.join(","),
                                first + mails.len() as u32 - 1
                            )
                        } else {
                            String::new()
                        };
                        for mut m in mails {
                            m.uid = f.uidnext;
                            m.modseq = f.modseq;
                            f.uidnext += 1;
                            f.mails.push(m);
                        }
                        drop(account);
                        let _ = self.news[a].send(());
                        ok(copied + &out)
                    }
                    _ => format!("{tag} BAD unknown command\r\n"),
                }
            }
        }
    }
}

#[derive(Default)]
struct Session {
    account: Option<usize>,
    selected: Option<usize>,
    /// How many mails the client believes the selected folder has.
    exists: usize,
    bye: bool,
}

fn command_name(rest: &str) -> String {
    let mut words = rest.split_whitespace();
    let first = words.next().unwrap_or_default().to_ascii_uppercase();
    if first == "UID" {
        return format!("UID {}", words.next().unwrap_or_default().to_ascii_uppercase());
    }
    first
}

/// The first argument, quoted or not.
fn quoted(args: &str) -> &str {
    match args.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or_default(),
        None => args.split_whitespace().next().unwrap_or_default(),
    }
}

fn status(f: &Folder, condstore: bool) -> String {
    let unseen = f.mails.iter().filter(|m| m.flags & SEEN == 0).count();
    let modseq = if condstore {
        format!(" HIGHESTMODSEQ {}", f.modseq)
    } else {
        String::new()
    };
    format!(
        "* STATUS \"{}\" (MESSAGES {} UIDNEXT {} UIDVALIDITY {} UNSEEN {unseen}{modseq})\r\n",
        f.path,
        f.mails.len(),
        f.uidnext,
        f.uidvalidity
    )
}

/// The places in the folder that a set of UIDs or message numbers names.
fn pick(f: &Folder, set: &str, by_uid: bool) -> Vec<usize> {
    let last = match by_uid {
        true => f.mails.last().map_or(0, |m| m.uid),
        false => f.mails.len() as u32,
    };
    let number = |s: &str| if s == "*" { last } else { s.parse().unwrap_or(0) };
    let mut out = BTreeSet::new();
    for range in set.split(',') {
        let (from, to) = match range.split_once(':') {
            Some((a, b)) => (number(a), number(b)),
            None => (number(range), number(range)),
        };
        let (from, to) = (from.min(to), from.max(to));
        if by_uid {
            let start = f.mails.partition_point(|m| m.uid < from);
            let end = f.mails.partition_point(|m| m.uid <= to);
            out.extend(start..end);
        } else {
            out.extend((from.max(1) as usize - 1)..(to as usize).min(f.mails.len()));
        }
    }
    out.into_iter().collect()
}

fn search(account: usize, f: &Folder, criteria: &str) -> Vec<usize> {
    let mut found: Vec<usize> = (0..f.mails.len()).collect();
    let mut rest = criteria.trim();
    while !rest.is_empty() {
        let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
        rest = after.trim_start();
        let mut keep = |test: &dyn Fn(&Mail) -> bool| found.retain(|n| test(&f.mails[*n]));
        match word {
            "ALL" => {}
            "UNSEEN" => keep(&|m| m.flags & SEEN == 0),
            "SEEN" => keep(&|m| m.flags & SEEN != 0),
            "FLAGGED" => keep(&|m| m.flags & FLAGGED != 0),
            "ANSWERED" => keep(&|m| m.flags & ANSWERED != 0),
            "UID" => {
                let (set, after) = rest.split_once(' ').unwrap_or((rest, ""));
                rest = after;
                let picked: BTreeSet<usize> = pick(f, set, true).into_iter().collect();
                found.retain(|n| picked.contains(n));
            }
            "TEXT" => {
                let text = quoted(rest).to_lowercase();
                rest = rest[(text.len() + 2).min(rest.len())..].trim_start();
                // Only subjects: reading every mail would measure this server, not redpanda.
                keep(&|m| mailbox::subject(account, m).to_lowercase().contains(&text));
            }
            "HEADER" => {
                let (_, value) = rest.split_once(' ').unwrap_or_default();
                let id = format!("Message-ID: <{}>", quoted(value));
                rest = value[(quoted(value).len() + 2).min(value.len())..].trim_start();
                keep(&|m| mailbox::header(account, false, m).contains(&id));
            }
            _ => return Vec::new(),
        }
    }
    found
}

fn flags_in(s: &str) -> u8 {
    [
        ("\\Seen", SEEN),
        ("\\Flagged", FLAGGED),
        ("\\Answered", ANSWERED),
        ("\\Deleted", DELETED),
    ]
    .iter()
    .filter(|(name, _)| s.contains(name))
    .fold(0, |all, (_, bit)| all | bit)
}

/// Removes mails from a folder, with what the session is told about it.
fn take(f: &mut Folder, s: &mut Session, places: &[usize]) -> (Vec<Mail>, String) {
    let mut out = String::new();
    let mut mails = Vec::new();
    // From the end, so the message numbers told stay right.
    for n in places.iter().rev() {
        mails.push(f.mails.remove(*n));
        write!(out, "* {} EXPUNGE\r\n", n + 1).unwrap();
    }
    if !mails.is_empty() {
        f.modseq += 1;
    }
    s.exists = f.mails.len();
    mails.reverse();
    (mails, out)
}

fn fetch(out: &mut String, account: usize, sent: bool, place: usize, m: &Mail, items: &str, modseq: bool) {
    write!(out, "* {} FETCH (UID {}", place + 1, m.uid).unwrap();
    if items.contains("FLAGS") {
        let names = [
            (SEEN, "\\Seen"),
            (FLAGGED, "\\Flagged"),
            (ANSWERED, "\\Answered"),
            (DELETED, "\\Deleted"),
        ];
        let flags: Vec<&str> = names
            .iter()
            .filter(|(b, _)| m.flags & b != 0)
            .map(|(_, n)| *n)
            .collect();
        write!(out, " FLAGS ({})", flags.join(" ")).unwrap();
    }
    if modseq {
        write!(out, " MODSEQ ({})", m.modseq).unwrap();
    }
    if items.contains("INTERNALDATE") {
        let date = chrono::DateTime::from_timestamp(m.date, 0).unwrap();
        write!(
            out,
            " INTERNALDATE \"{}\"",
            date.format("%d-%b-%Y %H:%M:%S +0000")
        )
        .unwrap();
    }
    if items.contains("RFC822.SIZE") {
        write!(out, " RFC822.SIZE {}", mailbox::size(m)).unwrap();
    }
    if items.contains("BODYSTRUCTURE") {
        write!(out, " BODYSTRUCTURE {}", mailbox::bodystructure(account, m)).unwrap();
    }
    let mut literal = |name: &str, data: &str| write!(out, " {name} {{{}}}\r\n{data}", data.len()).unwrap();
    let mut rest = items;
    while let Some((_, after)) = rest.split_once("BODY.PEEK[") {
        let (section, after) = after.split_once(']').unwrap_or((after, ""));
        rest = after;
        match section {
            "" => literal(
                "BODY[]",
                &(mailbox::header(account, sent, m) + &mailbox::body(account, m)),
            ),
            "HEADER" => literal("BODY[HEADER]", &mailbox::header(account, sent, m)),
            "TEXT" => {
                let len = after
                    .strip_prefix("<0.")
                    .and_then(|r| r.split('>').next()?.parse().ok())
                    .unwrap_or(usize::MAX);
                let body = mailbox::body(account, m);
                // Everything here is ASCII in its transfer encoding.
                literal("BODY[TEXT]<0>", &body[..len.min(body.len())]);
            }
            s if s.starts_with("HEADER.FIELDS") => {
                let wanted = s
                    .split_once('(')
                    .map_or("", |(_, n)| n)
                    .trim_end_matches(')')
                    .to_ascii_lowercase();
                let wanted: Vec<&str> = wanted.split_whitespace().collect();
                let mut kept = String::new();
                let mut keep = false;
                for line in mailbox::header(account, sent, m).split_inclusive("\r\n") {
                    if !line.starts_with([' ', '\t']) {
                        let name = line.split(':').next().unwrap_or_default().to_ascii_lowercase();
                        keep = wanted.contains(&name.as_str());
                    }
                    if keep {
                        kept.push_str(line);
                    }
                }
                kept.push_str("\r\n");
                literal(&format!("BODY[{s}]"), &kept);
            }
            s => literal(&format!("BODY[{s}]"), &mailbox::part(account, m, s)),
        }
    }
    out.push_str(")\r\n");
}
