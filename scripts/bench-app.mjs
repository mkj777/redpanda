#!/usr/bin/env node
// Measures the running app on a large made-up mailbox, from the click to the picture on screen:
//
//   node scripts/bench-app.mjs --exe <redpanda.exe> --bench <bench.exe> --data <folder> [--runs 10]
//   node scripts/bench-app.mjs ... --first-sync   starts without any mail and works during the first sync
//   node scripts/bench-app.mjs ... --only open,search   just these of start, open, search, sync, rest
//   node scripts/bench-app.mjs ... --shot <png> [--eval <js>]   only takes a picture of the window
//   node scripts/bench-app.mjs ... --keep   only starts the app; commands for the server on stdin
//   --mails 3000 for a smaller mailbox, --hidden without a window, --lang de, --theme light
//
// <folder> is one that `bench seed` filled. The app gets a copy of it in a profile of its own
// ("bench", see REDPANDA_PROFILE in src-tauri/src/lib.rs), so an installed redpanda, its database
// and its accounts are never touched. Windows only.
import { execFileSync, spawn } from "node:child_process";
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import readline from "node:readline";

const args = process.argv.slice(2);
const flag = (name) => args.includes(name);
const value = (name, fallback) => (flag(name) ? args[args.indexOf(name) + 1] : fallback);
const exe = value("--exe", "src-tauri/target/release/redpanda.exe");
const bench = value("--bench", "src-tauri/target/release/examples/bench.exe");
const data = value("--data");
const runs = Number(value("--runs", 10));
const only = value("--only", "start,open,search,sync,rest").split(",");
const part = (name) => only.includes(name);
const rtt = value("--rtt", "20");
const mails = flag("--mails") ? ["--mails", value("--mails")] : [];
const firstSync = flag("--first-sync");
const DEBUG_PORT = Number(value("--debug-port", 9444));
const PORT = 14300;
const PROFILE = "bench";
const dir = path.join(process.env.LOCALAPPDATA, `io.github.mkj777.redpanda.${PROFILE}`);
const roaming = path.join(process.env.APPDATA, `io.github.mkj777.redpanda.${PROFILE}`);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const round = (n) => Math.round(n * 10) / 10;
const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const results = {};
function report(name, list, unit = "ms") {
  const nums = Array.isArray(list) ? list : [list];
  results[name] = { median: round(median(nums)), max: round(Math.max(...nums)), unit };
  console.log(`  ${name.padEnd(50)} ${String(round(median(nums))).padStart(9)} ${unit}   most ${round(Math.max(...nums))}`);
}

// --- processes ----------------------------------------------------------------------------------

const started = [];
process.on("exit", () => started.forEach((p) => p.kill()));

/** Processor seconds and private memory of the app with its webview processes. */
function usage(pid) {
  const script = `
    $all = Get-CimInstance Win32_Process -Filter "Name='redpanda.exe' OR Name='msedgewebview2.exe'"
    $ids = @(${pid}); do { $n = $ids.Count; $ids += $all | ? { $ids -contains $_.ParentProcessId -and $ids -notcontains $_.ProcessId } | % { $_.ProcessId } } while ($ids.Count -gt $n)
    $own = $all | ? { $ids -contains $_.ProcessId }
    $cpu = ($own | % { $_.KernelModeTime + $_.UserModeTime } | Measure-Object -Sum).Sum / 1e7
    $mem = ($own | % { $_.PrivatePageCount } | Measure-Object -Sum).Sum / 1e6
    $ram = ($own | % { $_.WorkingSetSize } | Measure-Object -Sum).Sum / 1e6
    $app = $all | ? { $_.ProcessId -eq ${pid} }
    @{ cpu = $cpu; memory = $mem; ram = $ram; appCpu = ($app.KernelModeTime + $app.UserModeTime) / 1e7; appMemory = $app.PrivatePageCount / 1e6 } | ConvertTo-Json -Compress`;
  return JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }));
}

async function reportUsage(name, pid, seconds) {
  const before = usage(pid);
  const t = Date.now();
  await sleep(seconds * 1000);
  const after = usage(pid);
  const elapsed = (Date.now() - t) / 1000;
  report(`${name}: processor`, ((after.cpu - before.cpu) / elapsed) * 1000, "ms per second");
  report(`${name}: of it redpanda.exe`, ((after.appCpu - before.appCpu) / elapsed) * 1000, "ms per second");
  report(`${name}: memory`, after.memory, "MB");
  report(`${name}: of it in RAM right now`, after.ram, "MB");
  report(`${name}: of it redpanda.exe`.replace("of it", "memory of"), after.appMemory, "MB");
}

async function startServer() {
  const p = spawn(bench, ["serve", "--rtt", rtt, "--port", String(PORT), ...mails], { stdio: ["ignore", "pipe", "inherit"] });
  started.push(p);
  await new Promise((r) => p.stdout.once("data", r));
  const socket = net.connect(PORT + 1, "127.0.0.1");
  socket.setEncoding("utf8");
  return (command) =>
    new Promise((resolve) => {
      socket.once("data", (d) => resolve(JSON.parse(d)));
      socket.write(command + "\n");
    });
}

// --- the page, over the DevTools protocol ---------------------------------------------------------

async function connect() {
  let target;
  while (!target) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${DEBUG_PORT}/json`)).json();
      target = list.find((t) => t.type === "page" && /tauri\.localhost|localhost:1420/.test(t.url));
    } catch {
      // Not up yet.
    }
    if (!target) await sleep(10);
  }
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener("open", r, { once: true }));
  let id = 0;
  const waiting = new Map();
  ws.addEventListener("message", (e) => {
    const m = JSON.parse(e.data);
    if (m.id) waiting.get(m.id)?.(m);
  });
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      waiting.set(++id, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result)));
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  return { send, evaluate };
}

/** Runs in the page: helpers that act like a user and wait for what the screen shows. */
function pageHelpers() {
  const frame = () => new Promise((r) => requestAnimationFrame(r));
  const list = () => document.querySelector("[role=listbox]");
  const rows = () => [...document.querySelectorAll("[role=listbox] [role=option]")];
  const section = () => document.querySelector("main section[aria-label]");
  const unread = (row) => !!row?.querySelector("span.bg-accent[aria-hidden]");
  /** The row of the open mail. Several can have the same subject. */
  const chosen = () => rows().find((r) => r.getAttribute("aria-selected") === "true");
  const subject = (row) => row?.querySelectorAll(":scope > div")[1]?.textContent;
  /** Milliseconds from `act` until `done` holds and the frame showing it was drawn. */
  const until = async (act, done, limit = 60000) => {
    const start = performance.now();
    await act();
    while (!done()) {
      if (performance.now() - start > limit) throw new Error("took too long: " + done);
      await frame();
    }
    await frame();
    return performance.now() - start;
  };
  const nav = (title) => [...document.querySelectorAll("nav button")].filter((b) => (b.title || b.querySelector("span")?.textContent) === title);
  const open = (title, at = 0) => {
    const button = nav(title)[at];
    if (!button) throw new Error("no folder " + title);
    const label = button.querySelector("span").textContent;
    return until(
      () => button.click(),
      () => section()?.getAttribute("aria-label") === label && button.className.includes("bg-selected") && rows().length > 0,
    );
  };
  const reader = () => [...document.querySelectorAll("section h1")].at(-1);
  const shown = (text) => {
    const h = reader();
    if (!h || h.textContent !== text || h.closest(".invisible")) return false;
    const frame = h.parentElement.querySelector("article:not(.invisible) iframe");
    return !frame || frame.offsetHeight > 0;
  };
  const click = (el) => {
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
      el.dispatchEvent(new (type.startsWith("pointer") ? PointerEvent : MouseEvent)(type, { bubbles: true, cancelable: true }));
    }
  };
  const key = (k) => window.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true }));
  const openRow = (i) => {
    const row = rows()[i];
    const text = subject(row);
    return until(() => click(row), () => shown(text));
  };
  const search = async (text) => {
    const input = document.getElementById("search-input");
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    return until(
      () => {
        set.call(input, text);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      },
      () => nav(text).length === 0 && !document.querySelector("nav button.bg-selected") && rows().length > 0,
    );
  };
  /** The longest gaps between two frames while `work` runs: how long the window stood still. */
  const gaps = async (work) => {
    let on = true;
    const found = [];
    const watch = (async () => {
      let last = performance.now();
      while (on) {
        await frame();
        const now = performance.now();
        found.push(now - last);
        last = now;
      }
    })();
    await work();
    on = false;
    await watch;
    return found.sort((a, b) => b - a);
  };
  window.bench = { chosen, frame, list, rows, section, unread, subject, until, nav, open, openRow, click, key, search, gaps, reader, shown };
}

// --- measuring ------------------------------------------------------------------------------------

/** Webview processes of an earlier run that still hold on to the folder. */
function endWebviews() {
  const script = `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | ? { $_.CommandLine -like '*io.github.mkj777.redpanda.${PROFILE}\\*' } | % { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
  execFileSync("powershell", ["-NoProfile", "-Command", script + "; exit 0"]);
}

function prepareProfile() {
  endWebviews();
  for (const d of [dir, roaming]) rmSync(d, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  mkdirSync(dir, { recursive: true });
  if (firstSync) execFileSync(bench, ["accounts", "--data", dir, "--port", String(PORT)]);
  else for (const f of ["redpanda.db", "profile.key"]) cpSync(path.join(data, f), path.join(dir, f));
}

async function launch(extra = []) {
  const at = Date.now();
  const app = spawn(exe, extra, {
    stdio: "ignore",
    env: {
      ...process.env,
      REDPANDA_PROFILE: PROFILE,
      // A window behind others would stop drawing, and there would be nothing to measure.
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${DEBUG_PORT} --disable-features=CalculateNativeWinOcclusion --disable-background-timer-throttling`,
    },
  });
  started.push(app);
  const page = await connect();
  return { app, page, at };
}

async function quit({ app }) {
  const gone = new Promise((r) => app.once("exit", r));
  app.kill();
  await gone;
  // The webview processes let go of the folder a moment later.
  await sleep(1500);
}

/** With --hidden no window gets in the way of whoever works on this computer. redpanda then stops
 * refreshing its lists, so it is told that someone is looking. */
const LOOKING = `window.__TAURI_INTERNALS__?.invoke("plugin:event|emit", { event: "ui:visible", payload: true })`;

const FIRST_LIST = `(async () => {
  for (let i = 1; !document.querySelector("[role=listbox] [role=option]"); i++) {
    // Only while there is no mail at all yet, a filled list is there long before.
    if (i % 60 === 0) void ${LOOKING};
    await new Promise((r) => requestAnimationFrame(r));
  }
  await new Promise((r) => requestAnimationFrame(r));
  return performance.timeOrigin + performance.now();
})()`;

/** When the first list was on screen. The page may still be loading when it is asked. */
async function firstList(page) {
  for (;;) {
    try {
      return await page.evaluate(FIRST_LIST);
    } catch (e) {
      if (!/context|navigated/i.test(e.message)) throw e;
    }
  }
}

const HIDDEN = flag("--hidden") ? ["--background"] : [];

if (!firstSync && !(data && existsSync(path.join(data, "redpanda.db")))) {
  console.error("--data <folder filled by `bench seed`> is missing");
  process.exit(2);
}
const server = await startServer();
prepareProfile();

async function picture(page, file) {
  const { data: png } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(file, Buffer.from(png, "base64"));
}

/** Language and look, as the settings dialog stores them. */
async function dress(page) {
  const state = {};
  if (flag("--lang")) state.language = value("--lang");
  if (flag("--theme")) state.theme = value("--theme");
  if (!Object.keys(state).length) return;
  await page.evaluate(`localStorage.setItem("redpanda-settings", ${JSON.stringify(JSON.stringify({ state, version: 0 }))}); location.reload()`);
  await sleep(500);
  await firstList(page);
}

if (flag("--keep")) {
  const run = await launch(HIDDEN);
  await firstList(run.page);
  await dress(run.page);
  await run.page.evaluate(`(${pageHelpers})()`);
  console.log('running; "deliver 0 2" has two mails arrive in the first account, Ctrl+C ends');
  process.on("SIGINT", () => process.exit(0));
  run.app.once("exit", () => process.exit(0));
  for await (const line of readline.createInterface({ input: process.stdin })) {
    if (line.trim()) console.log(JSON.stringify(await server(line.trim())));
  }
  process.exit(0);
}

if (flag("--shot")) {
  const run = await launch(HIDDEN);
  await firstList(run.page);
  await dress(run.page);
  await run.page.evaluate(`(${pageHelpers})()`);
  await run.page.evaluate(LOOKING);
  await sleep(4000);
  if (flag("--eval")) {
    const result = await run.page.evaluate(value("--eval"));
    if (result !== undefined && typeof result !== "number") console.log(JSON.stringify(result, null, 1));
  }
  await sleep(1500);
  await picture(run.page, value("--shot"));
  await quit(run);
  process.exit(0);
}

const each = async (page, n, expression) => {
  const out = [];
  for (let i = 0; i < n; i++) {
    out.push(await page.evaluate(expression(i)));
    await sleep(150);
  }
  return out;
};

if (firstSync) {
  const run = await launch(HIDDEN);
  const { page } = run;
  report("start to the first mail of an empty app", (await firstList(page)) - run.at);
  await page.evaluate(`(${pageHelpers})()`);
  await page.evaluate(LOOKING);
  await sleep(3000);
  const before = usage(run.app.pid);
  const t = Date.now();
  const switches = [];
  const marks = [];
  const gaps = [];
  while (Date.now() - t < 40000) {
    gaps.push(
      ...(await page.evaluate(`bench.gaps(async () => {
        window.took = [await bench.open("Archive", ${switches.length % 5}), await bench.open("INBOX", ${switches.length % 5})];
        const row = bench.rows()[4], was = bench.unread(row), text = bench.subject(row);
        const same = bench.chosen;
        bench.click(row);
        await bench.until(() => {}, () => bench.shown(text));
        await bench.until(() => {}, () => !bench.unread(same()), 8000).catch(() => {});
        await new Promise((r) => setTimeout(r, 300));
        const state = bench.unread(same());
        window.took.push(await bench.until(() => bench.key("u"), () => bench.unread(same()) !== state));
      })`)).slice(0, 20),
    );
    const [a, b, mark] = await page.evaluate("window.took");
    switches.push(a, b);
    marks.push(mark);
  }
  const after = usage(run.app.pid);
  report("during the first sync: switch folder", switches);
  report("during the first sync: mark as read or unread", marks);
  report("during the first sync: window stood still", Math.max(...gaps));
  report("during the first sync: processor", ((after.cpu - before.cpu) / ((Date.now() - t) / 1000)) * 1000, "ms per second");
  report("during the first sync: memory", after.memory, "MB");
  await quit(run);
} else {
  // The first start updates the database if the version is new and warms up the disk cache.
  const starts = [];
  let run;
  const last = part("start") ? 5 : 0;
  for (let i = 0; i <= last; i++) {
    run = await launch(HIDDEN);
    const took = (await firstList(run.page)) - run.at;
    if (i === 0) report("first start with this database", took);
    else starts.push(took);
    if (i < last) await quit(run);
  }
  if (starts.length) report("start to the first list", starts);
  const { page } = run;
  await page.evaluate(`(${pageHelpers})()`);
  await page.evaluate(LOOKING);
  // Until the sync after the start is through and nothing disturbs.
  await sleep(12000);

  if (part("open")) {
  report("switch to the largest inbox", await each(page, runs, (i) => `(async () => { await bench.open("Reisen", ${i % 3}); return bench.open("INBOX", 0); })()`));
  report("switch to a small folder", await each(page, runs, (i) => `(async () => { await bench.open("INBOX", 0); return bench.open("Reisen", ${i % 3}); })()`));
  const label = await page.evaluate(`[...document.querySelectorAll("nav button span")].map((s) => s.textContent).slice(0, 12)`);
  const all = label.find((l) => /Alle Posteing|All inbox/i.test(l));
  report("switch to all inboxes", await each(page, runs, () => `(async () => { await bench.open("Reisen", 0); return bench.open(${JSON.stringify(all)}); })()`));

  await page.evaluate(`bench.open("INBOX", 0)`);
  report("open a stored mail", await each(page, runs, (i) => `bench.openRow(${(i % 7) + 1})`));
  await page.evaluate(`bench.open("Archive", 0)`);
  report("open a mail for the first time", await each(page, runs, (i) => `(async () => { bench.list().scrollTop = ${i * 420}; await new Promise((r) => setTimeout(r, 300)); return bench.openRow(5); })()`));

  await page.evaluate(`bench.open("INBOX", 0)`);
  await page.evaluate(`bench.openRow(2)`);
  await sleep(1500);
  const TOGGLE = `(async () => { const s = bench.unread(bench.rows()[2]); return bench.until(() => bench.key("u"), () => bench.unread(bench.rows()[2]) !== s); })()`;
  report("mark as read or unread", await each(page, runs, () => TOGGLE));

  // An unread mail is clicked: how long until its row shows it as read. A conversation with
  // further unread mails stays unread, those rows are passed over.
  report(
    "click an unread mail until it shows as read",
    await each(page, 5, () => `(async () => {
      window.passed ??= new Set();
      for (let top = bench.list().scrollTop; ; ) {
        const row = bench.rows().find((r) => bench.unread(r) && !passed.has(bench.subject(r)) && r.getAttribute("aria-selected") === "false" && r.getBoundingClientRect().top > 100);
        if (!row) {
          bench.list().scrollTop = top += 600;
          await new Promise((r) => setTimeout(r, 250));
          continue;
        }
        const text = bench.subject(row);
        passed.add(text);
        const now = () => bench.rows().find((r) => bench.subject(r) === text);
        try {
          return await bench.until(() => bench.click(row), () => now() && !bench.unread(now()), 6000);
        } catch {
          // The next one.
        }
      }
    })()`),
  );

  }
  if (part("search")) {
  for (const [name, query] of [["search a rare word", "zitronenfalter"], ["search a common word", "rechnung"]]) {
    report(`${name}, with the pause for typing`, await each(page, 5, () => `(async () => { await bench.open("Reisen", 0); return bench.search(${JSON.stringify(query)}); })()`));
  }

  await page.evaluate(`bench.open("INBOX", 0)`);
  const scroll = `bench.gaps(async () => { const l = bench.list(); for (let i = 0; i < 180; i++) { l.scrollTop += 90; await bench.frame(); } })`;
  const frames = await page.evaluate(scroll);
  report("scroll 16000 pixels: longest frame", frames[0]);
  report("scroll 16000 pixels: 95 of 100 frames under", frames[Math.floor(frames.length * 0.05)]);

  }
  // Everything at once: a sync of every account, new mail, and someone clicking.
  if (part("sync")) {
  const busy = [];
  const marks = [];
  const still = [];
  await server("stats");
  for (let i = 0; i < runs; i++) {
    await page.evaluate(`window.__TAURI_INTERNALS__.invoke("sync_now", { accountId: null })`);
    await server(`deliver ${i % 6} 3`);
    still.push(
      (
        await page.evaluate(`bench.gaps(async () => {
          window.took = [await bench.open("Reisen", 0), await bench.open("INBOX", 0)];
          await bench.openRow(3);
          const row = bench.chosen;
          // Opening marks it as read, which has to show before the key turns it around.
          await bench.until(() => {}, () => !bench.unread(row()), 8000).catch(() => {});
          await new Promise((r) => setTimeout(r, 300));
          const s = bench.unread(row());
          window.took.push(await bench.until(() => bench.key("u"), () => bench.unread(row()) !== s));
        })`)
      )[0],
    );
    const [, inbox, mark] = await page.evaluate("window.took");
    busy.push(inbox);
    marks.push(mark);
  }
  report("during a sync: switch to the largest inbox", busy);
  report("during a sync: mark as read or unread", marks);
  report("during a sync: window stood still", still);
  }
  if (part("rest")) {
  await sleep(15000);
  await reportUsage("at rest, window open", run.app.pid, 20);
  // Closing puts it into the notification area.
  await page.evaluate(`window.__TAURI_INTERNALS__.invoke("plugin:window|close", { label: "main" })`).catch(() => {});
  await sleep(10000);
  await reportUsage("at rest, notification area", run.app.pid, 20);
  }
  await quit(run);
}
if (flag("--json")) writeFileSync(value("--json"), JSON.stringify(results, null, 1));
process.exit(0);
