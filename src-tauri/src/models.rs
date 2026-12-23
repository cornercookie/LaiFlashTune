use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// 音樂歌曲主表（對應資料庫 songs 表）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    /// 手動評分 0–5；None = 沒評過（P2-4）。
    #[serde(default)]
    pub rating: Option<i32>,
    /// 自動評分 1–5；None = 還沒有足夠資料（P2-4）。
    #[serde(default)]
    pub auto_rating: Option<i32>,
    /// 播不到 30% 就換歌的次數（P2-4）。
    #[serde(default)]
    pub skip_count: i64,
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
    /// 1 = 鎖定，不能改內容（P2-2）。
    #[serde(default)]
    pub locked: i32,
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

/// 手動載入終態（序列化為小寫 loaded / failed）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManualLoadOutcome {
    Loaded,
    Failed,
}

/// 手動載入回執：手動 Load 以確切 token 記錄終態，前端用 token 比對自己要求的載入
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualLoadResult {
    /// 手動 Load 指令攜帶的 token（原樣記錄）
    pub token: u64,
    /// 終態：loaded（成功）或 failed（失敗）
    pub outcome: ManualLoadOutcome,
}

/// 下一個請求狀態
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NextRequestState {
    Accepted,
    Ready,
    Rejected,
    Failed,
}

/// 下一個請求回執
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextRequestResult {
    /// 請求 token
    pub token: u64,
    /// 請求狀態
    pub state: NextRequestState,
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
    /// 實際執行等化器的取樣率：本地一般路徑 48000、電台 44100、原生獨佔 detach 時為輸出率；
    /// idle、載入失敗、Finished、電台尚未建立時為 None。前端據此判定停用段並畫預覽。
    #[serde(default)]
    pub eq_sample_rate_hz: Option<u32>,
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
    /// 下一首 token（已排入待播槽）
    pub next_token: u64,
    /// 播放狀態機
    pub playback_state: String, // "Playing" | "WaitingForNext" | "Paused" | "Finished"
    /// 下一首清除 epoch（引擎自行清除時遞增）
    pub next_clear_epoch: u64,
    pub next_request_result: Option<NextRequestResult>,
    #[serde(default)]
    pub next_capacity_epoch: u64,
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
    /// 最近一次手動載入回執（null 表示尚無；保留至下一次手動載入終態被記錄）
    pub last_manual_load_result: Option<ManualLoadResult>,
    /// 手動載入最高受理 token 水位（前端據此捨棄過期或亂序的手動 Load 意圖；預設 0）
    pub manual_load_token_high_water: u64,
}

impl Default for EngineSnapshot {
    fn default() -> Self {
        Self {
            output: crate::output_control::OutputStatus::default(),
            output_state: "idle".into(),
            active_output_mode: None,
            active_output_rate_hz: None,
            eq_sample_rate_hz: None,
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
            next_token: 0,
            playback_state: "Finished".into(),
            next_clear_epoch: 0,
            next_request_result: None,
            next_capacity_epoch: 0,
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
            last_manual_load_result: None,
            manual_load_token_high_water: 0,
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

    /// 是否為 CUE 分軌；首軌起點為 0 時仍須靠實體路徑或 .cue 路徑判定。
    pub fn is_cue(&self) -> bool {
        self.file_path.is_some() || self.cue_path.is_some() || self.cue_start_ms > 0 || self.cue_end_ms > 0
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
    /// 手動載入意圖：SwitchLoad 淡出由手動載入發起時為 true，淡出完成執行 Load 後
    /// 以確切 token 記錄終態回執；非手動來源（auto）為 false，不發布回執
    pub manual: bool,
    /// 分軌播放資料；一般歌曲為預設值。
    pub cue: CuePlaybackInfo,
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
    /// 分軌播放資料；一般歌曲為預設值。path 仍是含 #曲號的虛擬識別。
    pub cue: CuePlaybackInfo,
    /// 解碼器開流所用的來源絕對起點（含分軌起點）。
    pub source_start_ms: i64,
}

/// 播放交接用的曲目身分。比對一律只用 (token, song_id)，不可用 PartialEq 比較整個結構。
#[derive(Debug, Clone)]
pub struct CueIdentity {
    pub song_id: i64,
    pub token: u64,
    /// 引擎內部序號（載入時配發）；與對外播放事件 play_seq 分離。
    pub seq: u64,
    /// 虛擬識別（含 #曲號）；一般歌曲為實際路徑。
    pub path: String,
    /// 對外時長（ms）；未知為 0。
    pub duration_ms: i64,
    /// 分軌播放資料；實體開檔路徑放在 file_path。
    pub cue: CuePlaybackInfo,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
}

impl CueIdentity {
    /// 是否為同一個待播要求；重送沿用原 token，必須靠兩欄一起比對。
    pub fn matches_token_song(&self, token: u64, song_id: i64) -> bool {
        self.token == token && self.song_id == song_id
    }

    /// 是否可沿著目前來源延續解碼：兩者都是 CUE、同一實體檔、目前軌有明確終點，
    /// 且下一軌起點恰好等於該終點。末軌 end=0 循環回首軌不算相鄰。
    pub fn is_adjacent_next(&self, next: &Self) -> bool {
        if !self.cue.is_cue() || !next.cue.is_cue() {
            return false;
        }
        match (&self.cue.file_path, &next.cue.file_path) {
            (Some(current), Some(following)) if current == following => {}
            _ => return false,
        }
        self.cue.cue_end_ms > 0 && self.cue.cue_end_ms == next.cue.cue_start_ms
    }
}

/// 提交目前身分時對待播身分的處理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityCommitMode {
    /// 自動交接（含延續）：只清與 consumed 身分配對的待播，保留交接途中排入的較新待播。
    Consumed,
    /// load／prepare／seek／stop：無條件撤銷待播。
    Cancel,
}

/// SetNext 登記結果；相鄰候選只登記身分，不預載第二個來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextRegistration {
    Ignored,
    AdjacentNoPreload,
    Preload,
}

#[derive(Debug, Clone, Copy)]
pub struct NextRegistrationOutcome {
    pub registration: NextRegistration,
    pub seq: u64,
}

/// FadeGate 淡入淡出與交接狀態機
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
    /// 目前播放中的曲目身分（交接鎖內取樣，供相鄰判定與去重）。
    pub current_identity: Option<CueIdentity>,
    /// 最新待播身分；自動交接採配對清除，主動取消採無條件清除。
    pub next_identity: Option<CueIdentity>,
    /// 待播是相鄰分軌且刻意不預載；晚到時改走命令執行緒直接載入。
    pub next_is_adjacent_no_preload: bool,
    /// 已判定的停頓配對鍵 (current_token, next_token)；配對清除時只清仍相符者。
    pub gap_decided_for: Option<(u64, u64)>,
    /// 相鄰不預載候選的回執 (generation, token)；延續提交時藉此結案為 ready。
    pub next_request_generation: Option<(u64, u64)>,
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
        cue_file_path: Option<String>,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        cue_duration_ms: i64,
    },
    /// 載入並停在指定位置，不開始播放。重新開啟時接進度用。
    /// position_ms 是曲內相對時間，不是整軌絕對位置。
    Prepare {
        path: String,
        song_id: i64,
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
        play_seq: Option<u64>,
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
    ClearNext { no_next: bool, play_seq: Option<u64> },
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

/// 書籤（P2-3），附上歌曲的顯示資料。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    pub song_id: i64,
    pub position_ms: i64,
    pub label: String,
    pub created_at: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub path: String,
    pub missing: i32,
    pub duration_ms: i64,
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

/// 標籤讀寫。P3-1 加了專輯歌手以後的欄位；`tag_format`、`read_only_reason`、`has_cover` 只在讀取時有意義，寫入時忽略。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    #[serde(default)]
    pub album_artist: String,
    #[serde(default)]
    pub composer: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub track_total: Option<i32>,
    #[serde(default)]
    pub disc_total: Option<i32>,
    /// 內嵌歌詞（ID3 USLT、Vorbis LYRICS、MP4 ©lyr）。
    #[serde(default)]
    pub lyrics: String,
    #[serde(default)]
    pub bpm: Option<i32>,
    #[serde(default)]
    pub tag_format: Option<String>,
    #[serde(default)]
    pub read_only_reason: Option<String>,
    #[serde(default)]
    pub has_cover: bool,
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

    #[test]
    fn next_request_snapshot_serializes_receipt_and_capacity() {
        let mut snapshot = EngineSnapshot::default();
        snapshot.next_request_result = Some(NextRequestResult {
            token: 42,
            state: NextRequestState::Ready,
        });
        snapshot.next_capacity_epoch = 8;
        let mut json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["nextRequestResult"], serde_json::json!({"token": 42, "state": "ready"}));
        assert_eq!(json["nextCapacityEpoch"], 8);
        let _ = json.as_object_mut().unwrap().remove("nextRequestResult");
        let _ = json.as_object_mut().unwrap().remove("nextCapacityEpoch");
        let deserialized: EngineSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(deserialized.next_request_result, None);
        assert_eq!(deserialized.next_capacity_epoch, 0);
    }

    #[test]
    fn engine_snapshot_serde_keys_exact() {
        let snapshot = EngineSnapshot::default();
        let json = serde_json::to_string(&snapshot).unwrap();
        // 驗證 camelCase 鍵名（與 #[serde(rename_all = "camelCase")] 對應）
        assert!(json.contains("\"positionMs\""), "positionMs 鍵缺失");
        assert!(json.contains("\"durationMs\""), "durationMs 鍵缺失");
        assert!(json.contains("\"isPlaying\""), "isPlaying 鍵缺失");
        assert!(json.contains("\"appliedReplaygainDb\""), "appliedReplaygainDb 鍵缺失");
        assert!(json.contains("\"appliedPreampDb\""), "appliedPreampDb 鍵缺失");
        assert!(json.contains("\"hasReplaygain\""), "hasReplaygain 鍵缺失");
        assert!(json.contains("\"rgMode\""), "rgMode 鍵缺失");
        assert!(json.contains("\"volumeNormMode\""), "volumeNormMode 鍵缺失");
        assert!(json.contains("\"rgSource\""), "rgSource 鍵缺失");
        assert!(json.contains("\"playSeq\""), "playSeq 鍵缺失");
        assert!(json.contains("\"nowToken\""), "nowToken 鍵缺失");
        assert!(json.contains("\"nextToken\""), "nextToken 鍵缺失");
        assert!(json.contains("\"playbackState\""), "playbackState 鍵缺失");
        assert!(json.contains("\"nextClearEpoch\""), "nextClearEpoch 鍵缺失");
        assert!(json.contains("\"lastManualLoadResult\""), "lastManualLoadResult 鍵缺失");
        assert!(
            json.contains("\"manualLoadTokenHighWater\""),
            "manualLoadTokenHighWater 鍵缺失"
        );
    }

    /// EQ 取樣率：預設 None、序列化鍵為 eqSampleRateHz、可回讀；舊快照缺鍵時回讀為 None。
    #[test]
    fn engine_snapshot_eq_sample_rate_serde() {
        let snapshot = EngineSnapshot::default();
        assert_eq!(snapshot.eq_sample_rate_hz, None);
        assert_eq!(snapshot.eq_bands.len(), crate::eq::BANDS);
        assert_eq!(snapshot.band_hz.len(), crate::eq::BANDS);
        assert_eq!(snapshot.band_hz.last(), Some(&22000));
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["eqSampleRateHz"], serde_json::Value::Null);
        assert!(json.get("eq_sample_rate_hz").is_none());

        let mut snapshot = EngineSnapshot::default();
        snapshot.eq_sample_rate_hz = Some(44100);
        let mut json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["eqSampleRateHz"], 44100);
        let back: EngineSnapshot = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back.eq_sample_rate_hz, Some(44100));

        let _ = json.as_object_mut().unwrap().remove("eqSampleRateHz");
        let back: EngineSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(back.eq_sample_rate_hz, None);
    }

    /// 手動載入回執：camelCase 鍵名、預設 null、終態小寫 loaded/failed、可回讀
    #[test]
    fn engine_snapshot_manual_load_result_serde() {
        // 預設值：鍵存在且為 null
        let json = serde_json::to_string(&EngineSnapshot::default()).unwrap();
        assert!(json.contains("\"lastManualLoadResult\":null"), "lastManualLoadResult 預設應為 null");

        // loaded 終態：camelCase 鍵 + 小寫 outcome + 確切 token
        let mut snapshot = EngineSnapshot::default();
        snapshot.last_manual_load_result = Some(ManualLoadResult { token: 42, outcome: ManualLoadOutcome::Loaded });
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(
            json.contains("\"lastManualLoadResult\":{\"token\":42,\"outcome\":\"loaded\"}"),
            "loaded 回執序列化不符: {json}"
        );

        // failed 終態
        snapshot.last_manual_load_result = Some(ManualLoadResult { token: 43, outcome: ManualLoadOutcome::Failed });
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(json.contains("\"outcome\":\"failed\""), "failed 終態序列化不符: {json}");

        // 回讀：token 與終態原樣還原
        let back: EngineSnapshot = serde_json::from_str(&json).unwrap();
        let receipt = back.last_manual_load_result.expect("回執應存在");
        assert_eq!(receipt.token, 43);
        assert_eq!(receipt.outcome, ManualLoadOutcome::Failed);
    }

    /// 手動載入 token 高水位：camelCase 鍵、預設 0、可回讀
    #[test]
    fn engine_snapshot_manual_load_token_high_water_serde() {
        // 預設為 0 且鍵存在
        let json = serde_json::to_string(&EngineSnapshot::default()).unwrap();
        assert!(
            json.contains("\"manualLoadTokenHighWater\":0"),
            "manualLoadTokenHighWater 預設應為 0: {json}"
        );

        // 設定後序列化與回讀
        let mut snapshot = EngineSnapshot::default();
        snapshot.manual_load_token_high_water = 123;
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(
            json.contains("\"manualLoadTokenHighWater\":123"),
            "manualLoadTokenHighWater 序列化不符: {json}"
        );

        let back: EngineSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.manual_load_token_high_water, 123,
            "manualLoadTokenHighWater 回讀不符"
        );
    }

    /// 測試案例 e：曲內相對時間轉絕對時間時，只加一次起點並限制在分軌範圍內；
    /// 負值與起點之前的來源位置一律顯示為 0。
    #[test]
    fn cue_position_conversion_clamps_and_adds_start_once() {
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, 500), 1500);
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, 9000), 2000);
        assert_eq!(cue_absolute_position_ms(1000, 2000, 1000, -500), 1000);
        assert_eq!(cue_absolute_position_ms(0, 2000, 2000, 500), 500);

        assert_eq!(cue_relative_position_ms(900, 1000), 0);
        assert_eq!(cue_relative_position_ms(1500, 1000), 500);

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
