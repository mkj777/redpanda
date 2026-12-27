import * as Menu from "@radix-ui/react-dropdown-menu";
import {
  Archive,
  Check,
  Download,
  FileDown,
  ExternalLink,
  FileText,
  Forward,
  FolderInput,
  ImageOff,
  Mail,
  Moon,
  RemoveFormatting,
  Paperclip,
  Reply,
  ReplyAll,
  ShieldAlert,
  ShieldCheck,
  Star,
  Sun,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { useTranslation } from "react-i18next";
import { api, pickSavePath, type AttachmentInfo, type MessageDetail, type MessageSummary } from "@/lib/ipc";
import { cn, displayName, fileSize, fullDate } from "@/lib/format";
import {
  archive,
  markJunk,
  markSeen,
  moveTo,
  remove,
  reply,
  reportError,
  spamAction,
  toggleFlagged,
  toggleSeen,
} from "@/lib/actions";
import { attachmentKey, fileDrag, onFile, savedFile, useDownloads } from "@/stores/downloads";
import { hiddenDelivery } from "@/lib/reply";
import { useMail } from "@/stores/mail";
import { useLook, useSettings } from "@/stores/settings";
import { HtmlBody, TextBody, useTheme } from "./MessageBody";
import { folderLabel } from "./Sidebar";
import { Avatar, Button, IconButton, Spinner } from "./ui";

const SKELETON_LINES = ["w-full", "w-11/12", "w-4/5", "w-full", "w-3/5", "gap", "w-full", "w-2/3"];
import { UnsubscribeLink } from "./Unsubscribe";

/** One attachment of an open mail. Drag it into another app, or save it to Downloads. */
function AttachmentTile({ msg, a }: { msg: MessageDetail; a: AttachmentInfo }) {
  const { t, i18n } = useTranslation();
  const saved = useDownloads((s) => savedFile(s.list, msg, a.index));
  const saving = useDownloads((s) => s.pending.includes(attachmentKey(msg.id, a.index)));
  return (
    <div
      {...fileDrag(() => api.dragAttachment(msg.id, a.index))}
      className="flex h-10 max-w-72 select-none items-center gap-2 rounded-md border border-line bg-surface pl-2.5 pr-1"
    >
      <FileText size={16} className="shrink-0 text-muted" />
      <div className="min-w-0 flex-1 leading-tight">
        <div className="truncate text-[13px]" title={a.filename}>
          {a.filename}
        </div>
        <div className="text-[11px] text-muted">{fileSize(a.size, i18n.language)}</div>
      </div>
      <IconButton
        label={t("reader.open")}
        className="size-7"
        onClick={() => api.openAttachment(msg.id, a.index).catch(reportError)}
      >
        <ExternalLink size={14} />
      </IconButton>
      {saved ? (
        <IconButton
          label={t("reader.reveal")}
          className="size-7"
          onClick={() => void onFile(() => api.revealDownload(saved.id))}
        >
          <Check size={14} className="text-accent" />
        </IconButton>
      ) : (
        <IconButton
          label={t("reader.save")}
          className="size-7"
          disabled={saving}
          onClick={() => void useDownloads.getState().download(msg.id, a.index)}
        >
          {saving ? <Spinner className="size-3.5" /> : <Download size={14} />}
        </IconButton>
      )}
    </div>
  );
}

function Attachments({ msg }: { msg: MessageDetail }) {
  const { t } = useTranslation();
  const files = msg.attachments.filter((a) => !a.inline);
  if (!files.length) return null;
  return (
    <div className="mt-4">
      <div className="mb-2 flex items-center gap-1.5 text-xs text-muted">
        <Paperclip size={13} />
        {t("reader.attachments", { count: files.length })}
      </div>
      <div className="flex flex-wrap gap-2">
        {files.map((a) => (
          <AttachmentTile key={a.index} msg={msg} a={a} />
        ))}
      </div>
    </div>
  );
}

function RemoteBar({ msg, onAllow }: { msg: MessageDetail; onAllow: () => void }) {
  const { t } = useTranslation();
  return (
    <div className="mb-3 flex flex-wrap items-center gap-2 rounded-md border border-line bg-bg px-3 py-2 text-[13px] text-muted">
      <ImageOff size={14} className="shrink-0" />
      <span className="flex-1">{t("reader.remoteBlocked")}</span>
      <Button size="sm" onClick={onAllow}>
        {t("reader.loadImages")}
      </Button>
      {msg.from && (
        <Button
          size="sm"
          variant="ghost"
          onClick={async () => {
            await api.allowRemoteContent(msg.from!.email).catch(reportError);
            onAllow();
          }}
        >
          {t("reader.alwaysFrom", { sender: msg.from.email })}
        </Button>
      )}
    </div>
  );
}

/** The outline of a message while it loads. Shown only once loading takes long enough to notice,
 * so a quick open never flashes it. */
function Loading({ subject = false }: { subject?: boolean }) {
  const { t } = useTranslation();
  const [show, setShow] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setShow(true), 120);
    return () => clearTimeout(timer);
  }, []);
  if (!show) return null;
  return (
    <div role="status" aria-label={t("reader.loading")} className="animate-pulse py-4">
      {subject && <div className="mb-5 mt-1 h-5 w-2/3 rounded bg-hover" />}
      <div className="mb-4 flex items-center gap-3">
        <div className="size-8 shrink-0 rounded-full bg-hover" />
        <div className="flex-1 space-y-2">
          <div className="h-3 w-40 rounded bg-hover" />
          <div className="h-2.5 w-56 rounded bg-hover" />
        </div>
        <div className="h-2.5 w-28 rounded bg-hover" />
      </div>
      <div className="space-y-3 rounded-md border border-line p-5">
        {SKELETON_LINES.map((w, i) => (w === "gap" ? <div key={i} className="h-2" /> : <div key={i} className={cn("h-3 rounded bg-hover", w)} />))}
      </div>
    </div>
  );
}

export function MessageView({
  summary,
  isLast,
  unsubscribeLink = true,
  onLook,
  onCollapse,
  onReady,
}: {
  summary: MessageSummary;
  isLast: boolean;
  /** Off where the page around it offers unsubscribing already. */
  unsubscribeLink?: boolean;
  /** Tells whether the message shows dark. */
  onLook?: (dark: boolean) => void;
  /** Folds the message back into its row; absent when it is the only one. */
  onCollapse?: () => void;
  /** Called once the message can be shown in one piece. */
  onReady?: (id: number) => void;
}) {
  const { t, i18n } = useTranslation();
  const accounts = useMail((s) => s.accounts);
  const [msg, setMsg] = useState<MessageDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A mail does not change once it is here, except that a newsletter can be unsubscribed from. One
  // that could not be loaded is tried again when the list refreshes, the connection may be back.
  const revision = useMail((s) => (error === null && !msg?.unsubscribe ? 0 : s.revision));
  const [allowed, setAllowed] = useState(false);
  const [bodyShown, setBodyShown] = useState(false);
  const autoLoad = useSettings((s) => s.autoLoadImages);
  const look = useLook(msg?.from?.email ?? summary.from?.email ?? "");
  const appDark = useTheme().dark;
  const inJunk = useMail((s) => s.folders.find((f) => f.id === summary.folderId)?.role === "junk");
  const remote = allowed || (autoLoad && !inJunk);
  // Plain text is laid out with the rest, HTML once its frame has measured the mail.
  const ready = error !== null || (msg !== null && (!msg.html || bodyShown));

  useEffect(() => {
    let alive = true;
    api
      .getMessage(summary.id)
      .then((m) => {
        if (!alive) return;
        setMsg(m);
        setError(null);
        // Never re-block images the user already allowed for this message.
        setAllowed((r) => r || m.remoteAllowed);
      })
      .catch((e) => alive && setError(String(e?.message ?? e)));
    return () => {
      alive = false;
    };
  }, [summary.id, revision]);

  useEffect(() => {
    if (ready) onReady?.(summary.id);
  }, [ready, onReady, summary.id]);

  if (error) return <div className="py-6 text-sm text-danger">{error}</div>;

  const recipients = msg?.to.map((a) => a.email).join(", ") ?? "";
  const ccRecipients = msg?.cc.map((a) => a.email).join(", ") ?? "";
  const hidden = msg && hiddenDelivery(msg, accounts);

  return (
    <div className="relative">
      {!ready && <Loading />}
      {msg && (
        // Laid out while hidden, so the header and the whole body appear together.
        <article className={cn("py-4", !ready && "invisible absolute inset-x-0")}>
          <header
            className={cn("mb-4 flex items-start gap-3", onCollapse && "-mx-2 cursor-pointer rounded-md px-2 py-1 hover:bg-hover/60")}
            onClick={(e) => {
              // Not when a button or link inside was meant, or text was selected.
              if (!onCollapse || (e.target as Element).closest("button, a") || window.getSelection()?.toString()) return;
              onCollapse();
            }}
          >
            <Avatar address={msg.from} />
            <div className="min-w-0 flex-1">
              <div className="flex items-baseline gap-2">
                <span className="truncate text-sm font-semibold">{displayName(msg.from) || t("list.unknownSender")}</span>
                {msg.from?.name && <span className="selectable truncate text-xs text-muted">{msg.from.email}</span>}
                {unsubscribeLink && <UnsubscribeLink msg={msg} />}
              </div>
              <div className="selectable truncate text-xs text-muted" title={recipients}>
                {t("reader.to", { list: recipients || t("list.noRecipient") })}
              </div>
              {ccRecipients && (
                <div className="selectable truncate text-xs text-muted" title={ccRecipients}>
                  {t("reader.cc", { list: ccRecipients })}
                </div>
              )}
              {hidden && (
                <div className="selectable truncate text-xs text-muted">{t("reader.hiddenDelivery", { address: hidden })}</div>
              )}
            </div>
            <span className="shrink-0 pt-0.5 text-xs text-muted">{fullDate(msg.date, i18n.language)}</span>
            {!isLast && (
              <IconButton label={t("action.reply")} className="-mt-1 size-7" onClick={() => reply("reply", msg)}>
                <Reply size={14} />
              </IconButton>
            )}
          </header>
          {msg.html && msg.hasRemoteContent && !remote && <RemoteBar msg={msg} onAllow={() => setAllowed(true)} />}
          {msg.html ? (
            <HtmlBody html={msg.html} allowRemote={remote} look={look} onLook={onLook} onReady={() => setBodyShown(true)} />
          ) : (
            <TextBody text={msg.text ?? ""} light={appDark && look === "light"} />
          )}
          <Attachments msg={msg} />
        </article>
      )}
    </div>
  );
}

function CollapsedMessage({ m, onOpen }: { m: MessageSummary; onOpen: () => void }) {
  const { i18n, t } = useTranslation();
  return (
    <button
      onClick={onOpen}
      className="-mx-2 flex w-[calc(100%+1rem)] items-center gap-3 border-b border-line px-2 py-2.5 text-left hover:bg-hover/60"
    >
      <span className="w-40 shrink-0 truncate text-[13px] font-medium">{displayName(m.from) || t("list.unknownSender")}</span>
      <span className="min-w-0 flex-1 truncate text-[13px] text-muted">{m.preview}</span>
      <span className="shrink-0 text-xs text-muted">{fullDate(m.date, i18n.language)}</span>
    </button>
  );
}

function MoveMenu({ summary }: { summary: MessageSummary }) {
  const { t } = useTranslation();
  const folders = useMail(
    useShallow((s) => s.folders.filter((f) => f.accountId === summary.accountId && f.id !== summary.folderId)),
  );
  // Opened with the mouse, the button stays out of focus. Focused after closing, it would open the
  // menu again on the arrow keys meant for the mail list. With the keyboard it gets the focus back.
  const byMouse = useRef(false);
  return (
    <Menu.Root>
      <Menu.Trigger
        asChild
        onPointerDown={() => {
          byMouse.current = true;
        }}
        onKeyDown={() => {
          byMouse.current = false;
        }}
      >
        <IconButton label={t("action.move")}>
          <FolderInput size={16} />
        </IconButton>
      </Menu.Trigger>
      <Menu.Portal>
        <Menu.Content
          align="end"
          sideOffset={4}
          onCloseAutoFocus={(e) => {
            if (byMouse.current) e.preventDefault();
          }}
          className="z-50 max-h-80 min-w-48 overflow-y-auto rounded-md border border-line bg-surface p-1 shadow-[0_2px_8px_rgba(0,0,0,0.1)]"
        >
          {folders.map((f) => (
            <Menu.Item
              key={f.id}
              onSelect={() => moveTo([summary], f.id)}
              style={{ paddingLeft: 8 + f.depth * 12 }}
              className="flex h-7 cursor-default items-center rounded pr-3 text-[13px] outline-none data-[highlighted]:bg-hover"
            >
              {folderLabel(f, t)}
            </Menu.Item>
          ))}
        </Menu.Content>
      </Menu.Portal>
    </Menu.Root>
  );
}

export function ReadingPane() {
  const { t } = useTranslation();
  const summary = useMail((s) => s.messages.find((m) => m.id === s.selectedId) ?? null);

  if (!summary) {
    return (
      <section className="flex h-full items-center justify-center bg-bg text-sm text-muted">
        <span className="flex items-center gap-2">
          <Mail size={16} />
          {t("reader.empty")}
        </span>
      </section>
    );
  }
  // A fresh conversation per selection, so nothing of the previous one shows while this one loads.
  return <Conversation key={summary.id} summary={summary} />;
}

function Conversation({ summary }: { summary: MessageSummary }) {
  const { t } = useTranslation();
  // With rows selected the keys act on those, not on the open mail these buttons are for.
  const picking = useMail((s) => s.picked.length > 0);
  const key = (k: string) => (picking ? undefined : k);
  const threads = useSettings((s) => s.threads);
  const autoLoad = useSettings((s) => s.autoLoadImages);
  // In the unread view a read message drops out of the list, so it is only marked once the user moves on.
  const markOnLeave = useMail((s) => s.view.kind === "unified" && s.view.which === "unread");
  const spam = spamAction(useMail((s) => s.folders.find((f) => f.id === summary.folderId)?.role));
  const [thread, setThread] = useState<MessageSummary[] | null>(null);
  const [expanded, setExpanded] = useState<Set<number>>(new Set());
  const [ready, setReady] = useState<Set<number>>(new Set());
  const [revealed, setRevealed] = useState(false);
  const appDark = useTheme().dark;
  // How each HTML mail turned out, plain text shows dark.
  const [showsDark, setShowsDark] = useState<Record<number, boolean>>({});
  const accounts = useMail((s) => s.accounts);
  const [showOlder, setShowOlder] = useState(false);
  const onReady = useCallback((id: number) => setReady((r) => (r.has(id) ? r : new Set(r).add(id))), []);
  // The subject and every opened message appear together. Once shown, a message opened later
  // or a reply that arrives fills in on its own instead of hiding everything again.
  const allReady = thread !== null && thread.every((m) => !expanded.has(m.id) || ready.has(m.id));
  const shown = revealed || allReady;
  useEffect(() => {
    if (allReady) setRevealed(true);
  }, [allReady]);
  // The closed messages load once the open one is there, not in its way.
  const [loadAhead, setLoadAhead] = useState(false);
  useEffect(() => {
    if (!revealed) return;
    const timer = setTimeout(() => setLoadAhead(true), 300);
    return () => clearTimeout(timer);
  }, [revealed]);

  const threadKey = `${summary.threadKey}:${summary.threadCount}`;
  useEffect(() => {
    let alive = true;
    const load = threads && summary.threadCount > 1 ? api.getThread(summary.id) : Promise.resolve([summary]);
    load
      .catch((e) => {
        reportError(e);
        return [summary];
      })
      .then((list) => {
        if (!alive) return;
        const msgs = list.length ? list : [summary];
        setThread(msgs);
        setExpanded(new Set([msgs[msgs.length - 1].id]));
      });
    return () => {
      alive = false;
    };
    // Reload on a changed conversation.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [threadKey, threads]);

  // Only a mail that was shown is read, closed ones of the conversation stay unread.
  const opened = useRef(new Map<number, MessageSummary>());
  const marked = useRef(new Set<number>());
  const leaving = useRef(markOnLeave);
  useEffect(() => {
    const showing = (thread ?? []).filter((m) => expanded.has(m.id));
    // Undoing opened this mail or is about to leave it: it stays as it is.
    const leave = () => {
      if (!showing.length || useMail.getState().leaveUnread !== summary.id) return false;
      for (const m of showing) marked.current.add(m.id);
      useMail.setState({ leaveUnread: null });
      return true;
    };
    if (leave()) return;
    for (const m of showing) if (!marked.current.has(m.id)) opened.current.set(m.id, m);
    if (leaving.current) return;
    const mark = () => {
      if (leave()) return;
      // Once per mail, so one marked unread again by hand or with Ctrl+Z stays unread.
      const fresh = showing.filter((m) => !marked.current.has(m.id));
      for (const m of fresh) marked.current.add(m.id);
      const restRead = (thread ?? []).every((x) => x.seen || marked.current.has(x.id));
      void markSeen(fresh, restRead ? summary.id : null);
    };
    // A click means this mail. The arrow keys pass over many on the way to it.
    if (!useMail.getState().byKey) return mark();
    const timer = setTimeout(mark, 400);
    return () => clearTimeout(timer);
  }, [thread, expanded, summary.id]);
  useEffect(
    () => () => {
      if (!leaving.current || useMail.getState().selectedId === summary.id) return;
      if (useMail.getState().leftByUndo === summary.id) return useMail.setState({ leftByUndo: null });
      void markSeen([...opened.current.values()]);
    },
    [summary.id],
  );

  const list = thread ?? [];
  const latest = list[list.length - 1] ?? summary;
  // The button for light and dark is about the other side: the latest mail that is not the user's.
  const own = new Set(accounts.flatMap((a) => [a.email, ...a.aliases.map((x) => x.email)]).map((e) => e.toLowerCase()));
  const target = [...list].reverse().find((m) => m.from && !own.has(m.from.email.toLowerCase())) ?? latest;
  const sender = target.from?.email.toLowerCase() ?? "";
  const senderLook = useSettings((s) => s.looks[sender]);
  const mailLook = useSettings((s) => s.mailLook);
  const look = useLook(sender);
  const setLook = useSettings((s) => s.setLook);
  const clearLook = useSettings((s) => s.clearLook);
  const dark = look ? look === "dark" : (showsDark[target.id] ?? true);
  // Older messages that are closed hide behind one row, up to the first open one.
  const firstShown = list.findIndex((m, i) => expanded.has(m.id) || i === list.length - 1);
  const hidden = showOlder ? 0 : firstShown;
  const toggle = (id: number) =>
    setExpanded((e) => {
      const next = new Set(e);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  return (
    <section className="flex h-full flex-col bg-bg">
      <div className="flex h-12 shrink-0 items-center gap-0.5 border-b border-line bg-surface px-2">
        <IconButton label={t("action.reply")} shortcut={key("R")} onClick={() => reply("reply", latest)}>
          <Reply size={16} />
        </IconButton>
        <IconButton label={t("action.replyAll")} shortcut={key("A")} onClick={() => reply("replyAll", latest)}>
          <ReplyAll size={16} />
        </IconButton>
        <IconButton label={t("action.forward")} shortcut={key("F")} onClick={() => reply("forward", latest)}>
          <Forward size={16} />
        </IconButton>
        <span className="mx-1.5 h-5 w-px bg-line" />
        <IconButton label={t("action.archive")} shortcut={key("E")} onClick={() => archive([summary])}>
          <Archive size={16} />
        </IconButton>
        <IconButton label={t("action.delete")} shortcut={key("#")} onClick={() => remove([summary])}>
          <Trash2 size={16} />
        </IconButton>
        <MoveMenu summary={summary} />
        {spam && (
          <IconButton label={t(`action.${spam}`)} onClick={() => markJunk([summary], spam === "spam")}>
            {spam === "spam" ? <ShieldAlert size={16} /> : <ShieldCheck size={16} />}
          </IconButton>
        )}
        <IconButton
          label={summary.flagged ? t("action.unstar") : t("action.star")}
          shortcut={key("S")}
          active={summary.flagged}
          onClick={() => toggleFlagged([summary])}
        >
          <Star size={16} className={cn(summary.flagged && "fill-accent")} />
        </IconButton>
        <IconButton label={summary.seen ? t("action.markUnread") : t("action.markRead")} shortcut={key("U")} onClick={() => toggleSeen([summary])}>
          <Mail size={16} />
        </IconButton>
        <IconButton
          label={t("action.exportPdf")}
          onClick={async () => {
            try {
              const name = (latest.subject || t("list.noSubject")).replace(/[\/:*?"<>|]+/g, " ").trim().slice(0, 80);
              const path = await pickSavePath(`${name}.pdf`, [{ name: "PDF", extensions: ["pdf"] }]);
              if (path) await api.exportPdf(latest.id, path, autoLoad);
            } catch (e) {
              reportError(e);
            }
          }}
        >
          <FileDown size={16} />
        </IconButton>
        <span className="flex-1" />
        {appDark && look && (
          <IconButton
            label={t("action.showAsSent")}
            // With a look for all mails in the settings, this sender needs "as sent" of its own.
            onClick={() => (mailLook === "asSent" && senderLook ? clearLook(sender) : setLook(sender, "asSent"))}
          >
            <RemoveFormatting size={16} />
          </IconButton>
        )}
        {appDark && (
          <IconButton
            label={dark ? t("action.showLight") : t("action.showDark")}
            onClick={() => setLook(sender, dark ? "light" : "dark")}
          >
            {dark ? <Sun size={16} /> : <Moon size={16} />}
          </IconButton>
        )}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="relative mx-auto max-w-[860px] px-6 pb-10">
          {!shown && <Loading subject />}
          {/* Laid out while hidden, so the iframes measure the mails at their real width. */}
          <div className={cn(!shown && "invisible absolute inset-x-6 top-0")}>
            <h1 className="selectable pt-5 text-lg font-semibold leading-snug">{summary.subject || t("list.noSubject")}</h1>
            {hidden > 0 && (
              <button
                onClick={() => setShowOlder(true)}
                className="relative my-2 flex w-full items-center justify-center py-2 text-xs font-medium text-muted hover:text-fg"
              >
                <span className="absolute inset-x-0 top-1/2 border-t border-line" />
                <span className="relative rounded-full border border-line bg-bg px-3 py-1">{t("reader.older", { count: hidden })}</span>
              </button>
            )}
            {list.map((m, i) => {
              const open = expanded.has(m.id);
              return (
                <div key={m.id}>
                  {i >= hidden && !open && <CollapsedMessage m={m} onOpen={() => toggle(m.id)} />}
                  {/* Closed messages load ahead at their real width, so opening one shows it at once. */}
                  <div
                    className={cn(
                      open ? i < list.length - 1 && "border-b border-line" : "invisible absolute inset-x-0 top-0 h-0 overflow-hidden",
                    )}
                  >
                    {(open || (loadAhead && i >= hidden)) && <MessageView
                      summary={m}
                      isLast={i === list.length - 1}
                      onLook={m.id === target.id ? (d) => setShowsDark((s) => ({ ...s, [m.id]: d })) : undefined}
                      onCollapse={list.length > 1 ? () => toggle(m.id) : undefined}
                      onReady={onReady}
                    />}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </section>
  );
}
