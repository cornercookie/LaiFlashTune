import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { BookmarkPlus, Lock, Menu, Pause, Play, SkipBack, SkipForward, Volume2, VolumeX, Repeat, Repeat1, Shuffle } from 'lucide-react';
import { LOOKS, SCHEMES, accentFrom, applyLook, coverColor, parseLook, parseScheme, type Look, type Scheme } from './look';
import type { LyricLine, PlayMode, Playlist, Song, EngineSnapshot, SmartSpec, ScheduleFire } from '../types';
import {
  cueAddSplit, playerSpectrumEnable, onScheduleFire, systemSuspend, shutdownNow, powerCancel, radioRecordStart, radioRecordStop, addSongToPlaylist, createPlaylist, deletePlaylist, getConfig, getLyrics, getSong, getSongs, libraryFacets,
  listPlaylistItems, listPlaylists, listRecent, onScanProgress, playerLoad, playerPause, updatePlaylist, updatePlaylistOrder,
  playerPlay, playerPrepare, playerSetNext, playerClearNext, playerSeek, playerSetCrossfade, playerSetEq, playerSetMode, playerSetNormalize, playerSetPreamp, playerSetEqEnabled, playerSetFx, playerSetVolume, playerStatus,
  removeFromPlaylist, revealInExplorer, saveConfig, saveLyrics, scanFolders, searchSongs, setLyricsOffset, songPlayed, songsByField,
  listMusicFolders, browseFolder, addMusicFolder, takeOpenedFile, songByPath, onOpenFile,
  pickM3u, pickM3uSave, importM3u, exportM3u, smtcUpdate,
  playerSetDefaultPlayer,
  writeTagsBatch, coverThumb, listRadio, saveRadio, renameRadio, deleteRadio,
  classifyDrop,
  addBookmark, recordListen, setRating, setGlobalHotkeys, playerStop, addSmartRule, listSmartRules, smartPlaylistSongs, getSmartSpec, saveSmartSpec,
  playerSetReplayGainMode, playerSetVolumeNormalization, playerSetRgPreampHas, playerSetRgPreampNone, playerSetAlbumContext,
  playerSetVolumeCurve, playerSetLoudnessCompensation,
  playerSetFadeSettings, playerSetGapMs, playerSetSilenceRemoval,
} from '../lib/api';
import { TrackTable, type SortKey } from './TrackTable';
import { ViewSettings } from './ViewSettings';
import { PlaylistTools } from './PlaylistTools';
import { SmartEditor } from './SmartEditor';
import { BookmarksView } from './Bookmarks';
import { Stars } from './Stars';
import { HotkeySettings } from './HotkeySettings';
import { StatsView } from './Stats';
import { ACTIONS, DEFAULT_HOTKEYS, actionFor, comboFromEvent, globalBindings, parseHotkeys, type Hotkeys } from './hotkeys';
import { onManualSwitch, onSnapshot, type Listen } from './listen';
import { emptySpec } from './smartSpec';
import { filterAcross } from './playlistTools';
import {
  buildRows, cloneView, parseViewConfig, rowKey, sortSongs, viewKey, DEFAULT_VIEW, type ColumnKey, type ViewConfig,
} from './listView';
import { EqPanel, RadioView, SettingsView, TagView } from './Tools';
import { BatchTagTools } from './BatchTagTools';
import { BatchConvert } from './BatchConvert';
import { ScheduleView } from './ScheduleView';
import { ALARM_VOLUME, rampSteps } from './scheduleText';
import { Spectrum } from './Spectrum';
import { OutputBadge, OutputDeviceSelect, useAudioOutput } from './AudioOutput';
import { SEED_VERSION, flatBands, mergeSeeds, parsePresets, type EqPreset, type PresetBind } from './eq';
import { FX_DEFAULT, parseAuto, pickAutoPreset, sceneFx, type AutoEq, type Fx, type Scene } from './fx';
import { sessionRestoreActions } from './openWithRestore';
import { emptySession, parseSession, type Session } from './session';
import { decideNext, nextRequestAction, type DecideNextInput } from './nextTrack';

type View = 'all' | 'artists' | 'albums' | 'genres' | 'folders' | 'playlist' | 'queue' | 'recent' | 'bookmarks' | 'stats' | 'radio' | 'tags' | 'convert' | 'schedule' | 'settings';

type OpenTab = { key: string; kind: 'all' | 'recent' | 'queue' | 'playlist'; playlistId?: number; name: string };

type NextTrackRequest = {
  songId: number;
  token: number;
  fromQueue: boolean;
  capacityAtSend: number;
};

type NextTrackPlan = {
  playSeq: number;
  songId: number;
  order: Song[];
  queue: Song[];
  mode: PlayMode;
  stopAfterCurrent: boolean;
  clearEpoch: number;
  declaredAbsent: boolean;
  failed: Set<string>;
  randomPreselected: string | null;
};

const ALL_TAB: OpenTab = { key: 'all', kind: 'all', name: '全部歌曲' };

function persistTabs(next: OpenTab[]) {
  const ids = next.filter((tab) => tab.kind === 'playlist' && tab.playlistId).map((tab) => tab.playlistId);
  saveConfig('playlist_tabs', JSON.stringify(ids)).catch(() => {});
}

function fmt(ms: number) {
  if (!isFinite(ms) || ms < 0) return '0:00';
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${m}:${String(sec).padStart(2, '0')}`;
}

function techLine(song: Song | null) {
  if (!song) return '';
  const format = song.format || '未知';
  const br = song.bitrate && song.bitrate > 0 ? `${song.bitrate} kbps` : '未知';
  const sr = song.sample_rate && song.sample_rate > 0 ? `${song.sample_rate} Hz` : '未知';
  return `${format}　${br}　${sr}`;
}

function catalog(id: number | null) {
  return id ? `SL-${String(id).padStart(3, '0')}` : 'SL----';
}

function parseLrc(raw: string): LyricLine[] {
  const lines: LyricLine[] = [];
  for (const rawLine of raw.split(/\r?\n/)) {
    const times: number[] = [];
    const re = /\[(\d+):(\d+(?:[.:]\d+)?)\]/g;
    let rest = rawLine;
    let match: RegExpExecArray | null;
    while ((match = re.exec(rawLine))) {
      const min = Number(match[1]);
      const secPart = match[2];
      const [secText, frac = ''] = secPart.split(/[.:]/);
      const fracMs = frac.length >= 3 ? Number(frac.slice(0, 3)) : frac.length === 2 ? Number(frac) * 10 : frac.length === 1 ? Number(frac) * 100 : 0;
      times.push(min * 60000 + Number(secText) * 1000 + fracMs);
      rest = rest.replace(match[0], '');
    }
    if (!times.length) continue;
    const text = rest.trim();
    for (const time_ms of times) lines.push({ time_ms, text });
  }
  return lines.sort((a, b) => a.time_ms - b.time_ms);
}

function modeCopy(mode: PlayMode) {
  if (mode === 'All') return { short: '全部', title: '重複全部。再按切到隨機' };
  if (mode === 'Random') return { short: '隨機', title: '隨機播放。再按切到單曲重複' };
  if (mode === 'Single') return { short: '單曲', title: '單曲重複。再按回到順序播放' };
  return { short: '順序', title: '這首播完就停，不會自動接下一首。再按切到重複全部' };
}

export default function Shell() {
  const [view, setView] = useState<View>('all');
  const [facet, setFacet] = useState<string | null>(null);
  const [facets, setFacets] = useState<{ key: string; count: number }[]>([]);
  const [songs, setSongs] = useState<Song[]>([]);
  // 顯示設定（P2-1）：目前清單用的設定、全域預設、收合中的組、封面縮圖快取。
  const [listView, setListView] = useState<ViewConfig>(DEFAULT_VIEW);
  const [defaultView, setDefaultView] = useState<ViewConfig>(DEFAULT_VIEW);
  const [listViewKey, setListViewKey] = useState(viewKey(null));
  const [viewOpen, setViewOpen] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [bookmarkNonce, setBookmarkNonce] = useState(0);
  // 評分（P2-4）：自動評分預設開；寫回檔案標籤預設關。
  const [autoRatingOn, setAutoRatingOn] = useState(true);
  const [ratingWriteTags, setRatingWriteTags] = useState(false);
  // 目前這一次播放（以 play_seq 區分）；closed = 已經記過略過或聽完。
  const listenRef = useRef<Listen>(null);
  const durationRef = useRef(0);
  // 快捷鍵（P2-6）
  const [hotkeys, setHotkeys] = useState<Hotkeys>(DEFAULT_HOTKEYS);
  const hotkeysRef = useRef<Hotkeys>(DEFAULT_HOTKEYS);
  hotkeysRef.current = hotkeys;
  const [globalFailed, setGlobalFailed] = useState<string[]>([]);
  const actionRef = useRef<(action: string) => void>(() => {});
  // 智慧歌單編輯器（P2-5）：playlistId 為 null 表示新增。
  const [batchTools, setBatchTools] = useState<Song[] | null>(null);
  const [convertTargets, setConvertTargets] = useState<Song[]>([]);
  const [smartEdit, setSmartEdit] = useState<{ playlistId: number | null; name: string; spec: SmartSpec } | null>(null);
  // 在所有開著的歌單裡找（P2-2 預審 #6）。
  const [searchAll, setSearchAll] = useState(false);
  const [acrossRows, setAcrossRows] = useState<Song[]>([]);
  const [collapsed, setCollapsed] = useState<Record<string, string[]>>({});
  const [covers, setCovers] = useState<Record<number, string | null>>({});
  // 外觀（設計方向分支）：外觀 × 明暗
  const [look, setLook] = useState<Look>(() => parseLook(localStorage.getItem('sl-look')));
  const [scheme, setScheme] = useState<Scheme>(() => parseScheme(localStorage.getItem('sl-scheme')));
  const [navOpen, setNavOpen] = useState(false);
  useEffect(() => {
    applyLook(look, scheme);
    localStorage.setItem('sl-look', look);
    localStorage.setItem('sl-scheme', scheme);
    if (scheme !== 'system') return;
    const mq = window.matchMedia?.('(prefers-color-scheme: light)');
    const on = () => applyLook(look, scheme);
    mq?.addEventListener?.('change', on);
    return () => mq?.removeEventListener?.('change', on);
  }, [look, scheme]);
  const coverPending = useRef(new Set<number>());
  const defaultViewRef = useRef<ViewConfig>(DEFAULT_VIEW);
  defaultViewRef.current = defaultView;
  // 啟動讀到預設之後重新套一次目前清單的設定。
  const [viewEpoch, setViewEpoch] = useState(0);
  const [scrollNonce, setScrollNonce] = useState(0);
  const [renameDraft, setRenameDraft] = useState('');
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [searchNote, setSearchNote] = useState('');
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  const [playlistId, setPlaylistId] = useState<number | null>(null);
  const [query, setQuery] = useState('');
  const [sortKey, setSortKey] = useState<SortKey>('title');
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('asc');
  const [activeId, setActiveId] = useState<number | null>(null);
  // 「封面沉浸」：背景與強調色跟著正在播放的封面
  const activeCover = activeId && activeId > 0 ? covers[activeId] ?? null : null;
  useEffect(() => {
    const el = document.documentElement;
    let alive = true;
    if (!activeCover) { el.style.removeProperty('--cover-rgb'); el.style.removeProperty('--accent-rgb'); el.style.removeProperty('--accent-rgb-light'); return; }
    void coverColor(activeCover).then((rgb) => {
      if (!alive || !rgb) return;
      el.style.setProperty('--cover-rgb', rgb.join(' '));
      el.style.setProperty('--accent-rgb', accentFrom(rgb, 0.68).join(' '));
      el.style.setProperty('--accent-rgb-light', accentFrom(rgb, 0.4).join(' '));
    });
    return () => { alive = false; };
  }, [activeCover]);
  // 正在播放區的封面（P3-1）：換封面後清掉快取，這裡會重抓。
  useEffect(() => {
    if (!activeId || activeId <= 0 || covers[activeId] !== undefined || coverPending.current.has(activeId)) return;
    const id = activeId;
    coverPending.current.add(id);
    coverThumb(id)
      .then((url) => setCovers((cur) => ({ ...cur, [id]: url })))
      .catch(() => setCovers((cur) => ({ ...cur, [id]: null })));
  }, [activeId, covers]);
  const [playing, setPlaying] = useState(false);
  const [position, setPosition] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolume] = useState(0.7);
  const [muted, setMuted] = useState(false);
  const [mode, setMode] = useState<PlayMode>('Sequence');
  const [queue, setQueue] = useState<Song[]>([]);
  const [order, setOrder] = useState<Song[]>([]);
  const [lines, setLines] = useState<LyricLine[]>([]);
  const [lyricOffset, setLyricOffset] = useState(0);
  const [lyricDraft, setLyricDraft] = useState('');
  const [m3uMissing, setM3uMissing] = useState<string[]>([]);
  const [tabs, setTabs] = useState<OpenTab[]>([ALL_TAB]);
  const [lyricsOpen, setLyricsOpen] = useState(true);
  const [queueName, setQueueName] = useState('');
  const [smartList, setSmartList] = useState(false);
  const [smartName, setSmartName] = useState('');
  const [smartKind, setSmartKind] = useState('played');
  const [smartGenre, setSmartGenre] = useState('');
  const [mini, setMini] = useState(false);
  const [eq, setEq] = useState<number[]>(flatBands());
  const [eqEnabled, setEqEnabled] = useState(true);
  const [eqOpen, setEqOpen] = useState(false);
  const [fx, setFx] = useState<Fx>({ ...FX_DEFAULT });
  const [autoEq, setAutoEq] = useState<AutoEq>({ enabled: false, fallback: '' });
  const [autoNote, setAutoNote] = useState('');
  const [preamp, setPreamp] = useState(0);
  const [normalize, setNormalize] = useState(false);
    const [crossfade, setCrossfade] = useState(0);
    const [gain, setGain] = useState(1);
    // 後端快照的實際 EQ 取樣率（null＝無播放路徑）；只在值改變時更新，避免每 250 ms 重繪。
    const [eqSampleRateHz, setEqSampleRateHz] = useState<number | null>(null);
    const eqSampleRateRef = useRef<number | null>(null);
    const [rgMode, setRgMode] = useState<'off' | 'track' | 'album' | 'auto'>('auto');
    const [volumeNormMode, setVolumeNormMode] = useState<'replaygain' | 'peak' | 'off'>('replaygain');
    const [rgPreampHas, setRgPreampHas] = useState(0);
    const [rgPreampNone, setRgPreampNone] = useState(-6);
    const [isAlbumContext, setIsAlbumContext] = useState(false);
    const [appliedRgDb, setAppliedRgDb] = useState<number | null>(null);
    const [appliedPreampDb, setAppliedPreampDb] = useState<number>(0);
    const [hasRg, setHasRg] = useState(false);
    const [rgSource, setRgSource] = useState('');
    const [volumeCurve, setVolumeCurve] = useState<'log' | 'linear'>('log');
    const [loudnessCompensation, setLoudnessCompensation] = useState(false);
    const [fadePlayMs, setFadePlayMs] = useState(150);
    const [fadePauseMs, setFadePauseMs] = useState(150);
    const [fadeResumeMs, setFadeResumeMs] = useState(150);
    const [fadeStopMs, setFadeStopMs] = useState(150);
    const [fadeSeekMs, setFadeSeekMs] = useState(30);
    const [fadeSwitchMs, setFadeSwitchMs] = useState(300);
    const [gapMs, setGapMs] = useState(0);
    const [silenceRemoval, setSilenceRemoval] = useState(false);
    const [volumeDb, setVolumeDb] = useState<number | null>(null);
    const [eqPresets, setEqPresets] = useState<EqPreset[]>([]);
  const [presetDraft, setPresetDraft] = useState('');
  const [selectedPreset, setSelectedPreset] = useState<string | null>(null);
  const [selected, setSelected] = useState<number[]>([]);
  const [menu, setMenu] = useState<{ x: number; y: number; song: Song } | null>(null);
  const [plMenu, setPlMenu] = useState<{ x: number; y: number; id: number; name: string } | null>(null);
  const [newName, setNewName] = useState('');
  const [scan, setScan] = useState('');
  const [scanErrors, setScanErrors] = useState<{ path: string; reason: string }[]>([]);
  const [engineError, setEngineError] = useState('');
  const [radioTitle, setRadioTitle] = useState('');
  const [batchDraft, setBatchDraft] = useState<{ artist: string; album: string; genre: string; year: string }>({ artist: '', album: '', genre: '', year: '' });
  const [sleepSeconds, setSleepSeconds] = useState(0);
  const [stopAfterCurrent, setStopAfterCurrent] = useState(false);
  const stopAfterCurrentRef = useRef(stopAfterCurrent);
  stopAfterCurrentRef.current = stopAfterCurrent;
  const sleepRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const audio = useAudioOutput();
  const [defaultPlayer, setDefaultPlayer] = useState(false);
  const [offset, setOffset] = useState(0);
  const [hasMore, setHasMore] = useState(true);
  const activeRef = useRef<number | null>(null);
  const orderRef = useRef<Song[]>([]);
  const modeRef = useRef<PlayMode>('Sequence');
  // types.PlayMode（大寫）↔ nextTrack PlayMode（小寫）的轉換，decideNext 輸入用小寫
  const MODE_TO_NEXT: Record<PlayMode, import('./nextTrack').PlayMode> = {
    Sequence: 'sequence',
    Single: 'single',
    All: 'all',
    Random: 'random',
  };
  const endedRef = useRef(false);
  const volRef = useRef(0.7);
  const mutedRef = useRef(false);
  const eqRef = useRef<number[]>(flatBands());
  const eqOnRef = useRef(true);
  const fxRef = useRef<Fx>({ ...FX_DEFAULT });
  const autoSongRef = useRef<number | null>(null);
  const preampRef = useRef(0);
  const normRef = useRef(false);
  const fadeRef = useRef(0);
  const positionRef = useRef(0);
  const queueRef = useRef<Song[]>([]);
  const sessionRef = useRef<Session>(emptySession());
  const hydratedRef = useRef(false);
  const resumeToken = useRef(0);
  const lastFlushRef = useRef(0);
  const flushNowRef = useRef<() => Promise<void>>(async () => {});
  const viewRef = useRef<View>('all');
  const [convertMounted, setConvertMounted] = useState(false);
  // 跨歌單篩選時清單混著別的歌單的項目，Delete 不能動它們（右鍵也不給「從歌單移除」）。
  const searchAllRef = useRef(false);
  const miniRef = useRef(false);
  const selectedRef = useRef<number[]>([]);
  const playlistIdRef = useRef<number | null>(null);
  const shownRef = useRef<Song[]>([]);
  const playSongRef = useRef<(song: Song, list?: Song[]) => Promise<void>>(async () => {});
  const openPlaylistRef = useRef<(id: number, name?: string) => Promise<void>>(async () => {});

  // SP3：新流程的狀態
  const nextRequestedRef = useRef<NextTrackRequest | null>(null);
  const nextAcceptedRef = useRef<NextTrackRequest | null>(null);
  const nextPlanRef = useRef<NextTrackPlan | null>(null);
  const playSeqRef = useRef<number | null>(null);              // 已認領的最大 play_seq（避免重複副作用；手動播放不歸零）
  const pollBusyRef = useRef(false);
  const pendingManualRef = useRef<{ token: number } | null>(null); // 手動載入等待 ack（token 相符才釋放）
  const reqTokenRef = useRef(0);                               // 手動載入＋自動預取共用的請求者單調計數器
  const reqSeedPromiseRef = useRef<Promise<void> | null>(null); // 首次取號前以收到的最大 token 種入（只做一次）

  const snapshot = (): Session => ({
    volume: volRef.current,
    muted: mutedRef.current,
    mode: modeRef.current,
    eq: eqRef.current.slice(),
    eqEnabled: eqOnRef.current,
    fx: { ...fxRef.current },
    preamp: preampRef.current,
    normalize: normRef.current,
    crossfade: fadeRef.current,
    songId: activeRef.current && activeRef.current > 0 ? activeRef.current : null,
    positionMs: Math.max(0, Math.round(positionRef.current)),
    queueIds: queueRef.current.map((s) => s.id).filter((id) => id > 0).slice(0, 500),
  });
  flushNowRef.current = async () => {
    if (!hydratedRef.current) return;
    const body = snapshot();
    sessionRef.current = body;
    lastFlushRef.current = Date.now();
    await saveConfig('session', JSON.stringify(body));
  };

  const active = songs.find((s) => s.id === activeId) ?? order.find((s) => s.id === activeId) ?? null;
  const fileName = active?.path?.split(/[/\\]/).pop() || '';
  const playingName = radioTitle || active?.title || fileName || '未選擇';
  const shown = useMemo(() => {
    if (view === 'playlist' && searchAll && query.trim()) return acrossRows;
    const list = view === 'queue' ? queue : songs;
    const q = query.trim().toLowerCase();
    const filtered = q && view !== 'all' ? list.filter((s) => `${s.title} ${s.artist} ${s.album} ${s.path}`.toLowerCase().includes(q)) : list;
    if (view === 'recent' || view === 'queue' || view === 'playlist' || (view === 'albums' && facet)) return filtered;
    return sortSongs(filtered, sortKey, sortDir);
  }, [songs, queue, view, query, sortKey, sortDir, facet, searchAll, acrossRows]);
  // 分組後攤平的列；`ordered` 是依分組排好、全部展開的曲目順序，播放、選取範圍、拖曳都用它。
  const collapsedSet = useMemo(() => new Set(collapsed[listViewKey] ?? []), [collapsed, listViewKey]);
  const { rows: tableRows, ordered } = useMemo(() => buildRows(shown, listView, collapsedSet), [shown, listView, collapsedSet]);
  const totalMs = ordered.reduce((n, s) => n + (s.duration_ms || 0), 0);

  const loadAll = useCallback(async (reset = true) => {
    const off = reset ? 0 : offset;
    const page = await getSongs(400, off, sortKey, sortDir);
    setSongs((prev) => reset ? page : [...prev, ...page]);
    setHasMore(page.length === 400);
    setOffset(off + page.length);
  }, [offset, sortKey, sortDir]);

  const openRecent = async () => {
    setQuery('');
    setFacet(null);
    setView('recent');
    try {
      const rows = await listRecent(200);
      setSongs(rows);
      setHasMore(false);
    } catch (e) {
      setSongs([]);
      setEngineError(e instanceof Error ? e.message : String(e));
    }
  };

  const openFacet = async (field: 'artist' | 'album' | 'genre' | 'folder') => {
    setView(field === 'artist' ? 'artists' : field === 'album' ? 'albums' : field === 'genre' ? 'genres' : 'folders');
    setFacet(null);
    setFacets(await libraryFacets(field));
  };

  const openSongs = async (field: string, value: string) => {
    setFacet(value);
    setSongs(await songsByField(field, value, 2000, 0, sortKey, sortDir));
    setHasMore(false);
  };

  // 快速切換頁籤時，比較晚回來的舊歌單結果不能蓋掉新的（不然 Delete 會用到舊歌單的項目）
  const openSeqRef = useRef(0);
  const openPlaylist = async (id: number, name?: string) => {
    const seq = ++openSeqRef.current;
    const stale = () => seq !== openSeqRef.current;
    setTabs((cur) => {
      const key = `pl-${id}`;
      if (cur.some((tab) => tab.key === key)) return cur;
      const label = name || playlists.find((row) => row.id === id)?.name || '歌單';
      const next = [...cur, { key, kind: 'playlist' as const, playlistId: id, name: label }];
      persistTabs(next);
      return next;
    });
    setView('playlist');
    setPlaylistId(id);
    setFacet(null);
    const rules = await listSmartRules(id).catch(() => []);
    if (stale()) return;
    const isSmart = !!playlists.find((row) => row.id === id)?.is_smart || !!(await listPlaylists().catch(() => [])).find((row) => row.id === id)?.is_smart;
    if (stale()) return;
    if (rules.length || isSmart) {
      const smart = await smartPlaylistSongs(id, 5000, 0);
      if (stale()) return;
      setSmartList(true);
      setSongs(smart);
      setHasMore(false);
      return;
    }
    const items = await listPlaylistItems(id);
    if (stale()) return;
    setSmartList(false);
    // 每一列帶著自己的 playlist_items.id；同一首出現兩次也分得開（P2 預審 #3）。
    const list = items.flatMap((i) => {
      if (i.song) return [{ ...i.song, item_id: i.id }];
      const flat = i as unknown as Song & { song_id?: number };
      if (!flat.path) return [];
      return [{ ...flat, id: flat.song_id || i.song_id || flat.id, item_id: i.id }];
    });
    setSongs(list);
    setHasMore(false);
  };
  openPlaylistRef.current = openPlaylist;

  // 顯示設定：歌單用自己的 playlist_view:<id>，沒有就用預設；其他清單一律用預設 playlist_view:default。
  const viewSaveTimer = useRef<number | null>(null);
  const changeListView = (next: ViewConfig, immediate = true) => {
    setListView(next);
    if (listViewKey === viewKey(null)) setDefaultView(next);
    if (viewSaveTimer.current) window.clearTimeout(viewSaveTimer.current);
    const key = listViewKey;
    const save = () => { saveConfig(key, JSON.stringify(next)).catch((e) => setEngineError(String(e))); };
    // 拖欄寬時每一格都會呼叫，等手停下來再寫，不要密集寫隨身碟。
    if (immediate) save(); else viewSaveTimer.current = window.setTimeout(save, 500);
  };
  useEffect(() => {
    const key = view === 'playlist' && playlistId ? viewKey(playlistId) : viewKey(null);
    let gone = false;
    setSelected([]);
    getConfig(key).then((raw) => {
      if (gone) return;
      setListViewKey(key);
      setListView(parseViewConfig(raw, defaultViewRef.current));
    }).catch(() => {
      if (gone) return;
      setListViewKey(key);
      setListView(cloneView(defaultViewRef.current));
    });
    return () => { gone = true; };
  }, [view, playlistId, viewEpoch]);

  useEffect(() => {
    if (!(view === 'playlist' && searchAll && query.trim())) return;
    let gone = false;
    const ids = tabs.filter((t) => t.kind === 'playlist' && t.playlistId).map((t) => t.playlistId as number)
      .filter((id) => !playlists.find((pl) => pl.id === id)?.is_smart);
    // 打字時等停下來 300 ms 才重抓，不然每個字都要把所有開著的歌單整份讀一次
    const timer = window.setTimeout(() => { void (async () => {
      const lists = [];
      for (const id of ids) {
        if (gone) return;
        const items = await listPlaylistItems(id).catch(() => []);
        lists.push({ playlistId: id, rows: items.flatMap((i) => i.song ? [{ ...i.song, item_id: i.id }] : []) });
      }
      if (!gone) setAcrossRows(filterAcross(lists, query));
    })(); }, 300);
    return () => { gone = true; window.clearTimeout(timer); };
  }, [view, searchAll, query, tabs, playlists]);

  const pinTab = (tab: OpenTab) => {
    setTabs((cur) => {
      if (cur.some((row) => row.key === tab.key)) return cur;
      const next = [...cur, tab];
      persistTabs(next);
      return next;
    });
  };

  const openTab = async (tab: OpenTab) => {
    setQuery('');
    setFacet(null);
    if (tab.kind === 'all') {
      setView('all');
      setPlaylistId(null);
      setSmartList(false);
      await loadAll(true);
      return;
    }
    if (tab.kind === 'recent') {
      pinTab(tab);
      setSmartList(false);
      await openRecent();
      return;
    }
    if (tab.kind === 'queue') {
      pinTab(tab);
      setView('queue');
      setPlaylistId(null);
      setSmartList(false);
      return;
    }
    if (tab.playlistId) await openPlaylist(tab.playlistId, tab.name);
  };

  const closeTab = (key: string) => {
    if (key === 'all') return;
    const idx = tabs.findIndex((tab) => tab.key === key);
    const next = tabs.filter((tab) => tab.key !== key);
    const kept = next.length ? next : [ALL_TAB];
    setTabs(kept);
    persistTabs(kept);
    const active = view === 'playlist' && playlistId ? `pl-${playlistId}` : view === 'recent' ? 'recent' : view === 'queue' ? 'queue' : 'all';
    if (key === active) {
      const neighbor = kept[Math.max(0, Math.min(idx - 1, kept.length - 1))];
      void openTab(neighbor);
    }
  };

  useEffect(() => {
    const tokenAtStart = resumeToken.current;
    (async () => {
      try {
        const pls = await listPlaylists();
        setPlaylists(pls);
        {
          const hk = parseHotkeys(await getConfig('hotkeys').catch(() => null));
          setHotkeys(hk);
          hotkeysRef.current = hk;
          if (Object.keys(hk.global).length) void registerGlobal(hk);
        }
        setAutoRatingOn((await getConfig('auto_rating').catch(() => null)) !== 'false');
        setRatingWriteTags((await getConfig('rating_write_tags').catch(() => null)) === 'true');
        const savedDefault = parseViewConfig(await getConfig(viewKey(null)).catch(() => null));
        defaultViewRef.current = savedDefault;
        setDefaultView(savedDefault);
        setViewEpoch((n) => n + 1);
        try {
          const rawTabs = await getConfig('playlist_tabs');
          const ids = JSON.parse(rawTabs || '[]') as number[];
          const restored = (Array.isArray(ids) ? ids : []).flatMap((id) => {
            const row = pls.find((pl) => pl.id === id);
            return row ? [{ key: `pl-${row.id}`, kind: 'playlist' as const, playlistId: row.id, name: row.name }] : [];
          });
          if (restored.length) {
            setTabs((cur) => {
              const extras = cur.filter((tab) => tab.key !== 'all' && !restored.some((row) => row.key === tab.key));
              return [ALL_TAB, ...restored, ...extras];
            });
          }
          const lyricsFlag = await getConfig('lyrics_open');
          if (lyricsFlag === '0') setLyricsOpen(false);
        } catch { /* 沒有存過頁籤就維持全部歌曲 */ }
        try {
          // 舊版 10 段／18 段預設換算成 20 段保留；種子只補沒有同名的，使用者覆寫或刪掉的不動。
          const raw = await getConfig('eq_presets');
          const seeded = await getConfig('eq_presets_seed').catch(() => null);
          const parsed = parsePresets(raw);
          const merged = mergeSeeds(parsed, seeded ?? null);
          setEqPresets(merged.presets);
          const migrated = !!raw && JSON.stringify(parsed) !== raw;
          if (merged.changed || migrated) {
            await saveConfig('eq_presets', JSON.stringify(merged.presets)).catch(() => {});
            await saveConfig('eq_presets_seed', SEED_VERSION).catch(() => {});
          }
          setAutoEq(parseAuto(await getConfig('eq_auto').catch(() => null)));
        } catch { /* 讀不到預設就維持空清單，不擋開啟 */ }
        const folders = await listMusicFolders();
        const first = await getSongs(1, 0, 'title', 'asc');
        if (folders.length > 0 && first.length === 0) {
          setScan(`正在掃描 ${folders.map((f) => f.path).join('、')}`);
          const done = await scanFolders(folders.map((f) => f.path));
          setScan(done.current_file || '掃描完成');
        }
        await loadAll(true);
      } catch (e) {
        setEngineError(String(e));
      }
      try {
        const raw = await getConfig('session');
        const saved = parseSession(raw);
        volRef.current = saved.volume;
        mutedRef.current = saved.muted;
        modeRef.current = saved.mode;
        eqRef.current = saved.eq;
        eqOnRef.current = saved.eqEnabled;
        fxRef.current = saved.fx;
        preampRef.current = saved.preamp;
        normRef.current = saved.normalize;
        fadeRef.current = saved.crossfade;
        positionRef.current = saved.positionMs;
        setVolume(saved.volume);
        setMuted(saved.muted);
        setMode(saved.mode);
        setEq(saved.eq);
        setEqEnabled(saved.eqEnabled);
        setFx(saved.fx);
        setPreamp(saved.preamp);
        setNormalize(saved.normalize);
        setCrossfade(saved.crossfade);
        const restore = sessionRestoreActions(tokenAtStart, resumeToken.current, saved.muted);
        await playerSetVolume(restore.silenceForMute ? 0 : (saved.volume || 0.7));
        await playerSetMode(saved.mode);
        await playerSetEq(saved.eq);
        await playerSetEqEnabled(saved.eqEnabled);
        await playerSetFx(saved.fx);
        await playerSetPreamp(saved.preamp);
        await playerSetNormalize(saved.normalize);
        await playerSetCrossfade(saved.crossfade);
        const queued: Song[] = [];
        for (const id of saved.queueIds) {
          const row = await getSong(id).catch(() => null);
          if (row) queued.push(row);
        }
        queueRef.current = queued;
        setQueue(queued);
        const token = tokenAtStart;
        const claimed = () => !sessionRestoreActions(token, resumeToken.current, saved.muted).prepareSavedSong;
        if (saved.songId && !claimed()) {
          const song = await getSong(saved.songId).catch(() => null);
          if (song && token === resumeToken.current) {
            activeRef.current = song.id;
            setActiveId(song.id);
            setOrder([song]);
            orderRef.current = [song];
            setPosition(saved.positionMs);
            setDuration(song.duration_ms || 0);
            setPlaying(false);
            setRadioTitle('');
            hydratedRef.current = true;
            const lyric = await getLyrics(song.id).catch(() => null);
            if (token === resumeToken.current) {
              setLines(lyric?.lines ?? []);
              setLyricOffset(lyric?.offset_ms ?? 0);
            }
            if (token === resumeToken.current) {
              await playerPrepare(song.path, song.id, saved.positionMs, resumeToken.current);
            }
          }
        }
        hydratedRef.current = true;
      } catch (e) {
        setEngineError(e instanceof Error ? e.message : String(e));
      }
    })();
    const un = onScanProgress((p) => {
      setScan(`${p.stage} ${p.scanned}/${p.total} ${p.current_file}`);
      setScanErrors(p.errors);
    });
    return () => { un.then((fn) => fn()); };
  }, []);

  useEffect(() => {
    if (!hydratedRef.current) return;
    eqRef.current = eq;
    eqOnRef.current = eqEnabled;
    fxRef.current = fx;
    preampRef.current = preamp;
    normRef.current = normalize;
    fadeRef.current = crossfade;
    queueRef.current = queue;
    volRef.current = volume;
    mutedRef.current = muted;
    modeRef.current = mode;
    const timer = window.setTimeout(() => { void flushNowRef.current().catch((e) => setEngineError(String(e))); }, 400);
    return () => window.clearTimeout(timer);
  }, [volume, muted, mode, eq, eqEnabled, fx, preamp, normalize, crossfade, queue]);

  useEffect(() => {
    if (sleepRef.current) { clearInterval(sleepRef.current); sleepRef.current = null; }
    let remaining = sleepSeconds;
    if (remaining > 0) {
      sleepRef.current = setInterval(() => {
        remaining -= 1;
        setSleepSeconds(remaining);
        if (remaining <= 0) {
          playerPause().catch(() => {});
          setStopAfterCurrent(false);
          clearInterval(sleepRef.current!);
          sleepRef.current = null;
        }
      }, 1000);
    }
    return () => { if (sleepRef.current) clearInterval(sleepRef.current); sleepRef.current = null; };
  }, [sleepSeconds]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    import('@tauri-apps/api/window').then(({ getCurrentWindow }) => {
      const win = getCurrentWindow();
      win.onCloseRequested(async (event) => {
        event.preventDefault();
        try {
          await Promise.race([
            flushNowRef.current(),
            new Promise((resolve) => window.setTimeout(resolve, 1500)),
          ]);
          if (miniRef.current) {
            const { LogicalSize } = await import('@tauri-apps/api/dpi');
            await Promise.race([
              (async () => {
                await win.setAlwaysOnTop(false);
                await win.setMinSize(new LogicalSize(900, 600));
                await win.setSize(new LogicalSize(1200, 800));
              })(),
              new Promise((resolve) => window.setTimeout(resolve, 800)),
            ]);
          }
        } catch { /* 寫不進去也要能關 */ }
        if (!gone) {
          try {
            await win.destroy();
          } catch { /* 權限被拒時，Rust 的關閉後備仍會結束程序 */ }
        }
      }).then((fn) => {
        if (gone) fn();
        else unlisten = fn;
      }).catch(() => {});
    }).catch(() => {});
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  function observeRequestTokens(status: EngineSnapshot) {
    reqTokenRef.current = Math.max(
      reqTokenRef.current, status.nowToken, status.nextToken, status.manualLoadTokenHighWater,
      status.lastManualLoadResult?.token ?? 0, status.nextRequestResult?.token ?? 0,
    );
  }

  async function nextRequestToken() {
    if (!reqSeedPromiseRef.current) {
      reqSeedPromiseRef.current = playerStatus().then(s => {
        observeRequestTokens(s);
      }).catch(e => { reqSeedPromiseRef.current = null; throw e; });
    }
    await reqSeedPromiseRef.current;
    return ++reqTokenRef.current;
  }

  /** 手動換歌：這一首播不到 30% 就算略過（P2-4）。自然換曲不經過這裡。 */
  function closeListenManual() {
    const { next, skip } = onManualSwitch(listenRef.current, positionRef.current, durationRef.current);
    listenRef.current = next;
    if (skip) recordListen(skip, 'skip').then((auto) => patchSong(skip, { auto_rating: auto })).catch(() => {});
  }

  /** 把某首歌的欄位改動套到畫面上的各個清單（曲庫、佇列、播放順序）。 */
  function patchSong(id: number, patch: Partial<Song>) {
    const apply = (list: Song[]) => list.some((row) => row.id === id) ? list.map((row) => row.id === id ? { ...row, ...patch } : row) : list;
    setSongs(apply);
    setQueue((cur) => { const next = apply(cur); queueRef.current = next; return next; });
    setOrder((cur) => { const next = apply(cur); orderRef.current = next; return next; });
  }

  const rate = async (targets: Song[], stars: number | null) => {
    const ids = targets.map((row) => row.id).filter((id) => id > 0);
    if (!ids.length) return;
    try {
      const result = await setRating(ids, stars);
      for (const id of ids) patchSong(id, { rating: stars });
      if (result.failed.length) setEngineError(`評分已存，但這些檔案沒寫進標籤：${result.failed.join('；')}`);
      else setEngineError('');
    } catch (e) {
      setEngineError(e instanceof Error ? e.message : String(e));
    }
  };

  async function manualLoad(path: string, id: number) {
    closeListenManual();
    const intent = resumeToken.current;
    nextRequestedRef.current = null;
    nextAcceptedRef.current = null;
    nextPlanRef.current = null;
    pendingManualRef.current = null;
    const token = await nextRequestToken();
    if (intent !== resumeToken.current) return;
    pendingManualRef.current = {token};
    try { await playerLoad(path,id,token); }
    catch(e) { if (pendingManualRef.current?.token === token) pendingManualRef.current = null; throw e; }
  }

  // 從指定位置開始播（書籤）：先 prepare 到那個位置再 play，不會先從頭漏出聲音（business-logic：player_load 會立刻開始播）。
  async function manualPrepareAndPlay(path: string, id: number, positionMs: number) {
    closeListenManual();
    const intent = resumeToken.current;
    nextRequestedRef.current = null;
    nextAcceptedRef.current = null;
    nextPlanRef.current = null;
    pendingManualRef.current = null;
    const token = await nextRequestToken();
    if (intent !== resumeToken.current) return;
    pendingManualRef.current = { token };
    try {
      await playerPrepare(path, id, positionMs, token);
      await playerPlay();
    } catch (e) { if (pendingManualRef.current?.token === token) pendingManualRef.current = null; throw e; }
  }

  const playAt = async (song: Song, positionMs: number) => {
    if (song.missing) {
      setEngineError(`缺檔，無法播放：${song.path}`);
      return;
    }
    const intent = ++resumeToken.current;
    setOrder([song]);
    orderRef.current = [song];
    activeRef.current = song.id;
    setActiveId(song.id);
    setPlaying(true);
    setEngineError('');
    setRadioTitle('');
    setPosition(positionMs);
    positionRef.current = positionMs;
    setDuration(song.duration_ms || 0);
    try {
      await manualPrepareAndPlay(song.path, song.id, positionMs);
      if (intent !== resumeToken.current) return;
      await playerSetVolume(mutedRef.current ? 0 : volRef.current);
      void flushNowRef.current();
    } catch (e) {
      if (intent !== resumeToken.current) return;
      setEngineError(e instanceof Error ? e.message : String(e));
      setPlaying(false);
    }
  };

  /** 在目前播放位置加書籤（快捷鍵、右鍵選單、頁尾按鈕共用）。 */
  const addBookmarkHere = async () => {
    const id = activeRef.current;
    if (!id || id <= 0 || radioTitle) {
      setEngineError('要先播放曲庫裡的歌才能加書籤');
      return;
    }
    try {
      await addBookmark(id, Math.round(positionRef.current));
      setBookmarkNonce((n) => n + 1);
      setEngineError('');
      setScan(`已在 ${fmt(positionRef.current)} 加書籤`);
    } catch (e) {
      setEngineError(e instanceof Error ? e.message : String(e));
    }
  };
  const addBookmarkRef = useRef(addBookmarkHere);
  addBookmarkRef.current = addBookmarkHere;

  async function registerGlobal(h: Hotkeys) {
    try {
      const result = await setGlobalHotkeys(globalBindings(h));
      const label = (line: string) => {
        const i = line.indexOf('：');
        const key = i > 0 ? line.slice(0, i) : '';
        const name = ACTIONS.find((a) => a.key === key)?.label;
        return name ? `${name}${line.slice(i)}` : line;
      };
      setGlobalFailed(result.failed.map(label));
    } catch (e) {
      setGlobalFailed([e instanceof Error ? e.message : String(e)]);
    }
  }

  const changeHotkeys = (next: Hotkeys) => {
    const globalChanged = JSON.stringify(next.global) !== JSON.stringify(hotkeysRef.current.global);
    setHotkeys(next);
    hotkeysRef.current = next;
    saveConfig('hotkeys', JSON.stringify(next)).catch((e) => setEngineError(String(e)));
    if (globalChanged) void registerGlobal(next);
  };

  const playSong = async (song: Song, list = shown) => {
    if (song.missing) {
      setEngineError(`缺檔，無法播放：${song.path}`);
      setPlaying(false);
      return;
    }
    const intent = ++resumeToken.current;
    setOrder(list);
    orderRef.current = list;
    activeRef.current = song.id;
    setActiveId(song.id);
    setPlaying(true);
    setEngineError('');
    setRadioTitle('');
    endedRef.current = false;
    // SP3：不提前記歷史/消耗佇列；副作用改在新 play_seq 出現時統一處理
    const songId = song.id > 0 ? song.id : 0;
    try {
      await manualLoad(song.path, songId);
      // 保險 playerPlay() 已移除：後端在淡出歸零後自動播放（由 done_target / SwitchLoad 處理）
      if (intent !== resumeToken.current) return;
      await playerSetVolume(mutedRef.current ? 0 : volRef.current);
      if (intent !== resumeToken.current) return;
      positionRef.current = 0;
      void flushNowRef.current();
    } catch (e) {
      if (intent !== resumeToken.current) return;
      setEngineError(e instanceof Error ? e.message : String(e));
      setPlaying(false);
    }
  };
  playSongRef.current = playSong;

  useEffect(() => {
    const open = async (path: string) => {
      resumeToken.current += 1;
      try {
        let found: Song | null = null;
        try {
          found = await songByPath(path);
        } catch {
          found = null;
        }
        if (found) {
          await playSong(found, [found]);
          return;
        }
        const title = path.split(/[/\\]/).pop() || path;
        const ghost: Song = { id: 0, path, title, duration_ms: 0, file_mtime: 0, play_count: 0, start_ms: 0, end_ms: 0 };
        setOrder([ghost]);
        orderRef.current = [ghost];
        activeRef.current = 0;
        setActiveId(0);
        setPlaying(true);
        setRadioTitle('');
        setEngineError('');
        await manualLoad(path, 0);
      } catch (e) {
        setEngineError(e instanceof Error ? e.message : String(e));
        setPlaying(false);
      }
    };
    takeOpenedFile().then((p) => { if (p) open(p); }).catch((e) => setEngineError(String(e)));
    const poll = window.setInterval(() => {
      takeOpenedFile().then((p) => { if (p) open(p); }).catch(() => {});
    }, 400);
    const un = onOpenFile((path) => { open(path); });
    return () => {
      window.clearInterval(poll);
      un.then((fn) => fn());
    };
  }, []);

  const stepRef = useRef<(dir: 1 | -1, reason?: 'user' | 'ended') => void>(() => {});
  const step = async (dir: 1 | -1, reason: 'user' | 'ended' = 'user') => {
    if (dir === 1 && queue.length) {
      const [head, ...rest] = queue;
      queueRef.current = rest;
      setQueue(rest);
      await playSong(head, [head, ...rest]);
      return;
    }
    if (reason === 'ended' && stopAfterCurrent) {
      setStopAfterCurrent(false);
      setPlaying(false);
      return;
    }
    if (reason === 'ended' && modeRef.current === 'Sequence') {
      setPlaying(false);
      return;
    }
    const list = orderRef.current.length ? orderRef.current : shown;
    const i = list.findIndex((s) => s.id === activeRef.current);
    if (reason === 'ended' && modeRef.current === 'Single' && list[i]) {
      await playSong(list[i], list);
      return;
    }
    if (modeRef.current === 'Random' && dir === 1) {
      const pick = list[Math.floor(Math.random() * list.length)];
      if (pick) await playSong(pick, list);
      return;
    }
    const n = list[i + dir] ?? (modeRef.current === 'All' ? list[dir === 1 ? 0 : list.length - 1] : null);
    if (n) await playSong(n, list);
    else setPlaying(false);
  };
  stepRef.current = step;
  const playingRef = useRef(playing);
  playingRef.current = playing;

  useEffect(() => {
    const un = import('@tauri-apps/api/event').then(({ listen }) => listen<string>('transport', (event) => {
      const kind = event.payload;
      if (kind === 'next') { stepRef.current(1); return; }
      if (kind === 'prev') { stepRef.current(-1); return; }
      if (kind === 'pause' || (kind === 'toggle' && playingRef.current)) {
        playerPause().catch((err) => setEngineError(String(err)));
        void flushNowRef.current().catch((err) => setEngineError(String(err)));
        return;
      }
      if (kind === 'play' || kind === 'toggle') playerPlay().catch((err) => setEngineError(String(err)));
    }));
    return () => { un.then((fn) => fn()); };
  }, []);

  useEffect(() => {
    const un = import('@tauri-apps/api/event').then(({ listen }) => listen<string>('hotkey', (event) => actionRef.current(event.payload)));
    return () => { un.then((fn) => fn()).catch(() => {}); };
  }, []);

  useEffect(() => {
    const matchesNextPlan = (plan: NextTrackPlan, status: EngineSnapshot) =>
      plan.playSeq === status.playSeq &&
      plan.songId === status.songId &&
      plan.order === orderRef.current &&
      plan.queue === queueRef.current &&
      plan.mode === modeRef.current &&
      plan.stopAfterCurrent === stopAfterCurrentRef.current;

    const planNext = (status: EngineSnapshot) => {
      const current = nextPlanRef.current;
      if (current && matchesNextPlan(current, status)) return current;
      const plan: NextTrackPlan = {
        playSeq: status.playSeq, songId: status.songId,
        order: orderRef.current, queue: queueRef.current,
        mode: modeRef.current, stopAfterCurrent: stopAfterCurrentRef.current,
        clearEpoch: status.nextClearEpoch, declaredAbsent: false,
        failed: new Set(), randomPreselected: null,
      };
      nextPlanRef.current = plan;
      nextRequestedRef.current = null;
      return plan;
    };

    const enqueueNext = async (status: EngineSnapshot, isCurrent: () => boolean) => {
      if (status.kind !== 'file' || status.playSeq <= 0) return;
      const plan = planNext(status);
      const stillCurrent = () => isCurrent() && nextPlanRef.current === plan && matchesNextPlan(plan, status);
      if (plan.declaredAbsent || !stillCurrent()) return;

      const capacityEpoch = status.nextCapacityEpoch ?? 0;
      const requested = nextRequestedRef.current;
      if (status.nextClearEpoch > plan.clearEpoch) {
        plan.clearEpoch = status.nextClearEpoch;
        nextRequestedRef.current = null;
      } else if (requested) {
        const action = nextRequestAction(requested, status.nextRequestResult, capacityEpoch);
        if (action === 'hold') return;
        if (action === 'skip') plan.failed.add(String(requested.songId));
        nextRequestedRef.current = null;
      }

      const input: DecideNextInput = {
        reason: 'ended',
        playlist: plan.order.map((song) => String(song.id)),
        queue: plan.queue.map((song) => String(song.id)),
        mode: MODE_TO_NEXT[plan.mode],
        playAfterEnd: plan.stopAfterCurrent,
        currentSong: String(plan.songId),
        randomPreselected: plan.randomPreselected,
        failed: plan.failed,
      };
      const result = decideNext(input);
      plan.randomPreselected = result.randomPreselected;
      if (!stillCurrent()) return;
      if (result.removedFromQueue.length > 0) {
        const removed = new Set(result.removedFromQueue);
        const queue = plan.queue.filter((song) => !removed.has(String(song.id)));
        plan.queue = queue;
        queueRef.current = queue;
        setQueue(queue);
      }

      if (result.song == null || result.stopEnqueueing) {
        await playerClearNext(true, plan.playSeq);
        if (stillCurrent()) plan.declaredAbsent = true;
        return;
      }

      const songId = Number(result.song);
      const nextSong = plan.order.find((song) => song.id === songId)
        ?? plan.queue.find((song) => song.id === songId);
      if (!nextSong || nextSong.missing) {
        plan.failed.add(result.song);
        return;
      }

      const token = await nextRequestToken();
      if (!stillCurrent()) return;
      try {
        await playerSetNext(nextSong.path, songId, token, plan.playSeq);
      } catch (error) {
        if (stillCurrent()) plan.failed.add(result.song);
        throw error;
      }
      if (stillCurrent()) {
        nextRequestedRef.current = { songId, token, fromQueue: result.fromQueue, capacityAtSend: capacityEpoch };
      }
    };

    let disposed = false;
    const t = setInterval(async () => {
      if (pollBusyRef.current || disposed) return;
      pollBusyRef.current = true;
      const intent = resumeToken.current;
      const currentPoll = () => !disposed && resumeToken.current === intent;
      try {
        const s = await playerStatus();
        if (!currentPoll()) return;
        audio.acceptSnapshot(s);
        observeRequestTokens(s);
        const pending = pendingManualRef.current;
        if (pending) {
          const receipt = s.lastManualLoadResult;
          if (receipt?.token === pending.token) {
            pendingManualRef.current = null;
            if (receipt.outcome === 'failed') {
              playSeqRef.current = Math.max(playSeqRef.current ?? 0, s.playSeq);
              setEngineError(s.error || '載入失敗');
              setPlaying(false);
              return;
            }
          } else if (s.manualLoadTokenHighWater > pending.token) {
            pendingManualRef.current = null;
          } else {
            return;
          }
        }
        const observedNext = nextRequestedRef.current;
        if (observedNext?.token === s.nextToken) nextAcceptedRef.current = observedNext;
        setPosition(s.positionMs);
              if (s.kind !== 'radio') {
                positionRef.current = s.positionMs;
                setDuration(s.durationMs);
                durationRef.current = s.durationMs;
              }
        // 聽完／略過（P2-4）：新的 play_seq 出現而上一首沒有被手動換掉，就是自然播完（listen.ts）。
        {
          const { next, complete } = onSnapshot(listenRef.current, { kind: s.kind, playSeq: s.playSeq, songId: s.songId, ended: s.ended });
          listenRef.current = next;
          if (complete) recordListen(complete, 'complete').then((auto) => patchSong(complete, { auto_rating: auto })).catch(() => {});
        }
              setPlaying(s.isPlaying);
              setGain(s.appliedGain);
              const nextEqRate = s.eqSampleRateHz ?? null;
              if (nextEqRate !== eqSampleRateRef.current) {
                eqSampleRateRef.current = nextEqRate;
                setEqSampleRateHz(nextEqRate);
              }
              // ReplayGain 狀態同步
              if (s.appliedReplaygainDb !== undefined) setAppliedRgDb(s.appliedReplaygainDb);
              if (s.appliedPreampDb !== undefined) setAppliedPreampDb(s.appliedPreampDb);
              if (s.hasReplaygain !== undefined) setHasRg(s.hasReplaygain);
              if (s.rgMode !== undefined) setRgMode(s.rgMode);
              if (s.volumeNormMode !== undefined) setVolumeNormMode(s.volumeNormMode);
              if (s.rgSource !== undefined) setRgSource(s.rgSource);
              // 音量曲線與響度補償同步
              if (s.volumeCurve !== undefined) setVolumeCurve(s.volumeCurve);
              if (s.loudnessCompensation !== undefined) setLoudnessCompensation(s.loudnessCompensation);
              // 淡入淡出、曲間停頓、去除靜音同步
              if (s.fadePlayMs !== undefined) setFadePlayMs(s.fadePlayMs);
              if (s.fadePauseMs !== undefined) setFadePauseMs(s.fadePauseMs);
              if (s.fadeResumeMs !== undefined) setFadeResumeMs(s.fadeResumeMs);
              if (s.fadeStopMs !== undefined) setFadeStopMs(s.fadeStopMs);
              if (s.fadeSeekMs !== undefined) setFadeSeekMs(s.fadeSeekMs);
              if (s.fadeSwitchMs !== undefined) setFadeSwitchMs(s.fadeSwitchMs);
              if (s.gapMs !== undefined) setGapMs(s.gapMs);
              if (s.silenceRemoval !== undefined) setSilenceRemoval(s.silenceRemoval);
              // 音量 dB 同步（靜音為 null）
              if (s.volumeDb !== undefined) setVolumeDb(s.volumeDb);
              if (s.error) setEngineError(s.error);
              setRadioTitle(s.kind === 'radio' ? s.streamTitle : '');
        if (s.kind !== 'radio' && s.isPlaying && hydratedRef.current && Date.now() - lastFlushRef.current >= 5000) {
          void flushNowRef.current().catch(() => {});
        }

        // SP3：以 play_seq 變動為唯一副作用觸發點（歷史、佇列消耗、下一首一次到位）；不再輪詢 ended 重載
        if (
          s.kind !== 'radio' &&
          s.songId &&
          s.playSeq > 0 &&
          s.playSeq != null &&
          s.playSeq > (playSeqRef.current ?? 0)
        ) {
          playSeqRef.current = s.playSeq;
          const found =
            orderRef.current.find((x) => x.id === s.songId) ??
            queueRef.current.find((x) => x.id === s.songId) ??
            songs.find((x) => x.id === s.songId);
          if (found) {
            activeRef.current = s.songId;
            setActiveId(s.songId);
            if (!orderRef.current.some((song) => song.id === s.songId)) {
              const order = [found, ...orderRef.current];
              orderRef.current = order;
              setOrder(order);
            }
            setDuration(found.duration_ms || 0);
            const completed = [nextRequestedRef.current, nextAcceptedRef.current]
              .find((request) => request?.token === s.nowToken && request.songId === s.songId);
            if (completed?.fromQueue && queueRef.current[0]?.id === s.songId) {
              queueRef.current = queueRef.current.slice(1);
              setQueue(queueRef.current);
            }
            nextRequestedRef.current = null;
            nextAcceptedRef.current = null;
            await enqueueNext(s, currentPoll).catch(() => {});
            if (!currentPoll()) return;
            // 記播放（只一次）；歌詞若已過期則丟棄
            await songPlayed(s.songId).catch(() => {});
            if (!currentPoll()) return;
            const lyric = await getLyrics(s.songId);
            if (!currentPoll() || activeRef.current !== s.songId || playSeqRef.current !== s.playSeq) return;
            setLines(lyric?.lines ?? []);
            setLyricOffset(lyric?.offset_ms ?? 0);
          }
        } else if (s.kind === 'file' && s.playSeq > 0) {
          await enqueueNext(s, currentPoll).catch(() => {});
        }
        if (!s.ended) endedRef.current = false;
      } catch { /* 視窗還沒接上後端時不刷錯誤 */ }
      finally { pollBusyRef.current = false; }
    }, 250);
    return () => { disposed = true; clearInterval(t); };
  }, [songs]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
      // 可自訂的本機快捷鍵（P2-6）。按鈕上的空白鍵照舊按按鈕。
      const combo = comboFromEvent(e);
      const action = combo ? actionFor(hotkeysRef.current.local, combo) : null;
      if (action && !(tag === 'BUTTON' && combo === 'Space')) {
        e.preventDefault();
        actionRef.current(action);
        return;
      }
      if (e.code === 'Enter' && tag !== 'BUTTON') {
        const id = selectedRef.current[0];
        const song = shownRef.current.find((row) => rowKey(row) === id);
        if (song) {
          e.preventDefault();
          void playSongRef.current(song, shownRef.current);
        }
      }
      if (e.code === 'Delete' && viewRef.current === 'playlist' && playlistIdRef.current && !searchAllRef.current) {
        e.preventDefault();
        const pid = playlistIdRef.current;
        const ids = new Set(selectedRef.current);
        const rows = shownRef.current.filter((row) => row.item_id && ids.has(rowKey(row)));
        void (async () => {
          let removed = 0;
          for (const row of rows) {
            const itemId = row.item_id;
            if (!itemId) continue;
            await removeFromPlaylist(itemId, pid);
            removed += 1;
          }
          if (removed) {
            setEngineError('');
            setScan(`已從歌單移除 ${removed} 首`);
            await openPlaylistRef.current(pid);
          }
        })().catch((err) => setEngineError(err instanceof Error ? err.message : String(err)));
      }
      if (e.code === 'KeyF' && e.ctrlKey) { e.preventDefault(); document.getElementById('filter')?.focus(); }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [playing, shown]);

  const applyPreset = async (name: string) => {
    const preset = eqPresets.find((p) => p.name === name);
    if (!preset) return;
    setSelectedPreset(name);
    setEq(preset.bands);
    eqRef.current = preset.bands.slice();
    await playerSetEq(preset.bands).catch((e) => setEngineError(String(e)));
    if (typeof preset.preamp === 'number') {
      setPreamp(preset.preamp);
      preampRef.current = preset.preamp;
      await playerSetPreamp(preset.preamp).catch((e) => setEngineError(String(e)));
    }
    void flushNowRef.current().catch(() => {});
  };

  // 參考播放器「依曲目自動調整等化器預設」：每首歌只在換到它時套一次，之後使用者手動改不會被蓋回去。
  useEffect(() => {
    if (!autoEq.enabled || !activeId || autoSongRef.current === activeId) return;
    autoSongRef.current = activeId;
    const pick = pickAutoPreset(active, eqPresets, autoEq);
    if (!pick) { setAutoNote('沒有符合的預設，維持目前曲線'); return; }
    setAutoNote(`自動套用「${pick.preset.name}」：${pick.reason}`);
    if (selectedPreset !== pick.preset.name) void applyPreset(pick.preset.name);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId, autoEq, eqPresets, active]);

  const savePreset = async (bind?: PresetBind) => {
    const name = presetDraft.trim();
    if (!name) {
      setEngineError('預設名稱不能是空的');
      return;
    }
    const next = eqPresets.filter((p) => p.name !== name);
    next.push(bind ? { name, bands: eq.slice(), preamp, bind } : { name, bands: eq.slice(), preamp });
    setEqPresets(next);
    setPresetDraft('');
    setSelectedPreset(name);
    await saveConfig('eq_presets', JSON.stringify(next)).catch((e) => setEngineError(String(e)));
  };

  const deletePreset = async (name: string) => {
    const next = eqPresets.filter((p) => p.name !== name);
    setEqPresets(next);
    setSelectedPreset(null);
    await saveConfig('eq_presets', JSON.stringify(next)).catch((e) => setEngineError(String(e)));
  };

  // 等化器每個變更直接打到音訊執行緒；後端即時換係數，不重開音源。失敗顯示在狀態列。
  const changeBands = (bands: number[]) => {
    setEq(bands);
    setSelectedPreset(null);
    playerSetEq(bands).catch((e) => setEngineError(String(e)));
  };
  const changePreamp = (db: number) => {
    setPreamp(db);
    playerSetPreamp(db).catch((e) => setEngineError(String(e)));
  };
  const changeEqEnabled = (on: boolean) => {
    setEqEnabled(on);
    playerSetEqEnabled(on).catch((e) => setEngineError(String(e)));
  };
  const changeNormalize = (on: boolean) => {
    setNormalize(on);
    playerSetNormalize(on).catch((e) => setEngineError(String(e)));
  };
  const changeCrossfade = (ms: number) => {
      setCrossfade(ms);
      playerSetCrossfade(ms).catch((e) => setEngineError(String(e)));
    };
    const changeRgMode = (mode: 'off' | 'track' | 'album' | 'auto') => {
      setRgMode(mode);
      playerSetReplayGainMode(mode, isAlbumContext).catch((e) => setEngineError(String(e)));
    };
    const changeVolumeNormMode = (mode: 'replaygain' | 'peak' | 'off') => {
      setVolumeNormMode(mode);
      playerSetVolumeNormalization(mode, isAlbumContext).catch((e) => setEngineError(String(e)));
    };
    const changeRgPreampHas = (db: number) => {
      setRgPreampHas(db);
      playerSetRgPreampHas(db).catch((e) => setEngineError(String(e)));
    };
    const changeRgPreampNone = (db: number) => {
      setRgPreampNone(db);
      playerSetRgPreampNone(db).catch((e) => setEngineError(String(e)));
    };
    const changeAlbumContext = (on: boolean) => {
      setIsAlbumContext(on);
      playerSetAlbumContext(on).catch((e) => setEngineError(String(e)));
    };
    const changeVolumeCurve = (curve: 'log' | 'linear') => {
      setVolumeCurve(curve);
      playerSetVolumeCurve(curve).catch((e) => setEngineError(String(e)));
    };
    const changeLoudnessCompensation = (enabled: boolean) => {
      setLoudnessCompensation(enabled);
      playerSetLoudnessCompensation(enabled).catch((e) => setEngineError(String(e)));
    };
    const changeFadeSettings = (playMs: number, pauseMs: number, resumeMs: number, stopMs: number, seekMs: number, switchMs: number) => {
      setFadePlayMs(playMs);
      setFadePauseMs(pauseMs);
      setFadeResumeMs(resumeMs);
      setFadeStopMs(stopMs);
      setFadeSeekMs(seekMs);
      setFadeSwitchMs(switchMs);
      playerSetFadeSettings(playMs, pauseMs, resumeMs, stopMs, seekMs, switchMs).catch((e) => setEngineError(String(e)));
    };
    const changeGapMs = (ms: number) => {
      setGapMs(ms);
      // gap_ms 與 crossfade 雙向互斥
      if (ms > 0) {
        setCrossfade(0);
        playerSetCrossfade(0).catch((e) => setEngineError(String(e)));
      }
      playerSetGapMs(ms).catch((e) => setEngineError(String(e)));
    };
    const changeSilenceRemoval = (enabled: boolean) => {
      setSilenceRemoval(enabled);
      playerSetSilenceRemoval(enabled).catch((e) => setEngineError(String(e)));
    };
    const closeEq = useCallback(() => setEqOpen(false), []);
  const changeFx = (next: Fx) => {
    setFx(next);
    fxRef.current = next;
    playerSetFx(next).catch((e) => setEngineError(String(e)));
  };
  // 情境建議：等化器、前級、音效一起換；音效從預設值開始覆寫，不殘留上一個情境。
  const applyScene = (scene: Scene) => {
    setSelectedPreset(null);
    changeBands(scene.bands.slice());
    changePreamp(scene.preamp);
    if (!eqEnabled) changeEqEnabled(true);
    changeFx(sceneFx(scene));
    setScan(`已套用情境「${scene.name}」`);
  };
  const changeAuto = (next: AutoEq) => {
    setAutoEq(next);
    if (next.enabled && !autoEq.enabled) autoSongRef.current = null;
    saveConfig('eq_auto', JSON.stringify(next)).catch((e) => setEngineError(String(e)));
  };

  const cycleMode = () => {
    const next: PlayMode = mode === 'Sequence' ? 'All' : mode === 'All' ? 'Random' : mode === 'Random' ? 'Single' : 'Sequence';
    setMode(next);
    modeRef.current = next;
    playerSetMode(next).catch((e) => setEngineError(String(e)));
  };

  const actedSongs = (song: Song) => {
    if (!selected.includes(rowKey(song))) return [song];
    const picked = new Set(selected);
    const rows = ordered.filter((row) => picked.has(rowKey(row)));
    return rows.length ? rows : [song];
  };

  const putQueue = (targets: Song[], where: 'next' | 'end') => {
    const ids = new Set(targets.map((row) => row.id));
    const rest = queue.filter((row) => !ids.has(row.id));
    const next = where === 'next' ? [...targets, ...rest] : [...rest, ...targets];
    queueRef.current = next;
    setQueue(next);
  };

  // from／to 是畫面上（依分組攤平後）的位置。依專輯分組時，寫回的順序就是畫面上的順序。
  const reorderPlaylist = async (from: number, to: number) => {
    if (view !== 'playlist' || playlistId == null || query.trim() || from === to) return;
    if (ordered.some((row) => !row.item_id) || from < 0 || to < 0 || from >= ordered.length || to >= ordered.length) {
      setEngineError('歌單順序對不上，請重新打開這個歌單');
      return;
    }
    const next = ordered.slice();
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    setSongs(next);
    try {
      await updatePlaylistOrder(playlistId, next.map((row) => row.item_id as number));
    } catch (e) {
      setEngineError(e instanceof Error ? e.message : String(e));
      await openPlaylist(playlistId);
    }
  };

  const reorderQueue = (from: number, to: number) => {
    if (from === to || from < 0 || to < 0) return;
    setQueue((cur) => {
      if (from >= cur.length || to >= cur.length) return cur;
      const next = cur.slice();
      const [moved] = next.splice(from, 1);
      next.splice(to, 0, moved);
      queueRef.current = next;
      return next;
    });
  };

  const clearQueue = () => {
    queueRef.current = [];
    setQueue([]);
  };

  const saveQueueAsPlaylist = async () => {
    const name = queueName.trim();
    if (!name) {
      setEngineError('歌單名稱不能是空的');
      return;
    }
    const rows = queue.filter((song) => song.id > 0);
    if (!rows.length) {
      setEngineError('佇列裡沒有曲庫裡的歌');
      return;
    }
    try {
      const id = await createPlaylist({ name, sort_order: playlists.length, is_smart: 0 });
      for (let i = 0; i < rows.length; i++) {
        await addSongToPlaylist({ playlist_id: id, song_id: rows[i].id, position: i });
      }
      setQueueName('');
      setPlaylists(await listPlaylists());
      setEngineError('');
      await openPlaylist(id, name);
    } catch (e) {
      setEngineError(e instanceof Error ? e.message : String(e));
    }
  };

  const handleDrop = async (e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    const dt = e.dataTransfer;
    if (!dt) return;
    const text = dt.getData('text/plain');
    const paths = text.split(/\r?\n/).filter((p) => p.trim().length > 0);
    if (!paths.length) return;
    try {
      const result = await classifyDrop(paths);
      for (const dir of result.dirs) {
        await addMusicFolder({ path: dir });
        setScan(`正在掃描 ${dir}`);
        await scanFolders([dir]);
      }
      const filePaths = result.files;
      if (filePaths.length === 0) return;
      if (view === 'playlist' && playlistId != null) {
        let position = 0;
        const existing = await listPlaylistItems(playlistId);
        position = existing.length;
        for (const p of filePaths) {
          const found = await songByPath(p);
          if (found) {
            await addSongToPlaylist({ playlist_id: playlistId, song_id: found.id, position });
            position += 1;
          }
        }
        if (playlistId) await openPlaylist(playlistId);
        setScan(`已將 ${filePaths.length} 個檔案加入歌單`);
        return;
      }
      const first = filePaths[0];
      const found = await songByPath(first);
      if (found) {
        await playSong(found, [found]);
      } else {
        const title = first.split(/[/\\]/).pop() || first;
        const ghost: Song = { id: 0, path: first, title, duration_ms: 0, file_mtime: 0, play_count: 0, start_ms: 0, end_ms: 0 };
        setOrder([ghost]);
        orderRef.current = [ghost];
        activeRef.current = 0;
        setActiveId(0);
        setPlaying(true);
        setRadioTitle('');
        setEngineError('');
        await manualLoad(first, 0);
      }
      for (let i = 1; i < filePaths.length; i++) {
        const f = await songByPath(filePaths[i]);
        if (f) putQueue([f], 'end');
      }
      setScan('');
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const jumpToPlaying = () => {
    if (activeId == null || !shown.some((row) => row.id === activeId)) {
      setEngineError('正在播放的歌不在這個清單');
      return;
    }
    setEngineError('');
    setScrollNonce((n) => n + 1);
  };

  const currentPlaylist = view === 'playlist' && playlistId ? playlists.find((pl) => pl.id === playlistId) ?? null : null;
  const plLocked = !!currentPlaylist?.locked;
  const userPlaylists = playlists.filter((pl) => pl.name !== '全部歌曲' && pl.name !== '最近播放');

  const pushVolume = (slider: number, mute: boolean) => {
    playerSetVolume(mute ? 0 : slider).catch((e) => setEngineError(String(e)));
  };

  const setSliderVolume = (raw: number) => {
    const v = Math.min(1, Math.max(0, Math.round(raw * 100) / 100));
    setVolume(v);
    volRef.current = v;
    const mute = v === 0;
    setMuted(mute);
    mutedRef.current = mute;
    pushVolume(v, mute);
  };

  // P3-5：頻譜，預設關；開關存在設定裡
  const [spectrumOn, setSpectrumOn] = useState(false);
  useEffect(() => { getConfig('spectrum_enabled').then((v) => setSpectrumOn(v === 'true')).catch(() => {}); }, []);
  useEffect(() => { playerSpectrumEnable(spectrumOn && playing).catch(() => {}); }, [spectrumOn, playing]);
  const toggleSpectrum = () => { const next = !spectrumOn; setSpectrumOn(next); saveConfig('spectrum_enabled', next ? 'true' : 'false').catch(() => {}); };

  // P3-4：排程任務的動作。後端時間到就發 schedule-fire，這裡用目前的播放函式執行。
  const [shutdownIn, setShutdownIn] = useState<number | null>(null);
  const rampRef = useRef<ReturnType<typeof setInterval> | null>(null);
  // 使用者自己調音量（滑桿、滾輪、快捷鍵、靜音）時停掉鬧鐘的漸增，不然馬上又被拉回去
  const stopRamp = () => { if (rampRef.current) { clearInterval(rampRef.current); rampRef.current = null; } };
  const userSetVolume = (v: number) => { stopRamp(); setSliderVolume(v); };
  const rampVolume = (to: number, seconds: number, from?: number) => {
    if (rampRef.current) { clearInterval(rampRef.current); rampRef.current = null; }
    if (from !== undefined) setSliderVolume(from);
    if (seconds <= 0) { setSliderVolume(to); return; }
    const steps = rampSteps(from ?? volRef.current, to, seconds);
    let i = 0;
    rampRef.current = setInterval(() => {
      setSliderVolume(steps[i]);
      i += 1;
      if (i >= steps.length && rampRef.current) { clearInterval(rampRef.current); rampRef.current = null; }
    }, 250);
  };
  const scheduleRef = useRef<(f: ScheduleFire) => Promise<void>>(async () => {});
  scheduleRef.current = async (f: ScheduleFire) => {
    const a = f.action;
    const note = (text: string) => setScan(`排程「${f.name}」：${text}`);
    switch (a.kind) {
      case 'next': await step(1); note('下一首'); return;
      case 'pause': await playerPause(); await flushNowRef.current().catch(() => {}); note('已暫停'); return;
      case 'resume': await playerPlay(); note('繼續播放'); return;
      case 'playPlaylist': {
        const pl = playlists.find((p) => p.id === a.playlistId);
        let list: Song[] = [];
        if (pl?.is_smart) list = await smartPlaylistSongs(a.playlistId, 5000, 0);
        else list = (await listPlaylistItems(a.playlistId)).flatMap((i) => (i.song ? [{ ...i.song, item_id: i.id }] : []));
        if (!list.length) { setEngineError(`排程「${f.name}」：歌單是空的或找不到`); return; }
        const first = a.shuffle ? list[Math.floor(Math.random() * list.length)] : list[0];
        if (a.alarm) rampVolume(a.volume ?? ALARM_VOLUME, a.rampSeconds ?? 60, 0.1);
        await playSong(first, list);
        note(`播放「${pl?.name ?? '歌單'}」`);
        return;
      }
      case 'playSong': {
        const song = await getSong(a.songId);
        if (!song) { setEngineError(`排程「${f.name}」：找不到這首歌`); return; }
        if (a.alarm) rampVolume(a.volume ?? ALARM_VOLUME, a.rampSeconds ?? 60, 0.1);
        await playSong(song, [song]);
        note(`播放「${song.title || song.path}」`);
        return;
      }
      case 'volume': rampVolume(a.volume, a.fadeSeconds ?? 0); note(`音量調到 ${Math.round(a.volume * 100)}%`); return;
      case 'recordStart': await radioRecordStart(a.options); note('開始錄音'); return;
      case 'recordStop': await radioRecordStop(); note('停止錄音'); return;
      case 'sleep':
      case 'hibernate':
        await flushNowRef.current().catch(() => {});
        await systemSuspend(a.kind === 'hibernate');
        return;
      case 'shutdown': setShutdownIn(60); note('60 秒後關機，可以取消'); return;
      case 'quit': {
        const { getCurrentWindow } = await import('@tauri-apps/api/window');
        await getCurrentWindow().close(); // 走一般的關閉流程（先寫入工作階段）
        return;
      }
    }
  };
  useEffect(() => {
    const p = onScheduleFire((f) => { scheduleRef.current(f).catch((e) => setEngineError(`排程「${f.name}」失敗：${e instanceof Error ? e.message : String(e)}`)); });
    return () => { p.then((off) => off()).catch(() => {}); };
  }, []);
  useEffect(() => {
    if (shutdownIn === null) return;
    if (shutdownIn <= 0) {
      setShutdownIn(null);
      void flushNowRef.current().catch(() => {}).then(() => shutdownNow()).catch((e) => setEngineError(String(e)));
      return;
    }
    const t = setTimeout(() => setShutdownIn((c) => (c === null ? null : c - 1)), 1000);
    return () => clearTimeout(t);
  }, [shutdownIn]);

  const toggleMute = () => {
    stopRamp();
    if (!muted && volume > 0) {
      setMuted(true);
      mutedRef.current = true;
      pushVolume(volRef.current, true);
      return;
    }
    const restore = volRef.current > 0 ? volRef.current : 0.7;
    volRef.current = restore;
    setVolume(restore);
    setMuted(false);
    mutedRef.current = false;
    pushVolume(restore, false);
  };

  const modeInfo = modeCopy(mode);
  const volumePct = Math.round((muted ? 0 : volume) * 100);

  const lyricAt = (line: LyricLine) => line.time_ms + lyricOffset;
  const lyricIndex = (() => {
    const pos = position;
    let idx = -1;
    for (let i = 0; i < lines.length; i++) if (lyricAt(lines[i]) <= pos) idx = i;
    return idx;
  })();

  const tool = view === 'radio' || view === 'tags' || view === 'convert' || view === 'schedule' || view === 'settings' || view === 'bookmarks' || view === 'stats';
  const facetField = view === 'artists' ? 'artist' : view === 'albums' ? 'album' : view === 'genres' ? 'genre' : view === 'folders' ? 'folder' : null;

  useEffect(() => {
    const title = playingName && playingName !== '未選擇' ? `SonicLedger — ${playingName}` : 'SonicLedger / 音樂隨身聽';
    import('@tauri-apps/api/window').then(({ getCurrentWindow }) => {
      getCurrentWindow().setTitle(title).catch(() => {});
    }).catch(() => {});
  }, [playingName]);

  useEffect(() => {
    if (playingName === '未選擇') return;
    smtcUpdate(playingName, active?.artist || radioTitle || '', playing).catch(() => {});
  }, [playingName, playing, active?.artist, radioTitle]);

  useEffect(() => {
    document.querySelector('[data-lyric-now="1"]')?.scrollIntoView({ block: 'nearest' });
  }, [lyricIndex, activeId]);

  viewRef.current = view;
  if (view === 'convert' && !convertMounted) setConvertMounted(true);
  searchAllRef.current = searchAll && !!query.trim();
  selectedRef.current = selected;
  playlistIdRef.current = playlistId;
  shownRef.current = ordered;
  const activeTabKey = view === 'playlist' && playlistId ? `pl-${playlistId}` : view === 'recent' ? 'recent' : view === 'queue' ? 'queue' : view === 'all' && !facet ? 'all' : '';

  const toggleMini = async () => {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    const { LogicalSize } = await import('@tauri-apps/api/dpi');
    const win = getCurrentWindow();
    if (!mini) {
      miniRef.current = true;
      setMini(true);
      // Wait for React to render mini layout before resizing
      await new Promise(r => setTimeout(r, 50));
      await win.setMinSize(new LogicalSize(360, 140));
      await win.setSize(new LogicalSize(480, 200));
      await win.setAlwaysOnTop(true);
      return;
    }
    await win.setAlwaysOnTop(false);
    miniRef.current = false;
    setMini(false);
    // Wait for React to render normal layout before resizing
    await new Promise(r => setTimeout(r, 50));
    await win.setMinSize(new LogicalSize(900, 600));
    await win.setSize(new LogicalSize(1200, 800));
  };

  // 快捷鍵的動作（本機與全域共用）。每次 render 更新，所以用的是最新的狀態。
  actionRef.current = (action: string) => {
    const seek = (deltaMs: number) => {
      if (radioTitle) return;
      const ms = Math.max(0, Math.min(positionRef.current + deltaMs, durationRef.current || Number.MAX_SAFE_INTEGER));
      positionRef.current = ms;
      setPosition(ms);
      playerSeek(ms).catch((err) => setEngineError(String(err)));
    };
    switch (action) {
      case 'play_pause':
        if (playingRef.current) {
          playerPause().catch((err) => setEngineError(String(err)));
          void flushNowRef.current().catch((err) => setEngineError(String(err)));
        } else playerPlay().catch((err) => setEngineError(String(err)));
        break;
      case 'stop': playerStop().catch((err) => setEngineError(String(err))); void flushNowRef.current().catch(() => {}); break;
      case 'prev': void stepRef.current(-1); break;
      case 'next': void stepRef.current(1); break;
      case 'volume_up': userSetVolume(volRef.current + 0.05); break;
      case 'volume_down': userSetVolume(volRef.current - 0.05); break;
      case 'mute': toggleMute(); break;
      case 'seek_forward': seek(hotkeysRef.current.seekSeconds * 1000); break;
      case 'seek_back': seek(-hotkeysRef.current.seekSeconds * 1000); break;
      case 'cycle_mode': cycleMode(); break;
      case 'add_bookmark': void addBookmarkRef.current(); break;
      case 'rate_1': case 'rate_2': case 'rate_3': case 'rate_4': case 'rate_5': {
        const target = active && active.id > 0 ? active : null;
        if (target) void rate([target], Number(action.slice(-1)));
        break;
      }
      case 'toggle_eq': changeEqEnabled(!eqOnRef.current); break;
      case 'toggle_mini': void toggleMini().catch((err) => setEngineError(String(err))); break;
      case 'show_hide':
        // 本機觸發時視窗一定在前景，所以是藏起來；全域的顯示／隱藏在 Rust 端處理。
        import('@tauri-apps/api/window').then(({ getCurrentWindow }) => getCurrentWindow().hide()).catch((err) => setEngineError(String(err)));
        break;
      default: break;
    }
  };

  if (mini) {
    return (
      <div className="h-screen flex flex-col justify-center gap-2 bg-[var(--ground)] text-[var(--ink)] px-3 py-2" style={playing ? { boxShadow: 'inset 0 0 0 1px var(--accent)' } : undefined}>
        <div className="flex items-center gap-2 min-w-0">
          <span className="text-[11px] tracking-widest text-[var(--accent)] shrink-0">{radioTitle ? 'LIVE' : catalog(activeId)}</span>
          <div className={`now-title text-[15px] leading-snug font-bold min-w-0 flex-1 ${playing ? 'is-on' : ''}`} title={playingName}>
            <span className="ink-pass" aria-hidden="true">{playingName}</span>
            <span className="face">{playingName}</span>
          </div>
          <button type="button" className="round w-auto px-2 text-[11px] shrink-0" onClick={() => { toggleMini().catch((e) => setEngineError(String(e))); }}>還原</button>
        </div>
        {spectrumOn && <Spectrum active={playing} width={440} height={24} />}
        <div className="flex items-center gap-2 min-w-0">
          <button className="round" aria-label="上一首" onClick={() => step(-1)}><SkipBack size={14} /></button>
          <button className="round" aria-label={playing ? '暫停' : '播放'} onClick={() => { if (playing) { playerPause().catch((e) => setEngineError(String(e))); } else playerPlay().catch((e) => setEngineError(String(e))); }}>{playing ? <Pause size={14} /> : <Play size={14} />}</button>
          <button className="round" aria-label="下一首" onClick={() => step(1)}><SkipForward size={14} /></button>
          <span className="num text-[11px] text-[var(--muted)] w-10 shrink-0">{radioTitle ? '直播' : fmt(position)}</span>
          <input aria-label="播放位置" type="range" min={0} max={Math.max(duration, 1)} value={Math.min(position, duration || 1)} disabled={!!radioTitle} style={{ ['--pct' as string]: `${duration > 0 ? Math.min(100, (position / duration) * 100) : 0}%` }} onChange={(e) => { const ms = Number(e.target.value); setPosition(ms); positionRef.current = ms; playerSeek(ms); }} className="line flex-1" />
          <button type="button" className="round" aria-label={muted ? '取消靜音' : '靜音'} onClick={toggleMute}>{muted || volume === 0 ? <VolumeX size={14} /> : <Volume2 size={14} />}</button>
        </div>
      </div>
    );
  }

  return (
    <div className="app-shell h-screen flex flex-col text-[var(--ink)] relative" onClick={() => { setMenu(null); setPlMenu(null); setViewOpen(false); setToolsOpen(false); setNavOpen(false); }} onDragOver={(e) => e.preventDefault()} onDrop={handleDrop}>
      <header className="hdr shrink-0">
        <button type="button" className="round nav-toggle" aria-label="選單" onClick={(e) => { e.stopPropagation(); setNavOpen((v) => !v); }}><Menu size={16} /></button>
        {activeId && activeId > 0 && !radioTitle && covers[activeId]
          ? <img src={covers[activeId] ?? undefined} alt="" className="hdr-cover" />
          : <div className="hdr-cover" aria-hidden="true">{radioTitle ? 'LIVE' : 'SL'}</div>}
        <div className="hdr-meta">
          <div className="hdr-kicker">{radioTitle ? 'LIVE' : catalog(activeId)}{active?.format && !radioTitle ? <span className="fmt">{`　${active.format}${active.sample_rate ? ` · ${(active.sample_rate / 1000).toFixed(1).replace(/\.0$/, '')} kHz` : ''}`}</span> : null}</div>
          <div className={`now-title hdr-title min-w-0 ${playing ? 'is-on' : ''}`} title={playingName}>
            <span className="ink-pass" aria-hidden="true">{playingName}</span>
            <span className="face">{playingName}</span>
          </div>
          <div className="hdr-sub">
            <span className="t" title={active?.artist || ''}>{radioTitle || [active?.artist, active?.album].filter(Boolean).join(' · ') || '尚未播放'}</span>
            {!radioTitle && active && active.id > 0 && (
              <span className="shrink-0"><Stars manual={active.rating} auto={active.auto_rating} showAuto={autoRatingOn} onRate={(n) => { void rate([active], n); }} /></span>
            )}
          </div>
        </div>
        <div className="hdr-lcd" aria-hidden="true">
          <span className="big">{radioTitle ? 'LIVE' : fmt(position)}</span>
          <span className="small">/ {radioTitle ? '--:--' : fmt(duration)}</span>
          {/* 進度格：14 格依播放進度點亮（真實資料，不是假的音量表） */}
          <span className="meter">{Array.from({ length: 14 }, (_, i) => (
            <i key={i} className={!radioTitle && duration > 0 && i < Math.round((position / duration) * 14) ? '' : 'off'} style={{ height: `${6 + i * 1.4}px` }} />
          ))}</span>
        </div>
        <div className="hdr-side">
          <div className="hdr-total">
            <b>{fmt(totalMs)}</b>
            <span>{shown.length} 首</span>
          </div>
          <button type="button" className="round w-auto px-3 text-[12px]" onClick={() => { toggleMini().catch((e) => setEngineError(String(e))); }}>縮小</button>
        </div>
      </header>
      {engineError && <div className="px-5 py-1 text-xs text-[var(--accent)] border-b border-[var(--line)]">{engineError}</div>}
      {m3uMissing.length > 0 && (
        <div className="px-5 py-2 text-xs text-[var(--accent)] border-b border-[var(--line)] max-h-24 overflow-y-auto">
          {m3uMissing.map((line) => <div key={line} className="break-all">{line}</div>)}
        </div>
      )}
      {scan && <div className="px-5 py-1 text-xs text-[var(--muted)] border-b border-[var(--line)]">{scan}</div>}
      {scanErrors.length > 0 && (
        <div className="px-5 py-2 text-xs text-[var(--accent)] border-b border-[var(--line)] max-h-24 overflow-y-auto">
          <div className="mb-1 font-bold text-[var(--accent)]">掃描失敗：</div>
          {scanErrors.map((e, i) => (
            <div key={i} className="break-all text-[var(--ink)]">
              {e.path} — {e.reason}
            </div>
          ))}
        </div>
      )}
      <div className="flex flex-1 min-h-0">
        <nav className={`app-nav w-[208px] shrink-0 border-r border-[var(--line)] py-3 px-2 text-sm overflow-y-auto overflow-x-hidden ${navOpen ? 'is-open' : ''}`} onClick={(e) => e.stopPropagation()}>
          {([
            ['all', '全部歌曲'], ['artists', '演出者'], ['albums', '專輯'], ['genres', '曲風'], ['folders', '資料夾'],
            ['queue', '播放佇列'], ['recent', '最近播放'], ['bookmarks', '書籤'], ['stats', '統計'],
          ] as [View, string][]).map(([id, label]) => (
            <button key={id} className={`flex items-center w-full min-h-9 px-3 text-left leading-5 rounded-sm ${view === id && !facet ? 'bg-[var(--row)] text-[var(--ink)]' : 'text-[var(--muted)]'}`} onClick={() => {
              setQuery('');
              if (id === 'all') void openTab(ALL_TAB);
              else if (id === 'artists') openFacet('artist');
              else if (id === 'albums') openFacet('album');
              else if (id === 'genres') openFacet('genre');
              else if (id === 'folders') openFacet('folder');
              else if (id === 'recent') void openTab({ key: 'recent', kind: 'recent', name: '最近播放' });
              else if (id === 'queue') void openTab({ key: 'queue', kind: 'queue', name: '播放佇列' });
              else setView(id);
            }}>{label}</button>
          ))}
          <div className="nav-head mt-4 mb-1 px-3 text-[11px] tracking-widest text-[var(--muted)]">歌單</div>
          {userPlaylists.map((pl) => (
            <button key={pl.id} className={`flex items-center w-full min-h-9 px-3 text-left leading-5 rounded-sm ${playlistId === pl.id && view === 'playlist' ? 'bg-[var(--row)] text-[var(--ink)]' : 'text-[var(--muted)]'}`} onClick={() => openTab({ key: `pl-${pl.id}`, kind: 'playlist', playlistId: pl.id, name: pl.name })} onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); setRenameDraft(pl.name); setConfirmDelete(false); setPlMenu({ x: e.clientX, y: e.clientY, id: pl.id, name: pl.name }); }}>
              <span className="truncate">{pl.is_smart ? `${pl.name} · 智慧` : pl.name}</span>
            </button>
          ))}
          <form className="px-3 mt-2" onSubmit={async (e) => {
            e.preventDefault();
            const name = newName.trim();
            if (!name) return;
            const id = await createPlaylist({ name, sort_order: playlists.length, is_smart: 0 });
            setNewName('');
            setPlaylists(await listPlaylists());
            await openPlaylist(id, name);
          }}>
            <input className="field" placeholder="新歌單" value={newName} onChange={(e) => setNewName(e.target.value)} />
          </form>
          <button type="button" className="flex items-center w-full min-h-9 px-3 text-left leading-5 text-[var(--muted)]" onClick={() => setSmartEdit({ playlistId: null, name: '', spec: emptySpec() })}>新增智慧歌單</button>
          <button type="button" className="flex items-center w-full min-h-9 px-3 text-left leading-5 text-[var(--muted)]" onClick={async () => {
            try {
              const picked = await pickM3u();
              if (!picked) return;
              const result = await importM3u(picked);
              setM3uMissing(result.missing);
              setPlaylists(await listPlaylists());
              if (result.playlist_id) {
                await openPlaylist(result.playlist_id, result.name);
                setEngineError(result.missing.length ? `已匯入 ${result.matched} 首。下面這些路徑對不到。` : '');
              } else {
                setEngineError('沒有對到曲庫的歌，沒有建立歌單');
              }
            } catch (e) {
              setEngineError(e instanceof Error ? e.message : String(e));
            }
          }}>匯入 m3u</button>
          <div className="mt-4 mb-1 px-3 text-[11px] tracking-widest text-[var(--muted)]">工具</div>
          {(['radio', 'tags', 'convert', 'schedule', 'settings'] as View[]).map((id) => (
            <button key={id} className={`flex items-center w-full min-h-9 px-3 text-left leading-5 rounded-sm ${view === id ? 'bg-[var(--row)] text-[var(--ink)]' : 'text-[var(--muted)]'}`} onClick={() => { if (id === 'convert') { const picked = new Set(selected); setConvertTargets(ordered.filter((row) => picked.has(rowKey(row)) && row.id > 0)); } setView(id); }}>
              {id === 'radio' ? '電台' : id === 'tags' ? '標籤' : id === 'convert' ? '轉檔' : id === 'schedule' ? '鬧鐘與排程' : '資料夾設定'}
            </button>
          ))}
          <button className={`flex items-center w-full min-h-9 px-3 text-left leading-5 rounded-sm ${eqOpen ? 'text-[var(--accent)]' : 'text-[var(--muted)]'}`} aria-pressed={eqOpen} onClick={() => setEqOpen((v) => !v)}>等化器{eqEnabled ? '' : '（關）'}</button>
        </nav>
        <main className="app-main flex-1 min-w-0 flex flex-col">
          {!tool && (
            <div className="flex items-end gap-1 px-3 border-b border-[var(--line)] overflow-x-auto shrink-0">
              {tabs.map((tab) => {
                const label = tab.kind === 'playlist' ? (playlists.find((row) => row.id === tab.playlistId)?.name || tab.name) : tab.name;
                return (
                  <div key={tab.key} className="flex items-center shrink-0">
                    <button type="button" className={`tab ${tab.key === activeTabKey ? 'is-on' : ''}`} onClick={() => { void openTab(tab); }}>{tab.kind === 'playlist' && playlists.find((row) => row.id === tab.playlistId)?.locked ? <Lock size={11} className="inline mr-1 -mt-0.5" aria-label="已鎖定" /> : null}{label}</button>
                    {tab.kind !== 'all' && <button type="button" className="tab-x" aria-label={`關閉${label}`} title="關閉頁籤，不刪歌單" onClick={() => closeTab(tab.key)}>×</button>}
                  </div>
                );
              })}
            </div>
          )}
          {!tool && facetField && !facet && (
            <div className="overflow-y-auto">
              {facets.map((f) => (
                <button key={f.key} className="w-full text-left h-8 px-[18px] text-sm border-b border-[var(--line-soft)] flex justify-between" onClick={() => openSongs(facetField, f.key)}>
                  <span>{f.key}</span><span className="num text-[var(--accent)]">{f.count}</span>
                </button>
              ))}
              {facets.length === 0 && <div className="p-6 text-sm text-[var(--muted)]">還沒有可分的資料。先到資料夾設定掃描。</div>}
            </div>
          )}
          {!tool && !(facetField && !facet) && (
            <>
              <div className="px-5 py-3 border-b border-[var(--line)] flex flex-wrap gap-x-3 gap-y-2 items-center">
                {view === 'recent' && <span className="shrink-0 text-xs text-[var(--accent)]">最近播放，新的在上</span>}
                {view === 'playlist' && <span className="shrink-0 text-xs text-[var(--muted)]">{smartList ? '智慧歌單，開頁籤時重算，不能拖曳' : plLocked ? '已鎖定，不能改內容' : query.trim() ? '篩選時不能排序' : '拖曳列可調整順序'}</span>}
                {view === 'queue' && <span className="shrink-0 text-xs text-[var(--muted)]">拖曳列可調整佇列。下一首先播佇列</span>}
                {view === 'all' && searchNote && <span className="shrink-0 text-xs text-[var(--accent)]">{searchNote}</span>}
                <input id="filter" className="field flex-[1_1_180px] min-w-0" placeholder="篩選歌名、歌手、專輯，或搜尋曲庫" value={query} onChange={async (e) => {
                  const v = e.target.value;
                  setQuery(v);
                  if (view === 'all' && v.trim()) {
                    const { songs: found, total } = await searchSongs(v.trim(), 80);
                    setSongs(found);
                    setHasMore(false);
                    setSearchNote(total > found.length ? `搜尋到 ${total} 首，先顯示 ${found.length} 首` : '');
                  } else {
                    setSearchNote('');
                    if (view === 'all' && !v.trim()) loadAll(true);
                  }
                }} />
                <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={jumpToPlaying}>回到正在播放</button>
                {view === 'playlist' && smartList && currentPlaylist && (
                  <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={async (e) => {
                    e.stopPropagation();
                    try {
                      const spec = await getSmartSpec(currentPlaylist.id);
                      setSmartEdit({ playlistId: currentPlaylist.id, name: currentPlaylist.name, spec });
                    } catch (err) {
                      setEngineError(err instanceof Error ? err.message : String(err));
                    }
                  }}>編輯規則</button>
                )}
                {view === 'playlist' && !smartList && (
                  <label className="shrink-0 flex items-center gap-1 text-xs text-[var(--muted)]">
                    <input type="checkbox" checked={searchAll} onChange={(e) => setSearchAll(e.target.checked)} />
                    篩選所有開著的歌單
                  </label>
                )}
                {view === 'playlist' && !smartList && currentPlaylist && (
                  <button type="button" className={`round w-auto px-3 text-xs shrink-0 ${toolsOpen ? 'text-[var(--accent)]' : ''}`} aria-pressed={toolsOpen} onClick={(e) => { e.stopPropagation(); setViewOpen(false); setToolsOpen((v) => !v); }}>歌單工具</button>
                )}
                <button type="button" className={`round w-auto px-3 text-xs shrink-0 ${viewOpen ? 'text-[var(--accent)]' : ''}`} aria-pressed={viewOpen} onClick={(e) => { e.stopPropagation(); setToolsOpen(false); setViewOpen((v) => !v); }}>顯示</button>
                {view === 'queue' && (
                  <>
                    <input className="field shrink-0" style={{ width: 112 }} aria-label="佇列歌單名稱" placeholder="歌單名稱" value={queueName} onChange={(e) => setQueueName(e.target.value)} />
                    <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={() => { void saveQueueAsPlaylist(); }}>存成歌單</button>
                    <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={clearQueue}>清空</button>
                  </>
                )}
                {view === 'playlist' && playlistId && (
                  <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={async () => {
                    try {
                      const pl = playlists.find((row) => row.id === playlistId);
                      const dest = await pickM3uSave(pl?.name || '歌單');
                      if (!dest) return;
                      await exportM3u(playlistId, dest);
                      setEngineError('');
                      setScan(`已匯出 ${dest}`);
                    } catch (e) {
                      setEngineError(e instanceof Error ? e.message : String(e));
                    }
                  }}>匯出 m3u</button>
                )}
                <button className="round w-auto px-3 text-xs shrink-0" onClick={async () => {
                  try {
                    const picked = await browseFolder();
                    if (!picked) return;
                    await addMusicFolder({ path: picked });
                    setScan(`正在掃描 ${picked}`);
                    const done = await scanFolders([picked]);
                    setScan(done.current_file || '掃描完成');
                    setView('all');
                    await loadAll(true);
                  } catch (e) {
                    setEngineError(String(e));
                  }
                }}>掃描資料夾</button>
              </div>
              <TrackTable
                rows={tableRows} view={listView} activeId={activeId} playing={playing} selected={selected} sortKey={sortKey} sortDir={sortDir}
                onSort={(k) => {
                  const nextDir = sortKey !== k
                    ? (k === 'file_mtime' || k === 'play_count' || k === 'last_played_at' ? 'desc' : 'asc')
                    : (sortDir === 'asc' ? 'desc' : 'asc');
                  setSortKey(k);
                  setSortDir(nextDir);
                  if (view === 'all') {
                    getSongs(400, 0, k, nextDir).then((page) => {
                      setSongs(page);
                      setOffset(page.length);
                      setHasMore(page.length === 400);
                    }).catch((e) => setEngineError(String(e)));
                  }
                }}
                onSelect={(song, e) => {
                  const key = rowKey(song);
                  if (e.shiftKey && selected.length) {
                    const keys = ordered.map(rowKey);
                    const a = keys.indexOf(selected[0]);
                    const b = keys.indexOf(key);
                    const [lo, hi] = a < b ? [a, b] : [b, a];
                    setSelected(a < 0 ? [key] : keys.slice(lo, hi + 1));
                  } else if (e.ctrlKey) setSelected((cur) => cur.includes(key) ? cur.filter((id) => id !== key) : [...cur, key]);
                  else setSelected([key]);
                }}
                onPlay={(song) => playSong(song, ordered)}
                onContext={(song, x, y) => setMenu({ song, x, y })}
                onNearEnd={() => { if (view === 'all' && hasMore && !query) loadAll(false); }}
                scrollNonce={scrollNonce}
                onReorder={smartList || query.trim() || plLocked ? undefined
                  : view === 'playlist' && (listView.group === 'none' || listView.group === 'album') ? reorderPlaylist
                  : view === 'queue' && listView.group === 'none' ? reorderQueue : undefined}
                onToggleGroup={(key) => setCollapsed((cur) => {
                  const list = cur[listViewKey] ?? [];
                  return { ...cur, [listViewKey]: list.includes(key) ? list.filter((k) => k !== key) : [...list, key] };
                })}
                onResize={(key, px) => changeListView({ ...listView, widths: { ...listView.widths, [key]: px } }, false)}
                renderCell={(key, song) => key === 'rating' ? <Stars manual={song.rating} auto={song.auto_rating} showAuto={autoRatingOn} onRate={song.id > 0 ? (n) => {
                  // 多選時再點同一顆星不是「清除」：清除只看被點的那首，套到全部會把別首的評分也清掉
                  const targets = actedSongs(song);
                  void rate(targets, n === null && targets.length > 1 ? (song.rating ?? null) : n);
                } : undefined} /> : undefined}
                cover={(id) => covers[id]}
                onNeedCover={(id) => {
                  if (coverPending.current.has(id)) return;
                  coverPending.current.add(id);
                  coverThumb(id)
                    .then((url) => setCovers((cur) => ({ ...cur, [id]: url })))
                    .catch(() => setCovers((cur) => ({ ...cur, [id]: null })));
                }}
              />
            </>
          )}
          {view === 'bookmarks' && (
            <BookmarksView
              nonce={bookmarkNonce}
              onError={(text) => setEngineError(text)}
              onPlay={async (b) => {
                const song = await getSong(b.song_id).catch(() => null);
                if (!song) { setEngineError('這首歌已經不在曲庫'); return; }
                await playAt(song, b.position_ms);
              }}
            />
          )}
          {view === 'schedule' && <ScheduleView />}
          {view === 'stats' && <StatsView onError={(text) => setEngineError(text)} />}
          {view === 'radio' && <RadioView onPlay={setRadioTitle} />}
          {view === 'tags' && <TagView song={active} onCoverChanged={(id) => { coverPending.current.delete(id); setCovers((cur) => { const next = { ...cur }; delete next[id]; return next; }); }} />}
          {/* 打開過就一直掛著（切到別的畫面只是藏起來），轉檔進度、取消、完成後關機的倒數才不會因為換畫面而不見 */}
          {(view === 'convert' || convertMounted) && (
            <div hidden={view !== 'convert'}>
              <BatchConvert songs={convertTargets.length ? convertTargets : active && active.id > 0 ? [active] : []} beforeShutdown={() => flushNowRef.current()} />
            </div>
          )}
          {view === 'settings' && (
            <div className="flex-1 overflow-y-auto">
              <SettingsView audio={audio} onScanned={() => loadAll(true)} />
              <div className="px-6 pb-6 max-w-xl space-y-2">
                <h2 className="text-[20px] font-bold">評分</h2>
                <label className="flex items-center gap-2 text-sm">
                  <input type="checkbox" checked={autoRatingOn} onChange={(e) => { setAutoRatingOn(e.target.checked); saveConfig('auto_rating', e.target.checked ? 'true' : 'false').catch((err) => setEngineError(String(err))); }} />
                  顯示自動評分（依聽完與略過次數；播不到 30% 就換歌算略過。手動評分永遠優先）
                </label>
                <label className="flex items-center gap-2 text-sm">
                  <input type="checkbox" checked={ratingWriteTags} onChange={(e) => { setRatingWriteTags(e.target.checked); saveConfig('rating_write_tags', e.target.checked ? 'true' : 'false').catch((err) => setEngineError(String(err))); }} />
                  手動評分時同時寫進檔案標籤（MP3／WAV 寫 POPM，FLAC／Ogg 寫 RATING；其他格式與 CUE 分軌不寫，失敗的逐一列出）
                </label>
              </div>
              <HotkeySettings hotkeys={hotkeys} globalFailed={globalFailed} onChange={changeHotkeys} />
            </div>
          )}
        </main>
        {lyricsOpen && (
        <aside className="app-aside w-[260px] shrink-0 border-l border-[var(--line)] overflow-y-auto overflow-x-hidden">
          {(
            <div className="px-5 py-4">
              <div className="text-[12px] tracking-widest text-[var(--accent)]">{catalog(activeId)}</div>
              <h2 className="text-[16px] leading-snug font-bold mt-2 mb-2 break-words">{playingName}</h2>
              {active?.path && <p className="text-[11px] leading-5 text-[var(--muted)] break-all mb-4">{active.path}</p>}
              {lines.length > 0 && (
                <div className="flex flex-wrap gap-1 mb-3">
                  {[[-1000, '−1 秒'], [-100, '−0.1 秒'], [100, '+0.1 秒'], [1000, '+1 秒']].map(([delta, label]) => (
                    <button key={label} type="button" className="round w-auto px-2 text-[11px]" onClick={async () => {
                      if (!activeId) return;
                      const next = lyricOffset + Number(delta);
                      try {
                        await setLyricsOffset(activeId, next);
                        setLyricOffset(next);
                      } catch (e) {
                        setEngineError(e instanceof Error ? e.message : String(e));
                      }
                    }}>{label}</button>
                  ))}
                  <span className="num text-[11px] text-[var(--muted)] self-center">{lyricOffset === 0 ? '未偏移' : `${lyricOffset > 0 ? '+' : ''}${(lyricOffset / 1000).toFixed(1)} 秒`}</span>
                </div>
              )}
              {lines.length === 0 && active && (
                <form className="mb-4 space-y-2" onSubmit={async (e) => {
                  e.preventDefault();
                  const parsed = parseLrc(lyricDraft);
                  if (!parsed.length) {
                    setEngineError('貼上的內容沒有時間標籤');
                    return;
                  }
                  try {
                    await saveLyrics(active.id, { song_id: active.id, source: 'paste', lines: parsed, offset_ms: lyricOffset });
                    setLines(parsed);
                    setEngineError('');
                  } catch (err) {
                    setEngineError(err instanceof Error ? err.message : String(err));
                  }
                }}>
                  <p className="text-sm text-[var(--muted)]">這首沒有歌詞。可貼上 LRC。</p>
                  <textarea className="field min-h-24" aria-label="貼上歌詞" value={lyricDraft} onChange={(e) => setLyricDraft(e.target.value)} />
                  <button className="round w-auto px-3 text-xs" type="submit">存入歌詞</button>
                </form>
              )}
              {lines.length === 0 && !active && <p className="text-sm text-[var(--muted)]">這首沒有歌詞。</p>}
              {lines.map((line, i) => (
                <button key={`${line.time_ms}-${i}`} data-lyric-now={i === lyricIndex ? '1' : undefined} className={`block text-left w-full py-0.5 text-sm ${i === lyricIndex ? 'lyric-now' : 'text-[var(--muted)]'}`} onClick={() => { const ms = lyricAt(line); positionRef.current = ms; setPosition(ms); playerSeek(ms); }}>
                  {line.text}
                </button>
              ))}
            </div>
          )}
        </aside>
        )}
      </div>
      {shutdownIn !== null && (
        <div className="shrink-0 border-t border-[var(--accent)] px-4 py-2 flex items-center gap-3 text-sm" role="alert">
          <span>排程：{shutdownIn} 秒後關機。</span>
          <button type="button" className="round w-auto px-4" onClick={() => { setShutdownIn(null); setScan('已取消關機'); powerCancel().catch(() => {}); }}>取消關機</button>
        </div>
      )}
      <footer className="app-foot shrink-0 border-t border-[var(--line)] px-4 py-2">
        <div className="flex items-center gap-3 min-w-0">
          {spectrumOn && <Spectrum active={playing} />}
          <button className="round" aria-label="上一首" onClick={() => step(-1)}><SkipBack size={16} /></button>
          <button className="round play-main" aria-label={playing ? '暫停' : '播放'} onClick={() => { if (playing) { playerPause().catch((e) => setEngineError(String(e))); void flushNowRef.current().catch((e) => setEngineError(String(e))); } else playerPlay().catch((e) => setEngineError(String(e))); }}>{playing ? <Pause size={16} /> : <Play size={16} />}</button>
          <button className="round" aria-label="下一首" onClick={() => step(1)}><SkipForward size={16} /></button>
          <button className="round" aria-label="在目前位置加書籤" title="在目前位置加書籤" disabled={!activeId || activeId <= 0 || !!radioTitle} onClick={() => { void addBookmarkHere(); }}><BookmarkPlus size={16} /></button>
          <div className="flex-1 flex items-center gap-3 min-w-0">
            <span className="num text-xs text-[var(--muted)] w-12 shrink-0">{radioTitle ? '直播' : fmt(position)}</span>
            <input aria-label="播放位置" type="range" min={0} max={Math.max(duration, 1)} value={Math.min(position, duration || 1)} disabled={!!radioTitle} style={{ ['--pct' as string]: `${duration > 0 ? Math.min(100, (position / duration) * 100) : 0}%` }} onChange={(e) => { const ms = Number(e.target.value); setPosition(ms); positionRef.current = ms; playerSeek(ms); }} className="line flex-1 min-w-0 w-0" />
            <span className="num text-xs text-[var(--muted)] w-12 shrink-0">{radioTitle ? '' : fmt(duration)}</span>
          </div>
          <div className="flex items-center gap-1.5 shrink-0">
            <button type="button" className="round" aria-label={modeInfo.title} title={modeInfo.title} onClick={cycleMode} style={mode === 'Sequence' ? { color: 'var(--muted)' } : { color: 'var(--accent)', borderColor: 'var(--accent)' }}>
              {mode === 'Random' ? <Shuffle size={15} /> : mode === 'Single' ? <Repeat1 size={15} /> : <Repeat size={15} />}
            </button>
            <span className="foot-wide text-[11px] w-8 shrink-0" style={{ color: mode === 'Sequence' ? 'var(--muted)' : 'var(--accent)' }}>{modeInfo.short}</span>
          </div>
          <div className="flex items-center gap-1.5 shrink-0" onWheel={(e) => userSetVolume((muted ? 0 : volume) + (e.deltaY < 0 ? 0.05 : -0.05))}>
            <button type="button" className="round" aria-label={muted ? '取消靜音' : '靜音'} aria-pressed={muted} title={muted ? '取消靜音' : '靜音'} onClick={toggleMute} style={muted || volume === 0 ? { color: 'var(--accent)', borderColor: 'var(--accent)' } : undefined}>
              {muted || volume === 0 ? <VolumeX size={15} /> : <Volume2 size={15} />}
            </button>
            <input aria-label="音量" aria-valuemin={0} aria-valuemax={100} aria-valuenow={volumePct} aria-valuetext={muted || volume === 0 ? '靜音' : `${volumePct}%`} type="range" min={0} max={1} step={0.01} value={muted ? 0 : volume} className="line w-28" style={{ ['--pct' as string]: `${volumePct}%` }} onChange={(e) => userSetVolume(Number(e.target.value))} />
            <span className="num text-[11px] w-9 shrink-0 text-right text-[var(--muted)]">{muted || volume === 0 ? '靜音' : `${volumePct}%`}</span>
            <span className="foot-wide num text-[11px] shrink-0 text-[var(--muted)] ml-1">{volumeDb === null ? '靜音' : `${volumeDb.toFixed(1)} dB`}</span>
          </div>
        </div>
        <div className="mt-1.5 flex flex-nowrap items-center gap-2 min-w-0 whitespace-nowrap">
          <div className="relative group min-w-0 flex-1 text-[12px] leading-5 text-[var(--ink-2)]" tabIndex={0} aria-describedby="footer-file-detail">
            <div className="truncate">{radioTitle ? `直播　${radioTitle}` : (active ? `${techLine(active)}　${active.path}` : '尚未選擇檔案')}</div>
            <div id="footer-file-detail" className="output-tooltip left-0 max-w-[min(560px,85vw)] [overflow-wrap:anywhere]">
              {radioTitle || active?.path || '尚未選擇檔案'}
              {!radioTitle && (rgSource === 'RG_None' || (hasRg && appliedRgDb !== null)) && <div className="mt-1 text-[var(--accent-soft)]">ReplayGain {rgSource === 'RG_None' ? '（無標籤）' : appliedRgDb === null ? '' : appliedRgDb.toFixed(2) + ' dB'}｜來源 {rgSource}｜模式 {rgMode}｜正規化 {volumeNormMode}｜專輯上下文 {isAlbumContext ? '開' : '關'}</div>}
            </div>
          </div>
          <OutputBadge audio={audio} />
          <span className="foot-wide contents"><OutputDeviceSelect audio={audio} compact /></span>
          <button type="button" className="foot-wide round w-auto px-3 text-xs shrink-0" onClick={() => void audio.refresh(false)} disabled={audio.busy}
            title={audio.issue || undefined}>重整裝置</button>
          <details className="relative shrink-0" onKeyDown={event => {
            if (event.key === 'Escape') {
              event.currentTarget.open = false;
              event.currentTarget.querySelector('summary')?.focus();
            }
          }} onClick={event => {
            if ((event.target as HTMLElement).closest('button')) event.currentTarget.open = false;
          }}>
            <summary className="round flex cursor-pointer items-center w-auto px-3 text-xs list-none">更多</summary>
            <div className="absolute right-0 bottom-full z-30 mb-2 flex flex-col gap-1 rounded border border-[var(--line-strong)] bg-[var(--row)] p-2 shadow-lg">
          <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={() => { void playerSetDefaultPlayer(!defaultPlayer).then(() => setDefaultPlayer(!defaultPlayer)).catch((err) => setEngineError(String(err))); }}>{defaultPlayer ? '取消預設播放器' : '設為預設播放器'}</button>
          <button type="button" className="round w-auto px-3 text-xs shrink-0" onClick={() => {
            if (!lyricsOpen) {
              setLyricsOpen(true);
              saveConfig('lyrics_open', '1').catch(() => {});
            } else {
              setLyricsOpen(false);
              saveConfig('lyrics_open', '0').catch(() => {});
            }
          }}>{lyricsOpen ? '收歌詞' : '歌詞'}</button>
          <button type="button" className={`round w-auto px-3 text-xs shrink-0 ${sleepSeconds > 0 ? 'text-[var(--accent)]' : ''}`} onClick={() => {
            const m = window.prompt('睡眠計時：幾分鐘後暫停（輸入 0 取消）', sleepSeconds > 0 ? String(Math.round(sleepSeconds / 60)) : '');
            const n = Number(m);
            if (!Number.isFinite(n)) return;
            setStopAfterCurrent(false);
            setSleepSeconds(n > 0 ? n * 60 : 0);
          }}>{sleepSeconds > 0 ? `睡眠 ${Math.ceil(sleepSeconds / 60)} 分鐘` : '睡眠計時'}</button>
          <button type="button" className={`round w-auto px-3 text-xs shrink-0 ${stopAfterCurrent ? 'text-[var(--accent)]' : ''}`} onClick={() => {
            setStopAfterCurrent(!stopAfterCurrent);
            if (!stopAfterCurrent) setSleepSeconds(0);
          }} title="這首播完不再播下一首">{stopAfterCurrent ? '結束後不播下一首 ✔' : '結束後不播下一首'}</button>
              <button type="button" className={`round w-auto px-3 text-xs shrink-0 ${spectrumOn ? 'text-[var(--accent)]' : ''}`} onClick={toggleSpectrum} title="在底部顯示頻譜（預設關）">{spectrumOn ? '頻譜 ✔' : '頻譜'}</button>
              <div className="mt-1 pt-2 border-t border-[var(--line)] text-[11px] text-[var(--muted)] px-1">外觀</div>
              <div className="flex gap-1">{LOOKS.map(([k, label]) => <button key={k} type="button" className={`round w-auto px-3 text-xs ${look === k ? 'text-[var(--accent)]' : ''}`} onClick={() => setLook(k)}>{label}</button>)}</div>
              <div className="flex gap-1">{SCHEMES.map(([k, label]) => <button key={k} type="button" className={`round w-auto px-3 text-xs ${scheme === k ? 'text-[var(--accent)]' : ''}`} onClick={() => setScheme(k)}>{label}</button>)}</div>
            </div>
          </details>
        </div>
      </footer>
      {menu && (() => {
        const targets = actedSongs(menu.song);
        const many = targets.length > 1 ? `（${targets.length} 首）` : '';
        return (
        <div className="fixed z-20 bg-[var(--row)] border border-[var(--line-strong)] text-sm min-w-[200px]" style={{ left: menu.x, top: menu.y }} onClick={(e) => e.stopPropagation()}>
          {targets.length > 1 && (
            <form className="px-3 py-2 space-y-2" onSubmit={async (e) => {
              e.preventDefault();
              const artist = batchDraft.artist.trim() || undefined;
              const album = batchDraft.album.trim() || undefined;
              const genre = batchDraft.genre.trim() || undefined;
              const year = batchDraft.year.trim() ? Number(batchDraft.year) : undefined;
              if (!artist && !album && !genre && year === undefined) {
                setEngineError('沒有要改的欄位');
                return;
              }
              try {
                const result = await writeTagsBatch({ song_ids: targets.map((s) => s.id), artist, album, genre, year });
                setEngineError('');
                setScan(`批次標籤：${result.updated} 首已改，${result.failed.length} 首失敗`);
                if (result.failed.length) setEngineError(result.failed.join('；'));
                setMenu(null);
              } catch (e) {
                setEngineError(e instanceof Error ? e.message : String(e));
              }
            }}>
              <div className="text-xs text-[var(--muted)] mb-1">批次標籤（${targets.length} 首）</div>
              <input className="field" placeholder="歌手（空白不改）" value={batchDraft.artist} onChange={(e) => setBatchDraft({ ...batchDraft, artist: e.target.value })} />
              <input className="field" placeholder="專輯（空白不改）" value={batchDraft.album} onChange={(e) => setBatchDraft({ ...batchDraft, album: e.target.value })} />
              <input className="field" placeholder="曲風（空白不改）" value={batchDraft.genre} onChange={(e) => setBatchDraft({ ...batchDraft, genre: e.target.value })} />
              <input className="field" placeholder="年份（空白不改）" value={batchDraft.year} onChange={(e) => setBatchDraft({ ...batchDraft, year: e.target.value })} />
              <button className="block w-full text-left text-[var(--accent)]" type="submit">套用批次標籤</button>
            </form>
          )}
          {targets.length === 1 && (
            <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { playSong(targets[0], targets); setMenu(null); }}>播放{many}</button>
          )}
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { putQueue(targets, 'next'); setMenu(null); }}>下一首播放{many}</button>
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { putQueue(targets, 'end'); setMenu(null); }}>加入佇列{many}</button>
          {userPlaylists.filter((pl) => !pl.locked).map((pl) => (
            <button key={pl.id} className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={async () => {
              try {
                for (const song of targets) await addSongToPlaylist({ playlist_id: pl.id, song_id: song.id, position: 0 });
                if (playlistId === pl.id) await openPlaylist(pl.id);
              } catch (e) {
                setEngineError(e instanceof Error ? e.message : String(e));
              }
              setMenu(null);
            }}>加入「{pl.name}」{many}</button>
          ))}
          {view === 'playlist' && !plLocked && !searchAll && targets.some((song) => song.item_id) && (
            <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={async () => {
              try {
                for (const song of targets) {
                  if (song.item_id) await removeFromPlaylist(song.item_id, playlistId ?? undefined);
                }
                if (playlistId) await openPlaylist(playlistId);
              } catch (e) {
                setEngineError(e instanceof Error ? e.message : String(e));
              }
              setMenu(null);
            }}>從歌單移除{many}</button>
          )}
          {targets.length === 1 && menu.song.id === activeId && menu.song.id > 0 && !radioTitle && (
            <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { void addBookmarkHere(); setMenu(null); }}>在目前位置（{fmt(position)}）加書籤</button>
          )}
          {targets.length === 1 && menu.song.id === activeId && menu.song.id > 0 && !radioTitle && (
            <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" title="存成同資料夾的 .cue；重新掃描後出現分軌" onClick={() => {
              const at = positionRef.current;
              setMenu(null);
              cueAddSplit(menu.song.id, at).then((m) => { setEngineError(''); setScan(m); }).catch((e) => setEngineError(e instanceof Error ? e.message : String(e)));
            }}>在目前位置（{fmt(position)}）加 CUE 分軌點</button>
          )}
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { revealInExplorer(menu.song.path).catch((e) => setEngineError(String(e))); setMenu(null); }}>在檔案總管顯示</button>
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { setActiveId(menu.song.id); setView('tags'); setMenu(null); }}>編輯標籤</button>
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { setBatchTools(targets.filter((s) => s.id > 0)); setMenu(null); }}>批次標籤工具{many}…</button>
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={() => { setConvertTargets(targets.filter((s) => s.id > 0)); setView('convert'); setMenu(null); }}>轉檔{many}…</button>
        </div>
        );
      })()}
      {batchTools && (
        <BatchTagTools songs={batchTools} onClose={() => setBatchTools(null)} onDone={(ids) => {
          // 改完重抓這幾首，清單、佇列、正在播放的路徑與標籤跟著更新
          void Promise.all(ids.map((id) => getSong(id).catch(() => null))).then((fresh) => {
            const byId = new Map(fresh.filter((s): s is Song => !!s).map((s) => [s.id, s]));
            const patch = (list: Song[]) => list.map((s) => { const f = byId.get(s.id); return f ? { ...s, ...f, item_id: s.item_id } : s; });
            setSongs(patch);
            setQueue(patch);
          });
        }} />
      )}
      {smartEdit && (
        <SmartEditor
          initialName={smartEdit.name}
          initial={smartEdit.spec}
          onClose={() => setSmartEdit(null)}
          onSave={async (name, spec) => {
            try {
              let id = smartEdit.playlistId;
              if (id == null) {
                id = await createPlaylist({ name, sort_order: playlists.length, is_smart: 1 });
              } else if (name !== smartEdit.name) {
                await updatePlaylist(id, name);
              }
              try {
                await saveSmartSpec(id, spec);
              } catch (err) {
                // 新建的歌單規格存不進去就刪掉，不留一個空的智慧歌單。
                if (smartEdit.playlistId == null) await deletePlaylist(id).catch(() => {});
                throw err;
              }
              setSmartEdit(null);
              setPlaylists(await listPlaylists());
              await openPlaylist(id, name);
              setScan(`智慧歌單「${name}」已重算`);
              return null;
            } catch (err) {
              return err instanceof Error ? err.message : String(err);
            }
          }}
        />
      )}
      {toolsOpen && !tool && currentPlaylist && !smartList && (
        <PlaylistTools
          playlist={currentPlaylist}
          rows={songs}
          onChanged={async () => {
            setPlaylists(await listPlaylists());
            await openPlaylist(currentPlaylist.id);
          }}
          onMessage={(text) => { setEngineError(''); setScan(text); }}
          onError={(text) => setEngineError(text)}
          onClose={() => setToolsOpen(false)}
        />
      )}
      {viewOpen && !tool && (
        <ViewSettings
          view={listView}
          scopeLabel={listViewKey === viewKey(null) ? '所有清單（預設）' : '這個歌單'}
          onChange={(next) => changeListView(next)}
          onSaveDefault={listViewKey === viewKey(null) ? undefined : () => {
            const next = cloneView(listView);
            setDefaultView(next);
            saveConfig(viewKey(null), JSON.stringify(next)).catch((e) => setEngineError(String(e)));
          }}
          onReset={() => changeListView(listViewKey === viewKey(null) ? cloneView(DEFAULT_VIEW) : cloneView(defaultView))}
          onClose={() => setViewOpen(false)}
        />
      )}
      {plMenu && (
        <div className="fixed z-20 bg-[var(--row)] border border-[var(--line-strong)] text-sm min-w-[200px]" style={{ left: plMenu.x, top: plMenu.y }} onClick={(e) => e.stopPropagation()}>
          <form className="px-3 py-2 space-y-2" onSubmit={async (e) => {
            e.preventDefault();
            const name = renameDraft.trim();
            if (!name) {
              setEngineError('歌單名稱不能是空的');
              return;
            }
            try {
              await updatePlaylist(plMenu.id, name);
              setPlaylists(await listPlaylists());
              setPlMenu(null);
            } catch (err) {
              setEngineError(err instanceof Error ? err.message : String(err));
            }
          }}>
            <input className="field" aria-label="歌單名稱" value={renameDraft} onChange={(e) => setRenameDraft(e.target.value)} />
            <button className="block w-full text-left text-[var(--accent)]" type="submit">改名</button>
          </form>
          <button className="block w-full text-left px-3 py-2 hover:text-[var(--accent)]" onClick={async () => {
            if (!confirmDelete) { setConfirmDelete(true); return; }
            try {
              await deletePlaylist(plMenu.id);
              const key = `pl-${plMenu.id}`;
              setTabs((cur) => {
                const next = cur.filter((tab) => tab.key !== key);
                const kept = next.length ? next : [ALL_TAB];
                persistTabs(kept);
                return kept;
              });
              setPlMenu(null);
              setPlaylists(await listPlaylists());
              setView('all');
              loadAll(true);
            } catch (err) {
              setEngineError(err instanceof Error ? err.message : String(err));
            }
          }}>刪除歌單「{plMenu.name}」{confirmDelete ? '：再按一次才刪' : ''}</button>
        </div>
      )}
      {eqOpen && !mini && (
              <EqPanel
                bands={eq} preamp={preamp} enabled={eqEnabled} normalize={normalize} crossfade={crossfade} gain={gain}
                eqSampleRateHz={eqSampleRateHz}
                presets={eqPresets} selectedPreset={selectedPreset} presetDraft={presetDraft}
                onBands={changeBands} onPreamp={changePreamp} onEnabled={changeEqEnabled}
                onNormalize={changeNormalize} onCrossfade={changeCrossfade}
                onApplyPreset={applyPreset} onSavePreset={savePreset} onDeletePreset={deletePreset}
                onPresetNameChange={setPresetDraft} onClose={closeEq}
                                fx={fx} onFx={changeFx} onScene={applyScene} isRadio={!!radioTitle}
                                song={active} auto={autoEq} onAuto={changeAuto} autoNote={autoNote}
                                rgMode={rgMode} onRgModeChange={changeRgMode}
                                volumeNormMode={volumeNormMode} onVolumeNormModeChange={changeVolumeNormMode}
                                rgPreampHas={rgPreampHas} onRgPreampHasChange={changeRgPreampHas}
                                rgPreampNone={rgPreampNone} onRgPreampNoneChange={changeRgPreampNone}
                                isAlbumContext={isAlbumContext} onAlbumContextChange={changeAlbumContext}
                                appliedRgDb={appliedRgDb} appliedPreampDb={appliedPreampDb} hasRg={hasRg} rgSource={rgSource}
                                volumeCurve={volumeCurve} onVolumeCurveChange={changeVolumeCurve}
                                loudnessCompensation={loudnessCompensation} onLoudnessCompensationChange={changeLoudnessCompensation}
                                fadePlayMs={fadePlayMs} onFadePlayMsChange={setFadePlayMs}
                                fadePauseMs={fadePauseMs} onFadePauseMsChange={setFadePauseMs}
                                fadeResumeMs={fadeResumeMs} onFadeResumeMsChange={setFadeResumeMs}
                                fadeStopMs={fadeStopMs} onFadeStopMsChange={setFadeStopMs}
                                fadeSeekMs={fadeSeekMs} onFadeSeekMsChange={setFadeSeekMs}
                                fadeSwitchMs={fadeSwitchMs} onFadeSwitchMsChange={setFadeSwitchMs}
                                gapMs={gapMs} onGapMsChange={setGapMs}
                                silenceRemoval={silenceRemoval} onSilenceRemovalChange={setSilenceRemoval}
                              />
            )}
    </div>
  );
}
