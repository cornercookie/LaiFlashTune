export interface Song {
  id: number;
  path: string;
  title?: string | null;
  artist?: string | null;
  album?: string | null;
  album_artist?: string | null;
  genre?: string | null;
  year?: number | null;
  duration_ms: number;
  file_mtime: number;
  file_size?: number | null;
  cover_path?: string | null;
  title_pinyin?: string | null;
  artist_pinyin?: string | null;
  title_pinyin_initial?: string | null;
  artist_pinyin_initial?: string | null;
  added_at?: string | null;
  play_count: number;
  last_played_at?: string | null;
  track_number?: number | null;
  disc_number?: number | null;
  format?: string | null;
  bitrate?: number | null;
  sample_rate?: number | null;
  channels?: number | null;
  missing?: number | null;
  file_path?: string | null;
  cue_path?: string | null;
  start_ms: number;
  end_ms: number;
  /** 只在歌單檢視裡有：這一列的 playlist_items.id。同一首可以在歌單裡出現多次。 */
  item_id?: number;
  /** 手動評分 0–5；null = 沒評過（P2-4）。 */
  rating?: number | null;
  /** 自動評分 1–5（P2-4）。 */
  auto_rating?: number | null;
  skip_count?: number;
}

export interface Playlist {
  id: number;
  name: string;
  sort_order: number;
  created_at?: string | null;
  is_smart: number;
  /** 1 = 鎖定，不能改內容（P2-2）。 */
  locked?: number;
}

export interface PlaylistItem {
  id: number;
  playlist_id: number;
  song_id: number;
  position: number;
  added_at?: string | null;
  song?: Song | null;
}

export interface LyricLine {
  time_ms: number;
  text: string;
}

export interface Lyrics {
  song_id: number;
  source?: string | null;
  lines: LyricLine[];
  offset_ms: number;
}

export interface PlayModeValue {
  Sequence: null;
  Single: null;
  All: null;
  Random: null;
}

export type PlayMode = 'Sequence' | 'Single' | 'All' | 'Random';

export type ReplayGainMode = 'off' | 'track' | 'album' | 'auto';
export type VolumeNormalization = 'replaygain' | 'peak' | 'off';
export type VolumeCurve = 'log' | 'linear';

export interface NewPlaylist {
  name: string;
  sort_order: number;
  is_smart?: number;
}

export interface NewPlaylistItem {
  playlist_id: number;
  song_id: number;
  position: number;
}

export type RadioStation = { id: number; name: string; url: string; created_at?: string | null };
export type DropPaths = { files: string[]; dirs: string[] };

export interface NewMusicFolder {
  path: string;
}

export interface PlaylistOrderUpdate {
  playlist_id: number;
  item_ids: number[];
}

export interface AppConfig {
  music_folders: string[];
  theme: string;
  lyrics_offset_ms: number;
  replaygain_mode: ReplayGainMode;
  volume_normalization: VolumeNormalization;
  rg_preamp_has: number;
  rg_preamp_none: number;
  volume_curve: VolumeCurve;
  loudness_compensation: boolean;
  fade_play_ms: number;
  fade_pause_ms: number;
  fade_resume_ms: number;
  fade_stop_ms: number;
  fade_seek_ms: number;
  fade_switch_ms: number;
  gap_ms: number;
  crossfade_ms: number;
  silence_removal: boolean;
}

export interface ScanProgress {
  scanned: number;
  total: number;
  current_file: string;
  stage: string; // "scanning" | "finished" | "error"
  /// 逐檔掃描失敗清單（SP5）
  errors: ScanError[];
}

export interface ScanError {
  path: string;
  reason: string;
}

export type OutputMode = 'wasapi_shared' | 'wasapi_exclusive' | 'asio';
export type OutputState = 'idle' | 'standby' | 'switching' | 'ready' | 'fallback' | 'unavailable';
export interface OutputError { code: string; message: string }
export interface OutputFormat {
  sampleRateHz: number;
  channels: number;
  channelMask: number | null;
  sampleType: 'pcm_int' | 'pcm_float';
  containerBits: number | null;
  validBits: number | null;
}
export interface OutputStatus {
  requestedMode: OutputMode;
  requestedDeviceId: string | null;
  activeMode: OutputMode | null;
  activeDeviceId: string | null;
  activeDeviceLabel: string | null;
  state: OutputState;
  sourceFormat: OutputFormat | null;
  activeFormat: OutputFormat | null;
  bitPerfect: boolean;
  bitPerfectReason: OutputError | null;
  issue: OutputError | null;
  revision: number;
}
export interface OutputDevice { deviceId: string; label: string; isDefault: boolean }
export interface OutputOption { mode: OutputMode; devices: OutputDevice[]; allowsDefault: boolean }
export interface OutputOptions {
  options: OutputOption[];
  asioProbeState: 'not_supported' | 'not_probed' | 'target_checked' | 'deferred' | 'complete' | 'failed';
}
export interface OutputReply {
  outcome: 'applied' | 'retained_previous' | 'fallback_shared' | 'unavailable';
  output: OutputStatus;
  persisted: boolean;
}

export interface EngineSnapshot {
  output: OutputStatus;
  positionMs: number;
  durationMs: number;
  isPlaying: boolean;
  volume: number;
  songId: number;
  ended: boolean;
  kind: string;
  streamTitle: string;
  error: string;
  eqBands: number[];
  eqEnabled: boolean;
  fx: import('./player/fx').Fx;
  preampDb: number;
  normalize: boolean;
  crossfadeMs: number;
  appliedGain: number;
  bandHz: number[];
  /** 實際執行等化器的取樣率；無播放路徑時為 null。停用段判定與預覽曲線都用這個值。 */
  eqSampleRateHz: number | null;
  mode: PlayMode;
  playSeq: number;
  nowToken: number;
  nextToken: number;
  nextClearEpoch: number;
  nextRequestResult?: import('./player/nextTrack').NextRequestReceipt | null;
  nextCapacityEpoch?: number;
  manualLoadTokenHighWater: number;
  lastManualLoadResult: { token: number; outcome: 'loaded' | 'failed' } | null;
  playbackState: string;
  appliedReplaygainDb: number | null;
  appliedPreampDb: number;
  hasReplaygain: boolean;
  rgMode: ReplayGainMode;
  volumeNormMode: VolumeNormalization;
  rgSource: string;
  volumeDb: number | null;
  volumeCurve: VolumeCurve;
  loudnessCompensation: boolean;
  fadePlayMs: number;
  fadePauseMs: number;
  fadeResumeMs: number;
  fadeStopMs: number;
  fadeSeekMs: number;
  fadeSwitchMs: number;
  gapMs: number;
  silenceRemoval: boolean;
}

export interface LibraryFacet {
  key: string;
  count: number;
}

export interface TagEdit {
  song_id: number;
  title: string;
  artist: string;
  album: string;
  genre: string;
  year?: number | null;
  track_number?: number | null;
  disc_number?: number | null;
  album_artist?: string;
  composer?: string;
  comment?: string;
  track_total?: number | null;
  disc_total?: number | null;
  lyrics?: string;
  bpm?: number | null;
  /** 只在讀取時有：主要標籤的格式（ID3v2、Vorbis、MP4…）。 */
  tag_format?: string | null;
  /** 只在讀取時有：不能寫入的原因（CUE 分軌、WMA、讀不到檔案）。 */
  read_only_reason?: string | null;
  has_cover?: boolean;
}

export interface TagBatch {
  song_ids: number[];
  artist?: string | null;
  album?: string | null;
  genre?: string | null;
  year?: number | null;
}

export interface TagBatchResult {
  updated: number;
  failed: string[];
}

export interface ConvertRequest {
  song_id: number;
  format: string;
  output_dir: string;
  bitrate_kbps?: number | null;
}


/** 智慧歌單規格（P2-5，對應 Rust `smart::SmartSpec`）。 */
export interface SmartRule { field: string; op: string; value: string; value2?: string | null }
export interface SmartSpec {
  matchMode: 'all' | 'any';
  rules: SmartRule[];
  folders: string[];
  sort?: { field: string; dir: 'asc' | 'desc' } | null;
  limit?: number | null;
}

/** 書籤（P2-3）。 */
export interface Bookmark {
  id: number;
  song_id: number;
  position_ms: number;
  label: string;
  created_at?: string | null;
  title?: string | null;
  artist?: string | null;
  path: string;
  missing: number;
  duration_ms: number;
}

/** 曲庫統計（P2-7）。 */
export interface StatCount { key: string; songs: number; plays: number }
export interface LibraryStats {
  songs: number;
  missing: number;
  total_ms: number;
  total_bytes: number;
  total_plays: number;
  formats: StatCount[];
  top_artists: StatCount[];
  top_albums: StatCount[];
  monthly: { month: string; plays: number }[];
}

/** 批次標籤工具（P3-1 B）。 */
export type BatchOp =
  | { kind: 'rename'; template: string; baseDir: string }
  | { kind: 'number' }
  | { kind: 'fromFilename'; pattern: string }
  | { kind: 'case'; fields: string[]; mode: string }
  | { kind: 'bpm' }
  | { kind: 'chinese'; fields: string[]; mode: string };

export interface BatchPreviewRow {
  songId: number;
  name: string;
  status: 'change' | 'same' | 'skip';
  reason: string | null;
  /** 改檔名：['path', 舊路徑, 新路徑]；標籤：[欄名, 舊值, 新值] */
  changes: [string, string, string][];
}

export interface BatchResult {
  changed: number;
  unchanged: number;
  failed: string[];
}

/** ReplayGain 計算結果（P3-1 D）。gainDb 對 −18 LUFS。 */
export interface RgGain { loudness: number; gainDb: number; peak: number }
export interface RgRow { songId: number; name: string; track: RgGain | null; album: RgGain | null; error: string | null; written: boolean }

/** 批次轉檔（P3-2）。 */
export interface ExternalEncoder { name: string; ext: string; path: string; args: string }
export interface ConvertInfo {
  ffmpeg: boolean;
  formats: { key: string; label: string; ext: string; lossless: boolean }[];
  externals: ExternalEncoder[];
  defaultWorkers: number;
}
export interface ConvertOptions {
  format: string;
  /** 做完後關機；後端記住，做完才允許關機 */
  shutdownAfter?: boolean;
  bitrateKbps?: number | null;
  quality?: number | null;
  flacLevel?: number | null;
  sampleRate?: number | null;
  bitDepth?: number | null;
  channels?: number | null;
  outputDir: string;
  template: string;
  mode: 'single' | 'perFolder' | 'all';
  normalize: 'none' | 'replaygain' | 'loudnorm';
  keepTags: boolean;
  keepCover: boolean;
  workers?: number | null;
}
export interface ConvertProgress {
  batch: number; index: number; name: string;
  state: 'queued' | 'running' | 'done' | 'failed' | 'cancelled';
  percent: number; message: string | null; output: string | null;
}
export interface ConvertSummary { batch: number; total: number; done: number; failed: string[]; cancelled: boolean }

/** 電台錄音（P3-3）。 */
export interface RecordOptions { outputDir: string; split: 'none' | 'title' | 'minutes'; minutes?: number | null; format: 'raw' | 'flac' | 'ogg' | 'mp3' | 'wav' | 'wavpack' }
export interface RecordStatus { recording: boolean; file: string | null; elapsedMs: number; bytes: number; title: string | null; files: string[]; message: string | null }

/** 鬧鐘與排程（P3-4）。 */
export type ScheduleTrigger =
  | { kind: 'once'; at: string }
  | { kind: 'daily'; time: string }
  | { kind: 'weekly'; days: number[]; time: string }
  | { kind: 'monthly'; day: number; time: string }
  | { kind: 'yearly'; month: number; day: number; time: string }
  | { kind: 'interval'; minutes: number; from?: string | null; to?: string | null };
export type ScheduleAction =
  | { kind: 'next' } | { kind: 'pause' } | { kind: 'resume' }
  | { kind: 'playPlaylist'; playlistId: number; shuffle?: boolean; alarm?: boolean; volume?: number | null; rampSeconds?: number | null }
  | { kind: 'playSong'; songId: number; alarm?: boolean; volume?: number | null; rampSeconds?: number | null }
  | { kind: 'volume'; volume: number; fadeSeconds?: number | null }
  | { kind: 'recordStart'; options: RecordOptions } | { kind: 'recordStop' }
  | { kind: 'sleep' } | { kind: 'hibernate' } | { kind: 'shutdown' } | { kind: 'quit' };
export interface ScheduleTask { id: number; name: string; enabled: boolean; trigger: ScheduleTrigger; action: ScheduleAction; lastRun?: string | null; nextRun?: string | null; note?: string | null }
export interface ScheduleFire { taskId: number; name: string; action: ScheduleAction }
