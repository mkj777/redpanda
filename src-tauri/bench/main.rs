//! Measures redpanda on a large made-up mailbox, without any real account:
//!
//! ```sh
//! cargo run --release --example bench -- seed --data <folder>    # first sync, fills the folder
//! cargo run --release --example bench -- db --data <folder>      # lists, search, opening, marking
//! cargo run --release --example bench -- sync --data <folder>    # a sync without news, new mail
//! cargo run --release --example bench -- accounts --data <folder>  # only the accounts, no mail yet
//! cargo run --release --example bench -- serve                   # only the server, for the app
//! ```
//!
//! `--accounts 6 --mails 200000 --rtt 20` are the defaults. `scripts/bench-app.mjs` measures the
//! running app on a folder that `seed` filled.

mod mailbox;
mod server;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use redpanda_lib::accounts::oauth::OAuthConfig;
use redpanda_lib::accounts::secrets::{Secrets, StoredSecret};
use redpanda_lib::core::{Core, EventSink};
use redpanda_lib::model::*;
use redpanda_lib::service::{App, FlagKind};
use redpanda_lib::store::{queries, Db};
use rusqlite::Connection;

type Fail = Box<dyn std::error::Error>;

struct Options {
    data: PathBuf,
    accounts: usize,
    mails: usize,
    rtt: u64,
    port: u16,
}

fn options(args: &[String]) -> Result<Options, Fail> {
    let mut o = Options {
        data: PathBuf::new(),
        accounts: 6,
        mails: 200_000,
        rtt: 20,
        port: 14_300,
    };
    for pair in args.chunks(2) {
        let [name, value] = pair else {
            return Err(format!("{} needs a value", pair[0]).into());
        };
        match name.as_str() {
            "--data" => o.data = value.into(),
            "--accounts" => o.accounts = value.parse()?,
            "--mails" => o.mails = value.parse()?,
            "--rtt" => o.rtt = value.parse()?,
            "--port" => o.port = value.parse()?,
            _ => return Err(format!("unknown option {name}").into()),
        }
    }
    Ok(o)
}

fn main() -> Result<(), Fail> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((what, rest)) = args.split_first() else {
        // `cargo test` builds and may run examples without arguments.
        eprintln!("bench <seed|db|sync|accounts|serve> --data <folder>");
        return Ok(());
    };
    let o = options(rest)?;
    if what != "serve" && o.data.as_os_str().is_empty() {
        return Err("--data <folder> is missing".into());
    }
    if std::env::var("REDPANDA_LOG").is_ok() {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_env("REDPANDA_LOG"))
            .with_writer(std::io::stderr)
            .init();
    }
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        match what.as_str() {
            "serve" => serve(&o).await,
            "accounts" => add_accounts(&open_app(&o.data)?.0, &o),
            "seed" => seed(&o).await,
            "db" => db(&o).await,
            "sync" => sync(&o).await,
            _ => Err(format!("unknown command {what}").into()),
        }
    })?;
    // Connections and workers need no goodbye here.
    std::process::exit(0)
}

// ---------------------------------------------------------------------------------------------
// The server, in a process of its own so its work does not count as redpanda's

/// IMAP on `port`; the port after it takes one command per line: `stats`, `deliver <account> <n>`.
async fn serve(o: &Options) -> Result<(), Fail> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let server = server::Server::new(o.accounts, o.mails, Duration::from_millis(o.rtt));
    let imap = tokio::net::TcpListener::bind(("127.0.0.1", o.port)).await?;
    let control = tokio::net::TcpListener::bind(("127.0.0.1", o.port + 1)).await?;
    tokio::spawn(server.clone().serve(imap));
    println!("ready");
    loop {
        let (stream, _) = control.accept().await?;
        let server = server.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut lines = tokio::io::BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let words: Vec<&str> = line.split_whitespace().collect();
                let answer = match words[..] {
                    ["stats"] => server.take_stats(),
                    ["deliver", account, n] => {
                        let uids = server.deliver(account.parse().unwrap_or(0), n.parse().unwrap_or(1));
                        serde_json::to_string(&uids).unwrap_or_default()
                    }
                    _ => "\"unknown command\"".into(),
                };
                if write.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        });
    }
}

struct ServerProcess {
    child: Child,
    control: std::net::TcpStream,
}

impl ServerProcess {
    fn start(o: &Options) -> Result<ServerProcess, Fail> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["serve", "--accounts", &o.accounts.to_string()])
            .args(["--mails", &o.mails.to_string()])
            .args(["--rtt", &o.rtt.to_string(), "--port", &o.port.to_string()])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("no output")?).read_line(&mut line)?;
        if line.trim() != "ready" {
            return Err("the server did not start".into());
        }
        let control = std::net::TcpStream::connect(("127.0.0.1", o.port + 1))?;
        Ok(ServerProcess { child, control })
    }

    fn ask(&mut self, command: &str) -> Result<serde_json::Value, Fail> {
        writeln!(self.control, "{command}")?;
        let mut line = String::new();
        BufReader::new(self.control.try_clone()?).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

// ---------------------------------------------------------------------------------------------
// redpanda without its window

/// Counts how often each account finished a sync.
#[derive(Default)]
struct Finished(Mutex<HashMap<String, usize>>);

impl EventSink for Finished {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        if event == "sync:status" && payload["state"] == "idle" {
            let id = payload["accountId"].as_str().unwrap_or_default().to_string();
            *self.0.lock().unwrap().entry(id).or_default() += 1;
        }
    }
}

impl Finished {
    async fn everyone_once_more(&self, accounts: usize, before: &HashMap<String, usize>) {
        loop {
            {
                let now = self.0.lock().unwrap();
                let done = now
                    .iter()
                    .filter(|(id, n)| **n > before.get(*id).copied().unwrap_or(0));
                if done.count() >= accounts {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

fn db_file(data: &Path) -> PathBuf {
    data.join("redpanda.db")
}

fn open_app(data: &Path) -> Result<(App, Arc<Finished>), Fail> {
    std::fs::create_dir_all(data)?;
    let finished = Arc::new(Finished::default());
    let core = Core::new(
        Db::open(&db_file(data))?,
        Secrets::load_or_create_file(&data.join(redpanda_lib::PROFILE_KEY_FILE))?,
        OAuthConfig::default(),
        finished.clone(),
    );
    Ok((App::new(Arc::new(core)), finished))
}

fn add_accounts(app: &App, o: &Options) -> Result<(), Fail> {
    let server = |port| ServerConfig {
        host: "127.0.0.1".into(),
        port,
        security: Security::None,
    };
    for i in 0..o.accounts {
        let email = mailbox::address(i);
        let account = Account {
            id: format!("bench-{i}"),
            email: email.clone(),
            display_name: format!("Konto {}", i + 1),
            provider: "custom".into(),
            auth_type: AuthType::Password,
            username: email,
            imap: server(o.port),
            smtp: server(o.port + 2),
            color: redpanda_lib::accounts::ACCOUNT_COLORS[i % 8].into(),
            sent_saved_by_server: false,
            is_gmail: false,
        };
        app.core.db.with(|c| {
            queries::insert_account(c, &account)?;
            let secret = StoredSecret::Password {
                password: "bench".into(),
            };
            app.core.secrets.store(c, &account.id, &secret)
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Processor time and memory of this process

#[cfg(windows)]
mod usage {
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        faults: u32,
        peak_working_set: usize,
        working_set: usize,
        pools: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(p: isize, a: *mut u64, b: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn K32GetProcessMemoryInfo(p: isize, m: *mut Memory, size: u32) -> i32;
    }

    /// Seconds of processor time since the start.
    pub fn cpu() -> f64 {
        let (mut a, mut b, mut kernel, mut user) = (0, 0, 0, 0);
        // SAFETY: the pointers are to locals of the size the function expects.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) };
        (kernel + user) as f64 / 1e7
    }

    /// Private memory now and at its highest, in MB.
    pub fn memory() -> (f64, f64) {
        let mut m = Memory::default();
        let size = std::mem::size_of::<Memory>() as u32;
        m.size = size;
        // SAFETY: `m` has the layout of PROCESS_MEMORY_COUNTERS and `size` is its size.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size) };
        (m.pagefile as f64 / 1e6, m.peak_pagefile as f64 / 1e6)
    }
}

#[cfg(not(windows))]
mod usage {
    pub fn cpu() -> f64 {
        0.0
    }
    pub fn memory() -> (f64, f64) {
        (0.0, 0.0)
    }
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e5).round() / 100.0
}

fn median(mut list: Vec<f64>) -> f64 {
    list.sort_by(f64::total_cmp);
    list[list.len() / 2]
}

fn traffic(stats: &serde_json::Value) -> String {
    let mb = |k: &str| stats[k].as_f64().unwrap_or(0.0) / 1e6;
    format!(
        "{:>9.3} MB received, {:.3} MB sent, {} commands, at most {} connections per account",
        mb("sent"),
        mb("received"),
        stats["roundtrips"],
        stats["mostConnections"]
    )
}

// ---------------------------------------------------------------------------------------------
// First sync

async fn seed(o: &Options) -> Result<(), Fail> {
    if db_file(&o.data).exists() {
        return Err("the folder already has a database".into());
    }
    let mut server = ServerProcess::start(o)?;
    let (app, _) = open_app(&o.data)?;
    add_accounts(&app, o)?;
    // As redpanda does after its start. Without it the app would take the folder for one of an
    // older version and load every text again, which no mailbox in use does.
    app.refresh_stored_html()?;
    app.refresh_previews()?;
    // A connection of its own, so looking does not hold up the one being measured.
    let look = Connection::open(db_file(&o.data))?;
    look.busy_timeout(Duration::from_secs(5))?;
    let mut total = serde_json::json!({});
    let cpu = usage::cpu();
    let start = Instant::now();
    app.sync.start_all()?;

    let phases = [
        (
            "first mails of every inbox",
            format!("SELECT COUNT(DISTINCT m.folder_id) = {} FROM folders f JOIN messages m ON m.folder_id = f.id WHERE f.role = 'inbox'", o.accounts),
        ),
        (
            "newest mails of every folder",
            format!("SELECT COUNT(*) >= {} AND COUNT(*) = COUNT(last_sync) FROM folders WHERE hidden = 0", o.accounts * 12),
        ),
        (
            "headers of every mail",
            format!("SELECT COUNT(*) >= {} AND MIN(fully_loaded) = 1 FROM folders WHERE hidden = 0", o.accounts * 12),
        ),
        (
            "text of every mail",
            "SELECT NOT EXISTS (SELECT 1 FROM messages WHERE text_state = 0)".into(),
        ),
    ];
    println!(
        "first sync of {} mails in {} accounts, {} ms round trip",
        o.mails, o.accounts, o.rtt
    );
    for (i, (name, done)) in phases.iter().enumerate() {
        while !look.query_row(done, [], |r| r.get::<_, bool>(0))? {
            tokio::time::sleep(Duration::from_millis(if i < 2 { 5 } else { 250 })).await;
        }
        let stats = server.ask("stats")?;
        for k in ["sent", "received", "roundtrips"] {
            total[k] = (total[k].as_f64().unwrap_or(0.0) + stats[k].as_f64().unwrap_or(0.0)).into();
        }
        total["mostConnections"] = stats["mostConnections"].clone();
        println!(
            "  {name:<30} {:>9.2} s, {:>7.1} s processor, {:>5.0} MB memory at most, {}",
            start.elapsed().as_secs_f64(),
            usage::cpu() - cpu,
            usage::memory().1,
            traffic(&total)
        );
    }

    // Some mails were opened before, as in a mailbox in use.
    let opened = Instant::now();
    let folders = app.list_folders(false)?.folders;
    let mut count = 0;
    for f in folders.iter().filter(|f| f.role == "inbox") {
        let view = View::Folder { folder_id: f.id };
        for m in app.list_messages(&view, 0, 100, true)?.items {
            app.get_message(m.id).await?;
            count += 1;
        }
    }
    println!(
        "  opening {count} mails from the server, each {:.1} ms",
        ms(opened.elapsed()) / count as f64
    );
    look.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    let size = std::fs::metadata(db_file(&o.data))?.len();
    println!("  database {:.0} MB", size as f64 / 1e6);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// What the window asks for

/// Runs `f` once to warm up and then until it had 15 runs or two seconds, and prints the median.
fn time<T>(name: &str, mut f: impl FnMut() -> Result<T, Fail>) -> Result<T, Fail> {
    let first = Instant::now();
    let mut out = f()?;
    let first = ms(first.elapsed());
    let mut runs = Vec::new();
    let begin = Instant::now();
    while runs.len() < 15 && (runs.len() < 3 || begin.elapsed() < Duration::from_secs(2)) {
        let t = Instant::now();
        out = f()?;
        runs.push(ms(t.elapsed()));
    }
    let slowest = runs.iter().copied().fold(0.0, f64::max);
    println!(
        "  {name:<44} {:>9.2} ms   first {first:>9.2}   slowest {slowest:>9.2}",
        median(runs)
    );
    Ok(out)
}

async fn db(o: &Options) -> Result<(), Fail> {
    let t = Instant::now();
    let (app, _) = open_app(&o.data)?;
    println!("median of up to 15 runs after a first one");
    println!("  {:<44} {:>9.2} ms", "opening the database", ms(t.elapsed()));
    let unified = |which| View::Unified { which };
    let t = Instant::now();
    app.list_accounts()?;
    let folders = app.list_folders(true)?.folders;
    app.list_messages(&unified(UnifiedView::Inbox), 0, 100, true)?;
    println!(
        "  {:<44} {:>9.2} ms",
        "accounts, folders and first list, cold",
        ms(t.elapsed())
    );

    time("accounts", || Ok(app.list_accounts()?))?;
    time("folders with counts", || Ok(app.list_folders(true)?))?;
    time("tray count", || Ok(app.inbox_unread()?))?;
    let list = |view: &View, offset, limit| -> Result<MessagePage, Fail> {
        Ok(app.list_messages(view, offset, limit, true)?)
    };
    time("all inboxes", || list(&unified(UnifiedView::Inbox), 0, 100))?;
    let biggest = folders.iter().find(|f| f.role == "inbox").ok_or("no inbox")?;
    let inbox = View::Folder {
        folder_id: biggest.id,
    };
    let rows = time("the largest inbox", || list(&inbox, 0, 100))?.items;
    let small = folders.iter().find(|f| f.path == "Reisen").ok_or("no folder")?;
    time("a small folder", || {
        list(&View::Folder { folder_id: small.id }, 0, 100)
    })?;
    time("all unread", || list(&unified(UnifiedView::Unread), 0, 100))?;
    time("starred", || list(&unified(UnifiedView::Starred), 0, 100))?;
    time("all sent", || list(&unified(UnifiedView::Sent), 0, 100))?;
    time("all inboxes, 2000 rows down", || {
        list(&unified(UnifiedView::Inbox), 2000, 100)
    })?;
    time("newsletter senders", || Ok(app.list_subscriptions()?))?;
    for (name, query) in [
        ("search, a rare word", mailbox::RARE_WORD),
        ("search, a common word", mailbox::COMMON_WORD),
        ("search, two letters", "re"),
        ("search, two words", "rechnung termin"),
    ] {
        let view = View::Search { query: query.into() };
        time(name, || Ok(app.list_messages(&view, 0, 100, false)?))?;
    }

    // Opening mails that were opened before, and their conversations.
    let mut at = 0;
    let mut next = || {
        at = (at + 1) % rows.len();
        rows[at].id
    };
    let mut open = Vec::new();
    for _ in 0..100 {
        let id = next();
        let t = Instant::now();
        app.get_message(id).await?;
        open.push(ms(t.elapsed()));
    }
    let slowest = open.iter().copied().fold(0.0, f64::max);
    println!(
        "  {:<44} {:>9.2} ms   slowest {slowest:.2}",
        "opening a stored mail",
        median(open)
    );
    time("a conversation", || Ok(app.get_thread(next())?))?;

    // Marking, with what the window reads again after it.
    let mut value = true;
    let id = rows[3].id;
    time("mark one mail as read or unread", || {
        value = !value;
        Ok(app.set_flags(&[id], FlagKind::Seen, value, Some(&inbox))?)
    })?;
    time("the same, folders and list read again", || {
        value = !value;
        app.set_flags(&[id], FlagKind::Seen, value, Some(&inbox))?;
        app.list_folders(true)?;
        list(&inbox, 0, 100)
    })?;
    let (now, most) = usage::memory();
    println!(
        "  memory {now:.0} MB, at most {most:.0} MB; processor {:.1} s",
        usage::cpu()
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Regular sync

async fn sync(o: &Options) -> Result<(), Fail> {
    let mut server = ServerProcess::start(o)?;
    let (app, finished) = open_app(&o.data)?;
    let before = Default::default();
    let t = Instant::now();
    app.sync.start_all()?;
    finished.everyone_once_more(o.accounts, &before).await;
    println!(
        "  {:<44} {:>9.0} ms",
        "start: every folder synced",
        ms(t.elapsed())
    );
    // The IDLE connections sync their inbox once more after they connect.
    tokio::time::sleep(Duration::from_secs(5)).await;

    let (mut times, mut cpus) = (Vec::new(), Vec::new());
    server.ask("stats")?;
    const RUNS: usize = 5;
    for _ in 0..RUNS {
        let before = finished.0.lock().unwrap().clone();
        let (cpu, t) = (usage::cpu(), Instant::now());
        app.sync_now(None);
        finished.everyone_once_more(o.accounts, &before).await;
        times.push(ms(t.elapsed()));
        // What still runs after the sync counts too.
        tokio::time::sleep(Duration::from_millis(500)).await;
        cpus.push((usage::cpu() - cpu) * 1000.0);
    }
    let stats = server.ask("stats")?;
    println!(
        "  {:<44} {:>9.0} ms, {:.0} ms processor, {:.3} MB received, {} commands",
        "sync without news, every folder",
        median(times),
        median(cpus),
        stats["sent"].as_f64().unwrap_or(0.0) / 1e6 / RUNS as f64,
        stats["roundtrips"].as_f64().unwrap_or(0.0) / RUNS as f64,
    );
    println!("    {}", stats["commands"]);

    // From the server getting a mail to it being in the list.
    let look = Connection::open(db_file(&o.data))?;
    look.busy_timeout(Duration::from_secs(5))?;
    let mut arrivals = Vec::new();
    for i in 0..6 {
        let account = i % o.accounts;
        let uids = server.ask(&format!("deliver {account} 1"))?;
        let t = Instant::now();
        let sql = "SELECT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
                   WHERE f.role = 'inbox' AND m.account_id = ?1 AND m.uid = ?2)";
        while !look.query_row(sql, (format!("bench-{account}"), uids[0].as_i64()), |r| {
            r.get::<_, bool>(0)
        })? {
            if t.elapsed() > Duration::from_secs(60) {
                return Err("the new mail never arrived".into());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        arrivals.push(ms(t.elapsed()));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    println!(
        "  {:<44} {:>9.0} ms",
        "a new mail, from the server to the list",
        median(arrivals.clone())
    );
    println!("    each: {arrivals:?}");

    // Nobody touches anything.
    tokio::time::sleep(Duration::from_secs(20)).await;
    let cpu = usage::cpu();
    tokio::time::sleep(Duration::from_secs(20)).await;
    println!(
        "  {:<44} {:>9.2} ms processor per second, {:.0} MB memory",
        "at rest",
        (usage::cpu() - cpu) * 1000.0 / 20.0,
        usage::memory().0
    );
    Ok(())
}
