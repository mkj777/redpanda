import * as Tooltip from "@radix-ui/react-tooltip";
import { Plus } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { Panel, PanelGroup, PanelResizeHandle } from "react-resizable-panels";
import { useTranslation } from "react-i18next";
import i18n, { resolveLanguage } from "@/i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, isTauri, listen } from "@/lib/ipc";
import { compose, composeMailto, errorText, installUpdate } from "@/lib/actions";
import { concerns, refresher } from "@/lib/refresh";
import { useDownloads } from "@/stores/downloads";
import { useMail } from "@/stores/mail";
import { useSettings } from "@/stores/settings";
import { useUi } from "@/stores/ui";
import { useShortcuts } from "@/hooks/useShortcuts";
import { DefaultMailPrompt } from "./components/DefaultMail";
import { MessageList } from "./components/MessageList";
import { ReadingPane } from "./components/ReadingPane";
import { Sidebar } from "./components/Sidebar";
import { SubscriptionPane } from "./components/Subscriptions";
import { TitleBar } from "./components/TitleBar";
import { Toasts } from "./components/Toasts";
import { Button } from "./components/ui";
import { UnsubscribeDialog } from "./components/Unsubscribe";

// Not needed for the first list, so they load when they are opened.
const AccountWizard = lazy(() => import("./components/AccountWizard").then((m) => ({ default: m.AccountWizard })));
const Composer = lazy(() => import("./components/Composer").then((m) => ({ default: m.Composer })));
const SettingsDialog = lazy(() => import("./components/SettingsDialog").then((m) => ({ default: m.SettingsDialog })));

const RAIL_PX = 52;

/** The dialogs. Each stays once it was open, so it can close the way it always did. */
function Dialogs() {
  const open = {
    composer: useUi((s) => s.composer !== null),
    wizard: useUi((s) => s.wizardOpen),
    settings: useUi((s) => s.settingsOpen),
  };
  const [used, setUsed] = useState(open);
  if ((open.composer && !used.composer) || (open.wizard && !used.wizard) || (open.settings && !used.settings)) {
    setUsed({
      composer: used.composer || open.composer,
      wizard: used.wizard || open.wizard,
      settings: used.settings || open.settings,
    });
  }
  return (
    <Suspense>
      {used.composer && <Composer />}
      {used.wizard && <AccountWizard />}
      {used.settings && <SettingsDialog />}
    </Suspense>
  );
}

function useTheme() {
  const theme = useSettings((s) => s.theme);
  useEffect(() => {
    // Mails ask the window for light or dark, so it follows the app's choice, not just Windows.
    if (isTauri) void getCurrentWindow().setTheme(theme === "system" ? null : theme).catch(() => {});
  }, [theme]);
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      const dark = theme === "dark" || (theme === "system" && media.matches);
      document.documentElement.classList.toggle("dark", dark);
    };
    apply();
    media.addEventListener("change", apply);
    return () => media.removeEventListener("change", apply);
  }, [theme]);
}

function useLanguage() {
  const language = useSettings((s) => s.language);
  useEffect(() => {
    const lng = resolveLanguage(language);
    void i18n.changeLanguage(lng).then(() => {
      const t = i18n.t;
      void api
        .setTrayTexts({
          open: t("tray.open"),
          compose: t("tray.compose"),
          sync: t("tray.sync"),
          claude: t("tray.claude"),
          quit: t("tray.quit"),
          // The backend fills in the number.
          unread: t("tray.unread", { n: "{{count}}" }),
          hintTitle: t("tray.hintTitle"),
          hintBody: t("tray.hintBody"),
        })
        .catch(() => undefined);
    });
    document.documentElement.lang = lng;
  }, [language]);
}

function useBackendEvents() {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const mail = useMail.getState();
    // In the notification area nobody sees the lists. They catch up when the window comes back.
    let away: boolean | undefined;
    // What the window says later is newer than this answer.
    if (isTauri) void getCurrentWindow().isVisible().then((visible) => (away ??= !visible), () => undefined);
    const refresh = refresher(
      (changes) => {
        const { view, folders } = useMail.getState();
        const list = changes.some((c) => concerns(c, view, folders));
        return Promise.all([mail.refreshFolders(), list && mail.refreshList()]);
      },
      () => document.hidden || away === true,
    );
    document.addEventListener("visibilitychange", refresh.resume);
    const subs = [
      listen("mail:changed", refresh.changed),
      listen("accounts:changed", () => void useMail.getState().refreshAccounts()),
      listen("sync:status", (s) => {
        useMail.getState().setAccountStatus(s.accountId, s.state, s.error);
      }),
      listen("action:failed", (f) => useUi.getState().toast(errorText(f.error), "error")),
      listen("ui:visible", (visible) => {
        away = !visible;
        refresh.resume();
      }),
      listen("ui:compose", () => compose()),
      listen("ui:mailto", (m) => composeMailto(m)),
      listen("update:available", (u) =>
        useUi.getState().toast(i18n.t("update.available", { version: u.version }), "info", {
          label: i18n.t("update.install"),
          run: () => void installUpdate(),
        }),
      ),
    ];
    // The download list, and again whenever redpanda comes back to the front, since files may
    // have been deleted in Explorer meanwhile.
    const downloads = () => void useDownloads.getState().refresh();
    downloads();
    window.addEventListener("focus", downloads);
    mail
      .refreshAll()
      .finally(() => setReady(true))
      // Accounts are known now, so a link redpanda was started with can become a draft.
      .then(() => api.takeMailto())
      .then((m) => m && composeMailto(m))
      .catch(() => undefined);
    return () => {
      refresh.stop();
      document.removeEventListener("visibilitychange", refresh.resume);
      window.removeEventListener("focus", downloads);
      subs.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, []);
  return ready;
}

function ResizeHandle() {
  return (
    <PanelResizeHandle className="relative z-10 w-px bg-line transition-colors duration-150 after:absolute after:inset-y-0 after:-left-1 after:-right-1 after:content-[''] hover:bg-accent data-[resize-handle-state=drag]:bg-accent" />
  );
}

function Start() {
  const { t } = useTranslation();
  const setWizardOpen = useUi((s) => s.setWizardOpen);
  return (
    <div className="flex h-full flex-col items-center justify-center gap-4 bg-bg">
      <img src="/icon.svg" alt="" className="size-14 rounded-xl" />
      <p className="text-sm text-muted">{t("start.text")}</p>
      <Button variant="primary" onClick={() => setWizardOpen(true)}>
        <Plus size={15} />
        {t("nav.addAccount")}
      </Button>
    </div>
  );
}

export default function App() {
  useTheme();
  useLanguage();
  useShortcuts();
  const ready = useBackendEvents();
  const hasAccounts = useMail((s) => s.accounts.length > 0);
  const subscriptions = useMail((s) => s.view.kind === "subscriptions");
  const [collapsed, setCollapsed] = useState(false);
  const [width, setWidth] = useState(window.innerWidth);

  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const railPercent = (RAIL_PX / width) * 100;
  const sidebarMin = Math.max(12, (190 / width) * 100);
  const listMin = Math.max(20, (280 / width) * 100);

  return (
    <Tooltip.Provider>
      <div className="flex h-full flex-col">
        <TitleBar />
        <main className="min-h-0 flex-1">
          {!ready ? null : hasAccounts ? (
            <PanelGroup direction="horizontal" autoSaveId="redpanda-layout" className="h-full">
              <Panel
                id="sidebar"
                order={1}
                defaultSize={Math.max(18, sidebarMin)}
                minSize={sidebarMin}
                maxSize={32}
                collapsible
                collapsedSize={railPercent}
                // Derived from the size so a collapsed layout restored from storage shows the rail too.
                onResize={(size) => setCollapsed(size <= railPercent + 0.5)}
                className="border-r-0"
              >
                <Sidebar collapsed={collapsed} />
              </Panel>
              <ResizeHandle />
              <Panel id="list" order={2} defaultSize={Math.max(30, listMin)} minSize={listMin}>
                <MessageList />
              </Panel>
              <ResizeHandle />
              <Panel id="reader" order={3} defaultSize={52} minSize={28}>
                {subscriptions ? <SubscriptionPane /> : <ReadingPane />}
              </Panel>
            </PanelGroup>
          ) : (
            <Start />
          )}
        </main>
      </div>
      {ready && hasAccounts && <DefaultMailPrompt />}
      <Dialogs />
      <UnsubscribeDialog />
      <Toasts />
    </Tooltip.Provider>
  );
}
