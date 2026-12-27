import { useEffect } from "react";
import { archive, compose, remove, reply, toggleFlagged, toggleSeen } from "@/lib/actions";
import { isUndoKey, undoLast } from "@/lib/undo";
import { useMail } from "@/stores/mail";
import { useUi } from "@/stores/ui";

function isTyping(target: EventTarget | null) {
  const el = target as HTMLElement | null;
  if (!el) return false;
  return el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName);
}

/** A menu is open (right-click menu, download list, move menu): its arrows, typeahead letters
 * and Delete belong to it, not to the selected mail. */
function menuOpen() {
  return document.querySelector('[role="menu"]') !== null;
}

/** Gmail-style single key shortcuts, and Ctrl+Z. Inactive while typing, while a dialog or a menu is open, and
 * for keys something else already handled, such as Escape closing a menu. */
export function useShortcuts() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isTyping(e.target) || menuOpen()) return;
      const ui = useUi.getState();
      if (ui.composer || ui.wizardOpen || ui.settingsOpen || ui.unsubscribe) return;
      if (isUndoKey(e)) {
        // The browser would undo typing in a field that was left.
        e.preventDefault();
        // Held down it would run through everything.
        if (!e.repeat) void undoLast();
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const mail = useMail.getState();
      const open = mail.messages.find((m) => m.id === mail.selectedId);
      // Archive, delete, star and read apply to all selected, answering only to a single mail.
      const targets = mail.picked.length ? mail.messages.filter((m) => mail.picked.includes(m.id)) : open ? [open] : [];
      const selected = mail.picked.length > 1 ? undefined : targets[0];
      const handled = (() => {
        switch (e.key) {
          case "j":
          case "ArrowDown":
            mail.selectRelative(1);
            return true;
          case "k":
          case "ArrowUp":
            mail.selectRelative(-1);
            return true;
          case "c":
            compose();
            return true;
          case "/":
            document.getElementById("search-input")?.focus();
            return true;
          case "Escape":
            mail.select(null);
            return true;
        }
        if (!targets.length) return false;
        switch (e.key) {
          case "r":
            if (selected) void reply("reply", selected);
            return true;
          case "a":
            if (selected) void reply("replyAll", selected);
            return true;
          case "f":
            if (selected) void reply("forward", selected);
            return true;
          case "e":
            void archive(targets);
            return true;
          case "#":
          case "Delete":
            void remove(targets);
            return true;
          case "s":
            void toggleFlagged(targets);
            return true;
          case "u":
            void toggleSeen(targets);
            return true;
        }
        return false;
      })();
      if (handled) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}
