//! A large, made-up mailbox. Every mail is built from its number, so the server keeps only a few
//! bytes per mail and every run sees the same mailbox.

use std::fmt::Write;
use std::sync::OnceLock;

pub const SEEN: u8 = 1;
pub const FLAGGED: u8 = 2;
pub const ANSWERED: u8 = 4;
pub const DELETED: u8 = 8;

/// The newest mail was sent at this time, so runs do not depend on the day they are made.
pub const NEWEST: i64 = 1_790_000_000;

/// A word that is in a handful of mails, and one that is in many.
pub const RARE_WORD: &str = "zitronenfalter";
pub const COMMON_WORD: &str = "rechnung";

#[derive(Clone, Debug)]
pub struct Mail {
    pub uid: u32,
    /// Which mail of the account this is. Decides everything about its content.
    pub no: u32,
    pub date: i64,
    pub flags: u8,
    pub modseq: u64,
    /// The first mail of the conversation, and how many came before this one in it.
    pub root: u32,
    pub pos: u32,
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub path: String,
    pub attr: Option<&'static str>,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub modseq: u64,
    /// By ascending UID.
    pub mails: Vec<Mail>,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub folders: Vec<Folder>,
    /// The number the next delivered mail gets.
    pub next_no: u32,
}

/// Numbers that look random and are the same on every run.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// How the mails are spread over the accounts, in percent.
const SHARE: [usize; 6] = [40, 25, 15, 10, 7, 3];
/// Path, special use and share of the account's mails in per mille.
const FOLDERS: [(&str, Option<&str>, usize); 12] = [
    ("INBOX", None, 460),
    ("Sent", Some("\\Sent"), 110),
    ("Drafts", Some("\\Drafts"), 1),
    ("Archive", Some("\\Archive"), 240),
    ("Trash", Some("\\Trash"), 30),
    ("Junk", Some("\\Junk"), 20),
    ("Newsletter", None, 90),
    ("Projekte", None, 10),
    ("Projekte/Umbau", None, 14),
    ("Projekte/Verein", None, 11),
    ("Reisen", None, 9),
    ("Belege", None, 5),
];

pub fn address(account: usize) -> String {
    format!("konto{}@example.com", account + 1)
}

pub fn account(index: usize, mails: usize) -> Account {
    let total = mails * SHARE[index % SHARE.len()] / 100;
    let mut rng = Rng::new(index as u64 + 1);
    let mut no = 0u32;
    let mut inbox: Vec<Mail> = Vec::new();
    let folders = FOLDERS
        .iter()
        .enumerate()
        .map(|(f, (path, attr, share))| {
            let count = (total * share / 1000).max(3);
            let mut list: Vec<Mail> = Vec::with_capacity(count);
            // Ten years of mail, more of it recent.
            let span = 10 * 365 * 86_400i64;
            for i in 0..count {
                let age = 1.0 - (i as f64 + 0.5) / count as f64;
                let date = NEWEST - (age * age * span as f64) as i64 - rng.below(600) as i64;
                // A third of the mails answer one of the last few in the folder.
                // Most sent mails answer one from the inbox.
                let (root, pos) = match list.len() {
                    _ if *path == "Sent" && rng.chance(60) => {
                        let m = &inbox[inbox.len() * i / count];
                        (m.root, m.pos + 1)
                    }
                    0 => (no, 0),
                    n if rng.chance(35) => {
                        let m = &list[n - 1 - rng.below(n.min(12))];
                        (m.root, m.pos + 1)
                    }
                    _ => (no, 0),
                };
                let recent = i + count / 20 >= count;
                let unread = *path != "Sent" && rng.chance(if recent { 12 } else { 1 });
                let mut flags = if unread { 0 } else { SEEN };
                if rng.below(1000) < 4 {
                    flags |= FLAGGED;
                }
                if rng.chance(8) {
                    flags |= ANSWERED;
                }
                list.push(Mail {
                    uid: 0,
                    no,
                    date,
                    flags,
                    modseq: 1 + i as u64,
                    root,
                    pos,
                });
                no += 1;
            }
            // In real mailboxes UIDs have gaps, and mail moved in late has a high one.
            let mut uid = 0;
            for m in &mut list {
                uid += 1 + rng.chance(10) as u32 * rng.below(8) as u32;
                m.uid = uid;
            }
            if *path == "INBOX" {
                inbox = list.clone();
            }
            Folder {
                path: path.to_string(),
                attr: *attr,
                uidvalidity: 1000 + f as u32,
                uidnext: uid + 1,
                modseq: count as u64 + 1,
                mails: list,
            }
        })
        .collect();
    Account { folders, next_no: no }
}

// ---------------------------------------------------------------------------------------------
// Content

const WORDS: &[&str] = &[
    "der",
    "die",
    "und",
    "in",
    "den",
    "von",
    "zu",
    "das",
    "mit",
    "sich",
    "des",
    "auf",
    "für",
    "ist",
    "im",
    "dem",
    "nicht",
    "ein",
    "eine",
    "als",
    "auch",
    "es",
    "an",
    "werden",
    "aus",
    "er",
    "hat",
    "dass",
    "sie",
    "nach",
    "wird",
    "bei",
    "einer",
    "um",
    "am",
    "sind",
    "noch",
    "wie",
    "einem",
    "über",
    "so",
    "zum",
    "kann",
    "the",
    "of",
    "to",
    "and",
    "for",
    "you",
    "your",
    "with",
    "this",
    "that",
    "from",
    "have",
    "will",
    "are",
    "Termin",
    "Angebot",
    "Vertrag",
    "Lieferung",
    "Bestellung",
    "Konto",
    "Zahlung",
    "Anfrage",
    "Projekt",
    "Besprechung",
    "Unterlagen",
    "Bericht",
    "Entwurf",
    "Rückfrage",
    "Freigabe",
    "Übersicht",
    "Änderung",
    "Einladung",
    "Protokoll",
    "Kunde",
    "Bestätigung",
    "Anhang",
    "Frist",
    "Woche",
    "Montag",
    "Freitag",
    "meeting",
    "invoice",
    "update",
    "review",
    "schedule",
    "order",
    "delivery",
    "account",
    "summary",
];
const NAMES: &[&str] = &[
    "Anna Beispiel",
    "Jonas Muster",
    "Lea Sommer",
    "Paul Winter",
    "Mia Krüger",
    "Ben Vogel",
    "Clara Busch",
    "Emil Hartmann",
    "Ida Schäfer",
    "Noah Lindner",
    "Sofia Berg",
    "Theo Kaiser",
    "Marie Wolf",
    "Felix Jung",
];
const LISTS: &[&str] = &[
    "Gartenpost",
    "Technikbrief",
    "Reiseblatt",
    "Küchenkurier",
    "Vereinsnews",
    "Stadtanzeiger",
    "Buchtipp",
    "Radwoche",
    "Sparfuchs",
    "Kulturkalender",
];

/// The common words above plus thousands of made-up ones, as a real mailbox has.
fn vocabulary() -> &'static [String] {
    static WORDS_ALL: OnceLock<Vec<String>> = OnceLock::new();
    WORDS_ALL.get_or_init(|| {
        const SYLLABLES: &[&str] = &[
            "ka", "lo", "mi", "ter", "ung", "ver", "be", "stel", "ran", "do", "fen", "gu", "hal", "ne",
            "ris", "sa", "tem", "wo", "zin", "pla", "kro", "bau", "lich", "mar", "end",
        ];
        let mut rng = Rng::new(99);
        let made_up = (0..20_000).map(|_| {
            let n = 2 + rng.below(3);
            (0..n)
                .map(|_| SYLLABLES[rng.below(SYLLABLES.len())])
                .collect::<String>()
        });
        WORDS.iter().map(|w| w.to_string()).chain(made_up).collect()
    })
}

fn words(rng: &mut Rng, n: usize, out: &mut String) {
    let all = vocabulary();
    for i in 0..n {
        if i > 0 {
            out.push_str(if rng.chance(8) { ". " } else { " " });
        }
        // Half of a text is common words, the rest gets rarer and rarer.
        let at = if rng.chance(50) {
            rng.below(WORDS.len())
        } else {
            let r = rng.below(1_000_000) as f64 / 1_000_000.0;
            (r * r * r * (all.len() - 1) as f64) as usize
        };
        out.push_str(&all[at]);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Html,
    Newsletter,
    WithFile,
}

fn kind(no: u32) -> Kind {
    match Rng::new(no as u64 ^ 0x5151).below(100) {
        0..=29 => Kind::Plain,
        30..=69 => Kind::Html,
        70..=92 => Kind::Newsletter,
        _ => Kind::WithFile,
    }
}

fn message_id(account: usize, no: u32) -> String {
    format!("{no:08x}.{account}@mail.example.com")
}

fn seed(account: usize, no: u32) -> u64 {
    ((account as u64 + 1) << 32) | no as u64
}

pub fn subject(account: usize, m: &Mail) -> String {
    let mut rng = Rng::new(seed(account, m.root) ^ 0x77);
    let mut s = String::from(if m.pos > 0 { "Re: " } else { "" });
    let n = 2 + rng.below(6);
    words(&mut rng, n, &mut s);
    s
}

/// `None` is the account itself.
fn sender(account: usize, no: u32) -> (String, String) {
    let mut rng = Rng::new(seed(account, no) ^ 0x33);
    if kind(no) == Kind::Newsletter {
        let list = LISTS[rng.below(LISTS.len())];
        return (
            list.to_string(),
            format!("news@{}.example", list.to_lowercase().replace('ü', "ue")),
        );
    }
    let name = NAMES[rng.below(NAMES.len())];
    let n = rng.below(400);
    let local = name
        .to_lowercase()
        .replace(' ', ".")
        .replace('ä', "ae")
        .replace('ü', "ue");
    (name.to_string(), format!("{local}{n}@example.org"))
}

fn encoded_word(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    let mut out = String::from("=?UTF-8?Q?");
    for b in s.bytes() {
        match b {
            b' ' => out.push('_'),
            b if b.is_ascii_alphanumeric() => out.push(b as char),
            b => write!(out, "={b:02X}").unwrap(),
        }
    }
    out + "?="
}

/// The header with everything servers add on the way, which is most of it.
pub fn header(account: usize, sent: bool, m: &Mail) -> String {
    let (name, from) = sender(account, m.no);
    let own = address(account);
    let date = chrono::DateTime::from_timestamp(m.date, 0).unwrap().to_rfc2822();
    let mut rng = Rng::new(seed(account, m.no) ^ 0x44);
    let mut noise = |n: usize| -> String {
        let mut s = String::with_capacity(n + n / 60 * 9);
        for i in 0..n {
            if i > 0 && i % 64 == 0 {
                s.push_str("\r\n        ");
            }
            s.push(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[rng.below(64)] as char,
            );
        }
        s
    };
    let mut h = String::with_capacity(5000);
    for hop in 0..4 {
        write!(
            h,
            "Received: from mx{hop}.example.net (mx{hop}.example.net [192.0.2.{hop}])\r\n        by relay{hop}.example.com with ESMTPS id {}\r\n        for <{own}>; {date}\r\n",
            noise(24)
        )
        .unwrap();
    }
    write!(
        h,
        "ARC-Seal: i=1; a=rsa-sha256; t=1; cv=none; d=example.com; s=arc;\r\n        b={}\r\n",
        noise(340)
    )
    .unwrap();
    write!(h, "ARC-Message-Signature: i=1; a=rsa-sha256; c=relaxed/relaxed; d=example.com; s=arc;\r\n        h=from:to:subject:date;\r\n        bh={}; b={}\r\n", noise(43), noise(340)).unwrap();
    write!(h, "Authentication-Results: mx.example.com; dkim=pass header.i=@example.org;\r\n        spf=pass smtp.mailfrom=example.org\r\n").unwrap();
    write!(h, "DKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d=example.org; s=s1;\r\n        h=from:to:subject:date:message-id:list-unsubscribe:list-unsubscribe-post;\r\n        bh={}; b={}\r\n", noise(43), noise(340)).unwrap();
    write!(h, "Delivered-To: {own}\r\nX-Report: {}\r\n", noise(600)).unwrap();
    let mine = format!("Konto {} <{own}>", account + 1);
    let other = format!("{} <{from}>", encoded_word(&name));
    let (from, to) = if sent { (mine, other) } else { (other, mine) };
    write!(
        h,
        "From: {from}\r\nTo: {to}\r\nSubject: {}\r\nDate: {date}\r\nMessage-ID: <{}>\r\nMIME-Version: 1.0\r\n",
        encoded_word(&subject(account, m)),
        message_id(account, m.no)
    )
    .unwrap();
    if m.pos > 0 {
        let root = message_id(account, m.root);
        write!(h, "In-Reply-To: <{root}>\r\nReferences: <{root}>\r\n").unwrap();
    }
    if kind(m.no) == Kind::Newsletter {
        write!(h, "List-Unsubscribe: <https://news.example/leave?id={}>, <mailto:leave@news.example>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n", m.no).unwrap();
    }
    h.push_str(match kind(m.no) {
        Kind::Plain => {
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n"
        }
        Kind::Html | Kind::Newsletter => "Content-Type: multipart/alternative; boundary=\"alt\"\r\n",
        Kind::WithFile => "Content-Type: multipart/mixed; boundary=\"mix\"\r\n",
    });
    h.push_str("\r\n");
    h
}

fn text(account: usize, m: &Mail) -> String {
    let mut rng = Rng::new(seed(account, m.no) ^ 0x55);
    let mut s = String::from("Hallo,\n\n");
    let paragraphs = 1 + rng.below(6);
    for _ in 0..paragraphs {
        let n = 12 + rng.below(60);
        words(&mut rng, n, &mut s);
        s.push_str(".\n\n");
    }
    if m.no % 7 == 3 {
        write!(s, "Die {COMMON_WORD} {} liegt bei.\n\n", 10_000 + m.no).unwrap();
    }
    if m.no % 9973 == 17 {
        write!(s, "Im Garten sitzt ein {RARE_WORD}.\n\n").unwrap();
    }
    s.push_str("Viele Grüße\n");
    s
}

/// The plain part of every fourth newsletter is what a careless tool made of the HTML: a number
/// from a setting for Outlook, empty lines and unfilled fields, for longer than the sync reads at
/// first. Nobody who opens the mail sees any of it.
fn plain_part(account: usize, m: &Mail) -> String {
    let mut s = text(account, m);
    if kind(m.no) == Kind::Newsletter && m.no.is_multiple_of(4) {
        s.insert_str(0, &format!("96\n{}(${{logo}})\n{0}", " \n  \n".repeat(400)));
    }
    s
}

fn html(account: usize, m: &Mail, newsletter: bool) -> String {
    let text = text(account, m);
    let mut s = String::with_capacity(text.len() * 3);
    s.push_str("<html><head><style>body{font-family:Arial,sans-serif}.b{padding:12px;color:#333333}</style></head><body>");
    if newsletter {
        // The line for the list, which is not shown in the mail, and the padding after it.
        write!(
            s,
            "<!--[if mso]><xml><o:PixelsPerInch>96</o:PixelsPerInch></xml><![endif]--><div style=\"display:none;max-height:0;overflow:hidden\">Ausgabe {} 4711-{}{}</div>",
            m.no,
            m.no * 7,
            "&#847;&zwnj;&nbsp;".repeat(30)
        )
        .unwrap();
        // Nested tables with inline styles, the way newsletters are built.
        for (i, part) in text.split("\n\n").cycle().take(40).enumerate() {
            write!(
                s,
                "<table width=\"600\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" align=\"center\" style=\"border-collapse:collapse;background-color:#f7f7f7;margin:0 auto\"><tr><td class=\"b\" style=\"padding:18px 24px;font-size:15px;line-height:22px;color:#333333\"><img src=\"https://img.example/{i}.png\" width=\"552\" height=\"120\" alt=\"\"><p style=\"margin:0 0 12px 0\">{part}</p><a href=\"https://news.example/a/{i}\" style=\"color:#0055aa;text-decoration:none\">Weiterlesen</a></td></tr></table>"
            )
            .unwrap();
        }
    } else {
        for part in text.split("\n\n") {
            write!(s, "<p style=\"margin:0 0 12px 0\">{part}</p>").unwrap();
        }
    }
    s.push_str("</body></html>");
    s
}

fn quoted_printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    let mut line = 0;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            out.push_str("\r\n");
            line = 0;
            continue;
        }
        if line >= 72 {
            out.push_str("=\r\n");
            line = 0;
        }
        let last = b == b' ' && bytes.get(i + 1) == Some(&b'\n');
        if (b.is_ascii_graphic() || b == b' ') && b != b'=' && !last {
            out.push(b as char);
            line += 1;
        } else {
            write!(out, "={b:02X}").unwrap();
            line += 3;
        }
    }
    out
}

fn file(m: &Mail) -> String {
    let mut rng = Rng::new(m.no as u64 ^ 0x66);
    // Mostly small documents, now and then a very large one.
    let len = if m.no.is_multiple_of(97) {
        6_000_000
    } else {
        20_000 + rng.below(200_000)
    };
    let line = "JVBERi0xLjcKJeLjz9MKMSAwIG9iago8PC9UeXBlL0NhdGFsb2cvUGFnZXMgMiAwIFI+PgplbmRv\r\n";
    line.repeat(len / line.len())
}

/// One part of a mail as the server sends it, by IMAP section (`1`, `1.2`).
pub fn part(account: usize, m: &Mail, section: &str) -> String {
    let news = kind(m.no) == Kind::Newsletter;
    match (kind(m.no), section) {
        (Kind::Plain, "1") | (Kind::Html | Kind::Newsletter, "1") | (Kind::WithFile, "1.1") => {
            quoted_printable(&plain_part(account, m))
        }
        (Kind::Html | Kind::Newsletter, "2") | (Kind::WithFile, "1.2") => {
            quoted_printable(&html(account, m, news))
        }
        (Kind::WithFile, "2") => file(m),
        _ => String::new(),
    }
}

/// `BODY[TEXT]`: everything after the header.
pub fn body(account: usize, m: &Mail) -> String {
    let alternative = |plain: &str, html: &str| {
        format!(
            "--alt\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{plain}\r\n--alt\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{html}\r\n--alt--\r\n"
        )
    };
    match kind(m.no) {
        Kind::Plain => part(account, m, "1"),
        Kind::Html | Kind::Newsletter => alternative(&part(account, m, "1"), &part(account, m, "2")),
        Kind::WithFile => format!(
            "--mix\r\nContent-Type: multipart/alternative; boundary=\"alt\"\r\n\r\n{}\r\n--mix\r\nContent-Type: application/pdf; name=\"beleg-{no}.pdf\"\r\nContent-Disposition: attachment; filename=\"beleg-{no}.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--mix--\r\n",
            alternative(&part(account, m, "1.1"), &part(account, m, "1.2")),
            file(m),
            no = m.no
        ),
    }
}

pub fn bodystructure(account: usize, m: &Mail) -> String {
    let leaf = |sub: &str, s: &str| {
        format!(
            "(\"TEXT\" \"{sub}\" (\"CHARSET\" \"utf-8\") NIL NIL \"QUOTED-PRINTABLE\" {} {} NIL NIL NIL)",
            s.len(),
            s.lines().count()
        )
    };
    let alternative = |a: &str, b: &str| {
        format!(
            "({}{} \"ALTERNATIVE\" (\"BOUNDARY\" \"alt\") NIL NIL)",
            leaf("PLAIN", &part(account, m, a)),
            leaf("HTML", &part(account, m, b))
        )
    };
    match kind(m.no) {
        Kind::Plain => leaf("PLAIN", &part(account, m, "1")),
        Kind::Html | Kind::Newsletter => alternative("1", "2"),
        Kind::WithFile => format!(
            "({}(\"APPLICATION\" \"PDF\" (\"NAME\" \"beleg-{no}.pdf\") NIL NIL \"BASE64\" {} NIL (\"ATTACHMENT\" (\"FILENAME\" \"beleg-{no}.pdf\")) NIL) \"MIXED\" (\"BOUNDARY\" \"mix\") NIL NIL)",
            alternative("1.1", "1.2"),
            file(m).len(),
            no = m.no
        ),
    }
}

/// Roughly what the mail weighs. The exact size would mean building it.
pub fn size(m: &Mail) -> usize {
    match kind(m.no) {
        Kind::Plain => 6_000,
        Kind::Html => 9_000,
        Kind::Newsletter => 60_000,
        Kind::WithFile => 10_000 + file(m).len(),
    }
}
