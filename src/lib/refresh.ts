// Brings the lists up to date after the backend reported a change.

import type { Folder, View } from "./ipc";

/** What a change can be about: a folder, or anything (null). */
export type Change = { accountId: string; folderId: number | null } | null;

/** Whether a change can show in the list of `view`. In doubt it can. */
export function concerns(change: Change, view: View, folders: Folder[]): boolean {
  if (!change || change.folderId == null) return true;
  switch (view.kind) {
    case "folder":
      return change.folderId === view.folderId;
    case "drafts":
      return false;
    case "unified": {
      if (view.which === "unread" || view.which === "starred") return true;
      const folder = folders.find((f) => f.id === change.folderId);
      return !folder || folder.role === view.which;
    }
    default:
      return true;
  }
}

/** Runs `work` for the first of a row of changes at once and then for all that came meanwhile
 * together, again and again while they keep coming: at most every `pause` milliseconds, and less
 * often when the work itself takes long. While `paused` nothing runs, and `resume` catches up. */
export function refresher(work: (changes: Change[]) => Promise<unknown>, paused: () => boolean, pause = 250) {
  let changes: Change[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let busy = false;
  let next = 0;

  const run = async () => {
    timer = undefined;
    if (busy || paused() || !changes.length) return;
    busy = true;
    const started = performance.now();
    const now = changes;
    changes = [];
    try {
      await work(now);
    } catch {
      // The next change tries again.
    }
    const ended = performance.now();
    next = ended + Math.max(pause, (ended - started) * 4);
    busy = false;
    schedule();
  };
  const schedule = () => {
    if (busy || timer !== undefined || !changes.length || paused()) return;
    timer = setTimeout(run, Math.max(0, next - performance.now()));
  };
  return {
    changed: (change: Change) => {
      changes.push(change);
      schedule();
    },
    resume: schedule,
    stop: () => {
      clearTimeout(timer);
      changes = [];
    },
  };
}
