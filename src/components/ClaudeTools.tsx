import { useState } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/format";
import { Button, Dialog } from "./ui";

type Access = "read" | "drafts" | "delete" | "send";

/** The MCP tools in `src-tauri/src/mcp/tools.rs`, whose tests check this list against them. */
const TOOLS: { name: string; access: Access }[] = [
  { name: "list_accounts", access: "read" },
  { name: "list_folders", access: "read" },
  { name: "list_messages", access: "read" },
  { name: "search_messages", access: "read" },
  { name: "read_message", access: "read" },
  { name: "read_thread", access: "read" },
  { name: "get_attachment", access: "read" },
  { name: "list_drafts", access: "read" },
  { name: "read_draft", access: "read" },
  { name: "create_draft", access: "drafts" },
  { name: "update_draft", access: "drafts" },
  { name: "delete_draft", access: "delete" },
  { name: "send_mail", access: "send" },
];

const BADGE: Record<Access, string> = {
  read: "text-muted",
  drafts: "text-accent",
  delete: "text-danger",
  send: "text-danger",
};

/** A button that lists what Claude Code and Claude Desktop can do in redpanda. */
export function ClaudeTools() {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <div>
        <Button size="sm" onClick={() => setOpen(true)}>
          {t("claude.toolsButton")}
        </Button>
      </div>
      <Dialog open={open} onOpenChange={setOpen} title={t("claude.toolsTitle")} width={560} closeLabel={t("common.close")}>
        <div className="min-h-0 overflow-y-auto px-4 pb-4 pt-3">
          <p className="pb-2 text-[13px] text-muted">{t("claude.toolsIntro")}</p>
          <ul>
            {TOOLS.map(({ name, access }) => (
              <li key={name} className="flex items-start gap-3 border-b border-line py-2.5 last:border-b-0">
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline gap-2">
                    <span className="text-[13px] font-medium">{t(`claude.tools.${name}.title`)}</span>
                    <code className="selectable text-[11px] text-faint">{name}</code>
                  </div>
                  <p className="text-xs text-muted">{t(`claude.tools.${name}.text`)}</p>
                </div>
                <span
                  className={cn(
                    "mt-0.5 shrink-0 rounded border border-line px-1.5 py-0.5 text-[11px] font-medium",
                    BADGE[access],
                  )}
                >
                  {t(`claude.access.${access}`)}
                </span>
              </li>
            ))}
          </ul>
          <p className="pt-3 text-xs text-muted">{t("claude.toolsNote")}</p>
        </div>
      </Dialog>
    </>
  );
}
