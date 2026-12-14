import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, type MessageSummary } from "@/lib/ipc";
import { subscriptionKey, useMail } from "./mail";

const msg = (id: number): MessageSummary => ({
  id,
  accountId: "a",
  folderId: 1,
  threadKey: `t${id}`,
  from: null,
  to: [],
  subject: `S${id}`,
  date: 1000 - id,
  seen: false,
  flagged: false,
  answered: false,
  hasAttachments: false,
  preview: "",
  threadCount: 1,
});

describe("mail store", () => {
  beforeEach(() => {
    useMail.setState({ messages: [1, 2, 3, 4].map(msg), selectedId: 2, picked: [], anchorId: null });
  });

  it("moves the selection to the next message when the selected one is removed", () => {
    useMail.getState().dropFromList([2]);
    expect(useMail.getState().messages.map((m) => m.id)).toEqual([1, 3, 4]);
    expect(useMail.getState().selectedId).toBe(3);
  });

  it("falls back to the previous message at the end of the list", () => {
    useMail.setState({ selectedId: 4 });
    useMail.getState().dropFromList([4, 3]);
    expect(useMail.getState().selectedId).toBe(2);
  });

  it("picks single rows with Ctrl and ranges with Shift without opening them", () => {
    const s = useMail.getState();
    s.togglePick(4);
    expect(useMail.getState().picked).toEqual([2, 4]);
    s.togglePick(2);
    expect(useMail.getState().picked).toEqual([4]);
    s.togglePick(1);
    s.pickRange(3, false);
    expect(useMail.getState().picked).toEqual([1, 2, 3]);
    s.pickRange(2, false);
    expect(useMail.getState().picked).toEqual([1, 2]);
    s.togglePick(4);
    s.pickRange(3, true);
    expect(useMail.getState().picked).toEqual([1, 2, 4, 3]);
    expect(useMail.getState().selectedId).toBe(2);
    s.select(3);
    expect(useMail.getState().picked).toEqual([]);
  });

  it("starts a Shift range at the open mail and forgets removed rows", () => {
    useMail.getState().pickRange(4, false);
    expect(useMail.getState().picked).toEqual([2, 3, 4]);
    useMail.getState().dropFromList([3]);
    expect(useMail.getState().picked).toEqual([2, 4]);
  });

  it("starts a Shift range at the open mail once the anchor row is removed", () => {
    useMail.getState().togglePick(3);
    useMail.getState().dropFromList([3]);
    useMail.getState().pickRange(4, false);
    expect(useMail.getState().picked).toEqual([2, 4]);
  });

  it("does not pick another mail of the thread for a removed one where each mail has a row", async () => {
    const sibling = { ...msg(5), threadKey: "t3" };
    const list = vi.spyOn(api, "listMessages").mockResolvedValue({ items: [msg(2), sibling], hasMore: false });
    useMail.setState({ view: { kind: "search", query: "x" }, picked: [2, 3], anchorId: 3 });
    await useMail.getState().refreshList();
    expect(useMail.getState().picked).toEqual([2]);
    expect(useMail.getState().anchorId).toBeNull();
    list.mockRestore();
    useMail.setState({ view: { kind: "unified", which: "inbox" } });
  });

  it("closes the open mail when Ctrl takes out the last selected row", () => {
    useMail.getState().togglePick(4);
    useMail.getState().togglePick(2);
    expect(useMail.getState().selectedId).toBe(2);
    useMail.getState().togglePick(4);
    expect(useMail.getState().picked).toEqual([]);
    expect(useMail.getState().selectedId).toBeNull();
  });

  it("keeps rows loaded and picked while a refresh is under way", async () => {
    const rows = [1, 2, 3, 4, 5, 6].map(msg);
    const list = vi
      .spyOn(api, "listMessages")
      .mockImplementation(async (_view, offset, limit) => ({
        items: rows.slice(offset, offset + limit),
        hasMore: offset + limit < rows.length,
      }));
    useMail.setState({ view: { kind: "unified", which: "inbox" }, messages: rows.slice(0, 4), picked: [2] });
    // The refresh asks for the first page, then five more rows arrive and one of them is picked.
    list.mockImplementationOnce(async () => {
      useMail.setState({ messages: [...rows.slice(0, 4), ...Array.from({ length: 100 }, (_, i) => msg(i + 5))] });
      useMail.setState({ picked: [2, 6] });
      return { items: rows.slice(0, 4), hasMore: true };
    });
    await useMail.getState().refreshList();
    expect(useMail.getState().picked).toEqual([2, 6]);
    expect(useMail.getState().messages.map((m) => m.id)).toEqual([1, 2, 3, 4, 5, 6]);
    list.mockRestore();
  });

  it("refreshes a list longer than one backend page without cutting it", async () => {
    const rows = Array.from({ length: 1200 }, (_, i) => msg(i + 1));
    const list = vi
      .spyOn(api, "listMessages")
      .mockImplementation(async (_view, offset, limit) => ({
        items: rows.slice(offset, offset + Math.min(limit, 500)),
        hasMore: offset + Math.min(limit, 500) < rows.length,
      }));
    useMail.setState({ view: { kind: "unified", which: "inbox" }, messages: rows.slice(0, 1100), picked: [1050] });
    await useMail.getState().refreshList();
    expect(useMail.getState().messages).toHaveLength(1100);
    expect(useMail.getState().picked).toEqual([1050]);
    list.mockRestore();
  });

  it("keyboard navigation stays within bounds", () => {
    const s = useMail.getState();
    s.selectRelative(1);
    expect(useMail.getState().selectedId).toBe(3);
    s.selectRelative(10);
    expect(useMail.getState().selectedId).toBe(4);
    s.selectRelative(-10);
    expect(useMail.getState().selectedId).toBe(1);
  });
});

describe("subscriptions view", () => {
  it("lists senders, keeps the selection across refreshes and drops it on another view", async () => {
    useMail.setState({ view: { kind: "unified", which: "inbox" }, messages: [], selectedId: null, selectedSub: null });
    useMail.getState().setView({ kind: "subscriptions" });
    await vi.waitFor(() => expect(useMail.getState().subscriptions.length).toBeGreaterThan(0), { timeout: 3000 });
    const subs = useMail.getState().subscriptions;
    // The quiet ones at the end, the unsubscribed one that still sends among the active.
    expect(subs[subs.length - 1].active).toBe(false);
    expect(subs.find((s) => s.unsubscribedAt != null)?.active).toBe(true);
    expect(subs.some((s) => s.sender.email === "deals@gewinn.example")).toBe(false);

    const key = subscriptionKey(subs[0]);
    useMail.getState().selectSub(key);
    await useMail.getState().refreshList();
    expect(useMail.getState().selectedSub).toBe(key);

    useMail.getState().setView({ kind: "unified", which: "inbox" });
    expect(useMail.getState().selectedSub).toBeNull();
  });
});
