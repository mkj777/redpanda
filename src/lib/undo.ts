// Takes back what the user did to mail, one step after the other. What exactly changed, and how to
// restore it, is known to the backend; here is only the order and what the user was looking at.

import i18n from "@/i18n";
import { useMail, type RowChange } from "@/stores/mail";
import { useUi } from "@/stores/ui";
import { reportError } from "./actions";
import { api, type View } from "./ipc";
import { isMac } from "./platform";

/** Named like the menu item that does it (`action.…`). */
export type StepKind =
  | "markRead"
  | "markUnread"
  | "star"
  | "unstar"
  | "archive"
  | "delete"
  | "spam"
  | "notSpam"
  | "move";

export interface Step {
  kind: StepKind;
  /** What the backend takes back, oldest first: a number each, or null when nothing changed that
   * can be taken back. */
  parts: Promise<number | null>[];
  before: { view: View; selectedId: number | null; picked: number[]; anchorId: number | null };
  /** The mail that opened by itself in place of one that was moved away. */
  next: number | null;
  /** The toast that offers to take the step back. */
  toast: number | null;
}

/** As many as the backend keeps. */
const KEPT = 100;
let steps: Step[] = [];

function forget(step: Step) {
  steps = steps.filter((s) => s !== step);
}

/** Forgets everything, for tests. */
export function clearSteps() {
  steps = [];
}

/** Changes rows like `change` of the mail store, as a step that can be taken back. Resolves to
 * null when it turns out that it cannot. */
export async function doStep(
  kind: StepKind,
  ids: number[],
  change: RowChange,
  save: () => Promise<number | null>,
): Promise<Step | null> {
  const { view, selectedId, picked, anchorId } = useMail.getState();
  const saved = useMail.getState().change(ids, change, save);
  const now = useMail.getState().selectedId;
  const step: Step = {
    kind,
    parts: [saved.catch(() => null)],
    before: { view, selectedId, picked, anchorId },
    next: now === selectedId ? null : now,
    toast: null,
  };
  // Known at once, so a quick Ctrl+Z means this one and waits for it.
  steps = [...steps.slice(1 - KEPT), step];
  try {
    if ((await saved) != null) return step;
  } catch (e) {
    forget(step);
    throw e;
  }
  forget(step);
  return null;
}

/** Marks a mail as read because it was opened. When it only opened because the one before it was
 * moved away, that is part of the same step: Ctrl+Z then means the mail that was moved. */
export async function doReadStep(ids: number[], change: RowChange, save: () => Promise<number | null>) {
  const last = steps[steps.length - 1];
  if (last?.next == null || last.next !== useMail.getState().selectedId) {
    await doStep("markRead", ids, change, save);
    return;
  }
  const saved = useMail.getState().change(ids, change, save);
  last.parts.push(saved.catch(() => null));
  await saved;
}

/** The toast text for a step, with the button that takes it back. */
export function offerUndo(step: Step | null, text: string) {
  const ui = useUi.getState();
  if (!step) {
    ui.toast(text);
    return;
  }
  // Taken back before the toast could show.
  if (!steps.includes(step)) return;
  step.toast = ui.toast(text, "info", { label: i18n.t("undo.action"), run: () => void undoStep(step) });
}

/** Takes back the last step. */
export async function undoLast(): Promise<void> {
  const last = steps[steps.length - 1];
  if (last) await undoStep(last);
}

async function undoStep(step: Step): Promise<void> {
  if (!steps.includes(step)) return;
  forget(step);
  if (step.toast != null) useUi.getState().dismissToast(step.toast);
  try {
    // In line with the other changes: after the step itself, before whatever the user does next.
    const undone = await useMail.getState().change([], {}, async () => {
      const actions = (await Promise.all(step.parts)).filter((n) => n != null);
      if (!actions.length) return null;
      let mails = 0;
      const ids = new Map<number, number>();
      for (const action of actions.reverse()) {
        const res = await api.undo(action);
        mails = res.mails;
        for (const [was, is] of res.ids) ids.set(was, is);
      }
      return { mails, ids };
    });
    // Nothing had changed, so the user means the step before.
    if (!undone) return await undoLast();
    await useMail.getState().refreshList();
    if (undone.mails === 0) {
      useUi.getState().toast(i18n.t("undo.gone"));
      return;
    }
    lookAgain(step, undone.ids);
    useUi.getState().toast(i18n.t("undo.done", { what: i18n.t(`action.${step.kind}`) }));
  } catch (e) {
    reportError(e);
  }
}

/** Opens and selects what was open and selected before mails were moved away, unless the user went
 * on to something else. */
function lookAgain(step: Step, ids: Map<number, number>) {
  const { view, messages, selectedId, picked } = useMail.getState();
  const { before } = step;
  if (JSON.stringify(view) !== JSON.stringify(before.view)) return;
  const rows = new Map(messages.map((m) => [m.id, m]));
  const now = (id: number | null) => (id == null ? null : (ids.get(id) ?? id));
  const back = before.picked.map((id) => ids.get(id) ?? id).filter((id) => rows.has(id));
  if (back.length && !picked.length && before.picked.some((id) => ids.has(id))) {
    const anchorId = now(before.anchorId);
    useMail.setState({ picked: back, anchorId: anchorId != null && rows.has(anchorId) ? anchorId : null });
  }
  const open = now(before.selectedId);
  // Opening an unread mail would mark it as read.
  if (open != null && ids.has(before.selectedId!) && selectedId === step.next && rows.get(open)?.seen)
    useMail.setState({ selectedId: open });
}

/** Ctrl+Z, on a Mac Cmd+Z. */
export function isUndoKey(e: KeyboardEvent) {
  const held = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  return held && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "z";
}
