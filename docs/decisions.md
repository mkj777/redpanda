# Decisions

One line per decision, with date.

- 2026-12-05: macOS ships as a universal, Developer ID signed and notarized DMG built by the tag workflow, with an overlay title bar, the Keychain for the master key and the same signed updater as Windows.
- 2026-12-19: Links in mails that name a domain without a scheme (`example.com/path`, `//host`) get `https://` from the sanitizer, because a mail has no base address and the reading pane opens only links with a scheme.
- 2026-12-19: Unread counts in the sidebar and tray count rows as the list shows them, conversations when those are grouped, else mails; the MCP tools keep counting mails.
- 2026-12-19: Pull requests get an advisory Claude review in CI (Sonnet when opened, Haiku per push; not for drafts, bots or forks); the model reads only the owner's and the bot's comments and has no write tool, a fixed step publishes its result.
- 2026-12-19: Every Claude review in CI runs with Opus on high effort, the first one and each one after a push, without a special case; Sonnet and Haiku go. Thorough reviews save rounds, and one path is easier to understand.
- 2026-12-19: The Claude review marks each finding as blocker or minor. Its job is red while a blocker is open, and also when the review could not run, with the reason; a blocker closes once a later review sees it fixed or agrees with a written answer in its thread.
