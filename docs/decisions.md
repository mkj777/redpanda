# Decisions

One line per decision, with date.

- 2026-12-05: macOS ships as a universal, Developer ID signed and notarized DMG built by the tag workflow, with an overlay title bar, the Keychain for the master key and the same signed updater as Windows.
- 2026-12-19: Links in mails that name a domain without a scheme (`example.com/path`, `//host`) get `https://` from the sanitizer, because a mail has no base address and the reading pane opens only links with a scheme.
- 2026-12-19: Unread counts in the sidebar and tray count rows as the list shows them, conversations when those are grouped, else mails; the MCP tools keep counting mails.
- [superseded 2026-12-22] 2026-12-19: Pull requests get an advisory Claude review in CI (Sonnet when opened, Haiku per push; not for drafts, bots or forks); the model reads only the owner's and the bot's comments and has no write tool, a fixed step publishes its result.
- [superseded 2026-12-22] 2026-12-19: Every Claude review in CI runs with Opus on high effort, the first one and each one after a push, without a special case; Sonnet and Haiku go. Thorough reviews save rounds, and one path is easier to understand.
- [superseded 2026-12-22] 2026-12-19: The Claude review marks each finding as blocker or minor. Its job is red while a blocker is open, and also when the review could not run, with the reason; a blocker closes once a later review sees it fixed or agrees with a written answer in its thread.
- 2026-12-22: Reviews run as in shellrunner: one Claude review per pull request once it is ready, comments only and never a red check for a finding, then one fixer whose changes must pass `scripts/check.sh` before they are pushed. A further review starts only when the user sets the label `review-again`, and a review that did not run says so on the pull request. Replaces the three entries of 2026-12-19 on the review.
- [superseded 2026-12-23] 2026-12-22: The review jobs take their scripts from `github.workflow_sha`, not from the head of the pull request, so workflow and scripts always match, also on an outdated branch.
- 2026-12-23: Review and fixer come from mkj777/claude-review, the same for all repositories; the copy here is gone. Before, every change to them had to be made in each repository. What a review does stays as decided on 2026-12-22.
- 2026-12-23: A pull request with the label `auto-merge` is merged by the shared flow after review and fixer, once all checks are green. Only the user sets the label, so the decision to merge stays theirs, but they need to come back only when something is open.
- 2026-12-26: Lists are read by walking the date index and looking up only the conversations on the way, no longer with window functions over the whole view, because the time must not grow with the mailbox. The old query stays as the yardstick in a test.
- 2026-12-26: A full sync leaves folders alone whose numbers on the server have not changed. A comparison of every message once an hour stays as the safety net.
- 2026-12-26: Older mail is loaded without previews during the first sync; they follow with the text. That saves about half of the traffic of the first sync, and the newest 500 mails per folder keep their preview from the start.
- 2026-12-26: A mail opened with a click is marked as read at once; reached with the arrow keys it still takes 400 ms, so passing over mails does not mark them.
- 2026-12-26: A Microsoft client ID can be typed in the account wizard and is stored with that account, not in `oauth.json`, because tokens only renew with the app they came from and an ID an organization registered for itself must not touch other accounts.
- 2026-12-26: An Exchange Online account whose organization blocks SMTP is added for reading, and the wizard says so; any other SMTP error still stops the setup.
- 2026-12-27: Texts and previews hold only what the opened mail shows. A small reader of the usual ways to hide text does it, in doubt the text stays; rendering every mail would be exact but far too slow for a whole mailbox. For mail that was not opened the text is read from the server once more in the background, since only the finished text was kept.
