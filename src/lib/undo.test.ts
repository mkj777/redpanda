import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { archive, markSeen, moveTo, remove, setFlagged, setSeen } from "./actions";
import { api, type MessageSummary, type Undone } from "./ipc";
import { clearSteps, isUndoKey, undoLast } from "./undo";
import { useMail } from "@/stores/mail";
import { useUi } from "@/stores/ui";

const msg = (id: number, seen = true): MessageSummary => ({
  id,
  accountId: "a",
  folderId: 1,
  threadKey: `t${id}`,
  from: null,
  to: [],
  subject: `S${id}`,
  date: 1000 - id,
  seen,
  flagged: false,
  answered: false,
  hasAttachments: false,
  preview: "",
  threadCount: 1,
});

/** A backend that keeps the rows and can take its actions back. */
function backend(rows: MessageSummary[]) {
  let stored = structuredClone(rows);
  const undone: number[] = [];
  const before = new Map<number, MessageSummary[]>();
  /** Ids that another mail got in the meantime. */
  const renamed = new Map<number, number>();
  let last = 0;
  const act = async (ids: number[], change: (rows: MessageSummary[]) => MessageSummary[]) => {
    const was = structuredClone(stored);
    stored = change(stored);
    if (JSON.stringify(was) === JSON.stringify(stored)) return null;
    before.set(
      ++last,
      was.filter((m) => ids.includes(m.id)),
    );
    return last;
  };
  const without = (ids: number[]) => act(ids, (r) => r.filter((m) => !ids.includes(m.id)));
  vi.spyOn(api, "listMessages").mockImplementation(async () => ({ items: structuredClone(stored), hasMore: false }));
  vi.spyOn(api, "setFlags").mockImplementation((ids, flag, value) =>
    act(ids, (r) => r.map((m) => (ids.includes(m.id) ? { ...m, [flag]: value } : m))),
  );
  vi.spyOn(api, "deleteMessages").mockImplementation(without);
  vi.spyOn(api, "archiveMessages").mockImplementation(without);
  vi.spyOn(api, "moveMessages").mockImplementation(without);
  vi.spyOn(api, "undo").mockImplementation(async (action): Promise<Undone> => {
    undone.push(action);
    const was = before.get(action) ?? [];
    before.delete(action);
    const moved = was.filter((m) => !stored.some((x) => x.id === m.id));
    const ids = moved.map((m): [number, number] => [m.id, renamed.get(m.id) ?? m.id]);
    const back = was.map((m) => ({ ...m, id: renamed.get(m.id) ?? m.id }));
    stored = [...stored.filter((m) => !was.some((x) => x.id === m.id)), ...back].sort((a, b) => b.date - a.date);
    return { mails: was.length, ids };
  });
  return { undone, renamed, rows: () => stored };
}

const rows = () => useMail.getState().messages;
const ids = () => rows().map((m) => m.id);
const seen = () => rows().map((m) => m.seen);
const toasts = () => useUi.getState().toasts;

describe("undo", () => {
  const start = (list: MessageSummary[], selectedId: number | null = null) => {
    useMail.setState({
      view: { kind: "unified", which: "inbox" },
      messages: structuredClone(list),
      selectedId,
      picked: [],
      anchorId: null,
      byKey: false,
    });
    return backend(list);
  };
  beforeEach(() => {
    clearSteps();
    useUi.setState({ toasts: [] });
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("leaves mails of a mixed selection as each was", async () => {
    start([msg(1, false), msg(2, true), msg(3, false)]);
    await setSeen(rows(), true);
    expect(seen()).toEqual([true, true, true]);
    await undoLast();
    expect(seen()).toEqual([false, true, false]);
  });

  it("goes further back with every press, and then does nothing", async () => {
    const b = start([msg(1), msg(2), msg(3)]);
    await setFlagged([rows()[0]], true);
    await remove([rows()[1]]);
    await setSeen([rows()[0]], false);
    expect(ids()).toEqual([1, 3]);
    await undoLast();
    expect(seen()).toEqual([true, true]);
    await undoLast();
    expect(ids()).toEqual([1, 2, 3]);
    expect(rows()[0].flagged).toBe(true);
    await undoLast();
    expect(rows()[0].flagged).toBe(false);
    expect(b.undone).toEqual([3, 2, 1]);
    await undoLast();
    expect(b.undone).toEqual([3, 2, 1]);
  });

  it("can be pressed quickly several times", async () => {
    start([msg(1, false), msg(2), msg(3)]);
    useMail.setState({ picked: [1, 2], anchorId: 1 });
    const picked = rows().slice(0, 2);
    await setSeen(picked, true);
    await setFlagged(picked, true);
    await remove(picked);
    await Promise.all([undoLast(), undoLast(), undoLast()]);
    expect(rows().map((m) => [m.id, m.seen, m.flagged])).toEqual([
      [1, false, false],
      [2, true, false],
      [3, true, false],
    ]);
    expect(useMail.getState().picked).toEqual([1, 2]);
    // Only the last one is announced.
    expect(toasts()).toHaveLength(1);
  });

  it("waits for an action that is still being saved", async () => {
    start([msg(1), msg(2)]);
    const removing = remove([rows()[0]]);
    const undoing = undoLast();
    expect(ids()).toEqual([2]);
    await Promise.all([removing, undoing]);
    expect(ids()).toEqual([1, 2]);
    // The toast that offered it is not left behind.
    expect(toasts().some((t) => t.action)).toBe(false);
  });

  it("brings back what was open, also when it has another id now", async () => {
    const b = start([msg(1), msg(2), msg(3)], 2);
    await archive([rows()[1]]);
    expect(useMail.getState().selectedId).toBe(3);
    b.renamed.set(2, 9);
    await undoLast();
    expect(ids()).toEqual([1, 9, 3]);
    expect(useMail.getState().selectedId).toBe(9);
  });

  it("leaves a mail unread that it opens again", async () => {
    start([msg(1), msg(2, false), msg(3)], 2);
    await archive([rows()[1]]);
    await undoLast();
    expect(ids()).toEqual([1, 2, 3]);
    expect(useMail.getState()).toMatchObject({ selectedId: 2, leaveUnread: 2 });
    useMail.getState().select(1);
    expect(useMail.getState().leaveUnread).toBeNull();
  });

  it("selects several mails again", async () => {
    start([msg(1, false), msg(2), msg(3)], 3);
    useMail.setState({ picked: [1, 2], anchorId: 1 });
    await remove(rows().slice(0, 2));
    expect(useMail.getState().picked).toEqual([]);
    await undoLast();
    expect(useMail.getState()).toMatchObject({ picked: [1, 2], anchorId: 1, selectedId: 3 });
  });

  it("takes the mail that opened by itself along with the one that was moved away", async () => {
    start([msg(1), msg(2, false), msg(3, false)], 1);
    await remove([rows()[0]]);
    // The next one opens and counts as read.
    await markSeen([rows()[0]], 2);
    expect(seen()).toEqual([true, false]);
    await undoLast();
    expect(ids()).toEqual([1, 2, 3]);
    expect(seen()).toEqual([true, false, false]);
    expect(useMail.getState().selectedId).toBe(1);
  });

  it("takes a mail back that was marked as read by opening it", async () => {
    start([msg(1, false), msg(2)], 1);
    await markSeen([rows()[0]], 1);
    expect(seen()).toEqual([true, true]);
    await undoLast();
    expect(seen()).toEqual([false, true]);
  });

  it("offers nothing for what cannot be taken back", async () => {
    const b = start([msg(1), msg(2)]);
    await setFlagged([rows()[1]], true);
    // Deleted for good, from the trash.
    vi.mocked(api.deleteMessages).mockResolvedValueOnce(null);
    await remove([rows()[0]]);
    expect(toasts().map((t) => t.action)).toEqual([undefined]);
    await undoLast();
    expect(b.undone).toEqual([1]);
    expect(rows().find((m) => m.id === 2)?.flagged).toBe(false);
  });

  it("offers a button that takes back its own action", async () => {
    const b = start([msg(1), msg(2), msg(3)]);
    await moveTo([rows()[0]], 7);
    await setFlagged([rows()[0]], true);
    toasts()[0].action!.run();
    await vi.waitFor(() => expect(ids()).toEqual([1, 2, 3]));
    expect(b.undone).toEqual([1]);
    expect(rows()[1].flagged).toBe(true);
    await undoLast();
    expect(rows()[1].flagged).toBe(false);
  });

  it("says so when the mail is gone", async () => {
    start([msg(1), msg(2)]);
    await setFlagged([rows()[0]], true);
    vi.mocked(api.undo).mockResolvedValueOnce({ mails: 0, ids: [] });
    await undoLast();
    expect(toasts()).toHaveLength(1);
  });

  it("forgets an action that failed", async () => {
    const b = start([msg(1), msg(2)]);
    vi.mocked(api.deleteMessages).mockRejectedValueOnce({ code: "db", message: "no" });
    await remove([rows()[0]]);
    expect(ids()).toEqual([1, 2]);
    await undoLast();
    expect(b.undone).toEqual([]);
  });

  it("is Ctrl+Z and nothing else", () => {
    const key = (init: KeyboardEventInit) => isUndoKey(init as KeyboardEvent);
    const none = { ctrlKey: false, metaKey: false, altKey: false, shiftKey: false };
    expect(key({ ...none, key: "z", ctrlKey: true })).toBe(true);
    expect(key({ ...none, key: "Z", ctrlKey: true, shiftKey: true })).toBe(false);
    expect(key({ ...none, key: "z" })).toBe(false);
    expect(key({ ...none, key: "z", ctrlKey: true, altKey: true })).toBe(false);
  });
});
