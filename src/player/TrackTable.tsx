import { useEffect, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import type { Song } from '../types';
import {
  canReorder, cellText, clampWidth, columnWidth, fmtDuration, layoutColumns, rowHeight, rowKey, secondLine,
  type ColumnKey, type Row, type ViewConfig,
} from './listView';

/** 排序鍵就是後端 `list_songs` 白名單裡的欄名，也是前端 `sortSongs` 用的欄名。 */
export type SortKey = string;

export function TrackTable({
  rows, view, activeId, playing, selected, sortKey, sortDir, onSort, onSelect, onPlay, onContext, onNearEnd,
  scrollNonce = 0, onReorder, onToggleGroup, onResize, cover, onNeedCover, renderCell,
}: {
  rows: Row[];
  view: ViewConfig;
  activeId: number | null;
  playing: boolean;
  /** 已選的列（`rowKey`）。 */
  selected: number[];
  sortKey: SortKey;
  sortDir: 'asc' | 'desc';
  onSort: (k: SortKey) => void;
  onSelect: (song: Song, e: React.MouseEvent) => void;
  onPlay: (song: Song) => void;
  onContext: (song: Song, x: number, y: number) => void;
  onNearEnd: () => void;
  scrollNonce?: number;
  /** from／to 是攤平後的曲目位置（Row.index）。分組時是否允許，由 `canReorder` 判斷。 */
  onReorder?: (from: number, to: number) => void;
  onToggleGroup?: (key: string) => void;
  onResize?: (key: ColumnKey, px: number) => void;
  /** 組標題的封面：已載入的 data URL；null 表示沒有封面；undefined 表示還沒載入。 */
  cover?: (songId: number) => string | null | undefined;
  onNeedCover?: (songId: number) => void;
  /** 讓特定欄位（例如評分）自己畫內容；回傳 undefined 就用預設文字。 */
  renderCell?: (key: ColumnKey, song: Song) => React.ReactNode | undefined;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const [over, setOver] = useState<number | null>(null);
  const [width, setWidth] = useState(1000);
  const dragFrom = useRef<{ index: number; groupKey: string | null } | null>(null);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    setWidth(el.getBoundingClientRect().width);
    const ro = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // pl-5 + pr-6 = 44px 內距；剩下的才給欄位。
  const { columns, grid } = layoutColumns(view, Math.max(0, width - 44));
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    // 兩種列各自固定高度；用 index 查列的種類（P2 預審 #8）。
    estimateSize: (index) => rowHeight(rows[index], view.twoLine),
    overscan: 12,
  });
  // 列高跟著單行／雙行與收合改變，要讓虛擬捲動重新量。
  useEffect(() => { virtualizer.measure(); }, [view.twoLine, rows]);

  useEffect(() => {
    if (!scrollNonce) return;
    const index = rows.findIndex((row) => row.kind === 'track' && row.song.id === activeId);
    if (index >= 0) virtualizer.scrollToIndex(index, { align: 'center' });
  }, [scrollNonce]);

  const startResize = (key: ColumnKey, e: React.PointerEvent) => {
    if (!onResize) return;
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startW = columnWidth(view, key);
    const move = (ev: PointerEvent) => onResize(key, clampWidth(key, startW + ev.clientX - startX));
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  const selectedSet = new Set(selected);
  // 封面在畫完之後才要求載入，不在 render 裡改上層的狀態。
  const needCovers: number[] = [];
  useEffect(() => { for (const id of needCovers) onNeedCover?.(id); });

  return (
    <div ref={box} className="flex flex-col min-h-0 h-full">
      <div className="grid pl-5 pr-6 h-8 items-center border-b border-[var(--line)]" style={{ gridTemplateColumns: grid }}>
        <span className="text-[11px] text-[var(--muted)]">No</span>
        {columns.map((col) => (
          <div key={col.key} className={`relative min-w-0 flex items-center ${col.align === 'right' ? 'justify-end' : ''}`}>
            {col.sort ? (
              <button type="button" onClick={() => onSort(col.sort!)} className={`truncate text-[11px] text-[var(--muted)] ${col.align === 'right' ? 'text-right pr-2' : 'text-left'}`}>
                {col.label}{sortKey === col.sort ? (sortDir === 'asc' ? ' ↑' : ' ↓') : ''}
              </button>
            ) : <span className="truncate text-[11px] text-[var(--muted)]">{col.label}</span>}
            {onResize && (
              <span
                role="separator"
                aria-label={`調整「${col.label}」欄寬`}
                className="absolute right-0 top-0 h-full w-[6px] cursor-col-resize"
                onPointerDown={(e) => startResize(col.key, e)}
              />
            )}
          </div>
        ))}
      </div>
      <div
        ref={scroller}
        className="flex-1 overflow-y-auto overflow-x-hidden"
        onScroll={() => {
          const el = scroller.current;
          if (el && el.scrollTop + el.clientHeight > el.scrollHeight - 240) onNearEnd();
        }}
      >
        <div style={{ height: virtualizer.getTotalSize(), position: 'relative' }}>
          {virtualizer.getVirtualItems().map((vrow) => {
            const row = rows[vrow.index];
            const base = { position: 'absolute' as const, top: 0, left: 0, width: '100%', height: vrow.size, transform: `translateY(${vrow.start}px)` };
            if (row.kind === 'group') {
              const g = row.group;
              const src = g.coverSongId != null ? cover?.(g.coverSongId) : null;
              if (g.coverSongId != null && src === undefined) needCovers.push(g.coverSongId);
              return (
                <button
                  type="button"
                  key={`g-${g.key}-${vrow.index}`}
                  onClick={() => onToggleGroup?.(g.key)}
                  aria-expanded={!row.collapsed}
                  title={row.collapsed ? '展開這一組' : '收合這一組'}
                  className="flex items-center gap-3 pl-5 pr-6 text-left border-b border-[var(--line)] bg-[var(--panel)]"
                  style={base}
                >
                  <span className="text-[11px] text-[var(--muted)] w-3 shrink-0" aria-hidden="true">{row.collapsed ? '▸' : '▾'}</span>
                  {src ? <img src={src} alt="" className="w-9 h-9 object-cover shrink-0" /> : <span className="w-9 h-9 shrink-0 border border-[var(--line)] bg-[var(--row)]" aria-hidden="true" />}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-sm text-[var(--ink)]">{g.label}</span>
                    <span className="block truncate text-[11px] text-[var(--muted)]">
                      {[g.sub, g.year ? String(g.year) : '', `${g.count} 首`, fmtDuration(g.totalMs)].filter(Boolean).join(' · ')}
                    </span>
                  </span>
                </button>
              );
            }
            const song = row.song;
            const on = song.id === activeId;
            const sel = selectedSet.has(rowKey(song));
            return (
              <div
                key={`${rowKey(song)}-${row.index}`}
                draggable={!!onReorder}
                onDragStart={(e) => {
                  dragFrom.current = { index: row.index, groupKey: row.groupKey };
                  e.dataTransfer.effectAllowed = 'move';
                  e.dataTransfer.setData('text/plain', String(row.index));
                }}
                onDragOver={(e) => {
                  if (!onReorder) return;
                  const from = dragFrom.current;
                  if (from && !canReorder(view.group, from.groupKey, row.groupKey)) return;
                  e.preventDefault();
                  setOver(row.index);
                }}
                onDrop={(e) => {
                  if (!onReorder) return;
                  e.preventDefault();
                  const from = dragFrom.current;
                  dragFrom.current = null;
                  setOver(null);
                  if (!from || !canReorder(view.group, from.groupKey, row.groupKey)) return;
                  if (from.index !== row.index) onReorder(from.index, row.index);
                }}
                onDragEnd={() => { setOver(null); dragFrom.current = null; }}
                onClick={(e) => onSelect(song, e)}
                onDoubleClick={() => onPlay(song)}
                onContextMenu={(e) => { e.preventDefault(); onContext(song, e.clientX, e.clientY); }}
                className={`grid pl-5 pr-6 items-center text-sm border-b border-[var(--line-soft)] cursor-default ${on ? 'bg-[var(--row-on)]' : ''} ${sel && !on ? 'bg-[var(--row-sel)]' : ''} ${song.missing ? 'text-[var(--muted)]' : ''} ${over === row.index ? 'border-t border-t-[var(--accent)]' : ''}`}
                style={{ ...base, gridTemplateColumns: grid }}
              >
                <span className={`catalog-live num text-[13px] ${on ? 'text-[var(--accent)]' : 'text-[var(--muted)]'} ${on && playing ? 'is-on' : ''}`}>
                  {on && <span className="ink-pass" aria-hidden="true">{String(row.index + 1).padStart(2, '0')}</span>}
                  {String(row.index + 1).padStart(2, '0')}
                </span>
                {columns.map((col) => {
                  if (col.key === 'title') {
                    return (
                      <span key={col.key} className="min-w-0 pr-3">
                        <span className={`block truncate ${song.missing ? 'line-through text-[var(--muted)]' : on ? 'text-[var(--ink)]' : ''}`}>
                          {song.title || '未命名'}{song.missing ? '　缺檔' : ''}
                        </span>
                        {view.twoLine && <span className="block truncate text-[11px] text-[var(--muted)]">{secondLine(song)}</span>}
                      </span>
                    );
                  }
                  const custom = renderCell?.(col.key, song);
                  const tone = col.key === 'artist' ? 'text-[var(--ink-2)]' : 'text-[var(--muted)]';
                  return (
                    <span key={col.key} className={`truncate pr-2 min-w-0 ${col.align === 'right' ? 'num text-right' : ''} ${tone}`}>
                      {custom !== undefined ? custom : cellText(col.key, song)}
                    </span>
                  );
                })}
              </div>
            );
          })}
        </div>
        {rows.length === 0 && <div className="px-[18px] py-10 text-sm text-[var(--muted)]">這個清單是空的。</div>}
      </div>
    </div>
  );
}
