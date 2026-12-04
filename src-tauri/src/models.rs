use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// 音樂歌曲主表（對應資料庫 songs 表）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Song {
    pub id: i64,
    pub path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i32>,
    pub duration_ms: i64,
    pub file_mtime: i64,
    pub file_size: Option<i64>,
    pub cover_path: Option<String>,
    pub title_pinyin: Option<String>,
    pub artist_pinyin: Option<String>,
    pub title_pinyin_initial: Option<String>,
    pub artist_pinyin_initial: Option<String>,
    pub added_at: Option<String>,
    pub play_count: i64,
    pub last_played_at: Option<String>,
    pub track_number: Option<i32>,
    pub disc_number: Option<i32>,
    pub format: Option<String>,
    pub bitrate: Option<i32>,
    pub sample_rate: Option<i32>,
    pub channels: Option<i32>,
    pub missing: i32,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
    /// 虛擬曲目對應的實體檔路徑
    pub file_path: Option<String>,
    /// 來源 .cue 檔路徑
    pub cue_path: Option<String>,
    /// 虛擬曲目起始毫秒
    pub start_ms: i64,
    /// 虛擬曲目結束毫秒（0 表檔案結尾）
    pub end_ms: i64,
}

/// 新增/更新歌曲的輸入（掃描時使用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewSong {
    pub path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i32>,
    pub duration_ms: i64,
    pub file_mtime: i64,
    pub file_size: Option<i64>,
    pub cover_path: Option<String>,
    pub title_pinyin: Option<String>,
    pub artist_pinyin: Option<String>,
    pub title_pinyin_initial: Option<String>,
    pub artist_pinyin_initial: Option<String>,
    pub track_number: Option<i32>,
    pub disc_number: Option<i32>,
    pub format: Option<String>,
    pub bitrate: Option<i32>,
    pub sample_rate: Option<i32>,
    pub channels: Option<i32>,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
    /// 掃描階段根據實體檔存在性決定：0=存在、1=缺檔
    pub missing: i32,
    /// 虛擬曲目對應的實體檔路徑
    pub file_path: Option<String>,
    /// 來源 .cue 檔路徑
    pub cue_path: Option<String>,
    /// 虛擬曲目起始毫秒
    pub start_ms: i64,
    /// 虛擬曲目結束毫秒（0 表檔案結尾）
    pub end_ms: i64,
}

/// 歌單
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub sort_order: i32,
    pub created_at: Option<String>,
    pub is_smart: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPlaylist {
    pub name: String,
    pub sort_order: i32,
    pub is_smart: Option<i32>,
}

/// 歌單項目（歌曲在歌單中的位置）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub id: i64,
    pub playlist_id: i64,
    pub song_id: i64,
    pub position: i32,
    pub added_at: Option<String>,
    #[serde(flatten)]
    pub song: Option<Song>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPlaylistItem {
    pub playlist_id: i64,
    pub song_id: i64,
    pub position: i32,
}

/// 搜尋結果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub songs: Vec<Song>,
    pub total: i64,
}

/// 掃描進度事件（透過 Tauri event 傳給前端）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProgress {
    pub scanned: i64,
    pub total: i64,
    pub current_file: String,
    pub stage: String, // "scanning" | "finished" | "error"
    /// 逐檔掃描失敗清單（SP5）
    pub errors: Vec<ScanError>,
}

/// 掃描單一檔案失敗的原因（SP5 錯誤清單）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanError {
    pub path: String,
    pub reason: String,
}

/// 播放佇列項目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: Uuid,
    pub song_id: i64,
    pub song: Song,
}

/// 音量曲線
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VolumeCurve {
    Log,
    Linear,
}

impl Default for VolumeCurve {
    fn default() -> Self { VolumeCurve::Log }
}

/// 設定
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub music_folders: Vec<String>,
    pub theme: String, // "dark" | "light"
    pub lyrics_offset_ms: i32,
    pub replaygain_mode: ReplayGainMode,
    pub volume_normalization: VolumeNormalization,
    pub rg_preamp_has: f32,
    pub rg_preamp_none: f32,
    pub volume_curve: VolumeCurve,
    pub loudness_compensation: bool,
    /// 淡入時間（播放開始，ms，0 為關）
    pub fade_play_ms: i64,
    /// 淡出時間（暫停，ms，0 為關）
    pub fade_pause_ms: i64,
    /// 淡入時間（繼續播放，ms，0 為關）
    pub fade_resume_ms: i64,
    /// 淡出時間（停止，ms，0 為關）
    pub fade_stop_ms: i64,
    /// 淡出時間（拖進度條，ms，0 為關）
    pub fade_seek_ms: i64,
    /// 淡出時間（手動切歌，ms，0 為關）
    pub fade_switch_ms: i64,
    /// 曲間停頓（ms，0 為關，1–10000）
    pub gap_ms: i64,
    /// 交叉淡化（ms，0 為關），與 gap_ms 雙向互斥
    pub crossfade_ms: i64,
    /// 去除靜音
    pub silence_removal: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            music_folders: Vec::new(),
            theme: "dark".to_string(),
            lyrics_offset_ms: 0,
            replaygain_mode: ReplayGainMode::default(),
            volume_normalization: VolumeNormalization::default(),
            rg_preamp_has: 0.0,
            rg_preamp_none: -6.0,
            volume_curve: VolumeCurve::default(),
            loudness_compensation: false,
            fade_play_ms: 150,
            fade_pause_ms: 150,
            fade_resume_ms: 150,
            fade_stop_ms: 150,
            fade_seek_ms: 30,
            fade_switch_ms: 300,
            gap_ms: 0,
            crossfade_ms: 0,
            silence_removal: false,
        }
    }
}

/// 播放中歌曲資訊（傳給前端顯示）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NowPlaying {
    pub song: Option<Song>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub is_playing: bool,
    pub volume: f32,
    pub mode: PlayMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PlayMode {
    Sequence,
    Single,
    All,
    Random,
}

impl Default for PlayMode {
    fn default() -> Self {
        PlayMode::Sequence
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
    Auto,
}

impl Default for ReplayGainMode {
    fn default() -> Self { ReplayGainMode::Track }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VolumeNormalization {
    Replaygain,
    Peak,
    Off,
}

impl Default for VolumeNormalization {
    fn default() -> Self { VolumeNormalization::Off }
}

/// 歌詞行
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: i64,
    pub text: String,
}

/// 歌詞資訊
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lyrics {
    pub song_id: i64,
    pub source: Option<String>,
    pub lines: Vec<LyricLine>,
    pub offset_ms: i32,
}

/// 資料庫狀態（單一連線，由 Tauri manage 掛載）
pub struct DbState {
    pub conn: std::sync::Mutex<rusqlite::Connection>,
}

/// 音訊執行緒回報的即時狀態。player_position 固定回 0，前端改讀這個。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub(crate) output: crate::output_control::OutputStatus,
    /// P1-5 的引擎路線，設定與顯示由後續階段接入。
    pub output_state: String,
    pub active_output_mode: Option<String>,
    pub active_output_rate_hz: Option<u32>,
    pub bit_perfect: bool,
    pub bit_perfect_reason: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub is_playing: bool,
    pub volume: f32,
    pub song_id: i64,
    pub ended: bool,
    pub kind: String,
    pub stream_title: String,
    pub error: String,
    pub eq_bands: Vec<f32>,
    pub eq_enabled: bool,
    pub fx: crate::dsp::FxParams,
    pub preamp_db: f32,
    pub normalize: bool,
    pub crossfade_ms: i64,
    pub applied_gain: f32,
    pub band_hz: Vec<i32>,
    pub mode: PlayMode,
    pub applied_replaygain_db: Option<f32>,
    pub applied_preamp_db: f32,
    pub has_replaygain: bool,
    pub rg_mode: ReplayGainMode,
    pub volume_norm_mode: VolumeNormalization,
    pub rg_source: String,
    /// 播放序號（每次自然切換或手動載入遞增）
    pub play_seq: u64,
    /// 當前軌 token
    pub now_token: u64,
    /// 最後一次成功完成載入的 token；開檔／解碼失敗時不更新。
    pub loaded_token: u64,
    /// 下一首 token（已排入待播槽）
    pub next_token: u64,
    /// 播放狀態機
    pub playback_state: String, // "Playing" | "WaitingForNext" | "Paused" | "Finished"
    /// 下一首清除 epoch（引擎自行清除時遞增）
    pub next_clear_epoch: u64,
    /// 真實音量增益 dB（靜音為 None，前端顯示「靜音」）
    pub volume_db: Option<f32>,
    /// 音量曲線
    pub volume_curve: VolumeCurve,
    /// 響度補償
    pub loudness_compensation: bool,
    /// 淡入時間（播放開始）
    pub fade_play_ms: i64,
    /// 淡出時間（暫停）
    pub fade_pause_ms: i64,
    /// 淡入時間（繼續播放）
    pub fade_resume_ms: i64,
    /// 淡出時間（停止）
    pub fade_stop_ms: i64,
    /// 淡出時間（拖進度條）
    pub fade_seek_ms: i64,
    /// 淡出時間（手動切歌）
    pub fade_switch_ms: i64,
    /// 曲間停頓（ms）
    pub gap_ms: i64,
    /// 去除靜音
    pub silence_removal: bool,
}

impl Default for EngineSnapshot {
    fn default() -> Self {
        Self {
            output: crate::output_control::OutputStatus::default(),
            output_state: "idle".into(),
            active_output_mode: None,
            active_output_rate_hz: None,
            bit_perfect: false,
            bit_perfect_reason: Some("not_playing".into()),
            position_ms: 0,
            duration_ms: 0,
            is_playing: false,
            volume: 0.7,
            song_id: 0,
            ended: false,
            kind: "idle".into(),
            stream_title: String::new(),
            error: String::new(),
            eq_bands: vec![0.0; crate::eq::BANDS],
            eq_enabled: true,
            fx: crate::dsp::FxParams::default(),
            preamp_db: 0.0,
            normalize: false,
            crossfade_ms: 0,
            applied_gain: 1.0,
            band_hz: crate::eq::EQ_HZ.iter().map(|h| *h as i32).collect(),
            mode: PlayMode::Sequence,
            applied_replaygain_db: None,
            applied_preamp_db: 0.0,
            has_replaygain: false,
            rg_mode: ReplayGainMode::default(),
            volume_norm_mode: VolumeNormalization::default(),
            rg_source: "Unknown".to_string(),
            play_seq: 0,
            now_token: 0,
            loaded_token: 0,
            next_token: 0,
            playback_state: "Finished".into(),
            next_clear_epoch: 0,
            volume_db: None,
            volume_curve: VolumeCurve::default(),
            loudness_compensation: false,
            fade_play_ms: 150,
            fade_pause_ms: 150,
            fade_resume_ms: 150,
            fade_stop_ms: 150,
            fade_seek_ms: 30,
            fade_switch_ms: 300,
            gap_ms: 0,
            silence_removal: false,
        }
    }
}

/// 播放器狀態（由 Tauri manage 掛載）
pub struct PlayerState {
    pub tx: std::sync::Mutex<Option<crossbeam_channel::Sender<PlayerCommand>>>,
    pub status: std::sync::Arc<std::sync::Mutex<EngineSnapshot>>,
}

/// 淡段目標動作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeTarget {
    None,
    Pause,
    Stop,
    Seek,
    SwitchLoad,
    StreamInstalled,
}

/// 執行中的淡段，由命令執行緒建立、OutputProxy 每輸出樣本消耗
#[derive(Debug, Clone)]
pub struct FadeSegment {
    pub gen: u64,                 // 淡段世代識別，新指令遞增，舊段落 gen 不符即捨棄
    pub target: FadeTarget,       // 段落結束後待執行的動作
    pub from_gain: f32,
    pub to_gain: f32,
    pub total_samples: u64,       // 0 表示立即生效（to_gain 直接套用）
    pub consumed_samples: u64,    // 已輸出的樣本數
}

/// 分軌播放中繼資料：由命令執行緒查 DB 取得，音訊執行緒不得再查 DB。
#[derive(Debug, Clone, Default)]
pub struct CuePlaybackInfo {
    /// 實體音檔路徑。None 表示一般歌曲，直接使用傳入的 path。
    pub file_path: Option<String>,
    /// 來源 .cue 檔路徑；一般歌曲為 None。
    pub cue_path: Option<String>,
    /// 分軌在實體檔中的起點（ms）；一般歌曲為 0。
    pub cue_start_ms: i64,
    /// 分軌在實體檔中的終點（ms）；0 表示播到檔尾。
    pub cue_end_ms: i64,
    /// 分軌時長（ms）；末軌由 DB 的 duration_ms 帶入，未知或一般歌曲為 0。
    pub track_duration_ms: i64,
}

impl CuePlaybackInfo {
    /// 回傳實際開檔用的實體路徑；一般歌曲退回傳入的顯示 path。
    pub fn physical_path<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.file_path.as_deref().unwrap_or(fallback)
    }

    /// 曲內相對位置轉為解碼器使用的絕對位置，並限制在分軌範圍內。
    pub fn absolute_position_ms(&self, relative_ms: i64) -> i64 {
        cue_absolute_position_ms(self.cue_start_ms, self.cue_end_ms, self.track_duration_ms, relative_ms)
    }
}

/// 播放交接用曲目身分：帶判斷相鄰分軌與延續交接所需的欄位，不碰資料庫。
/// 身分比對一律只比 (token, song_id)，不可用 PartialEq 比較整個結構。
#[derive(Debug, Clone, PartialEq)]
pub struct CueIdentity {
    pub song_id: i64,
    pub token: u64,
    /// 引擎播放序號；由呼叫端指定，與對外 play_seq 一致。
    pub seq: u64,
    /// 虛擬 path（含 #曲號）；一般歌曲為實際路徑。
    pub path: String,
    pub file_path: Option<String>,
    /// CUE 檔路徑；供晚到相鄰待播直接載入時還原完整曲目資訊。
    pub cue_path: Option<String>,
    pub cue_start_ms: i64,
    pub cue_end_ms: i64,
    pub is_cue: bool,
    /// 對外時長（ms）；未知為 0。
    pub duration_ms: i64,
    pub rg_track_gain: Option<f32>,
    pub rg_track_peak: Option<f32>,
    pub rg_album_gain: Option<f32>,
    pub rg_album_peak: Option<f32>,
}

impl CueIdentity {
    /// 以既有分軌資料建立身分；一般歌曲的 file_path 統一存成 None。
    /// 延續所需欄位預設為空值，呼叫端須再以 with_playback 填入。
    pub fn new(
        song_id: i64,
        token: u64,
        path: &str,
        file_path: Option<String>,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
    ) -> Self {
        let is_cue = Self::is_cue_track(
            path,
            file_path.as_deref(),
            cue_path.as_deref(),
            cue_start_ms,
            cue_end_ms,
        );
        Self {
            song_id,
            token,
            seq: 0,
            path: path.to_string(),
            file_path: if is_cue { file_path } else { None },
            cue_path,
            cue_start_ms,
            cue_end_ms,
            is_cue,
            duration_ms: 0,
            rg_track_gain: None,
            rg_track_peak: None,
            rg_album_gain: None,
            rg_album_peak: None,
        }
    }

    /// 補上延續交接所需的播放資料。
    pub fn with_playback(
        mut self,
        seq: u64,
        duration_ms: i64,
        rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    ) -> Self {
        self.seq = seq;
        self.duration_ms = duration_ms;
        self.rg_track_gain = rg.0;
        self.rg_track_peak = rg.1;
        self.rg_album_gain = rg.2;
        self.rg_album_peak = rg.3;
        self
    }

    /// 與播放器其他路徑共用的虛擬曲目判定，避免各處條件不一致。
    pub fn is_cue_track(
        path: &str,
        file_path: Option<&str>,
        cue_path: Option<&str>,
        cue_start_ms: i64,
        cue_end_ms: i64,
    ) -> bool {
        cue_path.is_some()
            || cue_start_ms > 0
            || cue_end_ms > 0
            || file_path.is_some_and(|p| p != path)
    }

    /// Q6：同一實體檔、目前軌有明確終點、且下一軌起點接上終點才算相鄰分軌。
    pub fn is_adjacent_next(&self, next: &Self) -> bool {
        self.is_cue
            && next.is_cue
            && self.file_path.is_some()
            && self.file_path == next.file_path
            && self.cue_end_ms > 0
            && next.cue_start_ms == self.cue_end_ms
    }

    /// 身分比對：只比 (token, song_id)，供待播去重與忽略同身分命令使用。
    pub fn matches_token_song(&self, token: u64, song_id: i64) -> bool {
        self.token == token && self.song_id == song_id
    }
}

/// 曲內相對位置轉絕對解碼位置：只在開解碼器時加一次分軌起點。
/// track_duration_ms 為已知的分軌長度；未知時傳 0，此時僅以 cue_end_ms 限制上界。
pub fn cue_absolute_position_ms(
    cue_start_ms: i64,
    cue_end_ms: i64,
    track_duration_ms: i64,
    relative_ms: i64,
) -> i64 {
    let start = cue_start_ms.max(0);
    let relative = relative_ms.max(0);
    let length = if cue_end_ms > start {
        cue_end_ms - start
    } else {
        track_duration_ms.max(0)
    };
    let clamped = if length > 0 { relative.min(length) } else { relative };
    start.saturating_add(clamped).max(0)
}

/// 來源絕對位置轉曲內進度；分軌起點之前的來源位置一律顯示為 0。
pub fn cue_relative_position_ms(source_position_ms: i64, cue_start_ms: i64) -> i64 {
    (source_position_ms - cue_start_ms.max(0)).max(0)
}

/// 對外顯示的分軌時長；cue_end_ms <= 0 時退回「檔案總長 − 起點」。
pub fn cue_duration_ms(cue_start_ms: i64, cue_end_ms: i64, file_total_ms: i64) -> i64 {
    let start = cue_start_ms.max(0);
    let total = file_total_ms.max(0);
    if cue_end_ms > start {
        (cue_end_ms - start).max(0)
    } else {
        (total - start).max(0)
    }
}

/// 已知分軌長度時的時長換算：末軌（cue_end_ms <= start）直接沿用分軌長度，不再扣起點。
pub fn cue_track_duration_ms(cue_start_ms: i64, cue_end_ms: i64, track_duration_ms: i64) -> i64 {
    let start = cue_start_ms.max(0);
    if cue_end_ms > start {
        (cue_end_ms - start).max(0)
    } else {
        track_duration_ms.max(0)
    }
}

/// 待載入資料（SwitchLoad 淡出歸零後由命令迴圈執行 Load）
#[derive(Debug, Clone)]
pub struct PendingLoad {
    pub path: String,
    pub song_id: i64,
    pub token: u64,
    pub rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    pub cue_file_path: Option<String>,
    pub cue_path: Option<String>,
    pub cue_start_ms: i64,
    pub cue_end_ms: i64,
    pub cue_duration_ms: i64,
}

/// 待安裝的串流來源（已由命令執行緒背景開流完成，等候曲終/gap 耗盡安裝）
#[derive(Debug, Clone)]
pub struct StreamMeta {
    pub song_id: i64,
    pub duration_ms: i64,
    pub rate: u32,
    pub channels: u16,
    pub path: String,
    pub decoder: String,
    pub position_ms: i64,
    pub gen: u64,                 // 開流啟動時攜帶的世代，交付與安裝前均與 stream_gen 比對
    /// 實際開檔用的實體路徑；一般歌曲與 path 相同。
    pub file_path: String,
    pub cue_path: Option<String>,
    pub cue_start_ms: i64,
    pub cue_end_ms: i64,
    /// 解碼器開流所用的絕對位置（含分軌起點）。
    pub source_start_ms: i64,
}

/// FadeGate 淡入淡出狀態機
pub struct FadeGate {
    pub active: Option<FadeSegment>, // 目前執行中的淡段
    pub base_gain: f32,              // 段落結束後鎖定的增益（預設 1.0，段落結束後設為 to_gain）
    pub fade_gen: u64,               // 下一個淡段分配的世代（與串流來源世代分開）
    pub pending_load: Option<PendingLoad>,   // SwitchLoad 淡出完成後待載入的軌
    pub pending_stream_source: Option<Box<dyn Iterator<Item = f32> + Send>>, // 已開流來源
    pub pending_stream_meta: Option<StreamMeta>, // 串流中繼資料（含 gen）
    pub stream_gen: u64,             // 目前有效串流安裝世代；開流交付前與 meta.gen 比對，安裝前再比對；不歸零，持續遞增
    pub stream_install_ready: Option<u64>,   // 由 next() 在回呼中設定，攜帶當時的 stream_gen；命令執行緒 tick 在同一同步區段核對世代、交接狀態及 gap，再取出來源並消費 ready（僅消費一次）
    pub done_target: Option<(FadeTarget, u64)>, // (動作, 完成世代)，命令迴圈處理
    pub gap_remaining: u64,          // 曲間停頓剩餘樣本數（固定 48 kHz 雙聲道交錯樣本），不累計 played_out_frames
    /// 待播、目前軌的交接身分；只在 fade_gate 鎖內讀寫。
    pub next_identity: Option<CueIdentity>,
    pub current_identity: Option<CueIdentity>,
    /// 已判定過的 (目前 token, 待播 token)；換待播才重新判定相鄰。
    pub gap_decided_for: Option<(u64, u64)>,
    /// 目前 next_identity 是否由 register_next 判定為相鄰不預載。
    /// 任何清除或替換 next_identity 的地方都必須同步更新。
    pub next_is_adjacent_no_preload: bool,
}

impl Default for FadeGate {
    fn default() -> Self {
        Self {
            active: None,
            base_gain: 1.0,
            fade_gen: 0,
            pending_load: None,
            pending_stream_source: None,
            pending_stream_meta: None,
            stream_gen: 0,
            stream_install_ready: None,
            done_target: None,
            gap_remaining: 0,
            next_identity: None,
            current_identity: None,
            gap_decided_for: None,
            next_is_adjacent_no_preload: false,
        }
    }
}

/// 播放控制命令（音訊執行緒透過 mpsc 接收，避免在 UI 執行緒解碼）
#[derive(Debug, Clone)]
pub enum PlayerCommand {
    SetExclusiveOutput { enabled: bool },
    #[cfg(all(test, windows))]
    OpenOutputProbe {
        exclusive: bool,
        reply: crossbeam_channel::Sender<Result<crate::output_backend::wasapi_exclusive::Negotiated, crate::output_backend::Fault>>,
    },
    #[cfg(all(test, windows))]
    CloseOutputProbe {
        reply: crossbeam_channel::Sender<Result<crate::output_backend::Progress, crate::output_backend::Fault>>,
    },
    Load {
        path: String,
        song_id: i64,
        token: u64,
        rg_track_gain: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain: Option<f32>,
        rg_album_peak: Option<f32>,
        /// DB 查得的實體音檔路徑；一般歌曲為 None。
        cue_file_path: Option<String>,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        /// DB 的分軌長度；末軌 seek／prepare 的上界依據。
        cue_duration_ms: i64,
    },
    /// 載入並停在指定位置，不開始播放。重新開啟時接進度用。
    Prepare {
        path: String,
        song_id: i64,
        /// 曲內相對位置（ms），不是整軌絕對位置。
        position_ms: i64,
        token: u64,
        rg_track_gain: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain: Option<f32>,
        rg_album_peak: Option<f32>,
        cue_file_path: Option<String>,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        cue_duration_ms: i64,
    },
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Prev,
    /// 設定下一首（立即回傳，背景準備）
    SetNext {
        path: String,
        song_id: i64,
        token: u64,
        rg_track_gain: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain: Option<f32>,
        rg_album_peak: Option<f32>,
        cue_file_path: Option<String>,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        cue_duration_ms: i64,
    },
    /// 清除下一首
    ClearNext,
    Seek { position_ms: i64 },
    SetVolume { volume: f32 },
    SetMode { mode: PlayMode },
    SetEq { bands: Vec<f32> },
    SetPreamp { db: f32 },
    SetEqEnabled { enabled: bool },
    SetFx { fx: crate::dsp::FxParams },
    LegacyOutput { name: String, reply: crossbeam_channel::Sender<Result<crate::output_control::OutputReply, crate::output_control::OutputError>> },
    OutputOptions { probe: bool, reply: crossbeam_channel::Sender<Result<crate::output_control::OutputOptions, crate::output_control::OutputError>> },
    ConfigureOutput {
        mode: crate::output_control::OutputMode,
        device_id: Option<String>,
        deadline: std::time::Instant,
        reply: crossbeam_channel::Sender<Result<crate::output_control::OutputReply, crate::output_control::OutputError>>,
    },
    SetNormalize { enabled: bool },
    SetReplayGainMode { mode: ReplayGainMode, is_album_context: Option<bool> },
    SetVolumeNormalization { mode: VolumeNormalization, is_album_context: Option<bool> },
    SetRgPreampHas { db: f32 },
    SetRgPreampNone { db: f32 },
    SetAlbumContext { is_album_context: bool },
    SetCrossfade { ms: i64 },
    PlayUrl { url: String },
    SetVolumeCurve { curve: VolumeCurve },
    SetLoudnessCompensation { enabled: bool },
    /// 設定六項淡入淡出時間（ms）
    SetFadeSettings { play_ms: i64, pause_ms: i64, resume_ms: i64, stop_ms: i64, seek_ms: i64, switch_ms: i64 },
    /// 設定曲間停頓（ms，0 為關，1–10000）
    SetGapMs { ms: i64 },
    /// 設定去除靜音開關
    SetSilenceRemoval { enabled: bool },
}

/// 歌詞解析結果
#[derive(Debug, Clone)]
pub struct ParsedLyrics {
    pub source: String,
    pub lines: Vec<LyricLine>,
    pub offset_ms: i32,
}

/// 音樂資料夾設定
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicFolder {
    pub id: i64,
    pub path: String,
    pub added_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewMusicFolder {
    pub path: String,
}

/// 歌單排序更新請求
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistOrderUpdate {
    pub playlist_id: i64,
    pub item_ids: Vec<i64>, // playlist_items id，依新順序排列
}

/// 播放歷史紀錄
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayHistory {
    pub id: i64,
    pub song_id: i64,
    pub played_at: Option<String>,
    #[serde(flatten)]
    pub song: Option<Song>,
}

/// 智慧歌單過濾條件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartPlaylistRule {
    pub field: String,    // "play_count" | "added_at" | ...
    pub operator: String, // ">" | "<" | "=" | "like"
    pub value: String,
}

/// 右鍵開啟時暫存的音檔路徑，前端取走後就清空。
#[derive(Debug, Default)]
pub struct OpenedFile {
    pub path: std::sync::Mutex<Option<String>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryFacet {
    pub key: String,
    pub count: i64,
}

/// 標籤寫入
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagEdit {
    pub song_id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<i32>,
    #[serde(default)]
    pub track_number: Option<i32>,
    #[serde(default)]
    pub disc_number: Option<i32>,
}

/// 同一批只改歌手、專輯、曲風、年份。歌名與音軌號不在這裡。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagBatch {
    pub song_ids: Vec<i64>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagBatchResult {
    pub updated: i64,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadioStation {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropPaths {
    pub files: Vec<String>,
    pub dirs: Vec<String>,
}

/// 轉檔請求。format 只接受 mp3 / flac / wav / ogg。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertRequest {
    pub song_id: i64,
    pub format: String,
    pub output_dir: String,
    #[serde(default)]
    pub bitrate_kbps: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 測試案例 e：曲內相對時間轉絕對時間時，只加一次起點並限制在分軌範圍內；
    /// 負值與起點之前的來源位置一律顯示為 0。
    #[test]
    fn cue_position_conversion_clamps_and_adds_start_once() {
        // 1000..2000 ms 的分軌：500 ms 曲內位置 → 1500 ms 絕對位置。
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, 500), 1500);
        // 超出分軌長度時，限制在終點，不讀界外資料。
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, 9000), 2000);
        // 負的曲內位置視為 0，絕對位置仍是起點，不會變成負數。
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, -500), 1000);
        // 首軌起點為 0 時不得重複加起點。
        assert_eq!(cue_absolute_position_ms(0, 2000, 2000, 500), 500);

        // 來源位置早於分軌起點時，對外進度為 0。
        assert_eq!(cue_relative_position_ms(900, 1000), 0);
        assert_eq!(cue_relative_position_ms(1500, 1000), 500);

        // 終點為 0 時，時長退回「檔案總長 − 起點」。
        assert_eq!(cue_duration_ms(1000, 0, 5000), 4000);
        assert_eq!(cue_duration_ms(1000, 2000, 5000), 1000);
    }

    /// 已知分軌長度時，末軌（end_ms=0）直接沿用分軌長度，不可再扣起點。
    #[test]
    fn cue_track_duration_ms_uses_track_duration_for_last_track() {
        assert_eq!(cue_track_duration_ms(180_000, 0, 60_000), 60_000);
        assert_eq!(cue_track_duration_ms(1000, 2000, 0), 1000);
        assert_eq!(cue_track_duration_ms(0, 0, 0), 0);
    }

    /// 末軌沒有 cue_end_ms 時，以 DB 帶入的分軌長度限制 seek／prepare 上界；
    /// 長度未知（0）時退回只限制下界的舊行為。
    #[test]
    fn cue_absolute_position_ms_last_track_uses_track_duration_when_known() {
        assert_eq!(cue_absolute_position_ms(1000, 0, 5000, 9000), 6000);
        assert_eq!(cue_absolute_position_ms(1000, 0, 5000, 3000), 4000);
        assert_eq!(cue_absolute_position_ms(1000, 0, 0, 9000), 10000);
    }
}
