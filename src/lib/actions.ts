// Message actions shared by the list, the reading pane and keyboard shortcuts.

import i18n from "@/i18n";
import {
  api,
  toAppError,
  type AppError,
  type FolderRole,
  type ListView,
  type Mailto,
  type MessageDetail,
  type MessageSummary,
} from "./ipc";
import { buildReply, ownAddresses, type ReplyMode } from "./reply";
import { displayName, fullDate } from "./format";
import { doReadStep, doStep, offerUndo } from "./undo";
import { useMail } from "@/stores/mail";
import { useSettings } from "@/stores/settings";
import { useUi, type UnsubscribeRequest } from "@/stores/ui";

export function errorText(e: unknown): string {
  const err: AppError = toAppError(e);
  const key = `errors.${err.code}`;
  if (err.code === "invalid" || !i18n.exists(key)) {
    if (err.message === "blocked_file_type") return i18n.t("reader.blockedType");
    if (err.message === "unknown_sender") return i18n.t("compose.fromUnavailable");
    if (err.message === "no_junk_folder") return i18n.t("reader.noJunkFolder");
    if (err.message === "file_gone") return i18n.t("downloads.goneError");
    return err.message;
  }
  return i18n.t(key);
}

export function reportError(e: unknown) {
  useUi.getState().toast(errorText(e), "error");
}

/** Downloads the update; the installer then closes redpanda and starts the new version. */
export async function installUpdate() {
  useUi.getState().toast(i18n.t("update.installing"));
  try {
    await api.installUpdate();
  } catch (e) {
    reportError(e);
  }
}

function threadsFor() {
  const { view } = useMail.getState();
  return useSettings.getState().threads && view.kind !== "search";
}

/** The view whose rows stand for whole conversations, or null where each row is one mail. Read and
 * star apply to what the row stands for: the mails of the conversation that the view covers. */
export function rowView(): ListView | null {
  const { view } = useMail.getState();
  if (!useSettings.getState().threads) return null;
  return view.kind === "folder" || view.kind === "unified" ? view : null;
}

export function toggleSeen(msgs: MessageSummary[]) {
  return setSeen(msgs, !msgs.every((m) => m.seen));
}

export async function setSeen(msgs: MessageSummary[], value: boolean) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const view = rowView();
  try {
    await doStep(value ? "markRead" : "markUnread", ids, { seen: value }, () => api.setFlags(ids, "seen", value, view));
  } catch (e) {
    reportError(e);
  }
}

/** Marks mails as read because they were opened, not the rest of their conversation. With `row`,
 * the row in the list that has no other unread mail and so shows as read too. */
export async function markSeen(msgs: MessageSummary[], row: number | null = null) {
  const ids = msgs.filter((m) => !m.seen).map((m) => m.id);
  if (!ids.length) return;
  try {
    await doReadStep(row == null ? [] : [row], { seen: true }, () => api.setFlags(ids, "seen", true, null));
  } catch (e) {
    reportError(e);
  }
}

export function toggleFlagged(msgs: MessageSummary[]) {
  return setFlagged(msgs, !msgs.every((m) => m.flagged));
}

export async function setFlagged(msgs: MessageSummary[], value: boolean) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const view = value ? null : rowView();
  try {
    // A conversation row shows a star when any of its mails has one, so removing it clears them
    // all; a new star goes on the mail itself.
    await doStep(value ? "star" : "unstar", ids, { flagged: value }, () => api.setFlags(ids, "flagged", value, view));
  } catch (e) {
    reportError(e);
  }
}

export async function archive(msgs: MessageSummary[]) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const threads = threadsFor();
  // Mails of a selection that already lie in an archive do not move, their rows stay.
  const archives = new Set(useMail.getState().folders.filter((f) => f.role === "archive").map((f) => f.id));
  const moving = msgs.filter((m) => !archives.has(m.folderId)).map((m) => m.id);
  try {
    const step = await doStep("archive", moving, { gone: true }, () => api.archiveMessages(ids, threads));
    offerUndo(step, i18n.t("toast.archived", { count: ids.length }));
  } catch (e) {
    const err = toAppError(e);
    if (err.code === "no_archive_folder") {
      const { accounts, folders } = useMail.getState();
      const lacking = msgs.find(
        (m) =>
          !accounts.find((a) => a.id === m.accountId)?.isGmail &&
          !folders.some((f) => f.accountId === m.accountId && f.role === "archive"),
      );
      const accountId = (lacking ?? msgs[0]).accountId;
      useUi.getState().toast(i18n.t("archive.missing"), "info", {
        label: i18n.t("archive.create"),
        run: async () => {
          try {
            await api.createArchiveFolder(accountId);
            await useMail.getState().refreshFolders();
            await archive(msgs);
          } catch (e2) {
            reportError(e2);
          }
        },
      });
    } else reportError(e);
  }
}

export async function remove(msgs: MessageSummary[]) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const threads = threadsFor();
  try {
    const step = await doStep("delete", ids, { gone: true }, () => api.deleteMessages(ids, threads));
    offerUndo(step, i18n.t("toast.deleted", { count: ids.length }));
  } catch (e) {
    reportError(e);
  }
}

/** Moves to the spam folder, or with `junk` false back to the inbox. */
export async function markJunk(msgs: MessageSummary[], junk: boolean) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const threads = threadsFor();
  try {
    const step = await doStep(junk ? "spam" : "notSpam", ids, { gone: true }, () => api.markJunk(ids, junk, threads));
    offerUndo(step, i18n.t(junk ? "toast.junked" : "toast.notJunk", { count: ids.length }));
  } catch (e) {
    reportError(e);
  }
}

/** Which spam action a message in a folder with `role` offers: none for own mail. */
export function spamAction(role: FolderRole | undefined): "spam" | "notSpam" | null {
  if (role === "junk") return "notSpam";
  if (role === "sent" || role === "drafts") return null;
  return "spam";
}

export async function moveTo(msgs: MessageSummary[], folderId: number) {
  if (!msgs.length) return;
  const ids = msgs.map((m) => m.id);
  const threads = threadsFor();
  // Mails of a selection that already lie in the target do not move, their rows stay.
  const moving = msgs.filter((m) => m.folderId !== folderId).map((m) => m.id);
  try {
    const step = await doStep("move", moving, { gone: true }, () => api.moveMessages(ids, folderId, threads));
    if (step) offerUndo(step, i18n.t("toast.moved", { count: moving.length }));
  } catch (e) {
    reportError(e);
  }
}

/** Leaves a newsletter once the user confirmed. When one-click or the mail fails, the toast
 * offers the unsubscribe page instead. */
export async function unsubscribe(req: UnsubscribeRequest, page = false) {
  const sender = displayName(req.sender);
  try {
    const method = await api.unsubscribe(req.messageId, page);
    useUi.getState().toast(method === "web" ? i18n.t("unsub.pageOpened") : i18n.t("unsub.doneToast", { sender }));
  } catch (e) {
    if (!page && req.info.hasPage && req.info.method !== "web") {
      useUi.getState().toast(i18n.t("unsub.failed", { sender }), "error", {
        label: i18n.t("unsub.openPage"),
        run: () => void unsubscribe(req, true),
      });
    } else reportError(e);
  }
}

export function quoteLabels() {
  return {
    wrote: i18n.t("quote.wrote"),
    forwarded: i18n.t("quote.forwarded"),
    from: i18n.t("quote.from"),
    date: i18n.t("quote.date"),
    subject: i18n.t("quote.subject"),
    to: i18n.t("quote.to"),
    cc: i18n.t("quote.cc"),
  };
}

export function compose(accountId?: string) {
  const { accounts, view, folders } = useMail.getState();
  const fromView =
    view.kind === "folder" ? folders.find((f) => f.id === view.folderId)?.accountId : undefined;
  const id = accountId ?? fromView ?? accounts[0]?.id;
  if (!id) {
    useUi.getState().setWizardOpen(true);
    return;
  }
  useUi.getState().openComposer("new", {
    accountId: id,
    to: [],
    cc: [],
    bcc: [],
    subject: "",
    body: "",
    references: [],
    attachments: [],
  });
}

/** A new draft filled from a mailto: link. */
export function composeMailto(m: Mailto) {
  compose();
  const c = useUi.getState().composer;
  if (!c) return;
  const addr = (list: string[]) => list.map((email) => ({ name: null, email }));
  useUi.getState().openComposer("new", {
    ...c.draft,
    to: addr(m.to),
    cc: addr(m.cc),
    bcc: addr(m.bcc),
    subject: m.subject,
    body: m.body,
  });
}

export function composeTo(email: string) {
  compose();
  const c = useUi.getState().composer;
  if (c) useUi.getState().openComposer("new", { ...c.draft, to: [{ name: null, email }] });
}

export async function reply(mode: ReplyMode, msg: MessageSummary | MessageDetail) {
  try {
    const detail = "text" in msg ? msg : await api.getMessage(msg.id);
    const { accounts } = useMail.getState();
    const account = accounts.find((a) => a.id === detail.accountId);
    if (!account) return;
    const draft = buildReply(
      mode,
      detail,
      account,
      ownAddresses(accounts),
      quoteLabels(),
      (d) => fullDate(d, i18n.language),
    );
    useUi.getState().openComposer(mode, draft);
  } catch (e) {
    reportError(e);
  }
}
