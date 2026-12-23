// 清單顯示設定與分組（P2-1）。純函式，沒有 React，供 TrackTable 與 node 測試共用。
import type { Song } from '../types';

/** 可以顯示的欄位。`no` 是列號，永遠顯示，不在可選清單裡。 */
export type ColumnKey =
  | 'track' | 'title' | 'artist' | 'album' | 'album_artist' | 'genre' | 'year'
  | 'duration' | 'format' | 'bitrate' | 'sample_rate' | 'play_count' | 'rating'
  | 'last_played' | 'file_mtime' | 'filename';

export type GroupMode = 'none' | 'album' | 'artist_album' | 'folder' | 'year' | 'genre' | 'custom';

export interface ViewConfig {
  group: GroupMode;
  /** group = custom 時的範本，例如 `%genre% / %year%`。 */
  template: string;
  twoLine: boolean;
  columns: ColumnKey[];
  /** 欄寬（px）。文字欄當成 fr 比例使用，固定欄直接用 px。 */
  widths: Partial<Record<ColumnKey, number>>;
}

export interface ColumnDef {
  key: ColumnKey;
  label: string;
  /** 文字欄可以縮；固定欄寬度不變，空間不夠時整欄藏起來。 */
  flex: boolean;
  width: number;
  align: 'left' | 'right';
  /** 空間不夠時先藏數字小的。 */
  priority: number;
  /** 對應的排序鍵；沒有就不能點表頭排序。 */
  sort?: string;
}

export const COLUMNS: ColumnDef[] = [
  { key: 'track', label: '軌', flex: false, width: 36, align: 'left', priority: 3, sort: 'track_number' },
  { key: 'title', label: '歌名', flex: true, width: 140, align: 'left', priority: 100, sort: 'title' },
  { key: 'artist', label: '歌手', flex: true, width: 80, align: 'left', priority: 90, sort: 'artist' },
  { key: 'album', label: '專輯', flex: true, width: 80, align: 'left', priority: 80, sort: 'album' },
  { key: 'album_artist', label: '專輯歌手', flex: true, width: 80, align: 'left', priority: 40, sort: 'album_artist' },
  { key: 'genre', label: '曲風', flex: true, width: 60, align: 'left', priority: 30, sort: 'genre' },
  { key: 'year', label: '年份', flex: false, width: 52, align: 'right', priority: 20, sort: 'year' },
  { key: 'duration', label: '時間', flex: false, width: 64, align: 'right', priority: 95, sort: 'duration_ms' },
  { key: 'format', label: '格式', flex: false, width: 56, align: 'left', priority: 10, sort: 'format' },
  { key: 'bitrate', label: '位元率', flex: false, width: 64, align: 'right', priority: 9, sort: 'bitrate' },
  { key: 'sample_rate', label: '取樣率', flex: false, width: 68, align: 'right', priority: 8, sort: 'sample_rate' },
  { key: 'play_count', label: '次數', flex: false, width: 48, align: 'right', priority: 5, sort: 'play_count' },
  { key: 'rating', label: '評分', flex: false, width: 84, align: 'left', priority: 6, sort: 'rating' },
  { key: 'last_played', label: '最後播放', flex: false, width: 104, align: 'right', priority: 2, sort: 'last_played_at' },
  { key: 'file_mtime', label: '日期', flex: false, width: 104, align: 'right', priority: 1, sort: 'file_mtime' },
  { key: 'filename', label: '檔名', flex: true, width: 100, align: 'left', priority: 25, sort: 'path' },
];

export const COLUMN_MAP: Record<ColumnKey, ColumnDef> = Object.fromEntries(COLUMNS.map((c) => [c.key, c])) as Record<ColumnKey, ColumnDef>;

export const GROUP_LABELS: Record<GroupMode, string> = {
  none: '不分組',
  album: '專輯',
  artist_album: '專輯歌手＋專輯',
  folder: '資料夾',
  year: '年份',
  genre: '曲風',
  custom: '自訂範本',
};

/** 改版前的清單樣子：軌、歌名、歌手、專輯、時間、次數、日期。 */
export const DEFAULT_VIEW: ViewConfig = {
  group: 'none',
  template: '%albumartist% - %album%',
  twoLine: false,
  columns: ['track', 'title', 'artist', 'album', 'duration', 'play_count', 'file_mtime'],
  widths: {},
};

/** 列號欄（No）的固定寬度，跟改版前一樣。 */
export const NO_WIDTH = 42;
/** 每個文字欄至少留給它的寬度，用來判斷要不要藏固定欄。 */
export const FLEX_MIN = 72;
export const ROW_HEIGHT = 30;
export const ROW_HEIGHT_TWO_LINE = 46;
export const GROUP_HEIGHT = 52;

const GROUPS: GroupMode[] = ['none', 'album', 'artist_album', 'folder', 'year', 'genre', 'custom'];

export function viewKey(playlistId: number | null | undefined): string {
  return playlistId ? `playlist_view:${playlistId}` : 'playlist_view:default';
}

/** 讀設定：壞掉或缺欄位就退回預設，不拋錯。不認得的欄位直接丟掉。 */
export function parseViewConfig(raw: string | null | undefined, fallback: ViewConfig = DEFAULT_VIEW): ViewConfig {
  if (!raw) return cloneView(fallback);
  let data: unknown;
  try { data = JSON.parse(raw); } catch { return cloneView(fallback); }
  if (!data || typeof data !== 'object') return cloneView(fallback);
  const obj = data as Record<string, unknown>;
  const group = GROUPS.includes(obj.group as GroupMode) ? (obj.group as GroupMode) : fallback.group;
  const template = typeof obj.template === 'string' && obj.template.length <= 200 ? obj.template : fallback.template;
  const twoLine = typeof obj.twoLine === 'boolean' ? obj.twoLine : fallback.twoLine;
  const columns = Array.isArray(obj.columns)
    ? Array.from(new Set(obj.columns.filter((c): c is ColumnKey => typeof c === 'string' && c in COLUMN_MAP)))
    : fallback.columns.slice();
  const widths: Partial<Record<ColumnKey, number>> = {};
  if (obj.widths && typeof obj.widths === 'object') {
    for (const [k, v] of Object.entries(obj.widths as Record<string, unknown>)) {
      if (k in COLUMN_MAP && typeof v === 'number' && Number.isFinite(v)) widths[k as ColumnKey] = clampWidth(k as ColumnKey, v);
    }
  }
  return { group, template, twoLine, columns: columns.length ? columns : fallback.columns.slice(), widths };
}

export function cloneView(v: ViewConfig): ViewConfig {
  return { ...v, columns: v.columns.slice(), widths: { ...v.widths } };
}

export function clampWidth(key: ColumnKey, px: number): number {
  const def = COLUMN_MAP[key];
  const min = def.flex ? 40 : 32;
  const max = def.flex ? 600 : 240;
  return Math.round(Math.min(max, Math.max(min, px)));
}

export function columnWidth(view: ViewConfig, key: ColumnKey): number {
  return view.widths[key] ?? COLUMN_MAP[key].width;
}

/**
 * 依量到的寬度決定實際顯示的欄位與 gridTemplateColumns。
 * 文字欄用 minmax(0, Nfr) 會縮，只有固定欄會撐出水平捲軸，所以空間不夠時依 priority 由低到高藏固定欄，
 * 最後才藏文字欄（歌名永遠留著）。表頭與列共用同一個字串。
 */
export function layoutColumns(view: ViewConfig, available: number): { columns: ColumnDef[]; grid: string } {
  const picked = view.columns.map((k) => COLUMN_MAP[k]).filter(Boolean);
  if (!picked.some((c) => c.key === 'title')) picked.splice(0, 0, COLUMN_MAP.title);
  const shown = picked.slice();
  const need = (cols: ColumnDef[]) => NO_WIDTH + cols.reduce((n, c) => n + (c.flex ? FLEX_MIN : columnWidth(view, c.key)), 0);
  while (shown.length > 1 && need(shown) > available) {
    let victim = -1;
    for (let i = 0; i < shown.length; i++) {
      const c = shown[i];
      if (c.key === 'title') continue;
      if (victim < 0) { victim = i; continue; }
      const v = shown[victim];
      // 先藏固定欄；同類比 priority。
      if ((c.flex ? 1 : 0) < (v.flex ? 1 : 0) || ((c.flex === v.flex) && c.priority < v.priority)) victim = i;
    }
    if (victim < 0) break;
    shown.splice(victim, 1);
  }
  const grid = [`${NO_WIDTH}px`, ...shown.map((c) => c.flex ? `minmax(0,${columnWidth(view, c.key)}fr)` : `${columnWidth(view, c.key)}px`)].join(' ');
  return { columns: shown, grid };
}

/* ---------------- 分組 ---------------- */

export interface GroupInfo {
  key: string;
  label: string;
  sub: string;
  year: number | null;
  count: number;
  totalMs: number;
  /** 組裡第一首有封面的歌曲 id；沒有就是 null。 */
  coverSongId: number | null;
}

export type Row =
  | { kind: 'group'; group: GroupInfo; collapsed: boolean }
  | { kind: 'track'; song: Song; index: number; groupKey: string | null };

function folderOf(path: string): string {
  const p = (path || '').replace(/#\d+$/, '');
  const i = Math.max(p.lastIndexOf('\\'), p.lastIndexOf('/'));
  return i > 0 ? p.slice(0, i) : p;
}

export function fileName(path: string): string {
  const p = path || '';
  const i = Math.max(p.lastIndexOf('\\'), p.lastIndexOf('/'));
  return i >= 0 ? p.slice(i + 1) : p;
}

const VAR_RE = /%([a-z]+)%/g;

/** 範本變數：%album% %artist% %albumartist% %genre% %year% %folder% %format%。不認得的變數原樣保留。 */
export function fillTemplate(template: string, song: Song): string {
  return template.replace(VAR_RE, (whole, name: string) => {
    switch (name) {
      case 'album': return song.album || '未知專輯';
      case 'artist': return song.artist || '未知歌手';
      case 'albumartist': return song.album_artist || song.artist || '未知歌手';
      case 'genre': return song.genre || '未知曲風';
      case 'year': return song.year && song.year > 0 ? String(song.year) : '未知年份';
      case 'folder': return folderOf(song.path);
      case 'format': return song.format || '未知格式';
      default: return whole;
    }
  });
}

export function groupKeyOf(mode: GroupMode, song: Song, template = ''): string {
  switch (mode) {
    case 'album': return `${song.album || ''}\u0000${song.album_artist || song.artist || ''}`;
    case 'artist_album': return `${song.album_artist || song.artist || ''}\u0000${song.album || ''}`;
    case 'folder': return folderOf(song.path);
    case 'year': return song.year && song.year > 0 ? String(song.year) : '';
    case 'genre': return song.genre || '';
    case 'custom': return fillTemplate(template, song);
    default: return '';
  }
}

function groupLabel(mode: GroupMode, song: Song, key: string): { label: string; sub: string } {
  switch (mode) {
    case 'album': return { label: song.album || '未知專輯', sub: song.album_artist || song.artist || '未知歌手' };
    case 'artist_album': return { label: `${song.album_artist || song.artist || '未知歌手'} — ${song.album || '未知專輯'}`, sub: '' };
    case 'folder': return { label: fileName(key) || key || '（根目錄）', sub: key };
    case 'year': return { label: key || '未知年份', sub: '' };
    case 'genre': return { label: key || '未知曲風', sub: '' };
    case 'custom': return { label: key, sub: '' };
    default: return { label: '', sub: '' };
  }
}

/**
 * 依設定把清單攤平成列。組的順序 = 組裡第一首在原清單出現的順序；組內維持原順序。
 * 收合的組只出組標題列。`index` 是曲目在「依分組排好、全部展開」順序中的位置（從 0 起），
 * 這個順序也是播放順序與拖曳排序用的順序。
 * 10 萬首要在一次 render 內做完：只走一次 Map 分桶加一次輸出，O(n)。
 */
export function buildRows(songs: Song[], view: Pick<ViewConfig, 'group' | 'template'>, collapsed: ReadonlySet<string> = new Set()): { rows: Row[]; ordered: Song[] } {
  if (view.group === 'none') {
    const rows: Row[] = new Array(songs.length);
    for (let i = 0; i < songs.length; i++) rows[i] = { kind: 'track', song: songs[i], index: i, groupKey: null };
    return { rows, ordered: songs };
  }
  const buckets = new Map<string, Song[]>();
  for (const song of songs) {
    const key = groupKeyOf(view.group, song, view.template);
    let list = buckets.get(key);
    if (!list) { list = []; buckets.set(key, list); }
    list.push(song);
  }
  const rows: Row[] = [];
  const ordered: Song[] = [];
  for (const [key, list] of buckets) {
    let totalMs = 0;
    let year: number | null = null;
    let coverSongId: number | null = null;
    for (const s of list) {
      totalMs += s.duration_ms || 0;
      if (year == null && s.year && s.year > 0) year = s.year;
      if (coverSongId == null && s.cover_path) coverSongId = s.id;
    }
    const { label, sub } = groupLabel(view.group, list[0], key);
    const isCollapsed = collapsed.has(key);
    rows.push({ kind: 'group', group: { key, label, sub, year, count: list.length, totalMs, coverSongId }, collapsed: isCollapsed });
    for (const s of list) {
      if (!isCollapsed) rows.push({ kind: 'track', song: s, index: ordered.length, groupKey: key });
      ordered.push(s);
    }
  }
  return { rows, ordered };
}

export function rowHeight(row: Row, twoLine: boolean): number {
  if (row.kind === 'group') return GROUP_HEIGHT;
  return twoLine ? ROW_HEIGHT_TWO_LINE : ROW_HEIGHT;
}

/**
 * 分組時能不能拖曳排序：不分組可以；依專輯分組只能在同一組裡拖。其他分組不行。
 */
export function canReorder(group: GroupMode, fromKey: string | null, toKey: string | null): boolean {
  if (group === 'none') return true;
  if (group === 'album') return fromKey != null && fromKey === toKey;
  return false;
}

/** 列的身分：歌單裡同一首可以出現多次，所以歌單列用 item_id，其他清單用 song.id。 */
export function rowKey(song: Song): number {
  return song.item_id != null && song.item_id > 0 ? song.item_id : song.id;
}

/* ---------------- 儲存格文字 ---------------- */

export function fmtDuration(ms: number) {
  if (!isFinite(ms) || ms < 0) return '0:00';
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${m}:${String(sec).padStart(2, '0')}`;
}

function fmtDay(d: Date) {
  if (Number.isNaN(d.getTime())) return '—';
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

export function cellText(key: ColumnKey, song: Song): string {
  switch (key) {
    case 'track': return song.track_number && song.track_number > 0 ? String(song.track_number) : '—';
    case 'title': return song.title || '未命名';
    case 'artist': return song.artist || '未知歌手';
    case 'album': return song.album || '未知專輯';
    case 'album_artist': return song.album_artist || '—';
    case 'genre': return song.genre || '—';
    case 'year': return song.year && song.year > 0 ? String(song.year) : '—';
    case 'duration': return fmtDuration(song.duration_ms);
    case 'format': return song.format || '—';
    case 'bitrate': return song.bitrate && song.bitrate > 0 ? `${song.bitrate}k` : '—';
    case 'sample_rate': return song.sample_rate && song.sample_rate > 0 ? `${(song.sample_rate / 1000).toFixed(1)}k` : '—';
    case 'play_count': return String(song.play_count ?? 0);
    case 'rating': return song.rating != null ? '★'.repeat(song.rating) : '';
    case 'last_played': return song.last_played_at ? fmtDay(new Date(song.last_played_at)) : '—';
    case 'file_mtime': return song.file_mtime ? fmtDay(new Date(song.file_mtime)) : '—';
    case 'filename': return fileName(song.path);
    default: return '';
  }
}

/** 雙行模式第二行：歌手 · 專輯 · 格式。 */
export function secondLine(song: Song): string {
  return [song.artist || '未知歌手', song.album || '未知專輯', song.format || '未知格式'].join(' · ');
}

/** 依欄位在前端排序（「全部歌曲」以外的檢視都在前端排）。數字欄遇到空值排在最小。 */
export function sortSongs(list: Song[], key: string, dir: 'asc' | 'desc'): Song[] {
  const d = dir === 'asc' ? 1 : -1;
  const numeric = new Set(['duration_ms', 'play_count', 'file_mtime', 'year', 'bitrate', 'sample_rate', 'track_number', 'rating']);
  const get = (s: Song): string | number => {
    const v = (s as unknown as Record<string, unknown>)[key];
    if (numeric.has(key)) return typeof v === 'number' ? v : -1;
    return typeof v === 'string' ? v.toLowerCase() : '';
  };
  return [...list].sort((a, b) => {
    const av = get(a);
    const bv = get(b);
    return av < bv ? -d : av > bv ? d : 0;
  });
}
