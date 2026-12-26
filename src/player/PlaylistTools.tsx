import { useState } from 'react';
import type { Playlist, PlaylistItem, Song } from '../types';
import {
  dedupePlaylist, removeFromPlaylist, removeMissingFromPlaylist, setPlaylistLocked, similarPlaylistItems, updatePlaylistOrder,
} from '../lib/api';
import { reorderItems } from './playlistTools';
import { fmtDuration } from './listView';

const SORT_FIELDS: [string, string][] = [
  ['title', '歌名'], ['artist', '歌手'], ['album', '專輯'], ['album_artist', '專輯歌手'], ['genre', '曲風'], ['year', '年份'],
  ['track_number', '軌號'], ['duration_ms', '時間'], ['play_count', '次數'], ['last_played_at', '最後播放'], ['file_mtime', '日期'], ['path', '檔名路徑'],
];

/**
 * 歌單工具面板（P2-2）。智慧歌單不顯示（內容由規則決定）。
 * 鎖定的歌單只能解鎖；其他按鈕停用，後端也會拒絕。每個動作完成後由 onChanged 重新讀歌單。
 */
export function PlaylistTools({
  playlist, rows, onChanged, onMessage, onError, onClose,
}: {
  playlist: Playlist;
  /** 歌單目前的順序（每列帶 item_id），整單排序、打亂、反轉從這裡算。 */
  rows: Song[];
  onChanged: () => Promise<void> | void;
  onMessage: (text: string) => void;
  onError: (text: string) => void;
  onClose: () => void;
}) {
  const locked = !!playlist.locked;
  const [busy, setBusy] = useState(false);
  const [sortKey, setSortKey] = useState('title');
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('asc');
  const [similar, setSimilar] = useState<PlaylistItem[][] | null>(null);
  const [picked, setPicked] = useState<Set<number>>(new Set());

  const run = async (fn: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    try { await fn(); } catch (e) { onError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };
  const reorder = (how: Parameters<typeof reorderItems>[1], label: string) => run(async () => {
    await updatePlaylistOrder(playlist.id, reorderItems(rows, how));
    await onChanged();
    onMessage(`「${playlist.name}」已${label}`);
  });

  return (
    <div className="fixed z-30 right-[280px] top-[132px] w-[340px] max-h-[70vh] overflow-y-auto bg-[var(--row)] border border-[var(--line-strong)] p-3 text-sm space-y-3" onClick={(e) => e.stopPropagation()} role="dialog" aria-label="歌單工具">
      <div className="flex items-center justify-between">
        <span className="text-xs text-[var(--muted)]">歌單工具：{playlist.name}</span>
        <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)]" onClick={onClose}>關閉</button>
      </div>
      <button type="button" className="round w-auto px-3 text-xs" disabled={busy} onClick={() => run(async () => {
        await setPlaylistLocked(playlist.id, !locked);
        await onChanged();
        onMessage(locked ? `「${playlist.name}」已解鎖` : `「${playlist.name}」已鎖定，不能加入、移除、排序或匯入`);
      })}>{locked ? '解鎖歌單' : '鎖定歌單'}</button>
      {locked && <p className="text-xs text-[var(--muted)]">已鎖定。要改內容請先解鎖。</p>}
      <fieldset disabled={locked || busy} className="space-y-3 disabled:opacity-50">
        <div className="flex flex-wrap gap-2">
          <button type="button" className="round w-auto px-3 text-xs" onClick={() => run(async () => {
            const n = await dedupePlaylist(playlist.id);
            await onChanged();
            onMessage(n ? `移除了 ${n} 筆重複的項目（同一個檔案出現第二次以後的）` : '沒有同一個檔案重複出現的項目');
          })}>移除重複</button>
          <button type="button" className="round w-auto px-3 text-xs" onClick={() => run(async () => {
            const groups = await similarPlaylistItems(playlist.id);
            setSimilar(groups);
            setPicked(new Set());
          })}>找疑似重複</button>
          <button type="button" className="round w-auto px-3 text-xs" onClick={() => run(async () => {
            const n = await removeMissingFromPlaylist(playlist.id);
            await onChanged();
            onMessage(n ? `從歌單移除了 ${n} 筆缺檔的項目，曲庫沒有動` : '這個歌單沒有缺檔的項目');
          })}>移除缺檔</button>
        </div>
        {similar && (
          <div className="border border-[var(--line)] p-2 space-y-2">
            <div className="text-xs text-[var(--muted)]">同曲名＋歌手、長度相差 2 秒以內、但不是同一個檔案。勾選要從歌單移除的項目，不會自動刪。</div>
            {similar.length === 0 && <div className="text-xs">沒有疑似重複的項目。</div>}
            {similar.map((group, gi) => (
              <div key={gi} className="space-y-1 border-t border-[var(--line)] pt-1">
                {group.map((item) => (
                  <label key={item.id} className="flex items-start gap-2 text-xs">
                    <input type="checkbox" checked={picked.has(item.id)} onChange={(e) => setPicked((cur) => {
                      const next = new Set(cur);
                      if (e.target.checked) next.add(item.id); else next.delete(item.id);
                      return next;
                    })} />
                    <span className="min-w-0 break-all">
                      {item.song?.title || '未命名'} · {item.song?.artist || '未知歌手'} · {fmtDuration(item.song?.duration_ms || 0)}
                      <span className="block text-[var(--muted)]">{item.song?.path}</span>
                    </span>
                  </label>
                ))}
              </div>
            ))}
            {similar.length > 0 && (
              <button type="button" className="round w-auto px-3 text-xs" disabled={picked.size === 0} onClick={() => run(async () => {
                let n = 0;
                for (const id of picked) { await removeFromPlaylist(id); n += 1; }
                setSimilar(null);
                setPicked(new Set());
                await onChanged();
                onMessage(`從歌單移除了 ${n} 筆勾選的項目`);
              })}>移除勾選的 {picked.size} 筆</button>
            )}
          </div>
        )}
        <div className="space-y-1">
          <div className="text-xs text-[var(--muted)]">整單排序（寫回歌單順序）</div>
          <div className="flex gap-2">
            <select className="field" aria-label="排序欄位" value={sortKey} onChange={(e) => setSortKey(e.target.value)}>
              {SORT_FIELDS.map(([k, label]) => <option key={k} value={k}>{label}</option>)}
            </select>
            <select className="field" aria-label="排序方向" value={sortDir} onChange={(e) => setSortDir(e.target.value as 'asc' | 'desc')}>
              <option value="asc">小到大</option>
              <option value="desc">大到小</option>
            </select>
          </div>
          <div className="flex flex-wrap gap-2">
            <button type="button" className="round w-auto px-3 text-xs" onClick={() => reorder({ kind: 'sort', key: sortKey, dir: sortDir }, '重新排序')}>套用排序</button>
            <button type="button" className="round w-auto px-3 text-xs" onClick={() => reorder({ kind: 'shuffle' }, '打亂')}>打亂</button>
            <button type="button" className="round w-auto px-3 text-xs" onClick={() => reorder({ kind: 'reverse' }, '反轉')}>反轉</button>
          </div>
        </div>
      </fieldset>
    </div>
  );
}
