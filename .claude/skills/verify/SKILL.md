---
name: verify
description: Start redpanda with made-up mail, click through it and take a picture, without touching an installed redpanda. Use it to try out any change to the app.
---

# Trying out redpanda

Never test with the installed redpanda, its data or real accounts. There are two ways that need neither.

## Only the interface: in the browser

```sh
pnpm install
pnpm dev        # http://localhost:1420
```

Outside of Tauri the interface answers itself from `src/lib/mock.ts`: a few accounts, folders and mails that only live in memory. Good for looks, dialogs and keyboard. Nothing is synced or stored.

## The whole app: against a made-up mail server (Windows)

`src-tauri/bench` brings an IMAP server with made-up mail. With `REDPANDA_PROFILE` set, redpanda uses a data folder, key and window of its own (`%LOCALAPPDATA%\io.github.mkj777.redpanda.<profile>`) and runs next to an installed one.

1. Build both. `--debug` is much faster to build; leave it out to measure speed.

   ```sh
   pnpm tauri build --no-bundle --debug
   (cd src-tauri && cargo build --example bench)
   ```

2. Make a small mailbox, in a folder that does not exist yet. This is a real first sync, about 20 seconds for 3000 mails.

   ```sh
   T=$(mktemp -d)
   src-tauri/target/debug/examples/bench.exe seed --data "$T/mail" --mails 3000
   ```

3. Start the app with it, do something and take a picture of the window. The script starts the server, copies the folder into the profile "bench", and ends everything afterwards.

   ```sh
   RUN="node scripts/bench-app.mjs --exe src-tauri/target/debug/redpanda.exe --bench src-tauri/target/debug/examples/bench.exe --data $T/mail --mails 3000 --hidden"
   $RUN --shot "$T/start.png"
   $RUN --shot "$T/open.png" --eval 'bench.openRow(2)'
   $RUN --shot "$T/search.png" --eval 'bench.search("Rechnung")'
   ```

   Look at the picture. `--eval` runs in the page and can await; `window.bench` has `open(folder)`, `openRow(n)`, `search(text)`, `key("s")`, `click(element)`, `rows()` and `until(act, done)`, see `pageHelpers` in the script. `--lang de` and `--theme light` set language and look. Without `--hidden` the window shows up on the screen.

4. To use it by hand, leave out `--hidden` and keep it open. Ctrl+C ends it.

   ```sh
   ${RUN% --hidden} --keep
   ```

   Type `deliver 0 2` there and two new mails arrive in the first account.

## Speed

Only with release builds and a large mailbox: `seed` without `--mails` makes 200,000 mails in a few minutes. Copy the folder before `db` and `sync`, they change it.

```sh
bench.exe db --data <copy>       # what lists, search and marking cost
bench.exe sync --data <copy>     # a sync without news, new mail, idle
node scripts/bench-app.mjs --exe … --bench … --data <folder> --hidden   # from the click to the picture
```

Compare two builds one after the other on the same computer. `--only open,search` measures a part.

## Tests

The download site is under `web/`. CI runs its full suite when a pull request is ready for review. For a draft, build the site locally and use the browser preview to verify the change:

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web build
```

For a headless screenshot, start `pnpm --dir web preview` in the background after the build, then run:

```sh
pnpm --dir web exec playwright install chromium
pnpm --dir web exec playwright screenshot --viewport-size="1440,900" http://localhost:4173 /tmp/redpanda-website.png
```

The app pictures on the site come from the browser preview. When the app looks different, start `pnpm exec vite --port 1437` in the repository root and take them again with `node scripts/shots.mjs` in `web/`.

`scripts/check.sh` runs what needs no server besides `tests/sync.rs`, which brings its own. The GreenMail tests need Docker:

```sh
docker run -d --rm --name redpanda-greenmail -p 3025:3025 -p 3143:3143 greenmail/standalone:2.1.3
(cd src-tauri && cargo test --test greenmail -- --ignored)
docker stop redpanda-greenmail
```
