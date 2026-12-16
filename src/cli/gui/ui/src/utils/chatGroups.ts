/**
 * Splits an already-sorted chat list into the sections the sidebar shows: pinned chats first, then by
 * how recently they were active. Days are calendar days in local time, so "Yesterday" means yesterday
 * on the user's clock, not "more than 24 hours ago". Empty sections are left out and order is kept.
 */
export type ChatBucket = 'pinned' | 'today' | 'yesterday' | 'week' | 'older';

const ORDER: ChatBucket[] = ['pinned', 'today', 'yesterday', 'week', 'older'];

export interface ChatSection<T> {
  bucket: ChatBucket;
  chats: T[];
}

export function groupChatsByRecency<T extends { pinned?: boolean; timestamp: number }>(
  chats: readonly T[],
  now: number = Date.now(),
): ChatSection<T>[] {
  const startOfToday = new Date(now);
  startOfToday.setHours(0, 0, 0, 0);
  const today = startOfToday.getTime();
  // Local calendar boundaries survive both 23-hour and 25-hour days.
  const yesterday = startOfToday.setDate(startOfToday.getDate() - 1);
  const weekStart = startOfToday.setDate(startOfToday.getDate() - 5);

  const sections = new Map<ChatBucket, T[]>();
  for (const chat of chats) {
    const ts = chat.timestamp || 0;
    const bucket: ChatBucket = chat.pinned ? 'pinned'
      : ts >= today ? 'today'
      : ts >= yesterday ? 'yesterday'
      : ts >= weekStart ? 'week'
      : 'older';
    const list = sections.get(bucket);
    if (list) list.push(chat);
    else sections.set(bucket, [chat]);
  }
  return ORDER.filter(bucket => sections.has(bucket)).map(bucket => ({ bucket, chats: sections.get(bucket)! }));
}
