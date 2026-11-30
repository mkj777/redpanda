import { useCallback, type UIEvent } from "react";
import type { View } from "./ipc";

/** Where each list was left, so switching views neither loses a position nor carries it over.
 * `rows` is how many rows were loaded: the list needs as many again to scroll that far down. */
const kept = new Map<string, { top: number; rows: number }>();

export const viewKey = (view: View) => JSON.stringify(view);

export function keptScroll(view: View) {
  return kept.get(viewKey(view));
}

/** A search always starts at the top, so its position is not kept. */
export function keepScroll(view: View, top: number, rows = 0) {
  if (view.kind !== "search") kept.set(viewKey(view), { top, rows });
}

/** For a list that scrolls as a whole: spread onto its scroll container. */
export function useKeptScroll(view: View) {
  const key = viewKey(view);
  const ref = useCallback(
    (el: HTMLDivElement | null) => {
      if (el) el.scrollTop = kept.get(key)?.top ?? 0;
    },
    [key],
  );
  return { ref, onScroll: (e: UIEvent<HTMLDivElement>) => keepScroll(view, e.currentTarget.scrollTop) };
}
