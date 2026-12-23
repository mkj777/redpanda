/** How much of a folder is read, in whole percent. An empty folder counts as read: 100. */
export function readShare(total: number, unread: number): number {
  if (total === 0) return 100;
  return Math.round(((total - unread) / total) * 100);
}
