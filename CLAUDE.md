## Docs

- Doku liegt nur in /docs: architecture.md, design-system.md, decisions.md
- Keine neuen .md-Dateien anlegen. Bestehende aktualisieren.
- Entscheidungen als eine Zeile mit Datum in decisions.md

## README soll nur folgendes enthalten:

1. Name und ein Satz, was es ist. Was es löst, nicht wie es intern funktioniert.
2. Screenshot oder GIF. Bei einer App mit UI ist das der stärkste Teil der ganzen README.
3. Features: Drei bis sechs Stichpunkte, nur was wirklich drin ist, nichts Geplantes.
4. Installation für User: Link zur DMG bzw. zu den Releases, Systemanforderungen.
5. Entwicklung: Voraussetzungen (Rust, Node, pnpm mit Versionen) und dann die Befehle zum Kopieren.
6. Build: Wie man einen Release baut.
7. Optional, dankessagungen etc.

Before every release, bring the README up to date as well: features, screenshots, requirements, versions and commands match what is going out. The update is on the default branch before the version tag is set.

## Arbeitsweise

- Commit-Messages im Conventional-Commits-Format (feat:, fix:, refactor:, style:, chore:, docs:, ...).
- `scripts/check.sh` prüft Build, Typen und Tests (unter Windows in Git Bash), die CI ruft dasselbe. Die Tests gegen GreenMail laufen nur in der CI.
