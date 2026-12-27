import * as Ctx from "@radix-ui/react-context-menu";
import {
  Archive,
  ChevronRight,
  FolderInput,
  Forward,
  Mail,
  MailOpen,
  Reply,
  ReplyAll,
  ShieldAlert,
  ShieldCheck,
  Star,
  Trash2,
} from "lucide-react";
import { useState, type ReactNode, type SyntheticEvent } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";
import type { MessageSummary } from "@/lib/ipc";
import { cn } from "@/lib/format";
import { archive, markJunk, moveTo, remove, reply, setFlagged, setSeen, spamAction } from "@/lib/actions";
import { useMail } from "@/stores/mail";
import { folderLabel } from "./Sidebar";

const panel = "z-50 min-w-52 rounded-md border border-line bg-surface p-1 shadow-[0_2px_8px_rgba(0,0,0,0.1)]";
const row =
  "flex h-7 cursor-default select-none items-center gap-2.5 rounded px-2 text-[13px] outline-none data-[highlighted]:bg-hover";

function Item({ icon, label, onSelect }: { icon: ReactNode; label: string; onSelect: () => void }) {
  return (
    <Ctx.Item onSelect={onSelect} className={row}>
      <span className="flex w-4 justify-center text-muted">{icon}</span>
      {label}
    </Ctx.Item>
  );
}

function Separator() {
  return <Ctx.Separator className="-mx-1 my-1 h-px bg-line" />;
}

/** Folders belong to one account, so mails of several accounts cannot be moved together. */
function MoveSub({ msgs }: { msgs: MessageSummary[] }) {
  const { t } = useTranslation();
  const folders = useMail(
    useShallow((s) =>
      msgs.every((m) => m.accountId === msgs[0].accountId)
        ? s.folders.filter((f) => f.accountId === msgs[0].accountId && msgs.some((m) => m.folderId !== f.id))
        : [],
    ),
  );
  if (!folders.length) return null;
  return (
    <Ctx.Sub>
      <Ctx.SubTrigger className={cn(row, "data-[state=open]:bg-hover")}>
        <span className="flex w-4 justify-center text-muted">
          <FolderInput size={14} />
        </span>
        <span className="flex-1">{t("action.moveTo")}</span>
        <ChevronRight size={14} className="text-muted" />
      </Ctx.SubTrigger>
      <Ctx.Portal>
        <Ctx.SubContent sideOffset={4} collisionPadding={8} className={cn(panel, "max-h-80 overflow-y-auto")}>
          {folders.map((f) => (
            <Ctx.Item
              key={f.id}
              onSelect={() => moveTo(msgs, f.id)}
              style={{ paddingLeft: 8 + f.depth * 12 }}
              className={cn(row, "pr-3")}
            >
              {folderLabel(f, t)}
            </Ctx.Item>
          ))}
        </Ctx.SubContent>
      </Ctx.Portal>
    </Ctx.Sub>
  );
}

/** What an action on this row applies to: every selected mail if it is one of several, else
 * the row alone. */
export function rowTargets(m: MessageSummary, s = useMail.getState()) {
  if (s.picked.length < 2 || !s.picked.includes(m.id)) return [m];
  const picked = new Set(s.picked);
  return s.messages.filter((x) => picked.has(x.id));
}

export function useRowTargets(m: MessageSummary) {
  return useMail(useShallow((s) => rowTargets(m, s)));
}

/** The right-click menu of the messages in the list around it, one for all of them. It acts on the
 * message clicked, which need not be the one that is open, or on all selected ones if it is one of
 * several. `onRow` hears which row it is open for. */
export function MessageContextMenu({ onRow, children }: { onRow: (id: number | null) => void; children: ReactNode }) {
  // Counts the clicks, so a menu that is open already opens anew at the next one.
  const [at, setAt] = useState<{ id: number; click: number } | null>(null);
  const m = useMail((s) => s.messages.find((x) => x.id === at?.id));
  const pick = (e: SyntheticEvent) => {
    const row = (e.target as Element).closest<HTMLElement>("[data-id]");
    // Between and below the rows there is no menu.
    if (!row) return e.preventDefault();
    const id = Number(row.dataset.id);
    setAt((now) => ({ id, click: (now?.click ?? 0) + 1 }));
    onRow(id);
    // A right click outside the selection is about that row alone, so the selection goes.
    if (!useMail.getState().picked.includes(id)) useMail.getState().clearPicked();
  };
  return (
    // Not modal, so a right-click on another message opens its menu straight away.
    <Ctx.Root modal={false} onOpenChange={(open) => !open && onRow(null)}>
      <Ctx.Trigger asChild onContextMenu={pick}>
        {children}
      </Ctx.Trigger>
      <Ctx.Portal>
        <Ctx.Content key={at?.click} collisionPadding={8} className={panel}>
          {m && <MenuItems m={m} />}
        </Ctx.Content>
      </Ctx.Portal>
    </Ctx.Root>
  );
}

function MenuItems({ m }: { m: MessageSummary }) {
  const { t } = useTranslation();
  const msgs = useRowTargets(m);
  // The one spam action all of them offer, if they agree.
  const spam = useMail((s) => {
    const actions = new Set(msgs.map((x) => spamAction(s.folders.find((f) => f.id === x.folderId)?.role)));
    return actions.size === 1 ? [...actions][0] : null;
  });
  return (
    <>
          {msgs.length === 1 && (
            <>
              <Item icon={<Reply size={14} />} label={t("action.reply")} onSelect={() => reply("reply", m)} />
              <Item icon={<ReplyAll size={14} />} label={t("action.replyAll")} onSelect={() => reply("replyAll", m)} />
              <Item icon={<Forward size={14} />} label={t("action.forward")} onSelect={() => reply("forward", m)} />
              <Separator />
            </>
          )}
          {/* Both directions where the selection is mixed. */}
          {msgs.some((x) => !x.seen) && (
            <Item icon={<MailOpen size={14} />} label={t("action.markRead")} onSelect={() => setSeen(msgs, true)} />
          )}
          {msgs.some((x) => x.seen) && (
            <Item icon={<Mail size={14} />} label={t("action.markUnread")} onSelect={() => setSeen(msgs, false)} />
          )}
          {msgs.some((x) => !x.flagged) && (
            <Item icon={<Star size={14} />} label={t("action.star")} onSelect={() => setFlagged(msgs, true)} />
          )}
          {msgs.some((x) => x.flagged) && (
            <Item
              icon={<Star size={14} className="fill-current" />}
              label={t("action.unstar")}
              onSelect={() => setFlagged(msgs, false)}
            />
          )}
          <Separator />
          <Item icon={<Archive size={14} />} label={t("action.archive")} onSelect={() => archive(msgs)} />
          <MoveSub msgs={msgs} />
          {spam && (
            <Item
              icon={spam === "spam" ? <ShieldAlert size={14} /> : <ShieldCheck size={14} />}
              label={t(`action.${spam}`)}
              onSelect={() => markJunk(msgs, spam === "spam")}
            />
          )}
          <Item icon={<Trash2 size={14} />} label={t("action.delete")} onSelect={() => remove(msgs)} />
    </>
  );
}
