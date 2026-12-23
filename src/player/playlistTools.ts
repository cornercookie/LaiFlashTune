// 歌單工具（P2-2）的純函式：整單排序、打亂、反轉。回傳 playlist_items.id 的新順序，交給 update_playlist_order_cmd。
import type { Song } from '../types';
import { sortSongs } from './listView.ts';

export type ReorderKind = { kind: 'sort'; key: string; dir: 'asc' | 'desc' } | { kind: 'shuffle' } | { kind: 'reverse' };

/** rows 是歌單目前的順序（每列帶 item_id）。沒有 item_id 的列不能寫回，直接拋錯。 */
export function reorderItems(rows: Song[], how: ReorderKind, random: () => number = Math.random): number[] {
  if (rows.some((r) => !r.item_id)) throw new Error('歌單項目缺少 id，請重新打開這個歌單');
  let next: Song[];
  if (how.kind === 'reverse') next = rows.slice().reverse();
  else if (how.kind === 'shuffle') {
    next = rows.slice();
    // Fisher–Yates
    for (let i = next.length - 1; i > 0; i--) {
      const j = Math.floor(random() * (i + 1));
      [next[i], next[j]] = [next[j], next[i]];
    }
  } else next = sortSongs(rows, how.key, how.dir);
  return next.map((r) => r.item_id as number);
}

/** 在多個歌單的項目裡找符合篩選字的列（比對曲名、歌手、專輯、路徑，不分大小寫）。 */
export function filterAcross(lists: { playlistId: number; rows: Song[] }[], query: string): Song[] {
  const q = query.trim().toLowerCase();
  const out: Song[] = [];
  for (const list of lists) {
    for (const s of list.rows) {
      if (!q || `${s.title} ${s.artist} ${s.album} ${s.path}`.toLowerCase().includes(q)) out.push(s);
    }
  }
  return out;
}
