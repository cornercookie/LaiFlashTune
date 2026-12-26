import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  Song,
  Playlist,
  PlaylistItem,
  Lyrics,
  AppConfig,
  ScanProgress,
  PlayMode,
  ReplayGainMode,
  VolumeNormalization,
  VolumeCurve,
  NewPlaylist,
  NewPlaylistItem,
  NewMusicFolder,
  PlaylistOrderUpdate,
  RadioStation,
  DropPaths,
  EngineSnapshot,
  OutputMode,
  OutputOptions,
  OutputReply,
} from '../types';

// Tauri v2：指令參數名是 camelCase。送 snake_case 會直接被拒。
// 巢狀結構（playlist / item / edit）仍用 Rust 欄位名。

export async function invokeCmd<T = any>(cmd: string, args: Record<string, any> = {}): Promise<T> {
  return invoke<T>(cmd, args);
}

/* ---------- 播放器 ---------- */
export const playerLoad = (path: string, songId: number, token: number) => invokeCmd('player_load', { path, songId, token });
export const playerPrepare = (path: string, songId: number, positionMs: number, token: number) =>
  invokeCmd('player_prepare', { path, songId, positionMs, token });
export const playerSetNext = (path: string, songId: number, token: number, playSeq?: number) =>
  invokeCmd('player_set_next', { path, songId, token, playSeq });
export const playerClearNext = (noNext?: boolean, playSeq?: number) =>
  invokeCmd('player_clear_next', { noNext, playSeq });
// 相容模式（不帶 token，由 Rust 端補 0），新流程請改用 playerSetNext
export const playerPreload = (path: string, songId: number) => invokeCmd('player_preload', { path, songId });
export const playerPlay = () => invokeCmd('player_play');
export const playerPause = () => invokeCmd('player_pause');
export const playerToggle = () => invokeCmd('player_toggle');
export const playerStop = () => invokeCmd('player_stop');
export const playerNext = () => invokeCmd('player_next');
export const playerPrev = () => invokeCmd('player_prev');
export const playerSeek = (positionMs: number) => invokeCmd('player_seek', { positionMs });
export const playerSetVolume = (volume: number) => invokeCmd('player_set_volume', { volume });
export const playerSetMode = (mode: PlayMode) => invokeCmd('player_set_mode', { mode });
export const playerPosition = () => invokeCmd<number>('player_position');

/* ---------- 音樂庫 ---------- */
export const scanFolders = (folders: string[]) => invokeCmd<ScanProgress>('scan_folders', { folders });
export const getSongs = (limit: number, offset: number, orderBy: string, orderDir: string) =>
  invokeCmd<Song[]>('get_songs', { limit, offset, orderBy, orderDir });
export const searchSongs = (query: string, limit: number) =>
  invokeCmd<{ songs: Song[]; total: number }>('search_songs_cmd', { query, limit });
/** 組標題用的封面縮圖（64px JPEG 的 data URL）；沒有封面回傳 null。 */
export const coverThumb = (songId: number) => invokeCmd<string | null>('cover_thumb_cmd', { songId });
export const getSong = (id: number) => invokeCmd<Song | null>('get_song_cmd', { id });
export const songPlayed = (id: number) => invokeCmd('song_played', { id });
export const recordHistory = (id: number) => invokeCmd('record_history', { id });

/* ---------- 歌單 ---------- */
export const createPlaylist = (p: NewPlaylist) => invokeCmd<number>('create_playlist_cmd', { playlist: p });
export const listPlaylists = () => invokeCmd<Playlist[]>('list_playlists_cmd');
export const updatePlaylist = (id: number, name: string) => invokeCmd('update_playlist_cmd', { id, name });
export const deletePlaylist = (id: number) => invokeCmd('delete_playlist_cmd', { id });
export const addSongToPlaylist = (item: NewPlaylistItem) => invokeCmd<number>('add_song_to_playlist_cmd', { item });
export const listPlaylistItems = (playlistId: number) =>
  invokeCmd<PlaylistItem[]>('list_playlist_items_cmd', { playlistId });
/** playlistId 有給時，後端會確認項目真的在這個歌單（防止畫面還停在舊歌單時刪到別的歌單）。 */
export const removeFromPlaylist = (itemId: number, playlistId?: number) => invokeCmd('remove_from_playlist_cmd', { itemId, playlistId: playlistId ?? null });
export const updatePlaylistOrder = (playlistId: number, itemIds: number[]) =>
  invokeCmd('update_playlist_order_cmd', { update: { playlist_id: playlistId, item_ids: itemIds } satisfies PlaylistOrderUpdate });

export const libraryStats = () => invokeCmd<import('../types').LibraryStats>('library_stats_cmd');

/* ---------- 快捷鍵（P2-6） ---------- */
export const setGlobalHotkeys = (bindings: { action: string; combo: string }[]) =>
  invokeCmd<{ registered: string[]; failed: string[] }>('set_global_hotkeys_cmd', { bindings });

/* ---------- 評分（P2-4） ---------- */
export const setRating = (songIds: number[], rating: number | null) =>
  invokeCmd<{ updated: number; failed: string[] }>('set_rating_cmd', { songIds, rating });
export const recordListen = (songId: number, kind: 'skip' | 'complete') => invokeCmd<number | null>('record_listen_cmd', { songId, kind });

/* ---------- 書籤（P2-3） ---------- */
export const addBookmark = (songId: number, positionMs: number, label?: string) =>
  invokeCmd<number>('add_bookmark_cmd', { songId, positionMs, label: label ?? null });
export const listBookmarks = () => invokeCmd<import('../types').Bookmark[]>('list_bookmarks_cmd');
export const renameBookmark = (id: number, label: string) => invokeCmd('rename_bookmark_cmd', { id, label });
export const deleteBookmark = (id: number) => invokeCmd('delete_bookmark_cmd', { id });

/* ---------- 歌單工具（P2-2） ---------- */
export const setPlaylistLocked = (id: number, locked: boolean) => invokeCmd('set_playlist_locked_cmd', { id, locked });
export const dedupePlaylist = (playlistId: number) => invokeCmd<number>('dedupe_playlist_cmd', { playlistId });
export const similarPlaylistItems = (playlistId: number) => invokeCmd<PlaylistItem[][]>('similar_playlist_items_cmd', { playlistId });
export const removeMissingFromPlaylist = (playlistId: number) => invokeCmd<number>('remove_missing_from_playlist_cmd', { playlistId });

/* ---------- 歌詞 ---------- */
export const saveLyrics = (songId: number, lyrics: Lyrics) => invokeCmd('save_lyrics_cmd', { songId, lyrics });
export const getLyrics = (songId: number) => invokeCmd<Lyrics | null>('get_lyrics_cmd', { songId });
export const setLyricsOffset = (songId: number, offsetMs: number) =>
  invokeCmd('set_lyrics_offset_cmd', { songId, offsetMs });
export const pickM3u = () => invokeCmd<string | null>('pick_m3u_cmd');
export const pickM3uSave = (name: string) => invokeCmd<string | null>('pick_m3u_save_cmd', { name });
export const importM3u = (path: string) => invokeCmd<{ playlist_id: number | null; name: string; matched: number; missing: string[] }>('import_m3u_cmd', { path });
export const exportM3u = (playlistId: number, path: string) => invokeCmd('export_m3u_cmd', { playlistId, path });
export const smtcUpdate = (title: string, artist: string, playing: boolean) =>
  invokeCmd('smtc_update_cmd', { title, artist, playing });

/* ---------- 資料夾與設定 ---------- */
export const addMusicFolder = (f: NewMusicFolder) => invokeCmd<number>('add_music_folder_cmd', { folder: f });
export const listMusicFolders = () => invokeCmd<{ id: number; path: string; added_at?: string | null }[]>('list_music_folders_cmd');
export const removeMusicFolder = (path: string) => invokeCmd('remove_music_folder_cmd', { path });
export const loadConfig = () => invokeCmd<AppConfig>('load_config_cmd');
export const saveConfig = (key: string, value: string) => invokeCmd('save_config_cmd', { key, value });
export const getConfig = (key: string) => invokeCmd<string | null>('get_config_cmd', { key });
export const appPaths = () => invokeCmd<{ db: string; covers: string; config: string }>('app_paths');

/* ---------- 事件 ---------- */
export const playerStatus = () => invokeCmd<EngineSnapshot>('player_status');
export const playerSetEq = (bands: number[]) => invokeCmd('player_set_eq', { bands });
export const playerSetPreamp = (db: number) => invokeCmd('player_set_preamp', { db });
export const playerSetEqEnabled = (enabled: boolean) => invokeCmd('player_set_eq_enabled', { enabled });
/** fx 是巢狀結構，欄位已是 camelCase（Rust 端 FxParams rename_all）。 */
export const playerSetFx = (fx: import('../player/fx').Fx) => invokeCmd('player_set_fx', { fx });
export const eqResponse = (bands: number[], preamp: number, enabled: boolean, sampleRate?: number) =>
  invokeCmd<Array<[number, number]>>('eq_response_cmd', { bands, preamp, enabled, sampleRate });
export const playerSetNormalize = (enabled: boolean) => invokeCmd('player_set_normalize', { enabled });
export const playerSetReplayGainMode = (mode: ReplayGainMode, isAlbumContext?: boolean) =>
  invokeCmd('player_set_replaygain_mode', { mode, isAlbumContext });
export const playerSetVolumeNormalization = (mode: VolumeNormalization, isAlbumContext?: boolean) =>
  invokeCmd('player_set_volume_normalization', { mode, isAlbumContext });
export const playerSetRgPreampHas = (db: number) => invokeCmd('player_set_rg_preamp_has', { db });
export const playerSetRgPreampNone = (db: number) => invokeCmd('player_set_rg_preamp_none', { db });
export const playerSetAlbumContext = (isAlbumContext: boolean) => invokeCmd('player_set_album_context', { isAlbumContext });
export const playerSetCrossfade = (ms: number) => invokeCmd('player_set_crossfade', { ms });
export const playerPlayUrl = (url: string) => invokeCmd('player_play_url', { url });
export const playerSetDefaultPlayer = (enable: boolean) =>
  invokeCmd('player_set_default_player', { enable });
export const playerSetVolumeCurve = (curve: VolumeCurve) =>
  invokeCmd('player_set_volume_curve', { curve });
export const playerSetLoudnessCompensation = (enabled: boolean) =>
  invokeCmd('player_set_loudness_compensation', { enabled });
export const playerSetFadeSettings = (playMs: number, pauseMs: number, resumeMs: number, stopMs: number, seekMs: number, switchMs: number) =>
  invokeCmd('player_set_fade_settings', { playMs, pauseMs, resumeMs, stopMs, seekMs, switchMs });
export const playerSetGapMs = (ms: number) =>
  invokeCmd('player_set_gap_ms', { ms });
export const playerSetSilenceRemoval = (enabled: boolean) =>
  invokeCmd('player_set_silence_removal', { enabled });
export const playerOutputOptions = (includeAsioProbe = false) =>
  invokeCmd<OutputOptions>('player_output_options', { includeAsioProbe });
export const playerConfigureOutput = (mode: OutputMode, deviceId: string | null) =>
  invokeCmd<OutputReply>('player_configure_output', { mode, deviceId });
export const libraryFacets = (field: string) => invokeCmd<import('../types').LibraryFacet[]>('library_facets_cmd', { field });
export const songsByField = (field: string, value: string, limit: number, offset: number, orderBy: string, orderDir: string) =>
  invokeCmd<Song[]>('songs_by_field_cmd', { field, value, limit, offset, orderBy, orderDir });
export const listRecent = (limit: number) => invokeCmd<Song[]>('list_recent_cmd', { limit });
export const readTags = (songId: number) => invokeCmd<import('../types').TagEdit>('read_tags_cmd', { songId });
export const writeTags = (edit: import('../types').TagEdit) => invokeCmd('write_tags_cmd', { edit });
export const setCover = (songId: number, imagePath: string) => invokeCmd<string | null>('set_cover_cmd', { songId, imagePath });
export const removeCover = (songId: number) => invokeCmd<string | null>('remove_cover_cmd', { songId });
export const exportCover = (songId: number, outPath: string) => invokeCmd<string>('export_cover_cmd', { songId, outPath });
export const pickImage = () => invokeCmd<string | null>('pick_image_cmd');
// P3-6 MIDI 音色檔
export interface MidiInfo { soundfont: string | null; cache_dir: string }
export const midiInfo = () => invokeCmd<MidiInfo>('midi_info_cmd');
export const midiSetSoundfont = (path: string | null) => invokeCmd<void>('midi_set_soundfont_cmd', { path });
export const pickSoundfont = () => invokeCmd<string | null>('pick_soundfont_cmd');
export const pickSaveImage = () => invokeCmd<string | null>('pick_save_image_cmd');
export const batchTagPreview = (req: { songIds: number[]; op: import('../types').BatchOp }) =>
  invokeCmd<import('../types').BatchPreviewRow[]>('batch_tag_preview_cmd', { req });
export const batchTagApply = (req: { songIds: number[]; op: import('../types').BatchOp }) =>
  invokeCmd<import('../types').BatchResult>('batch_tag_apply_cmd', { req });
export const detectBpm = (songId: number) => invokeCmd<number | null>('detect_bpm_cmd', { songId });
export const cueAddSplit = (songId: number, positionMs: number, title?: string) =>
  invokeCmd<string>('cue_add_split_cmd', { songId, positionMs: Math.round(positionMs), title: title ?? null });
export const replaygainCalc = (songIds: number[], album: boolean, write: boolean) =>
  invokeCmd<import('../types').RgRow[]>('replaygain_calc_cmd', { songIds, album, write });
export const convertInfo = () => invokeCmd<import('../types').ConvertInfo>('convert_info_cmd');
export const powerCancel = () => invokeCmd<void>('power_cancel_cmd');
export const pickExternalEncoder = () => invokeCmd<string | null>('pick_external_encoder_cmd');
export const setExternalEncoders = (encoders: import('../types').ExternalEncoder[]) => invokeCmd('set_external_encoders_cmd', { encoders });
export const convertStart = (songIds: number[], options: import('../types').ConvertOptions) =>
  invokeCmd<[number, number]>('convert_start_cmd', { songIds, options });
export const convertCancel = (batch: number) => invokeCmd<boolean>('convert_cancel_cmd', { batch });
export const shutdownNow = () => invokeCmd('shutdown_now_cmd');
export const onConvertProgress = (cb: (p: import('../types').ConvertProgress) => void) =>
  listen<import('../types').ConvertProgress>('convert-progress', (event) => cb(event.payload));
export const onConvertDone = (cb: (s: import('../types').ConvertSummary) => void) =>
  listen<import('../types').ConvertSummary>('convert-done', (event) => cb(event.payload));
export const radioResolve = (url: string) => invokeCmd<string>('radio_resolve_cmd', { url });
export const radioRecordStart = (options: import('../types').RecordOptions) => invokeCmd('radio_record_start_cmd', { options });
export const radioRecordStop = () => invokeCmd<import('../types').RecordStatus>('radio_record_stop_cmd');
export const radioRecordStatus = () => invokeCmd<import('../types').RecordStatus>('radio_record_status_cmd');
export const scheduleList = () => invokeCmd<import('../types').ScheduleTask[]>('schedule_list_cmd');
export const scheduleSave = (task: import('../types').ScheduleTask) => invokeCmd<number>('schedule_save_cmd', { task });
export const scheduleDelete = (id: number) => invokeCmd('schedule_delete_cmd', { id });
export const systemSuspend = (hibernate: boolean) => invokeCmd('system_suspend_cmd', { hibernate });
export const onScheduleFire = (cb: (f: import('../types').ScheduleFire) => void) =>
  listen<import('../types').ScheduleFire>('schedule-fire', (event) => cb(event.payload));
export const playerSpectrumEnable = (on: boolean) => invokeCmd('player_spectrum_enable_cmd', { on });
export const playerSpectrum = (bands: number) => invokeCmd<number[]>('player_spectrum_cmd', { bands });
export const writeTagsBatch = (batch: import('../types').TagBatch) =>
  invokeCmd<import('../types').TagBatchResult>('write_tags_batch_cmd', { batch });
export const ffmpegAvailable = () => invokeCmd<boolean>('ffmpeg_available_cmd');
export const convertAudio = (request: import('../types').ConvertRequest) => invokeCmd<string>('convert_audio_cmd', { request });

export const listRadio = () => invokeCmd<RadioStation[]>('list_radio_cmd');
export const saveRadio = (name: string, url: string) => invokeCmd<number>('save_radio_cmd', { name, url });
export const renameRadio = (id: number, name: string) => invokeCmd('rename_radio_cmd', { id, name });
export const deleteRadio = (id: number) => invokeCmd('delete_radio_cmd', { id });

export const classifyDrop = (paths: string[]) => invokeCmd<DropPaths>('classify_drop_cmd', { paths });
export const addSmartRule = (playlistId: number, field: string, operator: string, value: string) =>
  invokeCmd<number>('add_smart_rule_cmd', { playlistId, field, operator, value });
export const listSmartRules = (playlistId: number) =>
  invokeCmd<{ field: string; operator: string; value: string }[]>('list_smart_rules_cmd', { playlistId });
export const smartPlaylistSongs = (playlistId: number, limit: number, offset: number) =>
  invokeCmd<Song[]>('smart_playlist_songs_cmd', { playlistId, limit, offset });
export const getSmartSpec = (playlistId: number) => invokeCmd<import('../types').SmartSpec>('get_smart_spec_cmd', { playlistId });
export const saveSmartSpec = (playlistId: number, spec: import('../types').SmartSpec) =>
  invokeCmd<import('../types').SmartSpec>('save_smart_spec_cmd', { playlistId, spec });
export const revealInExplorer = (path: string) => invokeCmd('reveal_in_explorer_cmd', { path });
export const browseFolder = () => invokeCmd<string | null>('browse_folder_cmd');
export const takeOpenedFile = () => invokeCmd<string | null>('take_opened_file_cmd');
export const songByPath = (path: string) => invokeCmd<Song | null>('song_by_path_cmd', { path });
export const onOpenFile = (cb: (path: string) => void): Promise<UnlistenFn> =>
  listen<string>('open-file', (event) => cb(event.payload));

export const onScanProgress = (cb: (payload: ScanProgress) => void): Promise<UnlistenFn> =>
  listen<ScanProgress>('scan-progress', (event) => cb(event.payload));
