import { create } from "zustand";
import {
  api,
  type Account,
  type Draft,
  type Folder,
  type ListView,
  type MessageSummary,
  type Subscription,
  type SyncState,
  type UnifiedCounts,
  type View,
} from "@/lib/ipc";
import { keptScroll } from "@/lib/scrollMemory";
import { useSettings } from "./settings";

const PAGE = 100;

interface MailState {
  accounts: Account[];
  folders: Folder[];
  unified: UnifiedCounts;
  drafts: Draft[];
  view: View;
  /** The view to return to when the search box is cleared. */
  lastView: View;
  messages: MessageSummary[];
  hasMore: boolean;
  /** Older mail may still be on the server (folder views only). */
  serverHasOlder: boolean;
  loading: boolean;
  loadingOlder: boolean;
  /** A search is still waiting for the mail servers. */
  searchingServer: boolean;
  selectedId: number | null;
  /** Rows picked with Ctrl or Shift click, the open one only if it is among them. Empty while
   * just the open mail is selected. */
  picked: number[];
  /** Where a Shift click range starts, the open mail if null. */
  anchorId: number | null;
  /** Newsletter senders, in the subscriptions view. */
  subscriptions: Subscription[];
  /** The selected sender there, see `subscriptionKey`. */
  selectedSub: string | null;
  /** Bumped on every refresh so open readers can refetch. */
  revision: number;

  refreshAccounts: () => Promise<void>;
  refreshFolders: () => Promise<void>;
  refreshList: () => Promise<void>;
  refreshAll: () => Promise<void>;
  setAccountStatus: (accountId: string, state: SyncState, error: string | null) => void;
  setView: (view: View) => void;
  search: (query: string) => void;
  loadMore: () => Promise<void>;
  select: (id: number | null) => void;
  /** Ctrl click: adds the row to the selection or takes it out, without opening it. */
  togglePick: (id: number) => void;
  /** Shift click: picks the rows from the anchor to this one, with `add` besides those picked. */
  pickRange: (id: number, add: boolean) => void;
  clearPicked: () => void;
  selectSub: (key: string | null) => void;
  selectRelative: (delta: number) => void;
  /** Removes rows from the list right away and moves the selection on. */
  dropFromList: (ids: number[]) => void;
}

/** As many rows as the backend hands out in one call. */
const MAX_PAGE = 500;

/** The first `count` rows of a view, however many calls that takes. */
async function listRows(view: ListView, count: number, threads: boolean) {
  let page = await api.listMessages(view, 0, Math.min(count, MAX_PAGE), threads);
  while (page.hasMore && page.items.length > 0 && page.items.length < count) {
    const next = await api.listMessages(view, page.items.length, Math.min(count - page.items.length, MAX_PAGE), threads);
    if (!next.items.length) break;
    page = { items: [...page.items, ...next.items], hasMore: next.hasMore };
  }
  return page;
}

const emptyCounts: UnifiedCounts = { inboxUnread: 0, unread: 0, starred: 0, drafts: 0 };

function sameView(a: View, b: View) {
  return JSON.stringify(a) === JSON.stringify(b);
}

let listToken = 0;
let serverToken = 0;
let serverSearch: ReturnType<typeof setTimeout> | undefined;
/** How long typing has to pause before the servers are asked. */
const SERVER_SEARCH_DELAY = 400;

export function subscriptionKey(s: Pick<Subscription, "accountId" | "sender">) {
  return `${s.accountId}:${s.sender.email.toLowerCase()}`;
}

export const useMail = create<MailState>()((set, get) => ({
  accounts: [],
  folders: [],
  unified: emptyCounts,
  drafts: [],
  view: { kind: "unified", which: "inbox" },
  lastView: { kind: "unified", which: "inbox" },
  messages: [],
  hasMore: false,
  serverHasOlder: true,
  loading: false,
  loadingOlder: false,
  searchingServer: false,
  selectedId: null,
  picked: [],
  anchorId: null,
  subscriptions: [],
  selectedSub: null,
  revision: 0,

  refreshAccounts: async () => {
    set({ accounts: await api.listAccounts() });
  },

  refreshFolders: async () => {
    const { folders, unified } = await api.listFolders(useSettings.getState().threads);
    set({ folders, unified });
  },

  refreshList: async () => {
    const { view, messages } = get();
    const token = ++listToken;
    if (view.kind === "drafts") {
      const drafts = await api.listDrafts();
      if (token === listToken) set({ drafts, loading: false });
      return;
    }
    if (view.kind === "subscriptions") {
      const subscriptions = await api.listSubscriptions();
      if (token !== listToken) return;
      const { selectedSub } = get();
      set((s) => ({
        subscriptions,
        loading: false,
        selectedSub: subscriptions.some((x) => subscriptionKey(x) === selectedSub) ? selectedSub : null,
        revision: s.revision + 1,
      }));
      return;
    }
    const threads = useSettings.getState().threads && view.kind !== "search";
    // Coming back to a view, load as many rows as were there, to scroll as far down again.
    const limit = Math.max(PAGE, messages.length || (keptScroll(view)?.rows ?? 0));
    const page = await listRows(view, limit, threads);
    if (token !== listToken) return;
    // More rows were loaded meanwhile: fetch again with them, or they and their selection go.
    if (get().messages.length > limit) return get().refreshList();
    const { selectedId, picked, anchorId } = get();
    const listed = (id: number) => page.items.some((m) => m.id === id);
    // A selected row may now be represented by a newer message of the same thread.
    const follow = (id: number | null) => {
      if (id == null || listed(id)) return id;
      const old = messages.find((m) => m.id === id);
      const sameThread = old && page.items.find((m) => m.threadKey === old.threadKey && m.accountId === old.accountId);
      return sameThread ? sameThread.id : null;
    };
    // Without threads every mail has its own row, so a picked one that is gone must not bring
    // in another that was never picked.
    const followPick = (id: number | null) => (threads ? follow(id) : id != null && listed(id) ? id : null);
    set((s) => ({
      messages: page.items,
      hasMore: page.hasMore,
      loading: false,
      selectedId: follow(selectedId),
      picked: [...new Set(picked.map(followPick).filter((id) => id != null))],
      anchorId: followPick(anchorId),
      revision: s.revision + 1,
    }));
  },

  refreshAll: async () => {
    await Promise.all([get().refreshAccounts(), get().refreshFolders(), get().refreshList()]);
  },

  setAccountStatus: (accountId, state, error) => {
    set({
      accounts: get().accounts.map((a) => (a.id === accountId ? { ...a, status: state, statusError: error } : a)),
    });
  },

  setView: (view) => {
    if (sameView(view, get().view)) return;
    set({
      view,
      lastView: view.kind === "search" ? get().lastView : view,
      messages: [],
      hasMore: false,
      serverHasOlder: true,
      loading: true,
      selectedId: null,
      picked: [],
      anchorId: null,
      selectedSub: null,
    });
    if (view.kind === "folder") void api.openFolder(view.folderId);
    // Views over one folder role refresh those folders in every account.
    if (view.kind === "unified" && (view.which === "sent" || view.which === "junk" || view.which === "trash")) {
      for (const f of get().folders) if (f.role === view.which) void api.openFolder(f.id);
    }
    void get().refreshList();
  },

  search: (query) => {
    const q = query.trim();
    const current = get().view;
    // The same search again (a space typed at the end): keep the one already under way.
    if (q && current.kind === "search" && current.query === q) return;
    clearTimeout(serverSearch);
    if (!q) {
      serverToken++;
      set({ searchingServer: false });
      if (current.kind === "search") get().setView(get().lastView);
      return;
    }
    get().setView({ kind: "search", query: q });
    // The servers also know mail whose text is not loaded yet. Their hits join the list once
    // they answer; asked only after typing pauses, since every account gets a request.
    const token = ++serverToken;
    set({ searchingServer: true });
    serverSearch = setTimeout(async () => {
      await api.searchServer(q).catch(() => undefined);
      if (token !== serverToken) return;
      set({ searchingServer: false });
      const view = get().view;
      if (view.kind === "search" && view.query === q) void get().refreshList();
    }, SERVER_SEARCH_DELAY);
  },

  loadMore: async () => {
    const { view, messages, hasMore, loadingOlder, serverHasOlder } = get();
    if (view.kind === "drafts" || view.kind === "subscriptions" || loadingOlder) return;
    if (hasMore) {
      const threads = useSettings.getState().threads && view.kind !== "search";
      const page = await api.listMessages(view, messages.length, PAGE, threads);
      const known = new Set(get().messages.map((m) => m.id));
      set({ messages: [...get().messages, ...page.items.filter((m) => !known.has(m.id))], hasMore: page.hasMore });
      return;
    }
    if (view.kind === "folder" && serverHasOlder) {
      set({ loadingOlder: true });
      try {
        const more = await api.loadOlder(view.folderId);
        set({ serverHasOlder: more });
        await get().refreshList();
      } finally {
        set({ loadingOlder: false });
      }
    }
  },

  select: (selectedId) => set({ selectedId, picked: [], anchorId: null }),

  togglePick: (id) => {
    const { picked, selectedId } = get();
    const base = picked.length ? picked : selectedId != null ? [selectedId] : [];
    const next = base.includes(id) ? base.filter((x) => x !== id) : [...base, id];
    // Taking out the last one closes the open mail, which would count as selected otherwise.
    set({ picked: next, anchorId: id, selectedId: next.length ? selectedId : null });
  },

  pickRange: (id, add) => {
    const { messages, picked, selectedId, anchorId } = get();
    const from = anchorId ?? selectedId ?? id;
    const a = messages.findIndex((m) => m.id === from);
    const b = messages.findIndex((m) => m.id === id);
    if (b < 0) return;
    const start = a < 0 ? b : a;
    const range = messages.slice(Math.min(start, b), Math.max(start, b) + 1).map((m) => m.id);
    const base = !add ? [] : picked.length ? picked : selectedId != null ? [selectedId] : [];
    set({ picked: [...new Set([...base, ...range])], anchorId: messages[start].id });
  },

  clearPicked: () => set({ picked: [], anchorId: null }),

  selectSub: (selectedSub) => set({ selectedSub }),

  selectRelative: (delta) => {
    const { messages, selectedId } = get();
    if (!messages.length) return;
    const i = messages.findIndex((m) => m.id === selectedId);
    const next = i < 0 ? 0 : Math.min(messages.length - 1, Math.max(0, i + delta));
    set({ selectedId: messages[next].id, picked: [], anchorId: null });
  },

  dropFromList: (ids) => {
    const { messages, selectedId, picked, anchorId } = get();
    const drop = new Set(ids);
    const remaining = messages.filter((m) => !drop.has(m.id));
    let nextSelected = selectedId;
    if (selectedId != null && drop.has(selectedId)) {
      const i = messages.findIndex((m) => m.id === selectedId);
      const after = messages.slice(i + 1).find((m) => !drop.has(m.id));
      const before = messages.slice(0, i).reverse().find((m) => !drop.has(m.id));
      nextSelected = (after ?? before)?.id ?? null;
    }
    set({
      messages: remaining,
      selectedId: nextSelected,
      picked: picked.filter((id) => !drop.has(id)),
      anchorId: anchorId != null && drop.has(anchorId) ? null : anchorId,
    });
  },
}));

export function accountById(id: string) {
  return useMail.getState().accounts.find((a) => a.id === id);
}
