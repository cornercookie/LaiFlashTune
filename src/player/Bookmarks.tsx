import { useEffect, useState } from 'react';
import type { Bookmark } from '../types';
import { deleteBookmark, listBookmarks, renameBookmark } from '../lib/api';
import { fmtDuration } from './listView';

/** 側欄「書籤」檢視（P2-3）：點一下從書籤位置開始播；可以改名、刪除。缺檔的書籤保留但不能播。 */
export function BookmarksView({ nonce, onPlay, onError }: {
  /** 加了新書籤時遞增，讓清單重讀。 */
  nonce: number;
  onPlay: (b: Bookmark) => void;
  onError: (text: string) => void;
}) {
  const [rows, setRows] = useState<Bookmark[]>([]);
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState('');
  const reload = () => listBookmarks().then(setRows).catch((e) => onError(String(e)));
  useEffect(() => { void reload(); }, [nonce]);

  return (
    <div className="flex-1 overflow-y-auto">
      <div className="px-5 py-3 border-b border-[var(--line)] text-xs text-[var(--muted)]">書籤：點一下從那個位置開始播。快捷鍵或右鍵選單「在目前位置加書籤」可以新增。</div>
      {rows.length === 0 && <div className="px-5 py-10 text-sm text-[var(--muted)]">還沒有書籤。</div>}
      {rows.map((b) => (
        <div key={b.id} className="flex items-center gap-3 px-5 min-h-10 border-b border-[var(--line-soft)] text-sm">
          <span className="num text-[12px] text-[var(--accent)] w-16 shrink-0">{fmtDuration(b.position_ms)}</span>
          {editing === b.id ? (
            <form className="flex-1 flex gap-2" onSubmit={async (e) => {
              e.preventDefault();
              try { await renameBookmark(b.id, draft); setEditing(null); await reload(); } catch (err) { onError(err instanceof Error ? err.message : String(err)); }
            }}>
              <input className="field flex-1" aria-label="書籤名稱" autoFocus maxLength={200} value={draft} onChange={(e) => setDraft(e.target.value)} />
              <button type="submit" className="round w-auto px-2 text-xs">存</button>
              <button type="button" className="round w-auto px-2 text-xs" onClick={() => setEditing(null)}>取消</button>
            </form>
          ) : (
            <button type="button" className="flex-1 min-w-0 text-left py-1" disabled={!!b.missing} onClick={() => onPlay(b)} title={b.path}>
              <span className={`block truncate ${b.missing ? 'line-through text-[var(--muted)]' : ''}`}>{b.label}{b.missing ? '　缺檔' : ''}</span>
              <span className="block truncate text-[11px] text-[var(--muted)]">{[b.title || '未命名', b.artist || '未知歌手'].join(' · ')}</span>
            </button>
          )}
          {editing !== b.id && (
            <>
              <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)] shrink-0" onClick={() => { setEditing(b.id); setDraft(b.label); }}>改名</button>
              <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)] shrink-0" onClick={async () => {
                try { await deleteBookmark(b.id); await reload(); } catch (err) { onError(err instanceof Error ? err.message : String(err)); }
              }}>刪除</button>
            </>
          )}
        </div>
      ))}
    </div>
  );
}
