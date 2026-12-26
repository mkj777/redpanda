import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Folder } from "./ipc";
import { concerns, refresher } from "./refresh";

const change = (folderId: number | null) => ({ accountId: "a", folderId });

describe("refresher", () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it("starts at once and keeps going while changes never stop", async () => {
    const work = vi.fn().mockResolvedValue(undefined);
    const r = refresher(work, () => false);
    r.changed(change(1));
    await vi.advanceTimersByTimeAsync(0);
    expect(work).toHaveBeenCalledTimes(1);
    for (let i = 0; i < 100; i++) {
      r.changed(change(i));
      await vi.advanceTimersByTimeAsync(10);
    }
    // A second of changes every 10 ms: neither one run each nor none until they stop.
    expect(work.mock.calls.length).toBeGreaterThanOrEqual(4);
    expect(work.mock.calls.length).toBeLessThanOrEqual(6);
    await vi.advanceTimersByTimeAsync(300);
    expect(work.mock.calls.flat(2)).toHaveLength(101);
  });

  it("waits while nobody looks and catches up", async () => {
    const work = vi.fn().mockResolvedValue(undefined);
    let hidden = true;
    const r = refresher(work, () => hidden);
    r.changed(change(1));
    r.changed(change(2));
    await vi.advanceTimersByTimeAsync(5000);
    expect(work).not.toHaveBeenCalled();
    hidden = false;
    r.resume();
    await vi.advanceTimersByTimeAsync(0);
    expect(work).toHaveBeenCalledExactlyOnceWith([change(1), change(2)]);
  });
});

describe("concerns", () => {
  const folders = [
    { id: 1, role: "inbox" },
    { id: 2, role: "sent" },
  ] as Folder[];

  it("leaves out only what cannot show in the view", () => {
    expect(concerns(change(1), { kind: "folder", folderId: 1 }, folders)).toBe(true);
    expect(concerns(change(2), { kind: "folder", folderId: 1 }, folders)).toBe(false);
    expect(concerns(change(2), { kind: "unified", which: "inbox" }, folders)).toBe(false);
    expect(concerns(change(2), { kind: "unified", which: "sent" }, folders)).toBe(true);
    expect(concerns(change(2), { kind: "unified", which: "unread" }, folders)).toBe(true);
    // A folder not known yet, or anything at all.
    expect(concerns(change(9), { kind: "unified", which: "inbox" }, folders)).toBe(true);
    expect(concerns(change(null), { kind: "folder", folderId: 1 }, folders)).toBe(true);
    expect(concerns(change(2), { kind: "search", query: "x" }, folders)).toBe(true);
  });
});
