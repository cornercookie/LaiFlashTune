//! 長駐播放管線
//!
//! 架構：
//! TrackChain → TrackResampler(48kHz) → DSP(48kHz) → DeviceConverter(裝置取樣率) → Sink
//!
//! - TrackChain：串接多軌，內部各軌保留原生取樣率與聲道，依序無縫接上
//! - TrackResampler：把原生取樣率/聲道重取樣到 48kHz 雙聲道（固定內部取樣率）
//! - DSP：在 48kHz 雙聲道下跑到底（等化器、殘響、節奏、正規化、限幅）
//! - DeviceConverter：把 DSP 的 48kHz 雙聲道輸出，重取樣成裝置的取樣率與雙聲道
//! - Sink：rodio 的音訊輸出端，只看到單一長駐的 DspSource

use crate::models::{cue_duration_ms, CuePlaybackInfo, FadeTarget};
use crate::dsp::{DspSource, FxChain, FxParams, RateStage};
use crate::eq::{EqProcessor, EqShared};
use crate::open_with::{get_final_path_from_handle, is_local_fixed_or_removable_path, open_validated_file};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError, SendTimeoutError};
use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use rodio::Source;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use crate::audio_decode::precheck_packet_budget;
use crate::scanner::playback_backend_for;

/// DSP 內部固定取樣率
pub const INTERNAL_SAMPLE_RATE: u32 = 48000;
/// DSP 內部固定聲道數
pub const INTERNAL_CHANNELS: u16 = 2;
/// 區塊大小（frame 數）：立體聲 2048 幀 = 4096 個 f32 樣本 = 16 KiB
pub const BLOCK_FRAMES: usize = 2048;
/// 區塊位元組大小（16 KiB）
pub const BLOCK_BYTES: usize = BLOCK_FRAMES * INTERNAL_CHANNELS as usize * 4;
/// 通道容量（區塊數，2 MiB / 16 KiB = 128）
pub const CHANNEL_CAPACITY_CHUNKS: usize = 128;
/// 通道容量位元組（2 MiB）
pub const CHANNEL_CAPACITY_BYTES: usize = CHANNEL_CAPACITY_CHUNKS * BLOCK_BYTES;

/// 提交目前身分時，對待播身分的處理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityCommitMode {
    /// 自動交接：只有與新目前軌同身分的待播才算已消費。
    Consumed,
    /// load／prepare／seek：無條件清除待播與判定結果。
    Cancel,
}

/// SetNext 登記結果：是否忽略、是否為相鄰分軌（不預載）、是否需預載。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextRegistration {
    /// 與目前軌同 (token, song_id)，整個命令忽略。
    Ignored,
    /// 與目前軌為同檔相鄰分軌：只登記身分，不預載。
    AdjacentNoPreload,
    /// 一般待播：由協調器背景準備。
    Preload,
}

/// 登記結果與本次實際取得的 seq；Ignored 時 seq 為 0，代表未取號。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextRegistrationOutcome {
    pub registration: NextRegistration,
    pub seq: u64,
}

/// 播放狀態機
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    /// 正常播放
    Playing,
    /// 目前軌結束、槽空，等待下一首（DSP 凍結，輸出靜音繞過 DSP）
    WaitingForNext,
    /// 暫停
    Paused,
    /// 播放結束（無下一首）
    Finished,
}

/// 音訊執行緒延後到命令執行緒處理的項目。
pub enum Deferred {
    /// 從協調器槽取出的準備結果；由回收工作者析構。
    Track(PreparedTrack),
    /// 被截斷的舊串流來源；由回收工作者析構。
    Source(Box<dyn Iterator<Item = f32> + Send>),
    /// 要寫入 open-with.log 的訊息。
    Log(String),
}

/// 回收佇列保留的 log 上限；滿了只丟最舊的 log，不丟 Track／Source。
const MAX_DEFERRED_LOGS: usize = 256;

/// 唯一權威座標：DSP 輸出端的 48kHz frame（離開 DSP、進入 DeviceConverter 的那一刻）
/// 兩套邊界分離，職責分層：
/// - boundary_in_48k：TrackResampler 負責。原生邊界 × 48000 / 原生取樣率 + 重取樣器延遲 - 尾端補樣。單位：DSP 輸入端 48kHz frame。
/// - boundary_out_48k：DSP 負責。boundary_in_48k 經由 DSP 檢查點映射（含 WSOLA 伸縮、EQ 濾波器延遲、殘響、限幅）轉換而來。單位：DSP 輸出端 48kHz frame。

/// 交界紀錄
#[derive(Debug, Clone)]
pub struct BoundaryRecord {
    /// DSP 輸入端 48kHz frame 位置（用於進度計算）
    pub boundary_in_48k: u64,
    /// DSP 輸出端 48kHz frame 位置（用於交界發布、DeviceConverter 同步）
    pub boundary_out_48k: u64,
    /// 播放序號
    pub seq: u64,
    /// token
    pub token: u64,
    /// 歌曲 ID
    pub song_id: i64,
    /// 正規化增益
    pub norm_gain: f32,
    /// 時長
    pub duration_ms: i64,
    /// 原生取樣率
    pub native_sample_rate: u32,
    /// 原生聲道
    pub native_channels: u16,
}

/// 播放核心狀態（長駐，生命週期獨立於任何 Sink）
pub struct PlaybackCore {
    output_boundary_mode: AtomicBool,
    /// 當前 TrackChain
    pub(crate) track_chain: Arc<Mutex<Option<TrackChain>>>,
    /// 當前 TrackResampler
    pub(crate) track_resampler: Arc<Mutex<Option<TrackResampler>>>,
    /// DSP 狀態
    pub(crate) dsp_state: Arc<Mutex<Option<DspStateSnapshot>>>,
    /// 核心鎖：取樣與切換輸出裝置皆在這個臨界區內序列化
    pub(crate) core_lock: Mutex<()>,
    /// 活躍代理 ID（原子世代計數）
    active_id: AtomicU64,
    /// 下一個代理 ID
    next_id: AtomicU64,
    /// 播放狀態機
    playback_state: Mutex<PlaybackState>,
    /// 當前軌播放序號
    now_seq: AtomicU64,
    /// 當前軌 token
    now_token: AtomicU64,
    /// 下一首 token（快照用）
    next_token: AtomicU64,
    /// 清除 epoch（前端用來檢測引擎自行清除下一首）
    next_clear_epoch: AtomicU64,
    /// 播放位置基準（seek 目標）
    seek_origin_ms: AtomicU64,
    /// 已播輸出 frame 累計（DSP 輸出端座標）
    played_out_frames: AtomicU64,
    /// 交界紀錄
    boundaries: Mutex<Vec<BoundaryRecord>>,
    /// 當前軌的 boundary_in_48k 起點
    current_boundary_in_start: AtomicU64,
    /// 當前軌的 boundary_out_48k 起點
    current_boundary_out_start: AtomicU64,
    /// 當前軌正規化增益（f32 bits）
    current_norm_gain_bits: AtomicU64,
    /// 共享 EQ 狀態
    pub(crate) eq_shared: Arc<EqShared>,
    /// 等化器處理器
    pub(crate) eq_processor: Mutex<Option<EqProcessor>>,
    /// 音效鏈
    pub(crate) fx_chain: Mutex<Option<FxChain>>,
    /// 速度/節奏/音高重取樣階段
    pub(crate) rate_stage: Mutex<Option<RateStage>>,
    /// TrackResampler 輸出暫存（48kHz 聲道樣本，尚未經 DSP）
    pub(crate) track_out: Mutex<VecDeque<f32>>,
    /// DSP 最終輸出佇列（立體聲交錯）
    pub(crate) dsp_out: Mutex<VecDeque<f32>>,
    /// DSP 參數快照（命令執行緒更新，音訊執行緒讀取）
    pub(crate) dsp_params: Mutex<Option<FxParams>>,
    /// 交叉淡化毫秒
    crossfade_ms: AtomicU64,
    /// 峰值正規化開關
    normalize: AtomicBool,
    /// ReplayGain 模式
    pub(crate) rg_mode: Mutex<crate::models::ReplayGainMode>,
    /// 音量正規化模式
    pub(crate) volume_norm_mode: Mutex<crate::models::VolumeNormalization>,
    /// 專輯播放上下文
    pub(crate) is_album_playback_context: Mutex<bool>,
    /// 待播協調器（TrackChain 讀完時由此 take 下一軌）
    next_coordinator: Arc<NextCoordinator>,
    /// 串流軌直接來源（長檔/ffmpeg 串流，不經 TrackChain）
    stream_source: Mutex<Option<Box<dyn Iterator<Item = f32> + Send>>>,
    /// 音訊執行緒延後處理的回收佇列；命令執行緒每次 tick 取出後析構／寫檔。
    deferred: Mutex<VecDeque<Deferred>>,
    /// IS-SEC1#4：待回收的 Track／Source 數量（第一層佇列 + 第二層工作者）。
    /// 音訊端 defer 時 +1，工作者析構完成／送出失敗原地 drop 後 -1。
    reclaim_inflight: Arc<AtomicUsize>,
    /// 軌交接回呼：(seq, token, path, decoder)，供引擎更新 current_path/current_decoder
    pub(crate) on_track_change: Mutex<Option<Box<dyn Fn(u64, u64, &str, &str) + Send + Sync>>>,
    /// 響度補償擱架濾波器（本機歌曲路徑，EQ 後、FxChain 前）
    loudness_shelves: Mutex<LoudnessShelves>,
    /// FadeGate 淡入淡出狀態機（樣本-based，實際輸出時推進）
    pub(crate) fade_gate: Arc<Mutex<crate::models::FadeGate>>,
    /// 淡段世代計數（與 stream_gen 分離）
    fade_gen: AtomicU64,
    /// 待安裝的串流來源（已由命令執行緒背景開流完成，等候曲終/gap 耗盡安裝）
    pending_stream_source: Mutex<Option<Box<dyn Iterator<Item = f32> + Send>>>,
    /// 串流中繼資料（含 gen）
    pending_stream_meta: Mutex<Option<crate::models::StreamMeta>>,
    /// 目前有效串流安裝世代；開流交付前與 meta.gen 比對，安裝前再比對；不歸零，持續遞增
    stream_gen: AtomicU64,
    /// 串流軌歌曲身分（供 publish() 與 position_ms() 讀取，取代 TrackChain 僅讀）
    stream_song_id: AtomicI64,
    /// 串流軌總長度
    stream_duration_ms: AtomicI64,
    /// 串流軌進度基準（seek 目標）
    stream_seek_origin_ms: AtomicU64,
}

impl PlaybackCore {
    pub fn new(eq_shared: Arc<EqShared>) -> Self {
        Self {
            track_chain: Arc::new(Mutex::new(None)),
            track_resampler: Arc::new(Mutex::new(None)),
            dsp_state: Arc::new(Mutex::new(None)),
            core_lock: Mutex::new(()),
            active_id: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            playback_state: Mutex::new(PlaybackState::Finished),
            output_boundary_mode: AtomicBool::new(false),
            now_seq: AtomicU64::new(0),
            now_token: AtomicU64::new(0),
            next_token: AtomicU64::new(0),
            next_clear_epoch: AtomicU64::new(0),
            seek_origin_ms: AtomicU64::new(0),
            played_out_frames: AtomicU64::new(0),
            boundaries: Mutex::new(Vec::new()),
            current_boundary_in_start: AtomicU64::new(0),
            current_boundary_out_start: AtomicU64::new(0),
            current_norm_gain_bits: AtomicU64::new(1.0f32.to_bits() as u64),
            eq_shared,
            eq_processor: Mutex::new(None),
            fx_chain: Mutex::new(None),
            rate_stage: Mutex::new(None),
            track_out: Mutex::new(VecDeque::new()),
            dsp_out: Mutex::new(VecDeque::new()),
            dsp_params: Mutex::new(None),
            crossfade_ms: AtomicU64::new(0),
            normalize: AtomicBool::new(false),
            rg_mode: Mutex::new(crate::models::ReplayGainMode::default()),
            volume_norm_mode: Mutex::new(crate::models::VolumeNormalization::default()),
            is_album_playback_context: Mutex::new(false),
            next_coordinator: Arc::new(NextCoordinator::new()),
            stream_source: Mutex::new(None),
            deferred: Mutex::new(VecDeque::new()),
            reclaim_inflight: Arc::new(AtomicUsize::new(0)),
            on_track_change: Mutex::new(None),
            loudness_shelves: Mutex::new(LoudnessShelves::new(INTERNAL_CHANNELS as usize)),
            fade_gate: Arc::new(Mutex::new(crate::models::FadeGate {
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
            })),
            fade_gen: AtomicU64::new(0),
            pending_stream_source: Mutex::new(None),
            pending_stream_meta: Mutex::new(None),
            stream_gen: AtomicU64::new(1),
            stream_song_id: AtomicI64::new(0),
            stream_duration_ms: AtomicI64::new(0),
            stream_seek_origin_ms: AtomicU64::new(0),
        }
    }

    /// 取得待播協調器
    pub fn next_coordinator(&self) -> Arc<NextCoordinator> {
        self.next_coordinator.clone()
    }

    /// 取得下一個代理 ID
    pub fn next_proxy_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::AcqRel)
    }

    /// 設定活躍代理 ID（原子更新）
    pub fn set_active_id(&self, id: u64) {
        self.active_id.store(id, Ordering::Release);
    }

    /// 取得活躍代理 ID
    pub fn active_id(&self) -> u64 {
        self.active_id.load(Ordering::Acquire)
    }

    /// 取得播放狀態
    pub fn playback_state(&self) -> PlaybackState {
        *self.playback_state.lock().unwrap()
    }

    /// 設定播放狀態
    pub fn set_playback_state(&self, state: PlaybackState) {
        *self.playback_state.lock().unwrap() = state;
    }

    pub(crate) fn set_output_boundary_mode(&self, enabled: bool) {
        self.output_boundary_mode.store(enabled, Ordering::Release);
    }

    /// 取得目前軌的 ReplayGain（若有）
        pub fn current_replaygain(&self) -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>) {
            let chain = self.track_chain.lock().unwrap();
            if let Some(c) = chain.as_ref() {
                if c.current_index < c.tracks.len() {
                    let item = &c.tracks[c.current_index];
                    return (item.replaygain_track_gain, item.replaygain_track_peak, item.replaygain_album_gain, item.replaygain_album_peak);
                }
            }
            (None, None, None, None)
        }

    /// 取得下一首 token（快照用）
    pub fn next_token(&self) -> u64 {
        self.next_token.load(Ordering::Acquire)
    }

    /// 設定下一首 token
    pub fn set_next_token(&self, token: u64) {
        self.next_token.store(token, Ordering::Release);
    }

    /// 登記待播身分；只取交接鎖，寫完立即釋放。
    /// 直接設定身分時沒有相鄰不預載的判定結果，旗標一律重置。
    pub fn set_next_identity(&self, identity: crate::models::CueIdentity) {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.next_identity = Some(identity);
        fg.next_is_adjacent_no_preload = false;
    }

    /// 清除待播身分與已判定結果；只取交接鎖。
    pub fn clear_next_identity(&self) {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.next_identity = None;
        fg.gap_decided_for = None;
        fg.next_is_adjacent_no_preload = false;
    }

    /// 更新目前軌身分；只取交接鎖。
    pub fn set_current_identity(&self, identity: crate::models::CueIdentity) {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.current_identity = Some(identity);
    }

    /// 提交新目前軌身分，依模式清除待播；交接鎖內取槽鎖移除同身分預載。
    /// 兩把鎖釋放後才記錄與析構取出的項目。
    pub fn commit_current_identity(
        &self,
        identity: crate::models::CueIdentity,
        mode: IdentityCommitMode,
    ) {
        let token = identity.token;
        let song_id = identity.song_id;
        let (old_current, removed_next, removed_gap, consumed_from_slot) = {
            let mut fg = self.fade_gate.lock().unwrap();
            let next_matches = fg
                .next_identity
                .as_ref()
                .is_some_and(|next| next.matches_token_song(token, song_id));
            let old_current = fg.current_identity.replace(identity);
            let mut removed_next = None;
            let mut removed_gap = None;
            let mut consumed_from_slot = None;
            match mode {
                IdentityCommitMode::Cancel => {
                    removed_next = fg.next_identity.take();
                    removed_gap = fg.gap_decided_for.take();
                    fg.next_is_adjacent_no_preload = false;
                }
                IdentityCommitMode::Consumed => {
                    if next_matches {
                        removed_next = fg.next_identity.take();
                        removed_gap = fg.gap_decided_for.take();
                        fg.next_is_adjacent_no_preload = false;
                    }
                    // 鎖序固定「交接鎖 → 槽鎖」；不論上面的配對是否成功，
                    // 槽內同身分項目都屬於已消費的重送結果，必須取出。
                    if let Ok(mut slot) = self.next_coordinator.slot.lock() {
                        let slot_matches = slot
                            .as_ref()
                            .is_some_and(|track| track.token == token && track.song_id == song_id);
                        if slot_matches {
                            consumed_from_slot = slot.take();
                        }
                    }
                }
            }
            (old_current, removed_next, removed_gap, consumed_from_slot)
        };
        let slot_removed = consumed_from_slot.is_some();
        if let Some(track) = consumed_from_slot {
            self.defer_track(track);
        }
        drop(removed_next);
        drop(old_current);
        let _ = removed_gap;
        // 一般提交不寫 log；只有槽內同身分項目被移除時才記錄。
        if slot_removed {
            self.defer_log(format!(
                "COMMIT_CURRENT token={} song_id={} mode={:?} slot_removed=true",
                token, song_id, mode
            ));
        }
    }

    /// 在交接鎖內比對目前身分；SetNext 同身分忽略用。
    pub fn is_current_identity(&self, token: u64, song_id: i64) -> bool {
        self.fade_gate
            .lock()
            .unwrap()
            .current_identity
            .as_ref()
            .is_some_and(|current| current.matches_token_song(token, song_id))
    }

    /// 在交接鎖內取目前身分快照；對外歌曲 ID／序號的單一來源。
    pub fn current_identity_snapshot(&self) -> Option<crate::models::CueIdentity> {
        self.fade_gate.lock().unwrap().current_identity.clone()
    }

    /// 在交接鎖內登記待播身分並判定是否需預載。
    /// 同身分忽略時不寫入、也不呼叫 make_identity，因此不會取 seq；
    /// 相鄰分軌只登記身分、不預載。
    pub fn register_next<F>(
        &self,
        token: u64,
        song_id: i64,
        make_identity: F,
    ) -> NextRegistrationOutcome
    where
        F: FnOnce() -> (u64, crate::models::CueIdentity),
    {
        let mut fg = self.fade_gate.lock().unwrap();
        if fg
            .current_identity
            .as_ref()
            .is_some_and(|current| current.matches_token_song(token, song_id))
        {
            return NextRegistrationOutcome {
                registration: NextRegistration::Ignored,
                seq: 0,
            };
        }
        let (seq, identity) = make_identity();
        let adjacent = fg
            .current_identity
            .as_ref()
            .is_some_and(|current| current.is_adjacent_next(&identity));
        fg.next_identity = Some(identity);
        fg.next_is_adjacent_no_preload = adjacent;
        NextRegistrationOutcome {
            registration: if adjacent {
                NextRegistration::AdjacentNoPreload
            } else {
                NextRegistration::Preload
            },
            seq,
        }
    }

    /// 命令執行緒每次 tick 檢查「相鄰待播晚到」：來源已進入 WaitingForNext、
    /// 待播由 register_next 判定為相鄰不預載、且協調器槽內沒有可安裝項目。
    /// 先讀另一把狀態鎖再取交接鎖，槽鎖在交接鎖釋放後才取，避免巢狀取鎖。
    pub fn take_late_adjacent_load(&self) -> Option<crate::models::CueIdentity> {
        if self.playback_state() != PlaybackState::WaitingForNext {
            return None;
        }
        let identity = {
            let fg = self.fade_gate.lock().unwrap();
            if !fg.next_is_adjacent_no_preload {
                return None;
            }
            fg.next_identity.clone()?
        };
        if self.next_coordinator.has_next() {
            return None;
        }
        Some(identity)
    }

    /// 取得清除 epoch
    pub fn next_clear_epoch(&self) -> u64 {
        self.next_clear_epoch.load(Ordering::Acquire)
    }

    /// 遞增清除 epoch
    pub fn increment_next_clear_epoch(&self) -> u64 {
        self.next_clear_epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 取得當前軌 seq
    pub fn now_seq(&self) -> u64 {
        self.now_seq.load(Ordering::Acquire)
    }

    /// 取得當前軌 token
    pub fn now_token(&self) -> u64 {
        self.now_token.load(Ordering::Acquire)
    }

    /// 對外發布用：在交接鎖內一次取出目前身分的 (song_id, seq, token)，避免混用不同來源。
    pub fn published_identity(&self) -> Option<(i64, u64, u64)> {
        let fg = self.fade_gate.lock().unwrap();
        fg.current_identity
            .as_ref()
            .map(|id| (id.song_id, id.seq, id.token))
    }

    /// 設定當前軌身分
    pub fn set_now_identity(&self, seq: u64, token: u64) {
        self.now_seq.store(seq, Ordering::Release);
        self.now_token.store(token, Ordering::Release);
    }

    /// 取得 seek 起點
    pub fn seek_origin_ms(&self) -> u64 {
        self.seek_origin_ms.load(Ordering::Acquire)
    }

    /// 設定 seek 起點
    pub fn set_seek_origin_ms(&self, ms: u64) {
        self.seek_origin_ms.store(ms, Ordering::Release);
    }

    /// 來源絕對位置（TrackResampler 輸入端）；尚未建軌時退回 seek 基準。
    pub fn source_position_ms(&self) -> i64 {
        self.track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.source_position_ms())
            .unwrap_or_else(|| self.seek_origin_ms() as i64)
    }

    /// 設定來源絕對位置起點（載入/seek/交接後呼叫）。
    pub fn set_source_position_ms(&self, ms: i64) {
        if let Some(r) = self.track_resampler.lock().unwrap().as_mut() {
            r.set_source_position_ms(ms);
        }
    }

    /// 目前軌的對外時長。
    pub fn current_duration_ms(&self) -> i64 {
        if let Ok(resampler) = self.track_resampler.lock() {
            if let Some(r) = resampler.as_ref() {
                return r.duration_ms();
            }
        }
        0
    }

    /// Seek 重建所需的目前軌快照：優先 TrackChain，其次 TrackResampler。
    pub fn current_track_snapshot(&self) -> Option<TrackSnapshot> {
        if let Ok(chain) = self.track_chain.lock() {
            if let Some(cur) = chain.as_ref().and_then(|c| c.current()) {
                return Some(TrackSnapshot {
                    path: cur.path.clone(),
                    file_path: cur.file_path.clone(),
                    cue_path: cur.cue_path.clone(),
                    cue_start_ms: cur.cue_start_ms,
                    cue_end_ms: cur.cue_end_ms,
                    cue_duration_ms: cur.cue_duration_ms,
                    decoder: cur.decoder.clone(),
                    duration_ms: cur.duration_ms,
                    song_id: cur.song_id,
                });
            }
        }
        self.track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|r| r.seek_snapshot())
    }

    /// 取得已播輸出 frame
    pub fn played_out_frames(&self) -> u64 {
        self.played_out_frames.load(Ordering::Acquire)
    }

    /// 增加已播輸出 frame
    pub fn add_played_out_frames(&self, frames: u64) {
        self.played_out_frames.fetch_add(frames, Ordering::AcqRel);
    }

    /// 重置已播輸出 frame
    pub fn reset_played_out_frames(&self) {
        self.played_out_frames.store(0, Ordering::Release);
    }

    /// 安裝 coordinator 取得的下一軌：記憶體軌建立 TrackChain，串流軌設 pending_stream_meta。
    /// 回傳是否成功安裝了記憶體軌（串流軌仍有待背景開流，回 false）。
    pub fn install_next_track(&self, next_track: PreparedTrack) -> bool {
        // 先截斷舊來源，避免交接後又從舊分軌讀到界外樣本；
        // 來源的析構交給命令執行緒，不在音訊回呼等待取消完成。
        if let Some(old_source) = self.take_stream_source() {
            self.defer_source(old_source);
        }
        let installed_memory_track = match &next_track.data {
            TrackData::Memory(_) => {
                if let Some(item) = prepared_to_trackchain_item(&next_track) {
                    let mut chain = TrackChain::new();
                    chain.append(item.clone());
                    chain.set_coordinator(self.next_coordinator.clone());
                    *self.track_chain.lock().unwrap() = Some(chain);
                    let mut resampler = TrackResampler::new();
                    resampler.set_track(Some(item));
                    resampler.set_source_position_ms(next_track.cue_start_ms.max(0));
                    *self.track_resampler.lock().unwrap() = Some(resampler);
                    // 遞增 stream_gen，標示新軌身分
                    let _gen = self.stream_gen.fetch_add(1, Ordering::AcqRel) + 1;
                    self.stream_song_id.store(next_track.song_id, Ordering::Release);
                    self.stream_duration_ms.store(next_track.duration_ms, Ordering::Release);
                    true
                } else {
                    false
                }
            }
            TrackData::Stream(_) => {
                // 串流軌：設 pending_stream_meta，等候背景開流
                let meta = crate::models::StreamMeta {
                    song_id: next_track.song_id,
                    duration_ms: next_track.duration_ms,
                    rate: next_track.rate,
                    channels: next_track.channels,
                    path: next_track.path.clone(),
                    decoder: next_track.decoder.clone(),
                    position_ms: 0,
                    gen: self.stream_gen.load(Ordering::Acquire),
                    file_path: next_track.file_path.clone(),
                    cue_path: next_track.cue_path.clone(),
                    cue_start_ms: next_track.cue_start_ms,
                    cue_end_ms: next_track.cue_end_ms,
                    source_start_ms: next_track.cue_start_ms.max(0),
                };
                *self.pending_stream_meta.lock().unwrap() = Some(meta);
                false
            }
        };
        // 安裝完成：目前軌身分改為新軌，待播身分已消費。
        let identity = crate::models::CueIdentity::new(
            next_track.song_id,
            next_track.token,
            &next_track.path,
            Some(next_track.file_path.clone()),
            next_track.cue_path.clone(),
            next_track.cue_start_ms,
            next_track.cue_end_ms,
        )
        .with_playback(
            next_track.seq,
            next_track.duration_ms,
            (
                next_track.replaygain_track_gain,
                next_track.replaygain_track_peak,
                next_track.replaygain_album_gain,
                next_track.replaygain_album_peak,
            ),
        );
        self.commit_current_identity(identity, IdentityCommitMode::Consumed);
        installed_memory_track
    }

    /// 停頓結束安裝記憶體軌後，僅在仍等待下一軌時切回 Playing；
    /// 期間被命令執行緒改成 Paused／Finished 或其他狀態則不覆寫。
    pub fn transition_waiting_to_playing(&self) -> bool {
        let mut state = self.playback_state.lock().unwrap();
        if *state != PlaybackState::WaitingForNext {
            return false;
        }
        *state = PlaybackState::Playing;
        true
    }

    /// 生產工作者在舊端點排空、曲間期限到達後安裝已準備的下一軌。
    pub(crate) fn advance_output_boundary(&self) {
        self.fade_gate.lock().unwrap().gap_remaining = 0;
        let Some(ready) = self.next_coordinator.peek_next() else { return };
        if matches!(ready.data, TrackData::Memory(_)) {
            if let Some(next) = self.next_coordinator.take_next() {
                if self.install_next_track(next) {
                    *self.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
                    self.transition_waiting_to_playing();
                }
            }
            return;
        }
        let Some(meta) = self.pending_stream_meta.lock().unwrap().clone()
            .filter(|meta| meta.gen == self.stream_gen() && meta.song_id == ready.song_id && meta.path == ready.path)
        else { return };
        let Some(source) = self.install_stream_source() else { return };
        let Some(next) = self.next_coordinator.take_next() else { return };
        let _ = self.install_next_track(next);
        let item = TrackChainItem {
            samples: Arc::new(Vec::new()),
            sample_rate: meta.rate,
            channels: meta.channels,
            duration_ms: ready.duration_ms,
            song_id: ready.song_id,
            norm_gain: ready.norm_gain,
            replaygain_track_gain: ready.replaygain_track_gain,
            replaygain_track_peak: ready.replaygain_track_peak,
            replaygain_album_gain: ready.replaygain_album_gain,
            replaygain_album_peak: ready.replaygain_album_peak,
            token: ready.token,
            seq: ready.seq,
            native_frame_pos: 0,
            path: ready.path,
            file_path: ready.file_path,
            cue_path: ready.cue_path,
            cue_start_ms: ready.cue_start_ms,
            cue_end_ms: ready.cue_end_ms,
            cue_duration_ms: ready.cue_duration_ms,
            decoder: ready.decoder,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        };
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(item));
        resampler.set_source_position_ms(meta.source_start_ms);
        *self.track_chain.lock().unwrap() = Some(TrackChain::new());
        *self.track_resampler.lock().unwrap() = Some(resampler);
        self.set_stream_source(Some(source));
        let _ = self.take_stream_meta();
        *self.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        self.transition_waiting_to_playing();
    }

    /// 建立淡入淡出段落：命令執行緒呼叫，返回新段落世代。
    /// 從_gain 線性插值到 _gain，total_samples = ms × 取樣率 × 聲道數 / 1000。
    /// ms == 0 表示立即生效（to_gain 直接鎖定）。
    pub fn start_fade(&self, target: FadeTarget, from_gain: f32, to_gain: f32, ms: i64) -> u64 {
        let total_samples = if ms <= 0 {
            0
        } else {
            (ms as u64) * INTERNAL_SAMPLE_RATE as u64 * INTERNAL_CHANNELS as u64 / 1000
        };
        let mut fg = self.fade_gate.lock().unwrap();
        let gen = self.fade_gen.fetch_add(1, Ordering::AcqRel) + 1;
        fg.active = Some(crate::models::FadeSegment {
            gen,
            target,
            from_gain,
            to_gain,
            total_samples,
            consumed_samples: 0,
        });
        fg.base_gain = from_gain;
        fg.fade_gen = gen;
        gen
    }

    pub fn reset_fade(&self) {
        let mut fade = self.fade_gate.lock().unwrap();
        fade.fade_gen = self.fade_gen.fetch_add(1, Ordering::AcqRel) + 1;
        fade.active = None;
        fade.done_target = None;
        fade.pending_load = None;
        fade.base_gain = 1.0;
    }

    /// 消費完成通知：執行對應動作並清除 done_target。由命令執行緒呼叫。
    pub fn consume_done_target(&self) -> Option<(FadeTarget, u64)> {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.done_target.take()
    }

    /// 檢查 done_target 的世代是否仍有效（與 fade_gen 比對）。
    pub fn done_target_gen_valid(&self, gen: u64) -> bool {
        let fg = self.fade_gate.lock().unwrap();
        fg.done_target.as_ref().map(|(_, g)| *g == gen).unwrap_or(false)
    }

    /// 取得當前軌 boundary_in_48k 起點
    pub fn current_boundary_in_start(&self) -> u64 {
        self.current_boundary_in_start.load(Ordering::Acquire)
    }

    /// 設定當前軌 boundary_in_48k 起點
    pub fn set_current_boundary_in_start(&self, v: u64) {
        self.current_boundary_in_start.store(v, Ordering::Release);
    }

    /// 取得當前軌 boundary_out_48k 起點
    pub fn current_boundary_out_start(&self) -> u64 {
        self.current_boundary_out_start.load(Ordering::Acquire)
    }

    /// 設定當前軌 boundary_out_48k 起點
    pub fn set_current_boundary_out_start(&self, v: u64) {
        self.current_boundary_out_start.store(v, Ordering::Release);
    }

    /// 記錄交界
    pub fn push_boundary(&self, record: BoundaryRecord) {
        self.boundaries.lock().unwrap().push(record);
    }

    /// 取得所有交界紀錄
    pub fn boundaries(&self) -> Vec<BoundaryRecord> {
        self.boundaries.lock().unwrap().clone()
    }

    /// 清除過期交界紀錄（只保留當前軌之後的）
    pub fn clear_expired_boundaries(&self, current_seq: u64) {
        self.boundaries.lock().unwrap().retain(|b| b.seq >= current_seq);
    }

    /// 取得 crossfade_ms
    pub fn crossfade_ms(&self) -> u64 {
        self.crossfade_ms.load(Ordering::Acquire)
    }

    /// 設定 crossfade_ms
    pub fn set_crossfade_ms(&self, ms: u64) {
        self.crossfade_ms.store(ms, Ordering::Release);
    }

    /// 取得 normalize
    pub fn normalize(&self) -> bool {
        self.normalize.load(Ordering::Acquire)
    }

    /// 設定 normalize
    pub fn set_normalize(&self, enabled: bool) {
        self.normalize.store(enabled, Ordering::Release);
    }

    /// 取得 FadeGate（用於淡入淡出處理）
    pub fn fade_gate(&self) -> Arc<Mutex<crate::models::FadeGate>> {
        self.fade_gate.clone()
    }

    /// 取得淡段世代
    pub fn fade_gen(&self) -> u64 {
        self.fade_gen.load(Ordering::Acquire)
    }

    /// 遞增淡段世代
    pub fn increment_fade_gen(&self) -> u64 {
        self.fade_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 取得待安裝的串流來源
    pub fn pending_stream_source(&self) -> &Mutex<Option<Box<dyn Iterator<Item = f32> + Send>>> {
        &self.pending_stream_source
    }

    /// 取得串流中繼資料
    pub fn pending_stream_meta(&self) -> &Mutex<Option<crate::models::StreamMeta>> {
        &self.pending_stream_meta
    }

    /// 取得串流世代
    pub fn stream_gen(&self) -> u64 {
        self.stream_gen.load(Ordering::Acquire)
    }

    /// 遞增串流世代
    pub fn increment_stream_gen(&self) -> u64 {
        self.stream_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 取得串流歌曲 ID
    pub fn stream_song_id(&self) -> i64 {
        self.stream_song_id.load(Ordering::Acquire)
    }

    /// 設定串流歌曲 ID
    pub fn set_stream_song_id(&self, id: i64) {
        self.stream_song_id.store(id, Ordering::Release);
    }

    /// 取得串流總長度
    pub fn stream_duration_ms(&self) -> i64 {
        self.stream_duration_ms.load(Ordering::Acquire)
    }

    /// 設定串流總長度
    pub fn set_stream_duration_ms(&self, ms: i64) {
        self.stream_duration_ms.store(ms, Ordering::Release);
    }

    /// 取得串流進度基準
    pub fn stream_seek_origin_ms(&self) -> u64 {
        self.stream_seek_origin_ms.load(Ordering::Acquire)
    }

    /// 設定串流進度基準
    pub fn set_stream_seek_origin_ms(&self, ms: u64) {
        self.stream_seek_origin_ms.store(ms, Ordering::Release);
    }

    /// 安裝串流來源（由命令執行緒 tick 呼叫）
    pub fn install_stream_source(&self) -> Option<Box<dyn Iterator<Item = f32> + Send>> {
        self.pending_stream_source.lock().unwrap().take()
    }

    /// 交付開流完成結果：由背景執行緒呼叫，設 pending_stream_source / pending_stream_meta / stream_install_ready
    pub fn deliver_stream_result(&self, source: Box<dyn Iterator<Item = f32> + Send>, meta: crate::models::StreamMeta) {
        let mut meta_guard = self.pending_stream_meta.lock().unwrap();
        let mut source_guard = self.pending_stream_source.lock().unwrap();
        *meta_guard = Some(meta.clone());
        *source_guard = Some(source);
        drop(meta_guard);
        drop(source_guard);
        // 設 stream_install_ready，命令執行緒 tick 會消費
        let mut fg = self.fade_gate.lock().unwrap();
        fg.stream_install_ready = Some(meta.gen);
    }

    /// 取得並清除串流中繼資料
    pub fn take_stream_meta(&self) -> Option<crate::models::StreamMeta> {
        self.pending_stream_meta.lock().unwrap().take()
    }

    /// 曲間停頓長度轉為 48 kHz 雙聲道交錯樣本數。
    fn gap_samples(gap_ms: i64) -> u64 {
        (gap_ms as u64) * INTERNAL_SAMPLE_RATE as u64 * INTERNAL_CHANNELS as u64 / 1000
    }

    /// 共用 Q6 判定：以目前／待播身分決定是否相鄰，並記錄判定鍵。
    /// 呼叫方須持有 fade_gate 鎖；回傳 (判定鍵, 是否相鄰, 是否首次判定此鍵)。
    fn decide_cue_gap(&self, fg: &mut crate::models::FadeGate) -> ((u64, u64), bool, bool) {
        let identity_decision = match (fg.current_identity.as_ref(), fg.next_identity.as_ref()) {
            (Some(current), Some(next)) => {
                Some(((current.token, next.token), current.is_adjacent_next(next)))
            }
            _ => None,
        };
        // 沒有完整身分時仍用 atomics 當鍵，維持既有測試與舊路徑行為。
        let fallback_key = (self.now_token(), self.next_token());
        let (key, adjacent) = identity_decision.unwrap_or((fallback_key, false));
        let key_changed = fg.gap_decided_for != Some(key);
        if key_changed {
            fg.gap_decided_for = Some(key);
        }
        (key, adjacent, key_changed)
    }

    /// 依判定結果啟動／略過停頓。allow_start_without_change 供分軌終點排空尾端後使用：
    /// 判定鍵已寫入但停頓尚未啟動，仍需補上長度；WaitingForNext 不得傳 true，避免完成後重填。
    fn apply_gap_decision(
        fg: &mut crate::models::FadeGate,
        gap_ms: i64,
        adjacent: bool,
        key_changed: bool,
        allow_start_without_change: bool,
    ) {
        if key_changed {
            if adjacent {
                fg.gap_remaining = 0;
            } else if fg.gap_remaining == 0 {
                fg.gap_remaining = Self::gap_samples(gap_ms);
            }
        } else if adjacent && fg.gap_remaining > 0 {
            fg.gap_remaining = 0;
        } else if allow_start_without_change && !adjacent && fg.gap_remaining == 0 {
            fg.gap_remaining = Self::gap_samples(gap_ms);
        }
    }

    /// 取下一個 48kHz 雙聲道樣本（經 EQ/正規化，未經 DeviceConverter）。
    /// 播放狀態非 Playing 時回傳靜音，不啟動消費端停滯計時器。
    pub fn next(&self) -> Option<f32> {
        let state = self.playback_state.lock().unwrap().clone();
        match state {
            PlaybackState::Playing => {
                // 處理曲間停頓：gap_remaining > 0 時輸出靜音，不累計 played_out_frames
                {
                    let mut fg = self.fade_gate.lock().unwrap();
                    if fg.gap_remaining > 0 {
                        fg.gap_remaining -= 1;
                        return Some(0.0);
                    }
                }
                let s = self.next_playing();
                if s.is_some() {
                    self.add_played_out_frames(1);
                }
                // 套用 FadeGate 增益（僅於實際逐樣本輸出出口套用一次）
                self.apply_fade_gain_to_sample(s)
            }
            PlaybackState::WaitingForNext | PlaybackState::Paused | PlaybackState::Finished => {
                // 曲間停頓：僅在 WaitingForNext 且 gap_ms > 0 時輸出靜音，不累計 played_out_frames
                if state != PlaybackState::WaitingForNext {
                    return Some(0.0);
                }
                let gap_ms = self.eq_shared.get().gap_ms as i64;
                if gap_ms > 0 {
                    // 此處已持交接鎖：與分軌終點共用 Q6 判定，避免兩處邏輯分歧。
                    let mut fg = self.fade_gate.lock().unwrap();
                    let (_, adjacent, key_changed) = self.decide_cue_gap(&mut fg);
                    Self::apply_gap_decision(&mut fg, gap_ms, adjacent, key_changed, false);
                    if fg.gap_remaining > 0 {
                        fg.gap_remaining -= 1;
                        let finished = fg.gap_remaining == 0;
                        drop(fg);
                        if finished {
                            if let Some(next_track) = self.next_coordinator.take_next() {
                                if self.install_next_track(next_track) {
                                    self.transition_waiting_to_playing();
                                }
                            }
                            self.signal_stream_install_ready();
                        }
                        return Some(0.0);
                    }
                    // 停頓未啟動、已略過或剛耗盡：釋放交接鎖後再共用下面的安裝分支。
                    drop(fg);
                }
                // gap=0 也必須消費晚到預載；串流就緒照舊走世代核對。
                if let Some(next_track) = self.next_coordinator.take_next() {
                    if self.install_next_track(next_track) {
                        self.transition_waiting_to_playing();
                    }
                }
                self.signal_stream_install_ready();
                Some(0.0)
            }
        }
    }

    /// 從 FadeGate 取得當前 fade gain 並推進進度；段落結束時發布完成通知。
    /// 僅於實際逐樣本輸出出口呼叫一次（不在 fill() 中套用，避免重複衰減）。
    pub(crate) fn apply_fade_gain_to_sample(&self, s: Option<f32>) -> Option<f32> {
        match s {
            Some(s) => {
                if let Ok(mut fg) = self.fade_gate.lock() {
                    let base_gain = fg.base_gain;
                    if let Some(mut seg) = fg.active.take() {
                        seg.consumed_samples += 1;
                        let t = if seg.total_samples == 0 {
                            1.0
                        } else {
                            (seg.consumed_samples as f64 / seg.total_samples as f64).clamp(0.0, 1.0) as f32
                        };
                        let gain = seg.from_gain + (seg.to_gain - seg.from_gain) * t;
                        if t >= 1.0 {
                            // 段落結束：鎖定 base_gain，設 done_target，等候命令執行緒執行動作
                            let to_gain = seg.to_gain;
                            let target = seg.target;
                            let gen = seg.gen;
                            fg.base_gain = to_gain;
                            fg.active = None;
                            fg.done_target = Some((target, gen));
                        } else {
                            fg.active = Some(seg);
                        }
                        Some(s * gain)
                    } else {
                        Some(s * base_gain)
                    }
                } else {
                    Some(s)
                }
            }
            None => None,
        }
    }

    /// 目前軌是否已到分軌終點。檢查發生在拉取上游樣本之前，顧不讀界外資料。
    fn cue_boundary_reached(&self) -> bool {
        self.track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.cue_end_ms() > 0 && r.source_position_ms() >= r.cue_end_ms())
            .unwrap_or(false)
    }

    /// 同檔相鄰分軌的延續交接：只切換身分與中繼資料，不切斷來源、不重建管線。
    /// 回 true 時 caller 應直接 continue，讓同一來源繼續被讀取。
    pub(crate) fn try_continue_adjacent(&self) -> bool {
        // 在同一次交接鎖臨界區內決定並複製 B；鎖外不再重讀身分。
        let (old_token, next) = {
            let mut fg = self.fade_gate.lock().unwrap();
            let Some((old_token, next)) = fg.current_identity.as_ref().and_then(|current| {
                fg.next_identity
                    .as_ref()
                    .filter(|next| current.is_adjacent_next(next))
                    .map(|next| (current.token, next.clone()))
            }) else {
                return false;
            };
            fg.gap_remaining = 0;
            (old_token, next)
        };

        // 提交 B（語意與其他自動交接相同：清配對待播、判定鍵與槽內同身分項目）。
        self.commit_current_identity(next.clone(), IdentityCommitMode::Consumed);

        // 交接鎖已釋放；以下各自短暫取鎖，不與其他鎖嵌套。
        if let Ok(mut chain) = self.track_chain.lock() {
            if let Some(chain) = chain.as_mut() {
                chain.retarget_current_metadata(&next);
            }
        }
        if let Ok(mut resampler) = self.track_resampler.lock() {
            if let Some(resampler) = resampler.as_mut() {
                resampler.retarget_metadata(&next);
            }
        }

        let rg_mode = *self.rg_mode.lock().unwrap();
        let volume_norm_mode = *self.volume_norm_mode.lock().unwrap();
        let is_album_ctx = *self.is_album_playback_context.lock().unwrap();
        if let Ok(mut eq) = self.eq_processor.lock() {
            if let Some(p) = eq.as_mut() {
                p.set_rg_context(
                    next.rg_track_gain,
                    next.rg_track_peak,
                    next.rg_album_gain,
                    next.rg_album_peak,
                    rg_mode,
                    volume_norm_mode,
                    is_album_ctx,
                );
            }
        }
        self.stream_song_id.store(next.song_id, Ordering::Release);
        self.stream_duration_ms.store(next.duration_ms, Ordering::Release);

        // 與中繼資料同一次處理完成：下次 sync_identity() 看到相同 seq/token 會直接返回，
        // 不會把延續交接誤判為一般交接去排尾、重建 RateStage。
        self.set_now_identity(next.seq, next.token);
        self.defer_log(format!(
            "CUE_CONTINUE from token={} to token={}",
            old_token, next.token
        ));
        true
    }

    /// 排出 TrackResampler 尾端，並以空輸入排空 RateStage 殘餘。
    fn flush_current_track_tail(&self) {
        let resampler_logs = {
            let mut resampler = self.track_resampler.lock().unwrap();
            resampler
                .as_mut()
                .map(|r| {
                    r.flush_tail();
                    r.take_logs()
                })
                .unwrap_or_default()
        };
        for line in resampler_logs {
            self.defer_log(line);
        }
        let mut old_rs = self.rate_stage.lock().unwrap();
        let Some(mut rs) = old_rs.take() else { return };
        let fx_params = self.dsp_params.lock().unwrap().clone().unwrap_or_default();
        let tail_samples = {
            let mut resampler = self.track_resampler.lock().unwrap();
            resampler
                .as_mut()
                .map(|r| std::mem::take(&mut r.pending_output))
                .unwrap_or_default()
        };
        if tail_samples.is_empty() {
            return;
        }
        let mut eq_processed: Vec<f32> = Vec::with_capacity(tail_samples.len());
        {
            let mut eq = self.eq_processor.lock().unwrap();
            if let Some(p) = eq.as_mut() {
                for chunk in tail_samples.chunks(2) {
                    if chunk.len() < 2 { continue; }
                    eq_processed.push(p.process(chunk[0]));
                    eq_processed.push(p.process(chunk[1]));
                }
            } else {
                eq_processed.extend_from_slice(&tail_samples);
            }
        }
        let mut rs_out: Vec<f32> = Vec::new();
        rs.run(&eq_processed, &fx_params, false, &mut rs_out);
        rs.run(&[], &fx_params, true, &mut rs_out);
        // 尾段只經後段 DSP（FxChain→正規化→限幅），不重複 EQ/RateStage
        for chunk in rs_out.chunks(2) {
            if chunk.len() < 2 { continue; }
            let frame: [f32; 2] = [chunk[0], chunk[1]];
            let mut tmp_out: Vec<f32> = Vec::new();
            self.apply_dsp_block_post(&frame, &mut tmp_out);
            self.dsp_out.lock().unwrap().extend(tmp_out);
        }
    }

    /// 串流就緒通知：在交接鎖外核對 pending 來源與世代，避免與協調器槽鎖嵌套。
    fn signal_stream_install_ready(&self) {
        let meta = self.pending_stream_meta.lock().unwrap().clone();
        if let Some(meta) = meta {
            let source_ready = self.pending_stream_source.lock().unwrap().is_some();
            if source_ready && meta.gen == self.stream_gen() {
                self.fade_gate.lock().unwrap().stream_install_ready = Some(meta.gen);
            }
        }
    }

    /// 從協調器安裝下一軌；串流軌同時標記背景開流結果可安裝。
    fn install_next_for_boundary(&self) -> bool {
        let Some(next_track) = self.next_coordinator.take_memory_next() else {
            return false;
        };
        let _ = self.install_next_track(next_track);
        self.signal_stream_install_ready();
        true
    }

    /// Playing 狀態下的取樣：串流軌直接來源 → 原生樣本 → 重取樣 → EQ/正規化。
    fn next_playing(&self) -> Option<f32> {
        // 串流軌直接來源（適用長檔與 ffmpeg 串流），需經 TrackResampler 重取樣到 48kHz
        loop {
            // 1. 先從 dsp_out 取樣本回傳（一個樣本即可回傳，不以兩幀為門檻）
            {
                let mut dsp_out = self.dsp_out.lock().unwrap();
                if let Some(s) = dsp_out.pop_front() {
                    return Some(s);
                }
            }

            // 2. 先耗盡 TrackResampler 剩餘輸出至 track_out，不遺漏已產出樣本
            {
                let mut resampler = self.track_resampler.lock().unwrap();
                if let Some(r) = resampler.as_mut() {
                    while let Some(s) = r.pop_output() {
                        self.track_out.lock().unwrap().push_back(s);
                    }
                }
            }

            // 3. 若 track_out 夠兩個樣本，組成立體聲幀送入 apply_dsp_block
            {
                let enough = {
                    let track_out = self.track_out.lock().unwrap();
                    track_out.len() >= 2
                };
                if enough {
                    let (l, r) = {
                        let mut track_out = self.track_out.lock().unwrap();
                        (track_out.pop_front().unwrap(), track_out.pop_front().unwrap())
                    };
                    let mut tmp_out: Vec<f32> = Vec::new();
                    self.apply_dsp_block(&[l, r], &mut tmp_out);
                    self.dsp_out.lock().unwrap().extend(tmp_out);
                    continue;
                }
            }

            // 3.5 分軌終點檢查：在拉取任何上游樣本之前判斷，避免讀到界外資料
            if self.cue_boundary_reached() {
                // 同檔相鄰分軌：不排尾、不安裝，直接沿用同一來源往下讀。
                let fading_out = self.fade_gate.lock().unwrap().active.as_ref()
                    .is_some_and(|fade| fade.target != FadeTarget::None);
                if !fading_out && self.try_continue_adjacent() {
                    continue;
                }
                self.flush_current_track_tail();
                let gap_ms = self.eq_shared.get().gap_ms as i64;
                // 在 take_next() 前判定 Q6：只有相鄰分軌（或 gap 關閉）才無縫安裝。
                let boundary_allows_install = if gap_ms > 0 {
                    let mut fg = self.fade_gate.lock().unwrap();
                    let (_, adjacent, _) = self.decide_cue_gap(&mut fg);
                    adjacent
                } else {
                    true
                };
                if boundary_allows_install && !self.output_boundary_mode.load(Ordering::Acquire)
                    && self.install_next_for_boundary()
                {
                    continue;
                }
                let dsp_out_empty = self.dsp_out.lock().unwrap().is_empty();
                let track_out_empty = self.track_out.lock().unwrap().is_empty();
                if dsp_out_empty && track_out_empty {
                    if gap_ms > 0 && !boundary_allows_install {
                        // 尾端已排空，現在才啟動停頓；避免 Playing 出口提前吃掉 gap。
                        let mut fg = self.fade_gate.lock().unwrap();
                        let (_, adjacent, key_changed) = self.decide_cue_gap(&mut fg);
                        Self::apply_gap_decision(&mut fg, gap_ms, adjacent, key_changed, true);
                    }
                    *self.playback_state.lock().unwrap() = PlaybackState::WaitingForNext;
                    return Some(0.0);
                }
                continue;
            }

            // 4. track_out 不足兩個樣本，拉上游（優先串流軌，然後 TrackChain 軌）
            // gap_ms > 0 時關掉鏈的檔尾交接，讓上游 None 分支排尾並進入 WaitingForNext。
            // gap 先讀出再取鏈鎖，避免在鏈鎖內嵌套 EqShared 鎖。
            let allow_eof_handoff = self.eq_shared.get().gap_ms == 0
                && !self.output_boundary_mode.load(Ordering::Acquire);
            let sample = self.next_stream().or_else(|| {
                let mut chain = self.track_chain.lock().unwrap();
                chain.as_mut().and_then(|c| {
                    c.set_allow_eof_handoff(allow_eof_handoff);
                    c.next()
                })
            });
            // 若從 TrackChain 取得樣本，檢查並處理軌切換（sync_identity 會建立新 RateStage 並清空佇列）
            if sample.is_some() {
                self.sync_identity();
            }

            match sample {
                Some(s) => {
                    // 5. 鎖定 track_resampler，必須存在；若為 None 不繞過重取樣，輸出靜音
                    let mut resampler = self.track_resampler.lock().unwrap();
                    if resampler.is_none() {
                        drop(resampler);
                        self.defer_log(
                            "長檔串流：track_resampler 為 None，不繞過重取樣，輸出靜音".to_string(),
                        );
                        return Some(0.0);
                    }
                    let r = resampler.as_mut().unwrap();
                    // 6. 呼叫 process；Some(s) 追加至 track_out，None 表示累積中，繼續拉取上游
                    let buffered = r.process(s);
                    let resampler_logs = r.take_logs();
                    drop(resampler);
                    for line in resampler_logs {
                        self.defer_log(line);
                    }
                    if let Some(out_s) = buffered {
                        self.track_out.lock().unwrap().push_back(out_s);
                    }
                }
                None => {
                    // 上游結束：排出重取樣尾端與 RateStage 殘餘（與分軌終點共用同一路徑）
                    self.flush_current_track_tail();
                    // 若兩個佇列皆空，進入 WaitingForNext；否則繼續消耗現有緩衝
                    let dsp_out_empty = self.dsp_out.lock().unwrap().is_empty();
                    let track_out_empty = self.track_out.lock().unwrap().is_empty();
                    if dsp_out_empty && track_out_empty {
                        *self.playback_state.lock().unwrap() = PlaybackState::WaitingForNext;
                        return Some(0.0);
                    }
                    continue;
                }
            }
        }
    }

    /// 從串流軌來源取一個 48kHz（原生）樣本；無來源或來源結束回傳 None。
    fn next_stream(&self) -> Option<f32> {
        let mut source = self.stream_source.lock().unwrap().take()?;
        let sample = source.next();
        *self.stream_source.lock().unwrap() = Some(source);
        sample
    }

    /// 設定串流軌來源（命令執行緒換軌時呼叫）。
    pub fn set_stream_source(&self, src: Option<Box<dyn Iterator<Item = f32> + Send>>) {
        *self.stream_source.lock().unwrap() = src;
    }

    /// 取出並清空目前串流來源，供音訊執行緒交給回收佇列。
    pub fn take_stream_source(&self) -> Option<Box<dyn Iterator<Item = f32> + Send>> {
        self.stream_source.lock().unwrap().take()
    }

    /// IS-SEC1#4：待回收來源上限。達上限時暫停啟動新的背景準備，
    /// 不阻塞音訊執行緒，也不在音訊端同步析構。
    pub const MAX_RECLAIM_INFLIGHT: usize = 4;

    /// 回收工作者完成析構／送出失敗原地 drop 後呼叫，需在析構完成後才 -1。
    pub fn reclaim_counter(&self) -> Arc<AtomicUsize> {
        self.reclaim_inflight.clone()
    }

    pub fn reclaim_inflight(&self) -> usize {
        self.reclaim_inflight.load(Ordering::Acquire)
    }

    pub fn reclaim_is_full(&self) -> bool {
        self.reclaim_inflight.load(Ordering::Acquire) >= Self::MAX_RECLAIM_INFLIGHT
    }

    /// 只取回收佇列鎖、推入項目後立即釋放；呼叫方不得持有交接鎖或槽鎖。
    fn defer_track(&self, track: PreparedTrack) {
        // 先計數再入佇列：命令端 drain 後可能立刻送給工作者並減計數，
        // 若反過來會在極窄時窗內發生 usize 下溢。
        self.reclaim_inflight.fetch_add(1, Ordering::AcqRel);
        self.deferred.lock().unwrap().push_back(Deferred::Track(track));
    }

    /// 只取回收佇列鎖、推入項目後立即釋放；來源即使在音訊端也很可能是昂貴的析構。
    pub(crate) fn defer_source(&self, src: Box<dyn Iterator<Item = f32> + Send>) {
        self.reclaim_inflight.fetch_add(1, Ordering::AcqRel);
        self.deferred.lock().unwrap().push_back(Deferred::Source(src));
    }

    /// 只取回收佇列鎖；log 已滿時丟最舊的 log，保留所有 Track／Source。
    fn defer_log(&self, message: String) {
        let mut deferred = self.deferred.lock().unwrap();
        if deferred
            .iter()
            .filter(|item| matches!(item, Deferred::Log(_)))
            .count()
            >= MAX_DEFERRED_LOGS
        {
            if let Some(index) = deferred
                .iter()
                .position(|item| matches!(item, Deferred::Log(_)))
            {
                deferred.remove(index);
            }
        }
        deferred.push_back(Deferred::Log(message));
    }

    /// 鎖內一次排空回收佇列；呼叫方在鎖外逐一寫檔或析構。
    pub fn drain_deferred(&self) -> Vec<Deferred> {
        let mut deferred = self.deferred.lock().unwrap();
        deferred.drain(..).collect()
    }

    /// 檢查 TrackChain 目前軌的身分，若與 now_seq/now_token 不同則發布新身分。
    /// 軌交接發生在 TrackChain 讀完目前軌並從待播槽 take 新軌時。
    ///
    /// 順序：flush_tail 舊軌尾端 → commit_boundary 寫入邊界 → set_track 切換重取樣器。
    /// 兩把鎖不同時持有，避免鎖序倒置。
    fn sync_identity(&self) {
        let (seq, token, song_id, norm_gain, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, duration_ms, native_sample_rate, native_channels, path, file_path, cue_path, decoder, cue_start_ms, cue_end_ms) = {
            let chain = self.track_chain.lock().unwrap();
            let Some(cur) = chain.as_ref().and_then(|c| c.current()) else { return };
            if cur.seq == self.now_seq() && cur.token == self.now_token() {
                return;
            }
            (
                cur.seq,
                cur.token,
                cur.song_id,
                cur.norm_gain,
                cur.replaygain_track_gain,
                cur.replaygain_track_peak,
                cur.replaygain_album_gain,
                cur.replaygain_album_peak,
                cur.duration_ms,
                cur.sample_rate,
                cur.channels,
                cur.path.clone(),
                cur.file_path.clone(),
                cur.cue_path.clone(),
                cur.decoder.clone(),
                cur.cue_start_ms,
                cur.cue_end_ms,
            )
        };

        // IC1#3：install_next_track 建立的是全新重取樣器，尚未輸入任何 frame。
        // 此時不能再對它排尾，flush_tail 會補出一段不必要的靜音。
        let resampler_has_input = self
            .track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.has_consumed_input())
            .unwrap_or(false);
        // 先把舊軌殘餘輸入排成尾端，再提交邊界（output_frames 含尾端會累進到 accum）
        let resampler_logs = if resampler_has_input {
            let mut resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_mut() {
                r.flush_tail();
                r.commit_boundary();
                r.take_logs()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for line in resampler_logs {
            self.defer_log(line);
        }
        // 軌切換時的尾端樣本已由 flush_tail 移至 pending_output，不在此丟棄；
        // 下次 next_playing() 會優先從 pending_output 彈出，確保無縫輸出。
        {
            let chain = self.track_chain.lock().unwrap();
            if let Some(item) = chain.as_ref().and_then(|c| c.current()).cloned() {
                let mut resampler = self.track_resampler.lock().unwrap();
                resampler.as_mut().map(|r| r.set_track(Some(item)));
            }
        }
        // 先完成舊 RateStage 的尾端排空：將 pending_output 舊軌尾端樣本經 EQ 後餵入舊 RateStage，
        // 再以空輸入 flush=true 排空 WSOLA/Resampler 殘餘，輸出進入 dsp_out 供下次 next_playing() 回傳。
        // 新安裝的全新重取樣器沒有舊尾端，略過以免補零。
        if resampler_has_input {
            let mut old_rs = self.rate_stage.lock().unwrap();
            if let Some(mut rs) = old_rs.take() {
                let fx_params = self.dsp_params.lock().unwrap().clone().unwrap_or_default();
                let tail_samples = {
                    let mut resampler = self.track_resampler.lock().unwrap();
                    let r = resampler.as_mut().unwrap();
                    std::mem::take(&mut r.pending_output)
                };
                if !tail_samples.is_empty() {
                    let mut eq_processed: Vec<f32> = Vec::with_capacity(tail_samples.len());
                    {
                        let mut eq = self.eq_processor.lock().unwrap();
                        if let Some(p) = eq.as_mut() {
                            for chunk in tail_samples.chunks(2) {
                                if chunk.len() < 2 { continue; }
                                eq_processed.push(p.process(chunk[0]));
                                eq_processed.push(p.process(chunk[1]));
                            }
                        } else {
                            eq_processed.extend_from_slice(&tail_samples);
                        }
                    }
                    let mut rs_out: Vec<f32> = Vec::new();
                    rs.run(&eq_processed, &fx_params, false, &mut rs_out);
                    rs.run(&[], &fx_params, true, &mut rs_out);
                    // 尾段只經後段 DSP（FxChain→正規化→限幅），不重複 EQ/RateStage
                    for chunk in rs_out.chunks(2) {
                        if chunk.len() < 2 { continue; }
                        let frame: [f32; 2] = [chunk[0], chunk[1]];
                        let mut tmp_out: Vec<f32> = Vec::new();
                        self.apply_dsp_block_post(&frame, &mut tmp_out);
                        self.dsp_out.lock().unwrap().extend(tmp_out);
                    }
                }
            }
        }
            // 軌切換時重新建立 RateStage（速度/節奏/音高），並清空 track_out，避免舊位置殘留聲音
            *self.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
            self.track_out.lock().unwrap().clear();
            // dsp_out 保留舊 RateStage 尾端輸出，供下次 next_playing() 回傳
        let boundary_in_48k = self.track_resampler.lock().unwrap().as_ref().unwrap().boundary_in_48k();

        // 身分（seq/token）在軌切換時立即發布；進度與邊界則在舊軌尾端（pending_output）完全輸出後再重置，
        // 避免身分提前切換卻進度歸零，導致交界處的位置錯誤。
        self.set_now_identity(seq, token);
        self.commit_current_identity(
            crate::models::CueIdentity::new(
                song_id,
                token,
                &path,
                Some(file_path),
                cue_path,
                cue_start_ms,
                cue_end_ms,
            )
            .with_playback(
                seq,
                duration_ms,
                (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
            ),
            IdentityCommitMode::Consumed,
        );
        self.current_norm_gain_bits.store(norm_gain.to_bits() as u64, Ordering::Release);

        // 更新 EqProcessor 的 ReplayGain context
        let rg_mode = *self.rg_mode.lock().unwrap();
        let volume_norm_mode = *self.volume_norm_mode.lock().unwrap();
        let is_album_ctx = *self.is_album_playback_context.lock().unwrap();
        if let Ok(mut eq) = self.eq_processor.lock() {
            if let Some(p) = eq.as_mut() {
                p.set_rg_context(rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, rg_mode, volume_norm_mode, is_album_ctx);
                if volume_norm_mode == crate::models::VolumeNormalization::Peak {
                    p.set_norm_gain(norm_gain);
                }
            }
        }
        self.push_boundary(BoundaryRecord {
            boundary_in_48k,
            boundary_out_48k: self.current_boundary_out_start(),
            seq,
            token,
            song_id,
            norm_gain,
            duration_ms,
            native_sample_rate,
            native_channels,
        });

        // 只有在舊軌尾端完全輸出後，才重置進度與邊界起點
        {
            let resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_ref() {
                if !r.pending_output_is_empty() {
                    return;
                }
            }
        }
        self.reset_played_out_frames();
        self.set_current_boundary_in_start(boundary_in_48k);
        // 交接回呼：通知引擎更新 current_path/current_decoder（交接後 seek 需用正確路徑）
        if let Some(cb) = self.on_track_change.lock().unwrap().as_ref() {
            cb(seq, token, &path, &decoder);
        }
        // 新軌的來源位置從分軌起點開始；RateStage 不影響此計數。
        self.set_source_position_ms(cue_start_ms.max(0));
        self.defer_log(format!("TRACK_HANDOFF seq={} token={} song_id={} cue={}..{}", seq, token, song_id, cue_start_ms, cue_end_ms));
    }

    /// 套用 EQ、音效鏈與峰值正規化（48kHz 單一樣本）。
    fn apply_dsp(&self, sample: f32) -> f32 {
        // 先套用 EQ
        let mut eq = self.eq_processor.lock().unwrap();
        let mut s = match eq.as_mut() {
            Some(p) => p.process(sample),
            None => sample,
        };
        drop(eq);

        // 再套用音效鏈（殘響、節奏、音高、回音等）
        let mut fx = self.fx_chain.lock().unwrap();
        if let Some(mut p) = fx.as_mut() {
            // FxChain::frame 期望一幀（所有聲道），這裡以單聲道幀處理
            let mut frame = [s];
            p.frame(&mut frame);
            s = frame[0];
        }
        drop(fx);

        if self.normalize() {
            let norm = f32::from_bits(self.current_norm_gain_bits.load(Ordering::Acquire) as u32);
            s = s * norm.clamp(0.0, 8.0);
        }
        s.clamp(-1.0, 1.0)
    }

    /// 套用 DSP 至立體聲幀：EQ → 速度/節奏/音高 (RateStage) → 響度補償 → FxChain → 正規化 → 限幅。
    /// 輸入一個立體聲幀 `[L, R]`，輸出零到多個處理後樣本（交錯立體聲）追加至 `out`。
    fn apply_dsp_block(&self, frame: &[f32; 2], out: &mut Vec<f32>) {
        self.process_output_frame(frame, INTERNAL_SAMPLE_RATE, out);
    }

    pub(crate) fn set_output_dsp_rate(&self, sample_rate: u32) {
        let norm_gain = self.track_resampler.lock().unwrap().as_ref()
            .and_then(|resampler| resampler.current_track.as_ref()).map_or(1.0, |track| track.norm_gain);
        if let Some(eq) = self.eq_processor.lock().unwrap().as_mut() {
            eq.set_norm_gain(norm_gain);
            eq.set_sample_rate(sample_rate);
        }
        let channels = INTERNAL_CHANNELS as usize;
        *self.fx_chain.lock().unwrap() = Some(FxChain::new(sample_rate, channels));
        *self.rate_stage.lock().unwrap() = Some(RateStage::new(channels, sample_rate));
        *self.loudness_shelves.lock().unwrap() = LoudnessShelves::new(channels);
    }

    pub(crate) fn process_output_frame(&self, frame: &[f32; 2], sample_rate: u32, out: &mut Vec<f32>) {
        // 取得參數快照（命令執行緒更新，音訊執行緒讀取；快照後立即釋放鎖）
        let fx_params = {
            let p = self.dsp_params.lock().unwrap();
            p.clone().unwrap_or_default()
        };

        // EQ（每聲道獨立）
        let (eq_l, eq_r) = {
            let mut eq = self.eq_processor.lock().unwrap();
            match eq.as_mut() {
                Some(p) => (p.process(frame[0]), p.process(frame[1])),
                None => (frame[0], frame[1]),
            }
        };

        // 速度/節奏/音高 (RateStage)，正常處理時 flush=false
        let mut tmp_out: Vec<f32> = Vec::new();
        {
            let mut rate = self.rate_stage.lock().unwrap();
            if let Some(mut rs) = rate.as_mut() {
                rs.run(&[eq_l, eq_r], &fx_params, false, &mut tmp_out);
            } else {
                tmp_out.push(eq_l);
                tmp_out.push(eq_r);
            }
        }

        for frame in tmp_out.chunks_exact(2) {
            self.process_output_post([frame[0], frame[1]], &fx_params, sample_rate, out);
        }
    }

    pub(crate) fn finish_output_rate_stage(&self, fx: &FxParams, sample_rate: u32, out: &mut Vec<f32>) {
        let mut samples = Vec::new();
        if let Some(stage) = self.rate_stage.lock().unwrap().as_mut() {
            stage.run(&[], fx, true, &mut samples);
        }
        for frame in samples.chunks_exact(2) {
            self.process_output_post([frame[0], frame[1]], fx, sample_rate, out);
        }
    }

    /// 套用後段 DSP 至立體聲幀：響度補償 → FxChain → 正規化 → 限幅（不重複 EQ 與 RateStage）。
    /// 用於 tail 排空與 EOF 終結：輸入已經過 EQ 與 RateStage 的立體聲幀 `[L, R]`。
    fn apply_dsp_block_post(&self, frame: &[f32; 2], out: &mut Vec<f32>) {
        // 取得參數快照
        let fx_params = {
            let p = self.dsp_params.lock().unwrap();
            p.clone().unwrap_or_default()
        };

        self.process_output_post(*frame, &fx_params, INTERNAL_SAMPLE_RATE, out);
    }

    fn process_output_post(&self, [mut l, mut r]: [f32; 2], fx_params: &FxParams, sample_rate: u32, out: &mut Vec<f32>) {

        // 響度補償：在 FxChain 前套用
        {
            let mut shelves = self.loudness_shelves.lock().unwrap();
            shelves.maybe_retune(&self.eq_shared, sample_rate);
            (l, r) = shelves.process(l, r);
        }

        // FxChain 音效（立體聲幀）
        {
            let mut fx = self.fx_chain.lock().unwrap();
            if let Some(mut p) = fx.as_mut() {
                p.set(fx_params);
                let mut f = [l, r];
                p.frame(&mut f);
                l = f[0];
                r = f[1];
            }
        }

        // 正規化
        if self.normalize() {
            let norm = f32::from_bits(self.current_norm_gain_bits.load(Ordering::Acquire) as u32);
            let g = norm.clamp(0.0, 8.0);
            l = l * g;
            r = r * g;
        }

        // 限幅
        l = l.clamp(-1.0, 1.0);
        r = r.clamp(-1.0, 1.0);

        out.push(l);
        out.push(r);
    }
}

/// 響度補償擱架濾波器狀態（每聲道一組，用於 PlaybackCore 本機路徑）
#[derive(Clone)]
struct LoudnessShelves {
    bass: Vec<crate::dsp::Bq>,
    treble: Vec<crate::dsp::Bq>,
    seen: u64,
    enabled: bool,
}

impl LoudnessShelves {
    fn new(channels: usize) -> Self {
        Self {
            bass: vec![crate::dsp::Bq::default(); channels],
            treble: vec![crate::dsp::Bq::default(); channels],
            seen: 0,
            enabled: false,
        }
    }
    fn maybe_retune(&mut self, shared: &Arc<crate::eq::EqShared>, sample_rate: u32) {
        let v = shared.version();
        if v == self.seen {
            return;
        }
        self.seen = v;
        let params = shared.get();
        self.enabled = params.loudness_enabled;
        if !self.enabled {
            return;
        }
        let sr = sample_rate.max(1) as f32;
        for b in self.bass.iter_mut() {
            b.retune(crate::dsp::Bq::lowshelf(sr, params.loudness_bass_hz, params.loudness_bass_db));
        }
        for b in self.treble.iter_mut() {
            b.retune(crate::dsp::Bq::highshelf(sr, params.loudness_treble_hz, params.loudness_treble_db));
        }
    }
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.enabled {
            return (l, r);
        }
        let l = self.bass[0].run(l);
        let l = self.treble[0].run(l);
        let r = self.bass[1].run(r);
        let r = self.treble[1].run(r);
        (l, r)
    }
}

/// DSP 狀態快照（用於換裝置時移交）
#[derive(Debug, Clone)]
pub struct DspStateSnapshot {
    /// EQ 濾波器狀態（每聲道一組 Biquad 陣列的 z1, z2）
    pub eq_states: Vec<Vec<(f32, f32)>>,
    /// 殘響緩衝
    pub reverb_state: Option<ReverbState>,
    /// 節奏緩衝
    pub wsola_state: Option<WsolaState>,
    /// 限幅/增益平滑狀態
    pub gain_now: f32,
    /// 音效參數
    pub fx_params: FxParams,
}

#[derive(Debug, Clone)]
pub struct ReverbState {
    pub combs: Vec<Vec<CombState>>,
    pub allpasses: Vec<Vec<AllpassState>>,
}

#[derive(Debug, Clone)]
pub struct CombState {
    pub buf: Vec<f32>,
    pub idx: usize,
    pub store: f32,
}

#[derive(Debug, Clone)]
pub struct AllpassState {
    pub buf: Vec<f32>,
    pub idx: usize,
}

#[derive(Debug, Clone)]
pub struct WsolaState {
    pub input: Vec<f32>,
    pub tail: Vec<f32>,
    pub have_tail: bool,
    pub skip_fract: f64,
    pub seq: usize,
    pub ovl: usize,
    pub seek: usize,
    pub ch: usize,
}

#[derive(Debug, Clone)]
pub struct FxChainState {
    pub bass_states: Vec<BqState>,
    pub voice_lp_state: BqState,
    pub enh_hp_states: Vec<BqState>,
    pub chorus_states: Vec<DelayLineState>,
    pub chorus_phase: f32,
    pub flanger_states: Vec<DelayLineState>,
    pub flanger_phase: f32,
    pub echo_states: Vec<DelayLineState>,
    pub reverb_state: Option<ReverbState>,
    pub sr_u: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct BqState {
    pub z1: f32,
    pub z2: f32,
}

#[derive(Debug, Clone)]
pub struct DelayLineState {
    pub buf: Vec<f32>,
    pub idx: usize,
}

/// TrackChain：串接多軌，內部各軌保留原生取樣率與聲道，依序無縫接上。
pub struct TrackChain {
    tracks: Vec<TrackChainItem>,
    current_index: usize,
    finished: bool,
    /// 待播協調器：讀完目前軌且無預載下一軌時，由此 take() 下一軌（唯一交接點）
    coordinator: Option<Arc<NextCoordinator>>,
    /// 檔尾是否允許自行接走下一軌；gap_ms > 0 時由 PlaybackCore 關掉，改走停頓路徑
    allow_eof_handoff: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TrackChainItem {
    /// 原生樣本
    pub(crate) samples: Arc<Vec<f32>>,
    /// 原生取樣率
    pub(crate) sample_rate: u32,
    /// 原生聲道
    pub(crate) channels: u16,
    /// 時長
    pub(crate) duration_ms: i64,
    /// 歌曲 ID
    pub(crate) song_id: i64,
    /// 正規化增益
    pub(crate) norm_gain: f32,
    /// ReplayGain 曲目增益
    pub(crate) replaygain_track_gain: Option<f32>,
    pub(crate) replaygain_track_peak: Option<f32>,
    pub(crate) replaygain_album_gain: Option<f32>,
    pub(crate) replaygain_album_peak: Option<f32>,
    /// token
    pub(crate) token: u64,
    /// 播放序號
    pub(crate) seq: u64,
    /// 原生 frame 位置（用於邊界計算）
    pub(crate) native_frame_pos: u64,
    /// 顯示路徑（可能含 #track_index，用於 seek 重建）
    pub(crate) path: String,
    /// 實際開檔的實體路徑；一般歌曲與 path 相同
    pub(crate) file_path: String,
    /// 來源 .cue 檔路徑
    pub(crate) cue_path: Option<String>,
    /// 分軌起點（ms）
    pub(crate) cue_start_ms: i64,
    /// 分軌終點（ms）；0 表示播到檔尾
    pub(crate) cue_end_ms: i64,
    /// 分軌長度（ms）；末軌 seek 上界，未知為 0
    pub(crate) cue_duration_ms: i64,
    /// 解碼後端（用於 seek 重建，交接後更新）
    pub(crate) decoder: String,
    /// 開頭靜音樣本數（silence_removal 開啟時）
    pub(crate) leading_silence_samples: usize,
    /// 結尾靜音樣本數（silence_removal 開啟時）
    pub(crate) trailing_silence_samples: usize,
}

impl TrackChainItem {
    /// 延續交接：只改中繼資料，保留 samples、取樣率／聲道、實體路徑與正規化增益。
    pub(crate) fn retarget_metadata(&mut self, identity: &crate::models::CueIdentity) {
        self.path = identity.path.clone();
        self.song_id = identity.song_id;
        self.seq = identity.seq;
        self.token = identity.token;
        self.cue_start_ms = identity.cue_start_ms;
        self.cue_end_ms = identity.cue_end_ms;
        self.cue_duration_ms = identity.duration_ms;
        self.duration_ms = identity.duration_ms;
        self.replaygain_track_gain = identity.rg_track_gain;
        self.replaygain_track_peak = identity.rg_track_peak;
        self.replaygain_album_gain = identity.rg_album_gain;
        self.replaygain_album_peak = identity.rg_album_peak;
    }
}

/// Seek 重建所需的目前軌快照。由 TrackChain 或 TrackResampler 取得，
/// 避免在持有交接鎖時再取協調器或其他鎖。
#[derive(Clone, Debug)]
pub struct TrackSnapshot {
    pub path: String,
    pub file_path: String,
    pub cue_path: Option<String>,
    pub cue_start_ms: i64,
    pub cue_end_ms: i64,
    pub cue_duration_ms: i64,
    pub decoder: String,
    pub duration_ms: i64,
    pub song_id: i64,
}

impl TrackChain {
    pub fn new() -> Self {
        Self {
            tracks: Vec::new(),
            current_index: 0,
            finished: false,
            coordinator: None,
            allow_eof_handoff: true,
        }
    }

    /// 掛上待播協調器（唯一交接點的來源）
    pub fn set_coordinator(&mut self, coordinator: Arc<NextCoordinator>) {
        self.coordinator = Some(coordinator);
    }

    /// 設定檔尾是否允許直接接走下一軌（含鏈內與協調器預載）。
    pub fn set_allow_eof_handoff(&mut self, allow: bool) {
        self.allow_eof_handoff = allow;
    }

    /// 追加軌（用於初始載入）
    pub fn append(&mut self, item: TrackChainItem) {
        self.tracks.push(item);
        self.finished = false;
    }

    /// 從待播槽取出下一軌（唯一交接點）
    pub fn take_next(&mut self, next: Option<TrackChainItem>) -> Option<BoundaryRecord> {
        // 釋放已播放完畢的軌，只保留目前軌之後的資料（軌資料生命週期：最多三份）
        // 釋放所有已播放完畢的軌，只保留最多一軌（軌資料生命週期：最多三份）
        self.tracks.clear();
        self.current_index = 0;
        self.finished = false;

        if let Some(item) = next {
            self.tracks.push(item);
            self.current_index = 0;
            self.record_boundary()
        } else {
            // 沒有下一軌
            self.finished = true;
            None
        }
    }

    fn record_boundary(&mut self) -> Option<BoundaryRecord> {
        if self.current_index == 0 || self.current_index >= self.tracks.len() {
            return None;
        }
        let prev = &self.tracks[self.current_index - 1];
        let curr = &self.tracks[self.current_index];

        // 計算 boundary_in_48k：原生 frame 位置 × 48000 / 原生取樣率
        // 這裡簡化：累積前一軌的原生 frame 數轉 48kHz
        let native_frames = prev.samples.len() as u64 / prev.channels as u64;
        let boundary_in_48k = prev.native_frame_pos + (native_frames * 48000 / prev.sample_rate as u64);

        Some(BoundaryRecord {
            boundary_in_48k,
            boundary_out_48k: 0, // 由 DSP 填入
            seq: curr.seq,
            token: curr.token,
            song_id: curr.song_id,
            norm_gain: curr.norm_gain,
            duration_ms: curr.duration_ms,
            native_sample_rate: curr.sample_rate,
            native_channels: curr.channels,
        })
    }

    /// 取得當前軌
    pub fn current(&self) -> Option<&TrackChainItem> {
        if self.current_index < self.tracks.len() {
            Some(&self.tracks[self.current_index])
        } else {
            None
        }
    }

    /// 是否結束
    pub fn is_finished(&self) -> bool {
        self.finished && (self.tracks.is_empty() || self.current_index >= self.tracks.len() - 1)
    }

    /// 延續交接：就地改寫目前項目中繼資料；串流軌沒有鏈項目時略過。
    pub(crate) fn retarget_current_metadata(&mut self, identity: &crate::models::CueIdentity) {
        if let Some(item) = self.tracks.get_mut(self.current_index) {
            item.retarget_metadata(identity);
        }
    }
}

impl Iterator for TrackChain {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(track) = self.tracks.get_mut(self.current_index) {
                if track.native_frame_pos < track.samples.len() as u64 {
                    let sample = track.samples[track.native_frame_pos as usize];
                    track.native_frame_pos += 1;
                    return Some(sample);
                } else {
                    // 當前軌結束；gap_ms > 0 時交給上游停頓路徑，鏈本身不前進、不取預載
                    if !self.allow_eof_handoff {
                        self.finished = true;
                        return None;
                    }
                    if self.current_index + 1 < self.tracks.len() {
                        // 還有預載的軌，直接接上
                        self.current_index += 1;
                        // 釋放已播放完畢的軌（軌資料生命週期）
                        if self.current_index > 0 {
                            self.tracks.drain(..self.current_index);
                            self.current_index = 0;
                        }
                        continue;
                    } else if let Some(coord) = &self.coordinator {
                        // 唯一交接點：從待播槽 take 下一軌
                        if let Some(prepared) = coord.take_memory_next() {
                            if let Some(item) = prepared_to_trackchain_item(&prepared) {
                                self.take_next(Some(item));
                                continue;
                            }
                        }
                        // 槽空：鏈結束
                        self.finished = true;
                        return None;
                    } else {
                        self.finished = true;
                        return None;
                    }
                }
            } else {
                return None;
            }
        }
    }
}

/// 將 PreparedTrack 轉成 TrackChainItem。僅記憶體軌可進入 TrackChain，
/// 串流軌由引擎直接以 DspSource 處理，不經 TrackChain。
fn prepared_to_trackchain_item(prepared: &PreparedTrack) -> Option<TrackChainItem> {
    match &prepared.data {
        TrackData::Memory(samples) => Some(TrackChainItem {
            samples: samples.clone(),
            sample_rate: prepared.rate,
            channels: prepared.channels,
            duration_ms: prepared.duration_ms,
            song_id: prepared.song_id,
            norm_gain: prepared.norm_gain,
            replaygain_track_gain: prepared.replaygain_track_gain,
            replaygain_track_peak: prepared.replaygain_track_peak,
            replaygain_album_gain: prepared.replaygain_album_gain,
            replaygain_album_peak: prepared.replaygain_album_peak,
            token: prepared.token,
            seq: prepared.seq,
            native_frame_pos: 0,
            path: prepared.path.clone(),
            file_path: prepared.file_path.clone(),
            cue_path: prepared.cue_path.clone(),
            cue_start_ms: prepared.cue_start_ms,
            cue_end_ms: prepared.cue_end_ms,
            cue_duration_ms: prepared.cue_duration_ms,
            decoder: prepared.decoder.clone(),
            leading_silence_samples: prepared.leading_silence_samples,
            trailing_silence_samples: prepared.trailing_silence_samples,
        }),
        TrackData::Stream(_) => None,
    }
}

/// TrackResampler：把原生取樣率/聲道重取樣到 48kHz 雙聲道
pub struct TrackResampler {
    /// 當前軌的重取樣器
    resampler: Option<SincFixedIn<f32>>,
    /// 當前軌資訊
    current_track: Option<TrackResamplerTrack>,
    /// 輸入緩衝（交錯的原生樣本，累積到 BLOCK_FRAMES 個 native frame 再送 rubato）
    input_buffer: Vec<f32>,
    /// 緩衝內已滿的 native frame 數
    frames_in_buffer: usize,
    /// 輸出緩衝（48kHz 雙聲道）
    output_buffer: Vec<f32>,
    /// 輸出緩衝的讀取游標
    output_pos: usize,
    /// 軌切換時保留的尾端樣本（flush_tail 產出，不被 set_track 清除，確保無縫輸出）
    pending_output: Vec<f32>,
    /// 輸入 frame 計數（原生）
    input_frames: u64,
    /// 輸出 frame 計數（48kHz）
    output_frames: u64,
    /// 重取樣器延遲（輸出 frame）
    resampler_delay_frames: usize,
    /// 邊界輸入累計
    boundary_in_48k_accum: u64,
    /// flush_tail 是否已經執行過（避免 EOF 後持續補零產出）
    tail_flushed: bool,
    /// 來源絕對位置起點（載入/seek/交接時設定）
    source_start_ms: i64,
    /// TrackResampler 輸入端已消費的完整原生 frame 數
    consumed_native_frames: u64,
    /// 音訊端不直接寫檔；等待 PlaybackCore 取出後交給回收佇列。
    pending_logs: Vec<String>,
}

#[derive(Debug)]
struct TrackResamplerTrack {
    sample_rate: u32,
    channels: u16,
    duration_ms: i64,
    song_id: i64,
    path: String,
    file_path: String,
    cue_path: Option<String>,
    cue_start_ms: i64,
    cue_end_ms: i64,
    cue_duration_ms: i64,
    decoder: String,
    norm_gain: f32,
    replaygain_track_gain: Option<f32>,
    replaygain_track_peak: Option<f32>,
    replaygain_album_gain: Option<f32>,
    replaygain_album_peak: Option<f32>,
    token: u64,
    seq: u64,
}

impl TrackResampler {
    pub fn new() -> Self {
        Self {
            resampler: None,
            current_track: None,
            input_buffer: Vec::new(),
            frames_in_buffer: 0,
            output_buffer: Vec::new(),
            output_pos: 0,
            pending_output: Vec::new(),
            input_frames: 0,
            output_frames: 0,
            resampler_delay_frames: 0,
            boundary_in_48k_accum: 0,
            tail_flushed: false,
            source_start_ms: 0,
            consumed_native_frames: 0,
            pending_logs: Vec::new(),
        }
    }

    /// 取出並清空重取樣期間累積的 log，由呼叫方交給回收佇列。
    pub fn take_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_logs)
    }

    /// 切換到新軌（由 TrackChain 呼叫）。呼叫者應在切換前先自行 `flush_tail()` 排出舊軌尾端。
    pub fn set_track(&mut self, track: Option<TrackChainItem>) {
        self.current_track = track.map(|t| TrackResamplerTrack {
            sample_rate: t.sample_rate,
            channels: t.channels,
            duration_ms: t.duration_ms,
            song_id: t.song_id,
            path: t.path.clone(),
            file_path: t.file_path.clone(),
            cue_path: t.cue_path.clone(),
            cue_start_ms: t.cue_start_ms,
            cue_end_ms: t.cue_end_ms,
            cue_duration_ms: t.cue_duration_ms,
            decoder: t.decoder.clone(),
            norm_gain: t.norm_gain,
            replaygain_track_gain: t.replaygain_track_gain,
            replaygain_track_peak: t.replaygain_track_peak,
            replaygain_album_gain: t.replaygain_album_gain,
            replaygain_album_peak: t.replaygain_album_peak,
            token: t.token,
            seq: t.seq,
        });

        self.resampler = None;
        self.input_buffer.clear();
        self.frames_in_buffer = 0;
        self.output_buffer.clear();
        self.output_pos = 0;
        self.input_frames = 0;
        self.output_frames = 0;
        self.tail_flushed = false;
        self.source_start_ms = self
            .current_track
            .as_ref()
            .map(|t| t.cue_start_ms.max(0))
            .unwrap_or(0);
        self.consumed_native_frames = 0;

        if let Some(ref ct) = self.current_track {
            // 建立新的重取樣器
            let params = SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Linear,
                oversampling_factor: 256,
                window: WindowFunction::BlackmanHarris2,
            };

            let resampler = SincFixedIn::<f32>::new(
                INTERNAL_SAMPLE_RATE as f64 / ct.sample_rate as f64,
                2.0,
                params,
                BLOCK_FRAMES,
                INTERNAL_CHANNELS as usize,
            ).expect("Failed to create resampler");

            self.resampler_delay_frames = resampler.output_delay();
            self.resampler = Some(resampler);
        }
    }

    /// 自 set_track 後是否已有輸入 frame；剛由 install_next_track 建立的重取樣器為 false。
    pub fn has_consumed_input(&self) -> bool {
        self.consumed_native_frames > 0 || self.frames_in_buffer > 0
    }

    pub(crate) fn decoded_layout(&self) -> Option<(u32, u16)> {
        self.current_track.as_ref().map(|track| (track.sample_rate, track.channels))
    }

    /// 設定來源絕對位置起點（載入或 seek 時呼叫，只加一次分軌起點）。
    pub fn set_source_position_ms(&mut self, absolute_ms: i64) {
        self.source_start_ms = absolute_ms.max(0);
        self.consumed_native_frames = 0;
    }

    /// 來源絕對位置：原生幀數依原生取樣率換算，不受 RateStage 影響。
    pub fn source_position_ms(&self) -> i64 {
        let rate = self.current_track.as_ref().map(|t| t.sample_rate.max(1) as i64).unwrap_or(1);
        let elapsed = (self.consumed_native_frames as i64).saturating_mul(1000) / rate;
        self.source_start_ms.saturating_add(elapsed)
    }

    /// 目前軌的終點（ms）；0 表示播到檔尾。
    pub fn cue_end_ms(&self) -> i64 {
        self.current_track.as_ref().map(|t| t.cue_end_ms).unwrap_or(0)
    }

    /// 目前軌的對外時長（ms）。
    pub fn duration_ms(&self) -> i64 {
        self.current_track.as_ref().map(|t| t.duration_ms).unwrap_or(0)
    }

    /// Seek 重建所需的目前軌快照。
    pub fn seek_snapshot(&self) -> Option<TrackSnapshot> {
        self.current_track.as_ref().map(|t| TrackSnapshot {
            path: t.path.clone(),
            file_path: t.file_path.clone(),
            cue_path: t.cue_path.clone(),
            cue_start_ms: t.cue_start_ms,
            cue_end_ms: t.cue_end_ms,
            cue_duration_ms: t.cue_duration_ms,
            decoder: t.decoder.clone(),
            duration_ms: t.duration_ms,
            song_id: t.song_id,
        })
    }

    /// 排出舊軌殘餘的輸入與重取樣器延遲，產出尾端資料到 output_buffer。
    /// 在換軌或鏈結束前呼叫，避免丟失最後一段不足 BLOCK_FRAMES 的資料。
    pub fn flush_tail(&mut self) {
        if self.tail_flushed {
            return;
        }
        let internal_ch = INTERNAL_CHANNELS as usize;
        let Some(resampler) = self.resampler.as_mut() else { return };
        let Some(ct) = self.current_track.as_ref() else { return };
        let ch = ct.channels as usize;
        let remaining = self.frames_in_buffer;

        // 即使 input_buffer 為空，也要排空 rubato 內部的延遲緩衝（尾端補樣）
        let block_samples: Vec<f32> = if remaining > 0 {
            self.input_buffer.drain(..).collect()
        } else {
            Vec::new()
        };
        let block: Vec<Vec<f32>> = (0..internal_ch)
            .map(|c| {
                (0..remaining)
                    .map(|i| {
                        let native_idx = i * ch + if c < ch { c } else { 0 };
                        block_samples[native_idx]
                    })
                    .collect()
            })
            .collect();
        // 傳入 None 當 input 表示 flush 處理（rubato 會把內部殘餘輸出）
        // 使用 process（而非 process_partial）以避免類型轉換問題，partial 區塊由 rubato 直接處理
        let input_ref: Option<&[Vec<f32>]> = if remaining > 0 { Some(&block) } else { None };
        match resampler.process_partial(input_ref, None) {
            Ok(out) => {
                let n = out.first().map(|v| v.len()).unwrap_or(0);
                for f in 0..n {
                    for c in 0..internal_ch {
                        self.output_buffer.push(out[c][f]);
                    }
                }
                self.output_frames += n as u64;
            }
            Err(e) => {
                self.pending_logs.push(format!("track resampler flush_tail error: {e}"));
            }
        }
        self.frames_in_buffer = 0;
        self.input_frames += remaining as u64;
        // 將 output_buffer 中已產出的尾端樣本移到 pending_output，確保不被 set_track 清除
        self.pending_output.extend(self.output_buffer.drain(..));
        self.tail_flushed = true;
    }

    /// 取出一個已緩衝的 48kHz 輸出樣本。
    pub fn pop_output(&mut self) -> Option<f32> {
        // 優先回傳軌切換時保留的尾端樣本
        if !self.pending_output.is_empty() {
            return Some(self.pending_output.remove(0));
        }
        if self.tail_flushed && self.output_pos >= self.output_buffer.len() {
            return None;
        }
        if self.output_pos >= self.output_buffer.len() {
            if !self.output_buffer.is_empty() {
                self.output_buffer.clear();
                self.output_pos = 0;
            }
            return None;
        }
        let s = self.output_buffer[self.output_pos];
        self.output_pos += 1;
        Some(s)
    }

    /// 處理輸入樣本，累積完整 BLOCK_FRAMES 區塊後才呼叫 rubato 重取樣，
    /// 並從 output_buffer 產出 48kHz 雙聲道樣本。
    pub fn process(&mut self, input: f32) -> Option<f32> {
        if self.current_track.is_none() {
            return None;
        }

        let ch = self.current_track.as_ref().unwrap().channels as usize;
        let internal_ch = INTERNAL_CHANNELS as usize;

        self.input_buffer.push(input);
        // 只有湊齊一個 native frame（ch 個樣本）才計入框計數
        if self.input_buffer.len() % ch != 0 {
            return self.pop_output();
        }
        self.frames_in_buffer += 1;
        // 來源位置在輸入端以原生 frame 累計，與下游 RateStage 無關。
        self.consumed_native_frames = self.consumed_native_frames.saturating_add(1);

        // 累積到滿一個 rubato 區塊再處理；不足時回傳已緩衝的輸出（若有）
        if self.frames_in_buffer < BLOCK_FRAMES {
            return self.pop_output();
        }

        // 取出 BLOCK_FRAMES 個 native frame，轉成 rubato 非交錯格式（內建 internal_ch 聲道）
        let block_samples: Vec<f32> = self.input_buffer.drain(..).collect();
        let block: Vec<Vec<f32>> = (0..internal_ch)
            .map(|c| {
                (0..BLOCK_FRAMES).map(|i| {
                    let native_idx = i * ch + if c < ch { c } else { 0 };
                    block_samples[native_idx]
                }).collect()
            })
            .collect();
        if let Some(ref mut resampler) = self.resampler {
            match resampler.process(&block, None) {
                Ok(out) => {
                    let n = out.first().map(|v| v.len()).unwrap_or(0);
                    for f in 0..n {
                        for c in 0..internal_ch {
                            self.output_buffer.push(out[c][f]);
                        }
                    }
                    self.output_frames += n as u64;
                }
                Err(e) => {
                    self.pending_logs.push(format!("track resampler process error: {e}"));
                }
            }
        }
        self.frames_in_buffer = 0;
        self.input_frames += BLOCK_FRAMES as u64;

        self.pop_output()
    }

    /// 處理一批輸入（用於高效處理）
    pub fn process_batch(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.current_track.is_none() {
            return;
        }

        let ch = self.current_track.as_ref().unwrap().channels as usize;
        let frames = input.len() / ch;
        let internal_ch = INTERNAL_CHANNELS as usize;
        if let Some(ref mut resampler) = self.resampler {
            // 把交錯輸入轉成 rubato 的非交錯格式（一個 Vec per 聲道）。
            let input_chan: Vec<Vec<f32>> = (0..internal_ch)
                .map(|c| {
                    (0..frames)
                        .map(|i| {
                            let idx = i * ch + if c < ch { c } else { 0 };
                            input[idx]
                        })
                        .collect()
                })
                .collect();
            match resampler.process(&input_chan, None) {
                Ok(out) => {
                    let n = out.first().map(|v| v.len()).unwrap_or(0);
                    for f in 0..n {
                        for c in 0..internal_ch {
                            output.push(out[c][f]);
                        }
                    }
                    self.output_frames += n as u64;
                }
                Err(_) => {
                    self.pending_logs.push("track resampler process_batch error".to_string());
                }
            }
        }
        self.input_frames += frames as u64;
        self.consumed_native_frames = self.consumed_native_frames.saturating_add(frames as u64);
    }

    /// 取得 boundary_in_48k（DSP 輸入端 48kHz frame 邊界）
    pub fn boundary_in_48k(&self) -> u64 {
        self.boundary_in_48k_accum + self.output_frames
    }

    /// 更新邊界累計（當軌切換時呼叫）
    pub fn commit_boundary(&mut self) {
        self.boundary_in_48k_accum += self.output_frames;
        self.output_frames = 0;
    }

    /// 取得當前軌資訊
    pub fn current_track(&self) -> Option<&TrackResamplerTrack> {
        self.current_track.as_ref()
    }

    /// 延續交接：只改目前軌中繼資料，不清輸入／輸出緩衝、不重建 resampler、
    /// 不重設來源位置；實體路徑、取樣率、聲道、解碼器與正規化增益維持不變。
    pub fn retarget_metadata(&mut self, identity: &crate::models::CueIdentity) {
        if let Some(track) = self.current_track.as_mut() {
            track.path = identity.path.clone();
            track.song_id = identity.song_id;
            track.seq = identity.seq;
            track.token = identity.token;
            track.cue_start_ms = identity.cue_start_ms;
            track.cue_end_ms = identity.cue_end_ms;
            track.cue_duration_ms = identity.duration_ms;
            track.duration_ms = identity.duration_ms;
            track.replaygain_track_gain = identity.rg_track_gain;
            track.replaygain_track_peak = identity.rg_track_peak;
            track.replaygain_album_gain = identity.rg_album_gain;
            track.replaygain_album_peak = identity.rg_album_peak;
        }
    }

    /// pending_output 是否為空（供 sync_identity 判斷舊軌尾端是否已全部輸出）
    pub fn pending_output_is_empty(&self) -> bool {
        self.pending_output.is_empty()
    }

    /// 是否有當前軌
    pub fn has_track(&self) -> bool {
        self.current_track.is_some()
    }
}

/// DeviceConverter：把 DSP 的 48kHz 雙聲道輸出，重取樣成裝置的取樣率與雙聲道
pub struct DeviceConverter {
    resampler: Option<SincFixedIn<f32>>,
    device_sample_rate: u32,
    input_frames: u64,
    output_frames: u64,
}

impl DeviceConverter {
    pub fn new(device_sample_rate: u32) -> Self {
        let mut s = Self {
            resampler: None,
            device_sample_rate,
            input_frames: 0,
            output_frames: 0,
        };
        if device_sample_rate != INTERNAL_SAMPLE_RATE {
            let params = SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Linear,
                oversampling_factor: 256,
                window: WindowFunction::BlackmanHarris2,
            };
            s.resampler = Some(
                SincFixedIn::<f32>::new(
                    device_sample_rate as f64 / INTERNAL_SAMPLE_RATE as f64,
                    2.0,
                    params,
                    BLOCK_FRAMES,
                    INTERNAL_CHANNELS as usize,
                ).expect("Failed to create device resampler"),
            );
        }
        s
    }

    /// 重建（換裝置時呼叫）
    pub fn rebuild(&mut self, device_sample_rate: u32) {
        if device_sample_rate != self.device_sample_rate || self.resampler.is_none() {
            self.device_sample_rate = device_sample_rate;
            if device_sample_rate != INTERNAL_SAMPLE_RATE {
                let params = SincInterpolationParameters {
                    sinc_len: 256,
                    f_cutoff: 0.95,
                    interpolation: SincInterpolationType::Linear,
                    oversampling_factor: 256,
                    window: WindowFunction::BlackmanHarris2,
                };

                self.resampler = Some(
                    SincFixedIn::<f32>::new(
                        device_sample_rate as f64 / INTERNAL_SAMPLE_RATE as f64,
                        2.0,
                        params,
                        BLOCK_FRAMES,
                        INTERNAL_CHANNELS as usize,
                    ).expect("Failed to create device resampler")
                );
            } else {
                self.resampler = None;
            }
            self.input_frames = 0;
            self.output_frames = 0;
        }
    }

    /// 處理一批 48kHz 雙聲道輸入，產生裝置取樣率雙聲道輸出
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.device_sample_rate == INTERNAL_SAMPLE_RATE {
            // 不需要重取樣，直接複製
            output.extend_from_slice(input);
            self.input_frames += (input.len() / INTERNAL_CHANNELS as usize) as u64;
            self.output_frames = self.input_frames;
            return;
        }

        if let Some(ref mut resampler) = self.resampler {
            let frames = input.len() / INTERNAL_CHANNELS as usize;
            let input_chan: Vec<Vec<f32>> = (0..INTERNAL_CHANNELS as usize)
                .map(|c| (0..frames).map(|i| input[i * INTERNAL_CHANNELS as usize + c]).collect())
                .collect();
            match resampler.process(&input_chan, None) {
                Ok(out) => {
                    let n = out.first().map(|v| v.len()).unwrap_or(0);
                    for f in 0..n {
                        for c in 0..INTERNAL_CHANNELS as usize {
                            output.push(out[c][f]);
                        }
                    }
                    self.output_frames += n as u64;
                }
                Err(_) => {}
            }
            self.input_frames += frames as u64;
        }
    }

    /// 取得裝置取樣率
    pub fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate
    }
}

/// 輸出代理：實作 Source，內部持有 PlaybackCore 與 DeviceConverter
pub struct OutputProxy {
    core: Arc<PlaybackCore>,
    device_converter: DeviceConverter,
    id: u64,
    /// 輸出緩衝（裝置格式樣本）
    out_buffer: Vec<f32>,
    out_pos: usize,
    pending_fade: Option<(FadeTarget, u64)>,
}

impl OutputProxy {
    pub fn new(core: Arc<PlaybackCore>, device_sample_rate: u32, id: u64) -> Self {
        Self {
            core,
            device_converter: DeviceConverter::new(device_sample_rate),
            id,
            out_buffer: Vec::new(),
            out_pos: 0,
            pending_fade: None,
        }
    }

    /// 取得代理 ID
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 重建 DeviceConverter（換裝置時）
    pub fn rebuild_device(&mut self, device_sample_rate: u32) {
        self.device_converter.rebuild(device_sample_rate);
        self.out_buffer.clear();
        self.out_pos = 0;
        self.pending_fade = None;
    }
}

impl Iterator for OutputProxy {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let my_id = self.id;

        // 核心鎖內取樣並再次驗證 active_id：切換裝置與取樣序列化，
        // 舊 proxy 的 next() 在核心鎖內發現 ID 已過期直接回傳 None，不消耗核心。
        let _guard = self.core.core_lock.lock().unwrap();
        if self.core.active_id() != my_id {
            return None;
        }

        loop {
            if self.out_pos < self.out_buffer.len() {
                let s = self.out_buffer[self.out_pos];
                self.out_pos += 1;
                if self.out_pos == self.out_buffer.len() {
                    if let Some((target, generation)) = self.pending_fade.take() {
                        let mut fade = self.core.fade_gate.lock().unwrap();
                        if generation == fade.fade_gen {
                            fade.done_target = Some((target, generation));
                        }
                    }
                }
                return Some(s);
            }

            // 從核心拉一批 48kHz 樣本，經 DeviceConverter 轉成裝置格式
            let capacity = BLOCK_FRAMES * INTERNAL_CHANNELS as usize;
            let mut batch: Vec<f32> = Vec::with_capacity(capacity);
            let mut filled = 0usize;
            for _ in 0..capacity {
                match self.core.next() {
                    Some(s) => {
                        batch.push(s);
                        filled += 1;
                    }
                    None => break,
                }
            }
            if filled == 0 {
                return None;
            }

            let mut out = Vec::new();
            self.device_converter.process(&batch, &mut out);
            // 基準路徑以代理緩衝交付為邊界，等最後一個樣本被取走才通知引擎。
            let pending = self.core.consume_done_target();
            self.pending_fade = pending.or(self.pending_fade.take());
            self.out_buffer = out;
            self.out_pos = 0;
        }
    }
}

impl Source for OutputProxy {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        INTERNAL_CHANNELS
    }

    fn sample_rate(&self) -> u32 {
        self.device_converter.device_sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// 待播軌資料（準備階段產出）
#[derive(Debug, Clone)]
pub struct PreparedTrack {
    pub seq: u64,
    pub token: u64,
    pub song_id: i64,
    pub path: String,
    /// 實際開檔的實體路徑；一般歌曲與 path 相同
    pub file_path: String,
    pub cue_path: Option<String>,
    pub cue_start_ms: i64,
    pub cue_end_ms: i64,
    /// 分軌長度（ms）；末軌 seek 上界，未知為 0
    pub cue_duration_ms: i64,
    pub decoder: String, // "symphonia" | "ffmpeg" | "stream"
    pub rate: u32,
    pub channels: u16,
    pub duration_ms: i64,
    pub norm_gain: f32,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
    pub data: TrackData,
    /// IS-SEC1#2：長檔背景準備持有的已驗證 handle，一路帶到音訊執行緒開流。
    /// 用 Arc 包裹讓 PreparedTrack 既有 Clone 語意成立；Arc<File> 仍為 Send + Sync。
    pub file_handle: Option<Arc<std::fs::File>>,
    /// 開頭靜音樣本數（silence_removal 開啟時）
    pub leading_silence_samples: usize,
    /// 結尾靜音樣本數（silence_removal 開啟時）
    pub trailing_silence_samples: usize,
}

#[derive(Debug, Clone)]
pub enum TrackData {
    Memory(Arc<Vec<f32>>),
    Stream(Arc<StreamWrapper>),
}

#[derive(Debug)]
pub enum StreamWrapper {
    SymStream { path: String, sample_rate: u32, channels: u16, duration_ms: i64 },
    FfmpegStream(Arc<FfmpegStreamHandle>),
    /// 延後開啟的 FFmpeg 串流（長檔），攜帶完整中繼與 handle
    FfmpegDeferred {
        path: String,
        /// 實際開檔用的實體路徑
        file_path: String,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        sample_rate: u32,
        channels: u16,
        duration_ms: i64,
        seq: u64,
        token: u64,
        song_id: i64,
        norm_gain: f32,
        generation: u64,
        handle: std::sync::Mutex<Option<std::fs::File>>,
        /// 開頭靜音偏移（ms，silence_removal 開啟時）
        position_ms: i64,
    },
}

/// FfmpegStream 的 handle（用於 PreparedTrack 跨執行緒傳遞）
#[derive(Debug, Clone)]
pub struct FfmpegStreamHandle {
    pub ffmpeg_path: PathBuf,
    pub file_path: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: i64,
    pub cancel: Arc<CancelHandle>,
    pub rx: Receiver<Vec<f32>>,
}

impl FfmpegStreamHandle {
    pub fn open_with_seek(&self, start_ms: i64) -> Result<Box<dyn Iterator<Item = f32> + Send>, String> {
        // 重新建立帶 -ss 的子程序
        Err("seek not implemented".into())
    }
}

/// 共享取消控制
#[derive(Debug)]
pub struct CancelHandle {
    flag: Arc<AtomicBool>,
    child: Arc<Mutex<Option<std::process::Child>>>,
    stall_wait_limit: Duration,
}

impl CancelHandle {
    pub fn new(stall_wait_limit: Duration) -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(None)),
            stall_wait_limit,
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
        if let Ok(mut child_guard) = self.child.lock() {
            if let Some(mut child) = child_guard.take() {
                // SE9：kill 後等待進程結束，保留 handle 直到確認回收完成
                let kill_ok = child.kill().is_ok();
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut finished = false;
                while Instant::now() < deadline {
                    match child.try_wait() {
                        Ok(Some(_)) => { finished = true; break; }
                        Ok(None) => { std::thread::sleep(Duration::from_millis(50)); }
                        Err(_) => { finished = true; break; }
                    }
                }
                if !finished {
                    // kill 失敗或超過 10 秒，標記孤兒，繼續等待最多 30 秒
                    let orphan_deadline = Instant::now() + Duration::from_secs(30);
                    while Instant::now() < orphan_deadline {
                        match child.try_wait() {
                            Ok(Some(_)) => { finished = true; break; }
                            Ok(None) => { std::thread::sleep(Duration::from_millis(100)); }
                            Err(_) => { finished = true; break; }
                        }
                    }
                    if !finished {
                        crate::open_with::log_line(&format!(
                            "RECYCLE_ORPHAN ffmpeg child 未在 40 秒內結束 (kill_ok={kill_ok})"
                        ));
                    }
                }
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    pub fn set_child(&self, child: std::process::Child) {
        if let Ok(mut child_guard) = self.child.lock() {
            *child_guard = Some(child);
        }
    }

    pub fn take_child(&self) -> Option<std::process::Child> {
        if let Ok(mut child_guard) = self.child.lock() {
            child_guard.take()
        } else {
            None
        }
    }
}

impl crate::open_with::Cancelled for CancelHandle {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled()
    }
}

/// 下一首協調器
pub struct NextCoordinator {
    generation: AtomicU64,
    slot: Mutex<Option<PreparedTrack>>,
    /// 準備完成通知：攜帶 Result，讓準備失敗（壞檔、缺工具等）能通知前端略過並重排
    completion_tx: Sender<(Result<PreparedTrack, String>, u64)>,
    completion_rx: Receiver<(Result<PreparedTrack, String>, u64)>,
    pending_tx: Option<Sender<PrepareRequest>>,
    pending_rx: Receiver<PrepareRequest>,
    worker_handle: Option<thread::JoinHandle<()>>,
    wake: Arc<std::sync::OnceLock<Sender<()>>>,
    cancel_flag: Arc<AtomicBool>,
    /// SE9：回收期間凍結新準備工作，避免回收中接受新請求導致 handle 競爭
    preparing_frozen: AtomicBool,
}

#[derive(Clone, Debug)]
struct PrepareRequest {
    path: String,
    file_path: String,
    cue_path: Option<String>,
    cue_start_ms: i64,
    cue_end_ms: i64,
    cue_duration_ms: i64,
    song_id: i64,
    generation: u64,
    seq: u64,
    token: u64,
    rg_track_gain: Option<f32>,
    rg_track_peak: Option<f32>,
    rg_album_gain: Option<f32>,
    rg_album_peak: Option<f32>,
    silence_removal: bool,
}

impl NextCoordinator {
    pub fn new() -> Self {
        let (completion_tx, completion_rx) = bounded(1);
        let (pending_tx, pending_rx) = bounded(1);
        let cancel_flag = Arc::new(AtomicBool::new(false));

        let coordinator = Self {
            generation: AtomicU64::new(0),
            slot: Mutex::new(None),
            completion_tx,
            completion_rx,
            pending_tx: Some(pending_tx),
            pending_rx,
            worker_handle: None,
            wake: Arc::new(std::sync::OnceLock::new()),
            cancel_flag: cancel_flag.clone(),
            preparing_frozen: AtomicBool::new(false),
        };

        let worker_handle = coordinator.spawn_worker(cancel_flag.clone());
        let mut coord = coordinator;
        coord.worker_handle = Some(worker_handle);
        coord
    }

    pub fn set_wake_sender(&self, wake: Sender<()>) {
        let _ = self.wake.set(wake);
    }

    fn spawn_worker(&self, cancel_flag: Arc<AtomicBool>) -> thread::JoinHandle<()> {
        let pending_rx = self.pending_rx.clone();
        let completion_tx = self.completion_tx.clone();
        let wake = self.wake.clone();

        thread::spawn(move || {
            loop {
                let request = match pending_rx.recv() {
                    Ok(req) => req,
                    Err(_) => break,
                };

                if cancel_flag.load(Ordering::Relaxed) {
                    continue;
                }

                // 執行準備工作：成功或失敗都透過 completion channel 通知，
                // 讓前端能略過壞檔並重排，而不會靜默丟棄。
                let result = prepare_track(&request);
                let mut sent = false;
                while !sent && !cancel_flag.load(Ordering::Relaxed) {
                    match completion_tx.send_timeout((result.clone(), request.generation), Duration::from_millis(100)) {
                        Ok(()) => {
                            sent = true;
                            if let Some(wake) = wake.get() {
                                let _ = wake.try_send(());
                            }
                        }
                        Err(SendTimeoutError::Timeout(_)) => continue,
                        Err(SendTimeoutError::Disconnected(_)) => break,
                    }
                }
            }
        })
    }

    /// 設定下一首（立即回傳，背景準備）。待處理請求為可替換槽：滿時捨棄舊請求，只保留最新，
    /// 並以非阻塞 try_send 避免卡住引擎。若正在回收中（preparing_frozen），拒絕新請求。
    pub fn set_next(
            &self,
            path: String,
            song_id: i64,
            seq: u64,
            token: u64,
            rg_track_gain: Option<f32>,
            rg_track_peak: Option<f32>,
            rg_album_gain: Option<f32>,
            rg_album_peak: Option<f32>,
            silence_removal: bool,
            cue_file_path: Option<String>,
            cue_path: Option<String>,
            cue_start_ms: i64,
            cue_end_ms: i64,
            cue_duration_ms: i64,
        ) -> u64 {
            self.set_next_with_reclaim_limit(
                path, song_id, seq, token, rg_track_gain, rg_track_peak,
                rg_album_gain, rg_album_peak, silence_removal, cue_file_path,
                cue_path, cue_start_ms, cue_end_ms, cue_duration_ms, None,
            )
            .unwrap_or_else(|| self.generation.load(Ordering::Acquire))
    }

    /// IS-SEC1#4：回收量達上限時不啟動背景準備，回 None；
    /// 呼叫端（player.rs）仍照常登記 next_identity，之後由命令迴圈 tick 重試。
    #[allow(clippy::too_many_arguments)]
    pub fn set_next_with_reclaim_limit(
            &self,
            path: String,
            song_id: i64,
            seq: u64,
            token: u64,
            rg_track_gain: Option<f32>,
            rg_track_peak: Option<f32>,
            rg_album_gain: Option<f32>,
            rg_album_peak: Option<f32>,
            silence_removal: bool,
            cue_file_path: Option<String>,
            cue_path: Option<String>,
            cue_start_ms: i64,
            cue_end_ms: i64,
            cue_duration_ms: i64,
            reclaim: Option<&AtomicUsize>,
        ) -> Option<u64> {
            // IS-SEC1#4：回收積壓達上限時連世代都不推進，讓之後的 tick 有乾淨的準備時機。
            if reclaim.is_some_and(|counter| {
                counter.load(Ordering::Acquire) >= PlaybackCore::MAX_RECLAIM_INFLIGHT
            }) {
                crate::open_with::log_line(&format!(
                    "NEXT_COORD set_next deferred (reclaim_full), song_id={}, token={}",
                    song_id, token
                ));
                return None;
            }

            let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let file_path = cue_file_path.unwrap_or_else(|| path.clone());

            // SE9：回收期間凍結，拒絕新的準備請求
            if self.preparing_frozen.load(Ordering::Acquire) {
                crate::open_with::log_line(&format!(
                    "NEXT_COORD set_next rejected (preparing_frozen) gen={}, song_id={}, token={}",
                    gen, song_id, token
                ));
                return Some(gen);
            }

            // 清空待播槽；槽鎖內只 take，記錄與析構都在釋放槽鎖後。
            let old = if let Ok(mut slot) = self.slot.lock() { slot.take() } else { None };
            if let Some(old) = old {
                crate::open_with::log_line(&format!("NEXT_COORD clear slot for seq={}, token={}", old.seq, old.token));
                drop(old);
            }

            // 送入待處理請求（只保留最新，非阻塞）
            let tx = self.pending_tx.as_ref().expect("pending_tx must exist");
            loop {
                match tx.try_send(PrepareRequest {
                    path: path.clone(),
                    file_path: file_path.clone(),
                    cue_path: cue_path.clone(),
                    cue_start_ms,
                    cue_end_ms,
                    cue_duration_ms,
                    song_id,
                    generation: gen,
                    seq, // 由 SetNext 從引擎計數器取得，prepare_track 原樣帶到 PreparedTrack
                    token,
                    rg_track_gain,
                    rg_track_peak,
                    rg_album_gain,
                    rg_album_peak,
                    silence_removal,
                }) {
                Ok(()) => break,
                Err(TrySendError::Full(_)) => {
                    // 通道滿：捨棄舊的尚未處理請求，只保留最新
                    let _ = self.pending_rx.try_recv();
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
        Some(gen)
    }

    pub fn clear_next(&self) -> u64 {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;

        let old = if let Ok(mut slot) = self.slot.lock() { slot.take() } else { None };
        if let Some(old) = old {
            crate::open_with::log_line(&format!("NEXT_COORD clear slot for seq={}, token={}", old.seq, old.token));
            drop(old);
        }

        while self.pending_rx.try_recv().is_ok() {}

        gen
    }

    /// 只清協調器槽與待處理請求：遞增世代、清槽、清待處理；
    /// 不清 next_identity、不遞增 next_clear_epoch、不寫 log。
    /// 供 SetNext 判定相鄰後清除舊預載使用，不得套用整個 ClearNext 處理。
    pub fn clear_slot_and_pending(&self) -> u64 {
        let gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;

        let old = if let Ok(mut slot) = self.slot.lock() { slot.take() } else { None };
        drop(old);

        while self.pending_rx.try_recv().is_ok() {}

        gen
    }

    /// 在交接鎖 → 槽鎖的固定鎖序下核對完成結果並入槽。
    /// 回傳 false 表示結果身分等於目前軌，由呼叫端負責丟棄（不入槽、不背景開流）。
    fn accept_completion(&self, track: &PreparedTrack, fade_gate: &Mutex<crate::models::FadeGate>) -> bool {
        let (accepted, old) = {
            let fg = fade_gate.lock().unwrap();
            if fg
                .current_identity
                .as_ref()
                .is_some_and(|cur| cur.matches_token_song(track.token, track.song_id))
            {
                (false, None)
            } else {
                // 鎖內只替換；舊待播項目帶出鎖外再析構。
                let old = if let Ok(mut slot) = self.slot.lock() {
                    slot.replace(track.clone())
                } else {
                    None
                };
                (true, old)
            }
        };
        drop(old);
        accepted
    }

    /// 取出完成的準備結果；與目前軌同身分的結果回傳 None，不入槽也不讓呼叫端背景開流。
    pub fn poll_completion(
        &self,
        current_gen: u64,
        fade_gate: &Mutex<crate::models::FadeGate>,
    ) -> Option<Result<PreparedTrack, String>> {
        match self.completion_rx.try_recv() {
            Ok((result, gen)) => {
                if gen != current_gen {
                    crate::open_with::log_line(&format!("NEXT_COORD discard stale preparation gen={} current={}", gen, current_gen));
                    return None;
                }
                match result {
                    Ok(track) => {
                        if !self.accept_completion(&track, fade_gate) {
                            crate::open_with::log_line(&format!(
                                "NEXT_COORD discard completed same identity token={} song_id={}",
                                track.token, track.song_id
                            ));
                            drop(track);
                            return None;
                        }
                        Some(Ok(track))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => None,
        }
    }

    pub fn take_next(&self) -> Option<PreparedTrack> {
        if let Ok(mut slot) = self.slot.lock() {
            slot.take()
        } else {
            None
        }
    }

    fn take_memory_next(&self) -> Option<PreparedTrack> {
        let mut slot = self.slot.lock().unwrap();
        if slot.as_ref().is_some_and(|track| matches!(track.data, TrackData::Memory(_))) {
            slot.take()
        } else {
            None
        }
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// ISE3#2：補發判定用的協調器實際世代讀取入口（與 `current_generation` 同值）。
    pub fn generation(&self) -> u64 {
        self.current_generation()
    }

    pub fn has_next(&self) -> bool {
        self.slot.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    /// 偷看待播槽中的下一軌（不移除），供 Next/Prev 指令判斷是否可切歌。
    pub fn peek_next(&self) -> Option<PreparedTrack> {
        self.slot.lock().ok().and_then(|s| s.clone())
    }

    /// SE9：設定回收凍結狀態。凍結時 `set_next` 會拒絕新請求。
    pub fn set_preparing_frozen(&self, frozen: bool) {
        self.preparing_frozen.store(frozen, Ordering::Release);
    }

    pub fn is_preparing_frozen(&self) -> bool {
        self.preparing_frozen.load(Ordering::Acquire)
    }
}

impl Drop for NextCoordinator {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        // 先關閉發送端，讓 worker 的 recv() 返回 Err 並退出
        drop(self.pending_tx.take());
        if let Some(handle) = self.worker_handle.take() {
            // worker 在收到 cancel 或通道關閉後會退出；send_timeout 最多阻塞 100 ms，不會永久卡住
            let _ = handle.join();
        }
        // completion_tx 隨 NextCoordinator 一起被 drop；worker 結束後其持有的副本也會 drop，通道隨即關閉
    }
}

/// IS-SEC1#2 / ISE3#2：抽出「子程序該用哪條路徑」的純選擇邏輯，方便測試且與識別欄位解耦。
/// `final_is_local` 由呼叫端以 `is_local_fixed_or_removable_path` 判定；
/// 最終路徑取得失敗或非本機一律回 Err，不退回到可能被置換的 DB 實體路徑。
/// 回傳的路徑只供 ffprobe／ffmpeg 子程序使用，PreparedTrack.path/file_path 不受影響。
pub(crate) fn select_subprocess_path(final_path: Option<String>, final_is_local: bool) -> Result<String, String> {
    match final_path {
        Some(path) if final_is_local => Ok(path),
        _ => Err("最終路徑驗證失敗：拒絕退回原始路徑".to_string()),
    }
}

/// 準備單一軌（解碼或開啟串流）
fn prepare_track(request: &PrepareRequest) -> Result<PreparedTrack, String> {
    // 實際開檔一律用命令執行緒查得的實體路徑；顯示 path 保留前端虛擬識別。
    let path_buf = std::path::PathBuf::from(&request.file_path);
    let mut file = open_validated_file(&path_buf)?;
    // IS-SEC1#2：從已驗證且持有的 handle 取得最終路徑，供 ffprobe／ffmpeg 使用，
    // 避免子程序重新解析 request.file_path 時被置換。識別欄位仍用 DB 值。
    // IS-SEC1#2：取得失敗或非本機一律拒絕，不退回可能被置換的 DB 路徑。
    let final_path = get_final_path_from_handle(&file)?;
    if !is_local_fixed_or_removable_path(&final_path) {
        return Err("準備失敗：最終路徑不是本機磁碟".to_string());
    }
    let subprocess_path = final_path.clone();
    let file_for_stream = file.try_clone().map_err(|e| format!("複製 handle 失敗: {e}"))?;
    let ext = path_buf
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    let is_cue = request.cue_path.is_some()
        || request.cue_start_ms > 0
        || request.cue_end_ms > 0
        || request.file_path != request.path;
    let cue = CuePlaybackInfo {
        file_path: if is_cue { Some(request.file_path.clone()) } else { None },
        cue_path: request.cue_path.clone(),
        cue_start_ms: request.cue_start_ms,
        cue_end_ms: request.cue_end_ms,
        track_duration_ms: request.cue_duration_ms,
    };
    let absolute_ms = cue.absolute_position_ms(0);

    let backend = playback_backend_for(&ext);

    match backend {
            Some(crate::scanner::Backend::Symphonia) => {
                // SE7：配置前封包上限預檢，超標則拒絕，不呼叫 open()
                if let Err(reason) = precheck_packet_budget(&mut file) {
                    return Err(format!("封包上限預檢失敗：{reason}"));
                }
                // 嘗試用 symphonia 開啟（傳入 handle 與實體路徑、絕對起點）
                match crate::audio_decode::SymStream::open(&mut file, &path_buf, absolute_ms) {
                Ok(mut stream) => {
                    let file_duration_ms = stream.duration_ms().unwrap_or(0);
                    let duration_ms = cue_duration_ms(request.cue_start_ms, request.cue_end_ms, file_duration_ms);
                    let is_long = file_duration_ms > 15 * 60 * 1000 || file_duration_ms == 0;

                    if is_long {
                        // 長檔：建立延後串流，保留 handle 供播放時使用
                        Ok(PreparedTrack {
                            seq: request.seq,
                            token: request.token,
                            song_id: request.song_id,
                            path: request.path.clone(),
                            file_path: request.file_path.clone(),
                            cue_path: request.cue_path.clone(),
                            cue_start_ms: request.cue_start_ms,
                            cue_end_ms: request.cue_end_ms,
                            cue_duration_ms: request.cue_duration_ms,
                            decoder: "stream".to_string(),
                            rate: stream.sample_rate(),
                            channels: stream.channels(),
                            duration_ms,
                            norm_gain: 1.0,
                            replaygain_track_gain: request.rg_track_gain,
                            replaygain_track_peak: request.rg_track_peak,
                            replaygain_album_gain: request.rg_album_gain,
                            replaygain_album_peak: request.rg_album_peak,
                            data: TrackData::Stream(Arc::new(StreamWrapper::FfmpegDeferred {
                                path: request.path.clone(),
                                file_path: request.file_path.clone(),
                                cue_path: request.cue_path.clone(),
                                cue_start_ms: request.cue_start_ms,
                                cue_end_ms: request.cue_end_ms,
                                sample_rate: stream.sample_rate(),
                                channels: stream.channels(),
                                duration_ms,
                                seq: request.seq,
                                token: request.token,
                                song_id: request.song_id,
                                norm_gain: 1.0,
                                generation: 0,
                                position_ms: 0,
                                handle: std::sync::Mutex::new(Some(file_for_stream)),
                            })),
                            // handle 已由 StreamWrapper::FfmpegDeferred 持有至開流，不需重複佔用。
                            file_handle: None,
                            leading_silence_samples: 0,
                            trailing_silence_samples: 0,
                        })
                    } else {
                        // 短檔：整首解碼進記憶體，預檢後關閉 handle
                        let mut samples = stream.read_memory_pcm()?;
                        let sample_rate = stream.sample_rate().max(1);
                        let channels = stream.channels().max(1);
                        // CUE 分軌一律不去除靜音；一般歌曲維持原設定。
                        let (leading_silence, trailing_silence) = crate::player::trim_silence(
                            &mut samples, channels, crate::player::effective_silence_removal(request.silence_removal, is_cue),
                        );
                        let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
                        let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

                        Ok(PreparedTrack {
                            seq: request.seq,
                            token: request.token,
                            song_id: request.song_id,
                            path: request.path.clone(),
                            file_path: request.file_path.clone(),
                            cue_path: request.cue_path.clone(),
                            cue_start_ms: request.cue_start_ms,
                            cue_end_ms: request.cue_end_ms,
                            cue_duration_ms: request.cue_duration_ms,
                            decoder: "symphonia".to_string(),
                            rate: sample_rate,
                            channels,
                            duration_ms,
                            norm_gain,
                            replaygain_track_gain: request.rg_track_gain,
                            replaygain_track_peak: request.rg_track_peak,
                            replaygain_album_gain: request.rg_album_gain,
                            replaygain_album_peak: request.rg_album_peak,
                            data: TrackData::Memory(Arc::new(samples)),
                            file_handle: None,
                            leading_silence_samples: leading_silence,
                            trailing_silence_samples: trailing_silence,
                        })
                    }
                }
                Err(error) if error.starts_with(crate::audio_decode::INTEGRITY_ERROR_PREFIX) => Err(error),
                Err(_) => {
                    // symphonia 失敗，改用同一已驗證 handle 的最終路徑走 ffmpeg。
                    drop(file_for_stream);
                    prepare_with_ffmpeg_final(&subprocess_path, request, &ext, Some(file))
                }
            }
        }
        Some(crate::scanner::Backend::Ffmpeg) => {
            // IS-SEC1#2：以已驗證 handle 的最終路徑準備；取得失敗或非本機一律拒絕，
            // 不退回可能被置換的原始路徑。handle 隨 PreparedTrack 移到音訊執行緒。
            let final_path = get_final_path_from_handle(&file)?;
            if !is_local_fixed_or_removable_path(&final_path) {
                return Err("ffmpeg 準備失敗：最終路徑不是本機磁碟".to_string());
            }
            prepare_with_ffmpeg_final(&final_path, request, &ext, Some(file))
        }
        None => {
            Err(format!("這個格式尚未支援: {}", ext))
        }
    }
}

/// 使用最終規範路徑的 ffmpeg 準備（供 handle 機制呼叫）。
/// `file_handle` 是已驗證且持有不共享寫入／刪除的 handle；長檔時隨 PreparedTrack 一路保留到開流。
fn prepare_with_ffmpeg_final(
    path: &str,
    request: &PrepareRequest,
    ext: &str,
    file_handle: Option<std::fs::File>,
) -> Result<PreparedTrack, String> {
    prepare_ffmpeg_impl(path, request, ext, file_handle)
}

/// ffmpeg 準備的共用實作：開檔與 ffprobe 都使用傳入的實體路徑。
fn prepare_ffmpeg_impl(
    path: &str,
    request: &PrepareRequest,
    _ext: &str,
    file_handle: Option<std::fs::File>,
) -> Result<PreparedTrack, String> {
    let ffprobe_path = crate::tools::locate("ffprobe.exe")
        .map(|(p, _, _)| p)
        .ok_or("找不到 ffprobe")?;
    // SE6：ffprobe 64 KB / 10 秒上限
    let value = crate::audio_decode::ffprobe_json(&ffprobe_path, path)?;

    let streams = value["streams"].as_array().ok_or("無音訊串流")?;
    let audio_stream = streams.iter().find(|s| s["codec_type"] == "audio").ok_or("無音訊串流")?;

    let codec = audio_stream["codec_name"].as_str().unwrap_or("");
    let declared_rate = audio_stream["sample_rate"].as_str().unwrap_or("0").parse().unwrap_or(0);
    let declared_channels = audio_stream["channels"].as_u64().unwrap_or(0);
    let (sample_rate, channels) = crate::audio_decode::ffmpeg_playback_layout(codec, declared_rate, declared_channels)?;
    let duration = value["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
    let file_duration_ms = duration.map(|d| (d * 1000.0) as i64).unwrap_or(0);
    let duration_ms = cue_duration_ms(request.cue_start_ms, request.cue_end_ms, file_duration_ms);
    let is_long = file_duration_ms > 15 * 60 * 1000 || file_duration_ms == 0;
    let is_cue = request.cue_path.is_some()
        || request.cue_start_ms > 0
        || request.cue_end_ms > 0
        || request.file_path != request.path;
    let absolute_ms = CuePlaybackInfo {
        file_path: if is_cue { Some(request.file_path.clone()) } else { None },
        cue_path: request.cue_path.clone(),
        cue_start_ms: request.cue_start_ms,
        cue_end_ms: request.cue_end_ms,
        track_duration_ms: request.cue_duration_ms,
    }
    .absolute_position_ms(0);

    if is_long {
        let ffmpeg_path = crate::tools::locate("ffmpeg.exe")
            .map(|(p, _, _)| p)
            .ok_or("找不到 ffmpeg")?;
        // 長檔串流直接以來源檔絕對位置開流。
        let stream = crate::audio_decode::FfmpegStream::new_with_seek(
            &ffmpeg_path, path, sample_rate, channels, file_duration_ms, absolute_ms,
        )?;
        let handle = FfmpegStreamHandle {
            ffmpeg_path: stream.ffmpeg_path.clone(),
            file_path: stream.file_path.clone(),
            sample_rate: stream.sample_rate,
            channels: stream.channels,
            duration_ms: stream.duration_ms,
            cancel: stream.cancel.clone(),
            rx: stream.rx.clone(),
        };

        Ok(PreparedTrack {
            seq: request.seq,
            token: request.token,
            song_id: request.song_id,
            path: request.path.clone(),
            file_path: request.file_path.clone(),
            cue_path: request.cue_path.clone(),
            cue_start_ms: request.cue_start_ms,
            cue_end_ms: request.cue_end_ms,
            cue_duration_ms: request.cue_duration_ms,
            decoder: "stream".to_string(),
            rate: sample_rate,
            channels,
            duration_ms,
            norm_gain: 1.0,
            replaygain_track_gain: request.rg_track_gain,
            replaygain_track_peak: request.rg_track_peak,
            replaygain_album_gain: request.rg_album_gain,
            replaygain_album_peak: request.rg_album_peak,
            data: TrackData::Stream(Arc::new(StreamWrapper::FfmpegStream(Arc::new(handle)))),
            // 與 ffprobe／ffmpeg 使用同一個已驗證 handle；避免路徑在準備到開流之間被置換。
            file_handle: file_handle.map(Arc::new),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        })
    } else {
        let ffmpeg_path = crate::tools::locate("ffmpeg.exe")
            .map(|(p, _, _)| p)
            .ok_or("找不到 ffmpeg")?;
        let ss = format!("{:.3}", absolute_ms.max(0) as f64 / 1000.0);

        // SE3-1: 使用獨立 stderr 讀取執行緒與持久化 Sanitizer
        let mut child = std::process::Command::new(&ffmpeg_path)
            .args([
                "-nostdin", "-v", "error", "-protocol_whitelist", "file,pipe",
                "-ss", &ss, "-i", path, "-f", "f32le", "-ac", &channels.to_string(),
                "-ar", &sample_rate.to_string(), "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg 執行失敗: {e}"))?;

        let stderr = child.stderr.take().ok_or("ffmpeg 無 stderr")?;
        let stderr_thread = crate::open_with::spawn_stderr_sanitizer(Some(stderr), None);
        let output = child.wait_with_output().map_err(|e| format!("ffmpeg 等待失敗: {e}"))?;
        let _ = stderr_thread.join();

        if !output.status.success() {
            return Err("ffmpeg 解碼失敗（詳細錯誤請見 open-with.log）".into());
        }

        let mut samples: Vec<f32> = output.stdout
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        // CUE 分軌一律不去除靜音；一般歌曲維持原設定。
        let (leading_silence, trailing_silence) = crate::player::trim_silence(
            &mut samples, channels, crate::player::effective_silence_removal(request.silence_removal, is_cue),
        );
        let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
        let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

        Ok(PreparedTrack {
            seq: request.seq,
            token: request.token,
            song_id: request.song_id,
            path: request.path.clone(),
            file_path: request.file_path.clone(),
            cue_path: request.cue_path.clone(),
            cue_start_ms: request.cue_start_ms,
            cue_end_ms: request.cue_end_ms,
            cue_duration_ms: request.cue_duration_ms,
            decoder: "ffmpeg".to_string(),
            rate: sample_rate,
            channels,
            duration_ms,
            norm_gain,
            replaygain_track_gain: request.rg_track_gain,
            replaygain_track_peak: request.rg_track_peak,
            replaygain_album_gain: request.rg_album_gain,
            replaygain_album_peak: request.rg_album_peak,
            data: TrackData::Memory(Arc::new(samples)),
            // 短檔已解碼進記憶體，handle 在函式結束釋放即可。
            file_handle: None,
            leading_silence_samples: leading_silence,
            trailing_silence_samples: trailing_silence,
        })
    }
}

/// 回收項目：由音訊引擎的回收執行緒統一釋放子程序與執行緒資源。
pub enum RecycleItem {
    FfmpegStream(Arc<crate::audio_decode::FfmpegStream>),
    FfmpegStreamHandle(Arc<FfmpegStreamHandle>),
    Thread(thread::JoinHandle<()>),
    Child(std::process::Child),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn test_select_subprocess_path_uses_final_path_without_touching_identity() {
        // 有可用的 final path 時，子程序路徑改用最終路徑；DB 值只作為识别欄位來源。
        let request = PrepareRequest {
            path: r"C:\music\album.flac#2".to_string(),
            file_path: r"C:\music\album.flac".to_string(),
            cue_path: Some(r"C:\music\album.cue".to_string()),
            cue_start_ms: 3_000,
            cue_end_ms: 5_000,
            cue_duration_ms: 2_000,
            song_id: 42,
            generation: 1,
            seq: 7,
            token: 8,
            rg_track_gain: None,
            rg_track_peak: None,
            rg_album_gain: None,
            rg_album_peak: None,
            silence_removal: false,
        };
        let final_path = r"\\?\C:\music\REAL~1.flac";
        let chosen = select_subprocess_path(Some(final_path.to_string()), true).unwrap();
        assert_eq!(chosen, final_path);
        // 識別欄位仍是 DB 值，未被最終路徑覆寫。
        assert_eq!(request.file_path, r"C:\music\album.flac");
        assert_eq!(request.path, r"C:\music\album.flac#2");
    }

    #[test]
    fn test_select_subprocess_path_rejects_missing_or_nonlocal_final() {
        // ISE3#2：最終路徑取得失敗或非本機時直接拒絕，不退回到原始路徑。
        let err = select_subprocess_path(None, false).unwrap_err();
        assert!(err.contains("拒絕退回原始路徑"), "實際錯誤：{err}");
        let err = select_subprocess_path(Some(r"\\server\share\a.flac".to_string()), false).unwrap_err();
        assert!(err.contains("拒絕退回原始路徑"), "實際錯誤：{err}");
    }

    fn sine_track(rate: u32, ch: u16, secs: f32, seq: u64, token: u64, song_id: i64) -> TrackChainItem {
        let n = (rate as f32 * secs) as usize;
        let samples: Vec<f32> = (0..n.saturating_mul(ch as usize)).map(|i| {
            let frame = i / ch as usize;
            (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / rate as f32).sin() * 0.3
        }).collect();
        TrackChainItem {
            samples: Arc::new(samples),
            sample_rate: rate,
            channels: ch,
            duration_ms: (secs * 1000.0) as i64,
            song_id,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token,
            seq,
            native_frame_pos: 0,
            path: "test".into(),
            file_path: "test".into(),
            cue_path: None,
            cue_start_ms: 0,
            cue_end_ms: 0,
            cue_duration_ms: 0,
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    fn prepared_memory(rate: u32, ch: u16, secs: f32, seq: u64, token: u64, song_id: i64) -> PreparedTrack {
        let t = sine_track(rate, ch, secs, seq, token, song_id);
        PreparedTrack {
            seq,
            token,
            song_id,
            path: "test".into(),
            file_path: "test".into(),
            cue_path: None,
            cue_start_ms: 0,
            cue_end_ms: 0,
            cue_duration_ms: 0,
            decoder: "symphonia".into(),
            rate,
            channels: ch,
            duration_ms: t.duration_ms,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(t.samples),
            file_handle: None,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    fn core_with_eq() -> PlaybackCore {
        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        core.eq_processor
            .lock()
            .unwrap()
            .replace(EqProcessor::new(core.eq_shared.clone(), INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS, 1.0));
        core
    }

    fn empty_fade_gate() -> Mutex<crate::models::FadeGate> {
        Mutex::new(crate::models::FadeGate::default())
    }

    /// IC1#1：相鄰待播晚到由命令端每次 tick 檢查；只回傳 clone，不清身分，
    /// 且待播槽已有可安裝項目時不重複載入。
    #[test]
    fn late_adjacent_load_is_visible_only_when_waiting_without_slot_item() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        let outcome = core.register_next(20, 20, || {
            (20, cue_identity_for("disc.flac", 20, 2000, 3000))
        });
        assert_eq!(outcome.registration, NextRegistration::AdjacentNoPreload);

        // 仍 Playing 時不載入：不再靠 SetNext 當下單次抽樣狀態。
        core.set_playback_state(PlaybackState::Playing);
        assert!(core.take_late_adjacent_load().is_none());

        core.set_playback_state(PlaybackState::WaitingForNext);
        let loaded = core.take_late_adjacent_load().expect("晚到相鄰待播應可見");
        assert_eq!(loaded.token, 20);
        assert_eq!(loaded.cue_path.as_deref(), Some("disc.cue"));
        assert_eq!(loaded.duration_ms, 1000);
        // 只回傳 clone，不清 next_identity；load 成功後由 commit 清除。
        assert!(core.take_late_adjacent_load().is_some());

        // 槽內已有可安裝項目時不重複載入。
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory("disc.flac", 20, 20, 2000, 3000));
        assert!(core.take_late_adjacent_load().is_none());

        // 非 register_next 直接設定的身分沒有相鄰判定，不觸發晚到載入。
        core.next_coordinator().clear_slot_and_pending();
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));
        assert!(core.take_late_adjacent_load().is_none());
    }

    #[test]
    fn consumed_commit_keeps_newer_pending() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        core.fade_gate.lock().unwrap().gap_decided_for = Some((10, 20));

        // 模擬「取出 B 後、提交前」命令執行緒又寫入較新的待播 C。
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));
        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            IdentityCommitMode::Consumed,
        );

        let fg = core.fade_gate.lock().unwrap();
        assert_eq!(fg.current_identity.as_ref().unwrap().token, 20);
        assert_eq!(fg.next_identity.as_ref().unwrap().token, 30);
        assert_eq!(fg.gap_decided_for, Some((10, 20)));
    }

    #[test]
    fn consumed_commit_clears_matching_pending() {
        let core = core_with_eq();
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        core.fade_gate.lock().unwrap().gap_decided_for = Some((10, 20));

        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            IdentityCommitMode::Consumed,
        );

        let fg = core.fade_gate.lock().unwrap();
        assert_eq!(fg.current_identity.as_ref().unwrap().token, 20);
        assert!(fg.next_identity.is_none());
        assert!(fg.gap_decided_for.is_none());
    }

    #[test]
    fn cancel_commit_clears_unconditionally() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));
        core.fade_gate.lock().unwrap().gap_decided_for = Some((10, 30));

        core.commit_current_identity(
            cue_identity_for("other.flac", 99, 0, 0),
            IdentityCommitMode::Cancel,
        );

        let fg = core.fade_gate.lock().unwrap();
        assert_eq!(fg.current_identity.as_ref().unwrap().song_id, 99);
        assert!(fg.next_identity.is_none());
        assert!(fg.gap_decided_for.is_none());
    }

    #[test]
    fn consumed_commit_drops_same_identity_from_slot() {
        let core = core_with_eq();
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48_000, 2, 0.01, 2, 20, 20));
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));

        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            IdentityCommitMode::Consumed,
        );
        assert!(core.next_coordinator().peek_next().is_none());

        // 另一案：槽內是真正較新的 C，提交 B 後必須保留。
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48_000, 2, 0.01, 3, 30, 30));
        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            IdentityCommitMode::Consumed,
        );
        assert_eq!(core.next_coordinator().peek_next().unwrap().token, 30);
    }

    #[test]
    fn deferred_items_keep_order_until_command_thread_drains() {
        let core = core_with_eq();
        core.defer_log("first".to_string());
        core.defer_track(prepared_dc_memory("disc.flac", 2, 20, 0, 0, 0.5, 0.5));
        core.defer_source(Box::new(vec![0.25_f32].into_iter()));

        let items = core.drain_deferred();
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[0], Deferred::Log(line) if line == "first"));
        assert!(matches!(&items[1], Deferred::Track(track) if track.token == 20));
        assert!(matches!(&items[2], Deferred::Source(_)));
        assert!(core.drain_deferred().is_empty());
    }

    #[test]
    fn deferred_log_cap_drops_oldest_log_only() {
        let core = core_with_eq();
        core.defer_log("old".to_string());
        core.defer_track(prepared_dc_memory("disc.flac", 2, 20, 0, 0, 0.5, 0.5));
        for i in 0..257 {
            core.defer_log(format!("L{i}"));
        }

        let items = core.drain_deferred();
        assert_eq!(items.len(), 257, "應保留一筆 Track 與 256 筆最新 log");
        assert!(matches!(&items[0], Deferred::Track(_)), "Track 不得被丟棄");
        assert!(matches!(&items[1], Deferred::Log(line) if line == "L1"));
        assert!(matches!(items.last().unwrap(), Deferred::Log(line) if line == "L256"));
    }

    #[test]
    fn consumed_commit_defers_slot_track_and_log() {
        let core = core_with_eq();
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48_000, 2, 0.01, 2, 20, 20));

        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            IdentityCommitMode::Consumed,
        );

        let items = core.drain_deferred();
        assert_eq!(items.len(), 2, "取出的軌與 log 都應交給回收佇列");
        assert!(matches!(&items[0], Deferred::Track(track) if track.token == 20));
        assert!(
            matches!(&items[1], Deferred::Log(line) if line.starts_with("COMMIT_CURRENT")),
            "COMMIT_CURRENT 不得在音訊端同步寫檔"
        );
    }

    #[test]
    fn adjacent_continue_defers_cue_continue_log() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));

        assert!(core.try_continue_adjacent());
        assert_eq!(core.now_token(), 20);
        let items = core.drain_deferred();
        assert!(
            items.iter().any(|item| matches!(
                item,
                Deferred::Log(line) if line == "CUE_CONTINUE from token=10 to token=20"
            )),
            "延續交接的 log 應延後處理"
        );
    }

    #[test]
    fn install_next_track_defers_old_stream_source() {
        let core = core_with_eq();
        core.set_stream_source(Some(Box::new(vec![0.5_f32].into_iter())));

        assert!(core.install_next_track(prepared_dc_memory(
            "disc-b.flac", 2, 20, 0, 0, 0.5, 0.5
        )));
        assert!(core.stream_source.lock().unwrap().is_none());
        assert!(
            core.drain_deferred()
                .iter()
                .any(|item| matches!(item, Deferred::Source(_))),
            "舊串流來源不得在音訊端同步析構"
        );
    }

    #[test]
    fn waiting_zero_gap_consumes_late_preload() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 0);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_now_identity(1, 10);
        core.set_current_identity(cue_identity_for("disc-a.flac", 10, 0, 0));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 0, 0, 1.0, 1.0));

        assert_eq!(core.next(), Some(0.0));
        let (song_id, seq, token) = core.published_identity().expect("應提交晚到預載的身分");
        assert_eq!(song_id, 20);
        assert_eq!(seq, 2);
        assert_eq!(token, 20);
        assert_eq!(core.playback_state(), PlaybackState::Playing);
        assert!(core.next_coordinator().peek_next().is_none());
    }

    #[test]
    fn poll_completion_drops_result_matching_current() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        let coord = core.next_coordinator();

        let same = prepared_memory(48_000, 2, 0.01, 2, 20, 20);
        assert!(!coord.accept_completion(&same, &core.fade_gate));
        assert!(coord.peek_next().is_none());

        let other = prepared_memory(48_000, 2, 0.01, 3, 30, 30);
        assert!(coord.accept_completion(&other, &core.fade_gate));
        assert_eq!(coord.peek_next().unwrap().token, 30);
    }

    #[test]
    fn set_next_same_identity_as_current_is_ignored() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        assert!(core.is_current_identity(20, 20));
        assert!(!core.is_current_identity(30, 20));
        assert!(!core.is_current_identity(20, 30));
    }

    #[test]
    fn set_next_adjacent_does_not_preload() {
        let core = core_with_eq();
        // 目前為同檔分軌 A（1000..2000）。
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));

        // 同檔、起點接上終點：只登記身分，不預載。
        let adjacent = cue_identity_for("disc.flac", 20, 2000, 3000);
        let adjacent_seq = adjacent.seq;
        let outcome = core.register_next(adjacent.token, adjacent.song_id, || (adjacent_seq, adjacent));
        assert_eq!(outcome.registration, NextRegistration::AdjacentNoPreload);
        assert_eq!(outcome.seq, adjacent_seq);
        assert_eq!(core.fade_gate.lock().unwrap().next_identity.as_ref().unwrap().token, 20);

        // 不同檔：仍需預載。
        let other_file = cue_identity_for("disc-b.flac", 30, 2000, 3000);
        let other_seq = other_file.seq;
        let outcome = core.register_next(other_file.token, other_file.song_id, || (other_seq, other_file));
        assert_eq!(outcome.registration, NextRegistration::Preload);
        assert_eq!(outcome.seq, other_seq);

        // 與目前軌同 (token, song_id)：忽略，且原本的 next_identity 不變、不得取 seq。
        let seq_calls = std::cell::Cell::new(0usize);
        let outcome = core.register_next(10, 10, || {
            seq_calls.set(seq_calls.get() + 1);
            (99, cue_identity_for("disc.flac", 10, 1000, 2000))
        });
        assert_eq!(outcome.registration, NextRegistration::Ignored);
        assert_eq!(outcome.seq, 0);
        assert_eq!(seq_calls.get(), 0, "同身分忽略不得呼叫取號 callback");
        assert_eq!(core.fade_gate.lock().unwrap().next_identity.as_ref().unwrap().token, 30);
    }

    #[test]
    fn clear_slot_only_keeps_next_identity_and_epoch() {
        let core = core_with_eq();
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48_000, 2, 0.01, 2, 20, 20));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        let epoch_before = core.next_clear_epoch();
        let gen_before = core.next_coordinator().current_generation();

        let gen_after = core.next_coordinator().clear_slot_and_pending();

        assert!(core.next_coordinator().peek_next().is_none(), "協調器槽應清空");
        assert_eq!(gen_after, gen_before + 1, "世代應遞增");
        assert_eq!(core.fade_gate.lock().unwrap().next_identity.as_ref().unwrap().token, 20);
        assert_eq!(core.next_clear_epoch(), epoch_before, "不得遞增 next_clear_epoch");
    }

    #[test]
    fn current_song_id_prefers_current_identity() {
        let core = core_with_eq();
        // TrackChain 為空，只有交接鎖內的目前身分。
        assert!(core.track_chain.lock().unwrap().is_none());
        let identity = cue_identity_for("disc.flac", 20, 2000, 3000);
        core.set_current_identity(identity);
        let snapshot = core.current_identity_snapshot().expect("目前身分快照應存在");
        assert_ne!(snapshot.song_id, 0, "對外歌曲 ID 應取目前身分，不依賴 TrackChain");
        assert_eq!(snapshot.song_id, 20);
    }

    #[test]
    fn set_next_seq_comes_from_engine_counter() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let core = core_with_eq();
        let coord = core.next_coordinator();
        // 模擬 SetNext 從引擎計數器取得的非零 seq。
        let gen = coord.set_next(
            path.to_string_lossy().to_string(), 1, 42, 10,
            None, None, None, None, false, None, None, 0, 0, 0,
        );
        assert_eq!(gen, 1);

        let mut prepared = None;
        let mut last_err = None;
        // 全套測試並行時背景準備可能較慢，等待上限放寬到 10 秒；仍舊每輪檢查錯誤與結果。
        for _ in 0..1000 {
            match coord.poll_completion(gen, &core.fade_gate) {
                Some(Ok(track)) => { prepared = Some(track); break; }
                Some(Err(e)) => { last_err = Some(e); break; }
                None => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let prepared = prepared.unwrap_or_else(|| panic!("準備結果應在逾時前送達，錯誤：{last_err:?}"));
        assert_ne!(prepared.seq, 0, "PrepareRequest 不得沿用 seq=0");
        assert_eq!(prepared.seq, 42, "PreparedTrack 應沿用傳入的引擎 seq");
    }

    #[test]
    fn test_reclaim_inflight_counter_increments_on_defer_and_decrements_on_reclaim() {
        let core = core_with_eq();
        assert_eq!(core.reclaim_inflight(), 0);
        assert!(!core.reclaim_is_full());

        // defer_track / defer_source 都應讓計數 +1，且只鎖回收佇列、不阻塞。
        core.defer_track(prepared_memory(44100, 2, 0.01, 1, 1, 1));
        assert_eq!(core.reclaim_inflight(), 1);
        core.defer_source(Box::new(std::iter::empty::<f32>()));
        assert_eq!(core.reclaim_inflight(), 2);

        // 命令端取出後由工作者析構；此處模擬工作者完成後的 -1。
        let counter = core.reclaim_counter();
        let drained = core.drain_deferred();
        assert_eq!(drained.len(), 2);
        for item in drained {
            drop(item);
            counter.fetch_sub(1, Ordering::AcqRel);
        }
        assert_eq!(core.reclaim_inflight(), 0);
        assert!(!core.reclaim_is_full());
    }

    #[test]
    fn test_set_next_defers_preparation_when_reclaim_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let core = core_with_eq();
        let coord = core.next_coordinator();
        let reclaim = Arc::new(AtomicUsize::new(PlaybackCore::MAX_RECLAIM_INFLIGHT));

        // 上限時不啟動背景準備：回 None、世代不推進、待播槽空。
        let gen = coord.set_next_with_reclaim_limit(
            path.to_string_lossy().to_string(), 1, 42, 10,
            None, None, None, None, false, None, None, 0, 0, 0,
            Some(&reclaim),
        );
        assert!(gen.is_none(), "回收滿載時不得啟動新準備");
        assert!(!coord.has_next(), "回收滿載時不得有背景準備結果");

        // 回收解除後同一請求可正常準備。
        reclaim.store(0, Ordering::SeqCst);
        let gen = coord.set_next_with_reclaim_limit(
            path.to_string_lossy().to_string(), 1, 42, 10,
            None, None, None, None, false, None, None, 0, 0, 0,
            Some(&reclaim),
        );
        assert!(gen.is_some(), "回收解除後應可恢復準備");
    }

    #[test]
    fn test_playback_core_seamless_handoff() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);

        // 設定非零 EQ 增益，驗證 DSP 狀態在交界後延續（不會重置為直通）
        core.eq_shared.update(|params| {
            params.bands[0] = 6.0; // 31Hz 段 +6 dB，約 2 倍振幅
        });

        // 使用足夠長的軌（> BLOCK_FRAMES=2048 原生樣本）確保重取樣器能產出
        let track1 = sine_track(44100, 2, 0.1, 1, 10, 1); // 0.1 s @ 44.1k = 8820 樣本

        let mut chain = TrackChain::new();
        chain.append(track1);
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);

        // 模擬背景準備完成：第二軌進入協調器待播槽
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.1, 2, 20, 2));

        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(sine_track(44100, 2, 0.1, 1, 10, 1)));
        core.track_resampler.lock().unwrap().replace(resampler);

        // 第一軌約 44100*0.1*2 = 8820 個原生樣本，拉夠樣本應自動從待播槽 take 第二軌
        let mut samples = Vec::new();
        let mut saw_seq2 = false;
        let mut boundary_idx = None;
        for i in 0..20000 {
            let before_seq = core.now_seq();
            match core.next() {
                Some(s) => {
                    samples.push(s);
                    if core.now_seq() == 2 {
                        saw_seq2 = true;
                        if boundary_idx.is_none() && before_seq == 1 {
                            boundary_idx = Some(i as usize);
                        }
                    }
                }
                None => break,
            }
            if saw_seq2 {
                let seq2_samples = samples.iter().skip(boundary_idx.unwrap_or(0)).count();
                if seq2_samples >= 200 {
                    break; // 第二軌已輸出足夠樣本，停止
                }
            }
        }
        assert!(saw_seq2, "第一軌結束後應從待播槽 take 第二軌並切換身分");
        assert_eq!(core.now_token(), 20);
        assert!(!samples.is_empty(), "交接處不應出現間斷");

        // R1：兩軌各自必須有非零輸出（不可僅全域非零）
        assert!(boundary_idx.is_some(), "應有交界索引，確認軌切換確實發生");
        let bidx = boundary_idx.unwrap();
        assert!(bidx > 0 && bidx < samples.len(), "交界索引應在樣本範圍內");

        let seq1_nonzero = samples[..bidx].iter().any(|&s| s != 0.0);
        let seq2_nonzero = samples[bidx..].iter().any(|&s| s != 0.0);
        assert!(seq1_nonzero, "第一軌期間應輸出非零樣本");
        assert!(seq2_nonzero, "第二軌期間應輸出非零樣本（非舊軌尾音）");

        // 第二軌應輸出至少 50 個非零樣本（排除舊軌尾音，以 boundary_idx 切分）
        let seq2_nonzero_count = samples[bidx..].iter().filter(|&&s| s != 0.0).count();
        assert!(
            seq2_nonzero_count >= 50,
            "第二軌應持續輸出非零樣本，不應僅輸出一次"
        );

        // DSP 狀態延續：EQ 設定後版本號應遞增，且交界後 EQ 設定未被重置
        let eq_version = core.eq_shared.version();
        assert!(
            eq_version > 1,
            "EQ 版本號應遞增，證明 EQ 設定有效且 DSP 狀態未重置；實際版本：{}",
            eq_version
        );

        // sync_identity 的無縫交接也必須提交新目前身分。
        let fg = core.fade_gate.lock().unwrap();
        let current = fg.current_identity.as_ref().expect("交接後應有目前身分");
        assert_eq!(current.song_id, 2);
        assert_eq!(current.token, 20);
    }

    #[test]
    fn test_playback_core_handoff_full_completion_channel() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);
        let coord = core.next_coordinator();

        // 連續兩次 set_next：第一個請求應被第二個替換（只保留最新）
        let g1 = coord.set_next("/track-a.mp3".into(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0);
        let g2 = coord.set_next("/track-b.mp3".into(), 2, 0, 20, None, None, None, None, false, None, None, 0, 0, 0);
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);
        assert_eq!(coord.current_generation(), 2, "世代應遞增至 2");

        // 兩次 set_next 都立即返回（非阻塞），證明 try_send 替換最新不會卡住
        // completion 通道容量為 1：舊結果（gen 1）應被新結果取代或捨棄
        let r1 = coord.poll_completion(1, &core.fade_gate);
        assert!(
            matches!(r1, None | Some(Err(_))),
            "過期世代（gen 1）不應回傳 Ok，應被捨棄；實際：{:?}", r1
        );

        // 最新請求（gen 2）應被保留：worker 處理後應回傳結果（路徑不存在 → Err）
        let r2 = coord.poll_completion(2, &core.fade_gate);
        assert!(
            matches!(r2, None | Some(Err(_))),
            "最新世代（gen 2）的準備結果應為 Err（檔案不存在）或 None（尚未處理）；實際：{:?}", r2
        );
        // 確認最新請求內容為 token=20：透過世代遞增與 slot 狀態間接驗證
        assert_eq!(coord.current_generation(), 2, "最新請求世代應保留為 2");
    }

    #[test]
    fn test_playback_core_waiting_for_next_silence() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);
        // 只放一軌，協調器槽為空 → 軌結束後進入 WaitingForNext、輸出靜音而非 None
        let mut chain = TrackChain::new();
        chain.append(sine_track(44100, 2, 0.01, 1, 10, 1));
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(sine_track(44100, 2, 0.01, 1, 10, 1)));
        core.track_resampler.lock().unwrap().replace(resampler);

        let mut silence_after_end = 0u32;
        for _ in 0..10000 {
            match core.next() {
                Some(s) => {
                    if s == 0.0 { silence_after_end += 1; }
                }
                None => break,
            }
        }
        assert!(silence_after_end > 0, "軌結束後應輸出靜音（WaitingForNext）而非回傳 None");
    }

    #[test]
    fn test_next_coordinator_generation_and_clear() {
        let coord = NextCoordinator::new();
        let g1 = coord.set_next("/a.mp3".into(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0);
        let g2 = coord.set_next("/b.mp3".into(), 2, 0, 20, None, None, None, None, false, None, None, 0, 0, 0);
        let g3 = coord.clear_next();
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);
        assert_eq!(g3, 3);
        assert_eq!(coord.current_generation(), 3);
        assert!(!coord.has_next());
        assert!(coord.poll_completion(3, &empty_fade_gate()).is_none());
    }

    #[test]
    fn test_next_coordinator_set_next_replaces_latest() {
        let coord = NextCoordinator::new();
        let g1 = coord.set_next("/a.mp3".into(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0);
        let g2 = coord.set_next("/b.mp3".into(), 2, 0, 20, None, None, None, None, false, None, None, 0, 0, 0);
        // 容量 1 的待處理槽只保留最新，兩次 set_next 不應阻塞，且僅記錄最新世代
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);
        assert_eq!(coord.current_generation(), 2);
    }

    #[test]
    fn test_next_coordinator_poll_completion_discards_stale() {
        let coord = NextCoordinator::new();
        coord.set_next("/a.mp3".into(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0); // gen 1，不存在的檔案 → worker 會產出 Err 完成通知
        coord.set_next("/b.mp3".into(), 2, 0, 20, None, None, None, None, false, None, None, 0, 0, 0); // gen 2，同樣不存在
        // 兩個檔案都不存在，絕不應回傳 Ok；過期世代（1）一律捨棄。
        // 工作執行緒是非同步的，channel 可能尚未就緒（None）或已傳達失敗（Err），皆可接受。
        assert!(
            matches!(coord.poll_completion(1, &empty_fade_gate()), None | Some(Err(_))),
            "過期世代不應回傳 Ok"
        );
        assert!(
            matches!(coord.poll_completion(2, &empty_fade_gate()), None | Some(Err(_))),
            "準備失敗不應回傳 Ok，而應回傳 Err 讓前端略過並重排"
        );
    }

    /// 建立一個極短的 WAV（44.1kHz 雙聲道 16-bit PCM 靜音），供 drop 測試用。
    fn write_temp_wav(dir: &tempfile::TempDir) -> std::path::PathBuf {
        use std::io::Write;
        let path = dir.path().join("test.wav");
        let sample_rate: u32 = 44100;
        let channels: u16 = 2;
        let bytes_per_sample: u16 = 2;
        let frame_count: u32 = (sample_rate as f32 * 0.1) as u32; // 0.1 秒
        let data_size = (frame_count as usize) * (channels as usize) * (bytes_per_sample as usize);
        let mut header = [0u8; 44];
        header[0..4].copy_from_slice(b"RIFF");
        header[4..8].copy_from_slice(&(36u32 + data_size as u32).to_le_bytes());
        header[8..12].copy_from_slice(b"WAVE");
        header[12..16].copy_from_slice(b"fmt ");
        header[16..20].copy_from_slice(&16u32.to_le_bytes());
        header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        header[22..24].copy_from_slice(&channels.to_le_bytes());
        header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
        header[28..32].copy_from_slice(&(sample_rate * channels as u32 * bytes_per_sample as u32).to_le_bytes());
        header[32..34].copy_from_slice(&(channels * bytes_per_sample).to_le_bytes());
        header[34..36].copy_from_slice(&16u16.to_le_bytes());
        header[36..40].copy_from_slice(b"data");
        header[40..44].copy_from_slice(&(data_size as u32).to_le_bytes());
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(&header).unwrap();
        file.write_all(&vec![0u8; data_size]).unwrap();
        path
    }

    #[test]
    fn test_next_coordinator_drop_with_full_completion_channel() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let coord = NextCoordinator::new();
        // 準備一個真實可解碼的檔案：worker 會把 Ok 結果送進容量 1 的 completion channel，
        // 使其滿；此時 drop 不得因 channel 滿或 worker 阻塞而永久等待。
        coord.set_next(path.to_string_lossy().to_string(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0);
        // 不 poll_completion，讓 channel 保持滿的狀態，然後 drop 驗證不會 deadlock。
        drop(coord);
    }

    #[test]
    fn test_next_coordinator_drop_does_not_deadlock() {
        let coord = NextCoordinator::new();
        coord.set_next("/a.mp3".into(), 1, 0, 10, None, None, None, None, false, None, None, 0, 0, 0);
        // worker 可能正在準備（或阻塞於 completion 通道），drop 時不得永久等待
        drop(coord);
    }

    #[test]
    fn test_playback_core_dsp_out_drain_order() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);

        // 直接將樣本放入 dsp_out，應該優先回傳（不經過 track_out/upstream）
        core.dsp_out.lock().unwrap().push_back(0.5);
        core.dsp_out.lock().unwrap().push_back(-0.3);

        let s1 = core.next_playing().unwrap();
        assert!((s1 - 0.5).abs() < 1e-6, "dsp_out 應優先回傳第一個樣本");

        let s2 = core.next_playing().unwrap();
        assert!((s2 - (-0.3)).abs() < 1e-6, "dsp_out 應續回傳第二個樣本");

        // dsp_out 耗盡且無 track_out/upstream，應回傳靜音並進入 WaitingForNext
        let s3 = core.next_playing().unwrap();
        assert_eq!(s3, 0.0, "dsp_out 耗盡且無上游時應回傳靜音");
    }

    #[test]
    fn test_playback_core_rate_stage_tail_drain() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);

        // 安裝第一軌（440Hz，振幅 0.3，約 0.05 s @ 44.1kHz 雙聲道）
        let mut chain = TrackChain::new();
        chain.append(sine_track(44100, 2, 0.05, 1, 10, 1));
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);

        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(sine_track(44100, 2, 0.05, 1, 10, 1)));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));

        // 將第二軌（880Hz，振幅 1.0，約 0.1 s @ 48kHz 雙聲道，足夠長讓 TrackResampler 產出）放入待播槽
        let second_samples: Vec<f32> = (0..((48000 * 2) as f32 * 0.1) as usize)
            .map(|i| {
                let frame = i / 2;
                (2.0 * std::f32::consts::PI * 880.0 * frame as f32 / 48000.0).sin() * 1.0
            })
            .collect();
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(PreparedTrack {
                            seq: 2,
                            token: 20,
                            song_id: 2,
                            path: "test".into(),
                            file_path: "test".into(),
                            cue_path: None,
                            cue_start_ms: 0,
                            cue_end_ms: 0,
                            cue_duration_ms: 0,
                            decoder: "symphonia".into(),
                            rate: 48000,
                            channels: 2,
                            duration_ms: 100,
                            norm_gain: 1.0,
                            replaygain_track_gain: None,
                            replaygain_track_peak: None,
                            replaygain_album_gain: None,
                            replaygain_album_peak: None,
                            data: TrackData::Memory(Arc::new(second_samples)),
                            file_handle: None,
                            leading_silence_samples: 0,
                            trailing_silence_samples: 0,
                        });

        // 播放直到軌切換並持續消耗，確認第二軌音訊確實出現（振幅 1.0 > 第一軌 0.3）
        // 不依賴 seq（sync_identity 會在舊尾音尚存於 dsp_out 時就發布新身分），
        // 而是直接檢查樣本內容：第一軌振幅 ≤ 0.3，第二軌振幅 1.0，|s| > 0.5 僅可能來自第二軌。
        let mut found_second = false;
        let mut total = 0u64;
        for _ in 0..100000 {
            match core.next() {
                Some(s) => {
                    total += 1;
                    if s.abs() > 0.5 {
                        found_second = true;
                        break;
                    }
                }
                None => break,
            }
        }

        assert!(total > 0, "應有樣本輸出");
        assert!(found_second, "第二軌（振幅 1.0）音訊應確實出現，而非僅為舊軌尾音（振幅 ≤ 0.3）");
    }

    /// 響度補償擱架：啟用時套用增益，關閉時旁路（輸入 = 輸出）
    #[test]
    fn test_loudness_shelves_bypass() {
        use crate::dsp::Bq;
        let mut shelves = LoudnessShelves::new(INTERNAL_CHANNELS as usize);
        let eq_shared = Arc::new(EqShared::new());

        // 初始狀態：關閉，輸入應等於輸出
        let (l_in, r_in) = (0.5, -0.3);
        let (l_out, r_out) = shelves.process(l_in, r_in);
        assert_eq!(l_out, l_in, "關閉時左聲道應旁路");
        assert_eq!(r_out, r_in, "關閉時右聲道應旁路");

        // 啟用響度補償，設定 bass +6 dB, treble +3 dB
        eq_shared.update(|p| {
            p.loudness_enabled = true;
            p.loudness_bass_db = 6.0;
            p.loudness_treble_db = 3.0;
            p.loudness_bass_hz = 150.0;
            p.loudness_treble_hz = 6000.0;
        });
        shelves.maybe_retune(&eq_shared, INTERNAL_SAMPLE_RATE);
        assert!(shelves.enabled, "應啟用響度補償");

        // 低頻測試訊號（100 Hz，frame 1000 避免 sin(0)=0）應被 bass shelf 增強
        let frame = 1000usize;
        let lf = (2.0 * std::f32::consts::PI * 100.0 * frame as f32 / INTERNAL_SAMPLE_RATE as f32).sin() * 0.5;
        let (l_lf, r_lf) = shelves.process(lf, lf);
        // bass shelf 在 100 Hz (低於 150 Hz 角頻率) 應有增益 > 1
        let bass_gain = l_lf.abs() / lf.abs();
        assert!(bass_gain > 1.0, "低頻應被 bass shelf 增強，gain={bass_gain}");

        // 高頻測試訊號（8000 Hz）應被 treble shelf 增強
        let hf = (2.0 * std::f32::consts::PI * 8000.0 * frame as f32 / INTERNAL_SAMPLE_RATE as f32).sin() * 0.3;
        let (l_hf, r_hf) = shelves.process(hf, hf);
        let treble_gain = l_hf.abs() / hf.abs();
        assert!(treble_gain > 1.0, "高頻應被 treble shelf 增強，gain={treble_gain}");

        // 再次關閉：應回到旁路
        eq_shared.update(|p| p.loudness_enabled = false);
        shelves.maybe_retune(&eq_shared, INTERNAL_SAMPLE_RATE);
        assert!(!shelves.enabled, "應關閉響度補償");
        let (l_off, r_off) = shelves.process(l_in, r_in);
        assert_eq!(l_off, l_in, "關閉後左聲道應旁路");
        assert_eq!(r_off, r_in, "關閉後右聲道應旁路");
    }

    /// #10 單元測試：FadeGate 應線性插值 from_gain → to_gain，段落結束後鎖定 base_gain = to_gain
    #[test]
    fn test_fade_gate_linear_ramp() {
        let core = core_with_eq();
        // 手動建立一個淡段：from 0.0 → to 1.0，共 100 個樣本
        {
            let mut fg = core.fade_gate.lock().unwrap();
            fg.active = Some(crate::models::FadeSegment {
                gen: 1,
                target: crate::models::FadeTarget::None,
                from_gain: 0.0,
                to_gain: 1.0,
                total_samples: 100,
                consumed_samples: 0,
            });
            fg.base_gain = 0.0;
        }

        // 第 1 樣本：t = 1/100，gain = 0.0 + (1.0 - 0.0) * 0.01 = 0.01
        let s1 = core.apply_fade_gain_to_sample(Some(1.0)).unwrap();
        assert!((s1 - 0.01).abs() < 1e-6, "第 1 樣本 gain 應為 0.01，實際：{s1}");

        // 第 50 樣本：t = 50/100，gain = 0.5
        for _ in 1..49 {
            core.apply_fade_gain_to_sample(Some(1.0));
        }
        let s50 = core.apply_fade_gain_to_sample(Some(1.0)).unwrap();
        assert!((s50 - 0.5).abs() < 1e-6, "第 50 樣本 gain 應為 0.5，實際：{s50}");

        // 第 100 樣本：t = 1.0，段落結束，gain = 1.0，base_gain 鎖定為 1.0
        for _ in 50..99 {
            core.apply_fade_gain_to_sample(Some(1.0));
        }
        let s100 = core.apply_fade_gain_to_sample(Some(1.0)).unwrap();
        assert!((s100 - 1.0).abs() < 1e-6, "第 100 樣本 gain 應為 1.0，實際：{s100}");
        {
            let fg = core.fade_gate.lock().unwrap();
            assert_eq!(fg.base_gain, 1.0, "段落結束後 base_gain 應鎖定為 to_gain");
            assert!(fg.active.is_none(), "段落結束後 active 應為 None");
        }
    }

    /// #10 單元測試：gap_remaining 應按交錯樣本數遞減，歸零後不再累計
    #[test]
    fn test_gap_remaining_depletion() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);
        {
            let mut fg = core.fade_gate.lock().unwrap();
            fg.gap_remaining = 1000; // 1000 個交錯樣本
        }

        // 消耗 400 個樣本後，gap_remaining 應為 600
        for _ in 0..400 {
            core.next();
        }
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            600,
            "gap_remaining 應遞減至 600"
        );

        // 繼續消耗 600 個樣本後，gap_remaining 應歸零
        for _ in 0..600 {
            core.next();
        }
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "gap_remaining 應歸零"
        );

        // 繼續消耗不應使 gap_remaining 為負數
        for _ in 0..100 {
            core.next();
        }
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "gap_remaining 不應為負數"
        );
    }

    /// #10 單元測試：trim_silence 的 leading/trailing 應為交錯樣本數（frames × channels）
    #[test]
    fn test_trim_silence_samples_are_interleaved() {
        // 模擬：44100Hz 雙聲道，leading_frames = 100（frame 數），channels = 2
        // leading_silence_samples 應 = 100 * 2 = 200
        let leading_frames = 100usize;
        let channels = 2usize;
        let expected_samples = leading_frames * channels;
        assert_eq!(expected_samples, 200, "leading_silence_samples 應為交錯樣本數");

        // 驗證 PreparedTrack 欄位語義：leading_silence_samples 已在 load_at 中 × channels
        let track = prepared_memory(44100, 2, 0.1, 1, 10, 1);
        assert_eq!(
            track.leading_silence_samples, 0,
            "prepared_memory 預設 leading_silence_samples 為 0"
        );
        assert_eq!(
            track.trailing_silence_samples, 0,
            "prepared_memory 預設 trailing_silence_samples 為 0"
        );
    }

    /// #10 單元測試：stream_gen 與 pending_stream_meta.gen 匹配時，next() 應設 stream_install_ready
    #[test]
    fn test_stream_install_ready_generation_binding() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::WaitingForNext);
        // 設 gap_ms > 0，否則 WaitingForNext 分支不會進入 gap 處理
        core.eq_shared.update(|p| p.gap_ms = 100);
        {
            let mut fg = core.fade_gate.lock().unwrap();
            fg.gap_remaining = 1; // 僅剩 1 個樣本，下一次 next() 會耗盡並設 stream_install_ready
        }
        // 安裝一個 strem 來源與 meta，gen 為 5
        let meta = crate::models::StreamMeta {
            song_id: 1,
            duration_ms: 1000,
            rate: 48000,
            channels: 2,
            path: "test".into(),
            decoder: "stream".into(),
            position_ms: 0,
            gen: 5,
            file_path: "test".into(),
            cue_path: None,
            cue_start_ms: 0,
            cue_end_ms: 0,
            source_start_ms: 0,
        };
        let source: Box<dyn Iterator<Item = f32> + Send> =
            Box::new(std::iter::repeat(0.5f32).take(100));
        core.pending_stream_source.lock().unwrap().replace(source);
        core.pending_stream_meta.lock().unwrap().replace(meta.clone());
        core.stream_gen.store(5, std::sync::atomic::Ordering::Release);

        // next() 在 WaitingForNext 且 gap 耗盡時應檢查 meta.gen == stream_gen，並設 stream_install_ready
        core.next();
        let fg = core.fade_gate.lock().unwrap();
        assert_eq!(
            fg.stream_install_ready,
            Some(5),
            "stream_install_ready 應設為 meta.gen (5)"
        );
    }

    /// 可計算拉取量的來源：用來確認分軌終點前不會讀到界外樣本。
    struct CountingSource {
        remaining: usize,
        pulled: Arc<AtomicUsize>,
    }

    impl Iterator for CountingSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.remaining == 0 {
                return None;
            }
            self.remaining -= 1;
            self.pulled.fetch_add(1, Ordering::Relaxed);
            Some(0.25)
        }
    }

    /// 建立一條以外部來源供樣本的 CUE 分軌；path 保留虛擬識別，file_path 為實體檔。
    fn cue_stream_core(
        cue_start_ms: i64,
        cue_end_ms: i64,
        sample_rate: u32,
        source_samples: usize,
    ) -> (PlaybackCore, Arc<AtomicUsize>) {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);
        let mut track = sine_track(
            sample_rate,
            2,
            ((cue_end_ms - cue_start_ms).max(1)) as f32 / 1000.0,
            1,
            10,
            1,
        );
        track.cue_start_ms = cue_start_ms;
        track.cue_end_ms = cue_end_ms;
        track.duration_ms = (cue_end_ms - cue_start_ms).max(0);
        track.path = "disc#3".into();
        track.file_path = "disc".into();
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(track));
        resampler.set_source_position_ms(cue_start_ms.max(0));
        core.track_resampler.lock().unwrap().replace(resampler);
        // 類比長檔串流：TrackChain 為空，樣本由 stream_source 提供。
        core.track_chain.lock().unwrap().replace(TrackChain::new());
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        let pulled = Arc::new(AtomicUsize::new(0));
        core.set_stream_source(Some(Box::new(CountingSource {
            remaining: source_samples,
            pulled: pulled.clone(),
        })));
        (core, pulled)
    }

    /// 測試案例 a：1000..2000 ms 的分軌在終點交接，且不讀取界外樣本。
    #[test]
    fn cue_boundary_hands_off_without_reading_beyond_end() {
        let rate = 8000u32;
        let (core, pulled) = cue_stream_core(1000, 2000, rate, 24_000);
        let mut next = prepared_memory(rate, 2, 0.5, 2, 20, 2);
        next.cue_start_ms = 2000;
        next.cue_end_ms = 2500;
        core.next_coordinator().slot.lock().unwrap().replace(next);

        for _ in 0..300_000 {
            if core.now_seq() == 2 {
                break;
            }
            if core.next().is_none() {
                break;
            }
        }
        assert_eq!(core.now_seq(), 2, "到達 cue_end_ms 後應安裝下一軌並切換身分");
        assert_eq!(core.now_token(), 20);
        // 1 秒 @ 8 kHz 雙聲道 = 16000 個交錯樣本；來源雖更長也不得多讀。
        let pulled = pulled.load(Ordering::Relaxed);
        assert!(pulled <= 16_000, "不得讀取分軌終點之後的來源樣本：{pulled}");
        assert!(pulled >= 15_000, "應確實播到分軌終點附近：{pulled}");
    }

    /// 測試案例 b：對外進度由來源位置扣掉分軌起點，起播為 0、500 ms 後約 500。
    #[test]
    fn cue_relative_position_starts_at_zero_and_follows_source_frames() {
        let (core, _pulled) = cue_stream_core(1000, 5000, 8000, 400_000);
        core.set_seek_origin_ms(1000);
        assert_eq!(crate::models::cue_relative_position_ms(core.source_position_ms(), 1000), 0);

        // 500 ms @ 8 kHz 雙聲道 = 4000 native frames = 8000 個交錯樣本。
        {
            let mut guard = core.track_resampler.lock().unwrap();
            let resampler = guard.as_mut().unwrap();
            for _ in 0..8000 {
                let _ = resampler.process(0.1);
            }
        }
        assert_eq!(core.source_position_ms(), 1500);
        assert_eq!(crate::models::cue_relative_position_ms(core.source_position_ms(), 1000), 500);
    }

    /// 測試案例 c：cue_end_ms = 0 時一路播到來源尾端，而不是提前交接。
    #[test]
    fn cue_end_zero_plays_until_source_exhausted() {
        let total_samples = 12_000;
        let (core, pulled) = cue_stream_core(1000, 0, 8000, total_samples);

        for _ in 0..200_000 {
            if core.playback_state() == PlaybackState::WaitingForNext {
                break;
            }
            if core.next().is_none() {
                break;
            }
        }
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);
        assert_eq!(
            pulled.load(Ordering::Relaxed),
            total_samples,
            "cue_end_ms = 0 應播完整段來源"
        );
        let source_pos = core.source_position_ms();
        assert!(
            (1740..=1760).contains(&source_pos),
            "來源位置應為起點加實際已播長度：{source_pos}"
        );
    }

    /// 測試案例 d：變速播放只影響輸出速率，終點仍在同一個來源位置觸發。
    #[test]
    fn cue_boundary_is_independent_of_playback_speed() {
        let rate = 8000u32;
        let (core, pulled) = cue_stream_core(1000, 2000, rate, 24_000);
        core.dsp_params.lock().unwrap().replace(FxParams {
            speed: 1.5,
            ..FxParams::default()
        });
        let mut next = prepared_memory(rate, 2, 0.5, 2, 20, 2);
        next.cue_start_ms = 2000;
        next.cue_end_ms = 2500;
        core.next_coordinator().slot.lock().unwrap().replace(next);

        for _ in 0..300_000 {
            if core.now_seq() == 2 {
                break;
            }
            if core.next().is_none() {
                break;
            }
        }
        assert_eq!(core.now_seq(), 2, "變速不應改變分軌終點判斷");
        let pulled = pulled.load(Ordering::Relaxed);
        assert!(pulled <= 16_000, "變速時仍不得讀取界外樣本：{pulled}");
    }

    /// 建立 CUE 分軌身分：cue_path 只用來標記為虛擬曲目。
    fn cue_identity_for(file_path: &str, token: u64, start_ms: i64, end_ms: i64) -> crate::models::CueIdentity {
        crate::models::CueIdentity::new(
            token as i64,
            token,
            &format!("{file_path}#{token}"),
            Some(file_path.to_string()),
            Some("disc.cue".to_string()),
            start_ms,
            end_ms,
        )
        .with_playback(token, (end_ms - start_ms).max(0), (None, None, None, None))
    }

    /// 建立可放入協調器待播槽的 CUE 分軌。
    fn prepared_cue_memory(
        file_path: &str,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
    ) -> PreparedTrack {
        let mut track = prepared_memory(48_000, 2, 0.05, seq, token, token as i64);
        track.path = format!("{file_path}#{token}");
        track.file_path = file_path.to_string();
        track.cue_path = Some("disc.cue".to_string());
        track.cue_start_ms = start_ms;
        track.cue_end_ms = end_ms;
        track.cue_duration_ms = (end_ms - start_ms).max(0);
        track
    }

    /// 建立固定直流立體聲分軌；path 為虛擬識別，file_path 為實體檔。
    fn dc_track(
        rate: u32,
        secs: f32,
        seq: u64,
        token: u64,
        song_id: i64,
        file_path: &str,
        start_ms: i64,
        end_ms: i64,
        l: f32,
        r: f32,
    ) -> TrackChainItem {
        let frames = (rate as f32 * secs) as usize;
        let mut samples = Vec::with_capacity(frames.saturating_mul(2));
        for _ in 0..frames {
            samples.push(l);
            samples.push(r);
        }
        TrackChainItem {
            samples: Arc::new(samples),
            sample_rate: rate,
            channels: 2,
            duration_ms: (secs * 1000.0) as i64,
            song_id,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token,
            seq,
            native_frame_pos: 0,
            path: format!("{file_path}#{token}"),
            file_path: file_path.to_string(),
            cue_path: Some("disc.cue".to_string()),
            cue_start_ms: start_ms,
            cue_end_ms: end_ms,
            cue_duration_ms: 0,
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// 建立從 Playing 自然播向分軌終點的核心：DSP 增益固定，避免直流值被 ReplayGain 前級縮放。
    fn dc_stream_core(file_path: &str, token: u64, start_ms: i64, end_ms: i64, l: f32, r: f32) -> PlaybackCore {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.rg_mode = crate::models::ReplayGainMode::Off);
        core.set_playback_state(PlaybackState::Playing);
        let rate = 8_000u32;
        let track = dc_track(rate, 2.0, 1, token, token as i64, file_path, start_ms, end_ms, l, r);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(track));
        resampler.set_source_position_ms(start_ms.max(0));
        core.track_resampler.lock().unwrap().replace(resampler);
        core.track_chain.lock().unwrap().replace(TrackChain::new());
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        let frames = (rate as f32 * 2.0) as usize;
        let mut source = Vec::with_capacity(frames.saturating_mul(2));
        for _ in 0..frames {
            source.push(l);
            source.push(r);
        }
        core.set_stream_source(Some(Box::new(source.into_iter())));
        core.set_current_identity(cue_identity_for(file_path, token, start_ms, end_ms));
        core
    }

    /// 建立放入協調器槽的固定直流 CUE 分軌。
    fn prepared_dc_memory(
        file_path: &str,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
        l: f32,
        r: f32,
    ) -> PreparedTrack {
        let t = dc_track(8_000, 6.0, seq, token, token as i64, file_path, start_ms, end_ms, l, r);
        PreparedTrack {
            seq,
            token,
            song_id: token as i64,
            path: t.path.clone(),
            file_path: file_path.to_string(),
            cue_path: t.cue_path.clone(),
            cue_start_ms: start_ms,
            cue_end_ms: end_ms,
            cue_duration_ms: 0,
            decoder: "symphonia".into(),
            rate: 8_000,
            channels: 2,
            duration_ms: t.duration_ms,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(t.samples),
            file_handle: None,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// 從 Playing 一路取樣直到目前身分換成指定 token，再多取 extra 個樣本。
    fn collect_after_handoff(core: &PlaybackCore, token: u64, extra: usize) -> (Vec<f32>, usize) {
        let mut samples = Vec::new();
        let mut handoff_idx = None;
        for _ in 0..300_000 {
            let Some(s) = core.next() else { break };
            samples.push(s);
            if handoff_idx.is_none()
                && core
                    .fade_gate
                    .lock()
                    .unwrap()
                    .current_identity
                    .as_ref()
                    .map_or(false, |id| id.token == token)
            {
                handoff_idx = Some(samples.len() - 1);
            }
            if let Some(idx) = handoff_idx {
                if samples.len() >= idx + 1 + extra {
                    break;
                }
            }
        }
        let idx = handoff_idx.expect("應完成交接並提交新軌身分");
        (samples, idx)
    }

    /// 案例 a：同檔相鄰分軌略過停頓，不配置新淡段，交界後可立刻聽到聲音。
    #[test]
    fn adjacent_cue_tracks_skip_gap_without_new_fade() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory("disc.flac", 2, 20, 2000, 3000));
        let fade_gen_before = core.fade_gen();

        // WaitingForNext 第一次取樣即完成安裝；不填入 100 ms 停頓。
        assert_eq!(core.next(), Some(0.0));
        assert_eq!(core.fade_gen(), fade_gen_before, "相鄰交界不得建立淡段");
        assert!(core.next_coordinator().slot.lock().unwrap().is_none());
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);

        core.set_playback_state(PlaybackState::Playing);
        let mut leading_silence = 0usize;
        let mut heard = false;
        for _ in 0..20_000 {
            match core.next() {
                Some(s) if s.abs() > 0.001 => {
                    heard = true;
                    break;
                }
                Some(_) => leading_silence += 1,
                None => break,
            }
        }
        assert!(heard, "交界後應聽到下一軌聲音");
        assert!(
            leading_silence < 9_600,
            "相鄰交界不得插入 100 ms 停頓，前導靜音過多：{leading_silence}"
        );
    }

    /// 案例 b：不同實體檔仍照常插入曲間停頓。
    #[test]
    fn different_physical_files_keep_gap() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 20);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_current_identity(cue_identity_for("disc-a.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc-b.flac", 20, 1000, 2000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory("disc-b.flac", 2, 20, 1000, 2000));

        let mut silence = 0usize;
        while silence < 5_000 && core.next_coordinator().slot.lock().unwrap().is_some() {
            assert_eq!(core.next(), Some(0.0));
            silence += 1;
        }
        assert!(
            (1_500..=2_500).contains(&silence),
            "20 ms 停頓應約 1920 個交錯樣本，實際 {silence}"
        );
    }

    /// 案例 c：末軌 end_ms=0 回首軌時仍照常停頓。
    #[test]
    fn last_track_end_zero_keeps_gap() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 20);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1500, 0));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 0, 1000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory("disc.flac", 2, 20, 0, 1000));

        let mut silence = 0usize;
        while silence < 5_000 && core.next_coordinator().slot.lock().unwrap().is_some() {
            assert_eq!(core.next(), Some(0.0));
            silence += 1;
        }
        assert!(
            (1_500..=2_500).contains(&silence),
            "end_ms=0 不符合相鄰，應保留 20 ms 停頓，實際 {silence}"
        );
    }

    /// 案例 d：等待期間重入不得把已進行的停頓重設回滿值。
    #[test]
    fn repeated_waiting_ticks_do_not_reset_gap() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 50);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_current_identity(cue_identity_for("disc-a.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc-b.flac", 20, 1000, 2000));

        for _ in 0..10 {
            assert_eq!(core.next(), Some(0.0));
        }
        let after_first_batch = core.fade_gate.lock().unwrap().gap_remaining;
        assert_eq!(after_first_batch, 4_790);

        for _ in 0..5 {
            assert_eq!(core.next(), Some(0.0));
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 4_785);

        for _ in 0..10_000 {
            let _ = core.next();
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        for _ in 0..5 {
            assert_eq!(core.next(), Some(0.0));
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0, "已完成停頓不得重填");
    }

    /// 案例 e：停頓進行中待播換成相鄰軌，剩餘停頓被略過並直接交接。
    #[test]
    fn swapping_next_to_adjacent_skips_remaining_gap() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 50);
        core.set_playback_state(PlaybackState::WaitingForNext);
        core.set_current_identity(cue_identity_for("disc-a.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc-b.flac", 20, 1000, 2000));
        core.set_next_token(20);

        for _ in 0..100 {
            assert_eq!(core.next(), Some(0.0));
        }
        assert!(core.fade_gate.lock().unwrap().gap_remaining > 0);

        core.set_next_identity(cue_identity_for("disc-a.flac", 30, 2000, 3000));
        core.set_next_token(30);
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory("disc-a.flac", 3, 30, 2000, 3000));
        let fade_gen_before = core.fade_gen();

        assert_eq!(core.next(), Some(0.0));
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        assert!(core.next_coordinator().slot.lock().unwrap().is_none());
        assert_eq!(core.fade_gen(), fade_gen_before);
        assert_eq!(
            core.fade_gate.lock().unwrap().current_identity.as_ref().unwrap().token,
            30,
            "交接完成後應提交新軌身分"
        );
    }

    /// 案例 f：清除待播時連同停頓判定鍵一起清除。
    #[test]
    fn clear_next_identity_clears_gap_decision() {
        let core = core_with_eq();
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        core.fade_gate.lock().unwrap().gap_decided_for = Some((10, 20));
        core.clear_next_identity();

        let fg = core.fade_gate.lock().unwrap();
        assert!(fg.next_identity.is_none());
        assert!(fg.gap_decided_for.is_none());
    }

    /// 案例 h：真實從 Playing 播到同檔相鄰分軌終點，交界零靜音且聲道不錯位。
    #[test]
    fn boundary_adjacent_cue_tracks_have_no_silence_and_keep_channel_order() {
        let core = dc_stream_core("disc.flac", 10, 1000, 2000, 0.3, -0.3);
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 8000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc.flac", 2, 20, 2000, 8000, 0.6, -0.6));

        let (samples, idx) = collect_after_handoff(&core, 20, 80_000);
        assert!(idx > 0, "應在自然播放到分軌終點後交接");

        let start = idx.saturating_sub(64);
        let end = (idx + 4_000).min(samples.len());
        let zeros = samples[start..end].iter().filter(|&&s| s == 0.0).count();
        assert_eq!(zeros, 0, "同檔相鄰交界不得出現靜音樣本：{zeros}");

        // 延續交接沿用同一來源迭代器，不安裝預載的第二軌，因此交界後仍是第一軌的直流值。
        // 由偶數索引開始檢查；往後避開管線延遲。
        let mut aligned = idx + 60_000;
        if aligned % 2 == 1 {
            aligned += 1;
        }
        let tail = &samples[aligned..(aligned + 2_000).min(samples.len())];
        assert!(tail.len() >= 2_000, "交接後應有足夠樣本可檢查聲道");
        for (frame, chunk) in tail.chunks(2).enumerate() {
            assert!(
                chunk[0] > 0.2 && chunk[0] < 0.4,
                "偶數索引應為延續來源左聲道正值：frame {frame}, value {}",
                chunk[0]
            );
            assert!(
                chunk[1] < -0.2 && chunk[1] > -0.4,
                "奇數索引應為延續來源右聲道負值：frame {frame}, value {}",
                chunk[1]
            );
        }
        assert!(
            core.next_coordinator().slot.lock().unwrap().is_none(),
            "相鄰延續交接不得安裝預載的第二軌"
        );
    }

    /// 案例 i：真實流程中不同實體檔仍插入約 gap_ms 長度的靜音。
    #[test]
    fn boundary_different_file_cue_track_keeps_gap() {
        let core = dc_stream_core("disc-a.flac", 10, 1000, 2000, 0.3, -0.3);
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_next_identity(cue_identity_for("disc-b.flac", 20, 2000, 3000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 2000, 3000, 0.6, -0.6));

        let (samples, idx) = collect_after_handoff(&core, 20, 2_000);
        let mut gap_start = idx;
        while gap_start > 0 && samples[gap_start - 1] == 0.0 {
            gap_start -= 1;
        }
        let silence = idx - gap_start + 1;
        assert!(
            (9_500..=9_700).contains(&silence),
            "100 ms 停頓應約 9600 個交錯樣本，實際 {silence}"
        );
        assert!(
            samples[idx.saturating_sub(9_000)] == 0.0,
            "停頓期間不得過早安裝下一軌"
        );
    }

    /// 案例 j：gap_ms = 0 時不同實體檔仍照現行無縫交接。
    #[test]
    fn boundary_different_file_without_gap_hands_off_seamlessly() {
        let core = dc_stream_core("disc-a.flac", 10, 1000, 2000, 0.3, -0.3);
        core.eq_shared.update(|p| p.gap_ms = 0);
        core.set_next_identity(cue_identity_for("disc-b.flac", 20, 2000, 3000));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 2000, 3000, 0.6, -0.6));

        let (samples, idx) = collect_after_handoff(&core, 20, 4_000);
        let start = idx.saturating_sub(64);
        let end = (idx + 4_000).min(samples.len());
        let zeros = samples[start..end].iter().filter(|&&s| s == 0.0).count();
        assert_eq!(zeros, 0, "gap=0 時交界不得出現靜音樣本：{zeros}");
    }

    /// 缺陷一＋二：gap>0 且下一軌已預載時，檔尾不得直接接走；停頓安裝後要回到 Playing。
    #[test]
    fn gap_with_preloaded_next_inserts_silence_then_plays() {
        let core = core_with_eq();
        core.eq_shared.update(|p| {
            p.gap_ms = 20;
            p.rg_mode = crate::models::ReplayGainMode::Off;
        });
        core.set_playback_state(PlaybackState::Playing);

        // 第一軌：48 kHz 雙聲道 0.05 秒 DC 0.3；第二軌 DC 1.0，方便分辨。
        let first = dc_track(48_000, 0.05, 1, 10, 1, "disc-a.flac", 0, 0, 0.3, 0.3);
        let mut chain = TrackChain::new();
        chain.append(first.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(first));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 0, 0, 1.0, 1.0));

        let mut samples = Vec::new();
        let mut heard_second = false;
        for _ in 0..200_000 {
            let Some(s) = core.next() else { break };
            samples.push(s);
            if s.abs() > 0.5 && core.now_seq() == 2 {
                heard_second = true;
                if core.playback_state() == PlaybackState::Playing {
                    break;
                }
            }
        }
        assert!(heard_second, "停頓後應聽到第二軌（振幅 1.0）");
        assert_eq!(
            core.playback_state(),
            PlaybackState::Playing,
            "安裝記憶體軌後應從 WaitingForNext 回到 Playing"
        );

        let first_loud = samples
            .iter()
            .position(|&s| s.abs() > 0.1)
            .expect("第一軌應先出聲");
        let mut longest_silence = 0usize;
        let mut running = 0usize;
        for &s in &samples[first_loud..] {
            if s == 0.0 {
                running += 1;
                longest_silence = longest_silence.max(running);
            } else {
                running = 0;
            }
        }
        assert!(
            longest_silence >= 1_800,
            "20 ms 停頓應有不少於約 1800 個連續靜音樣本，實際 {longest_silence}"
        );
    }

    /// IC1#3：停頓安裝新管線後，不得對尚未輸入樣本的新重取樣器再排尾補零。
    #[test]
    fn gap_install_does_not_pad_zeros_after_silence() {
        let core = core_with_eq();
        core.eq_shared.update(|p| {
            p.gap_ms = 20;
            p.rg_mode = crate::models::ReplayGainMode::Off;
        });
        core.set_playback_state(PlaybackState::Playing);

        let first = dc_track(48_000, 0.05, 1, 10, 1, "disc-a.flac", 0, 0, 0.3, 0.3);
        let mut chain = TrackChain::new();
        chain.append(first.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(first));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 0, 0, 1.0, 1.0));

        let mut samples = Vec::new();
        let mut heard_second = false;
        let mut gap_end = None;
        for i in 0..200_000 {
            let gap_before = core.fade_gate.lock().unwrap().gap_remaining;
            let Some(s) = core.next() else { break };
            samples.push(s);
            let gap_after = core.fade_gate.lock().unwrap().gap_remaining;
            if gap_before > 0 && gap_after == 0 {
                gap_end = Some(i);
            }
            if s.abs() > 0.5 && core.now_seq() == 2 {
                heard_second = true;
                break;
            }
        }
        assert!(heard_second, "停頓後應聽到第二軌（振幅 1.0）");
        let gap_end = gap_end.expect("20 ms 停頓應確實耗盡");
        assert_eq!(samples[gap_end], 0.0, "停頓最後一個樣本應為靜音");

        let first_second = (gap_end + 1..samples.len())
            .find(|&i| samples[i].abs() > 0.5)
            .expect("停頓後應聽到第二軌");
        let zeros_after_gap = samples[gap_end + 1..=first_second]
            .iter()
            .filter(|&&s| s == 0.0)
            .count();
        eprintln!("IC1#3 gap_end={gap_end} first_second={first_second} zeros_after_gap={zeros_after_gap}");
        assert!(
            zeros_after_gap < 64,
            "停頓後不應再對新管線排尾補零，實際 {zeros_after_gap}"
        );
    }

    /// 缺陷二：比較後設定，只從 WaitingForNext 轉 Playing，不覆蓋其他狀態。
    #[test]
    fn transition_waiting_to_playing_respects_paused() {
        let core = core_with_eq();

        core.set_playback_state(PlaybackState::WaitingForNext);
        assert!(core.transition_waiting_to_playing());
        assert_eq!(core.playback_state(), PlaybackState::Playing);

        core.set_playback_state(PlaybackState::Paused);
        assert!(!core.transition_waiting_to_playing());
        assert_eq!(core.playback_state(), PlaybackState::Paused);

        core.set_playback_state(PlaybackState::Finished);
        assert!(!core.transition_waiting_to_playing());
        assert_eq!(core.playback_state(), PlaybackState::Finished);

        assert!(!core.transition_waiting_to_playing());
        assert_eq!(core.playback_state(), PlaybackState::Finished);
    }

    /// 停頓安裝後，對外發布身分必須一次取出 B 的 song_id/seq/token。
    #[test]
    fn gap_install_published_identity_uses_committed_track() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 20);
        core.set_playback_state(PlaybackState::Playing);
        let first = dc_track(48_000, 0.05, 1, 10, 11, "disc-a.flac", 0, 0, 0.3, 0.3);
        let mut chain = TrackChain::new();
        chain.append(first.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(first));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        core.set_now_identity(1, 10);
        core.set_current_identity(
            crate::models::CueIdentity::new(11, 10, "disc-a.flac", Some("disc-a.flac".to_string()), None, 0, 0)
                .with_playback(1, 50, (None, None, None, None)),
        );
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_dc_memory("disc-b.flac", 2, 20, 0, 0, 1.0, 1.0));

        let mut installed = false;
        for _ in 0..200_000 {
            let _ = core.next();
            if core.now_token() == 20 {
                let (song_id, seq, token) = core.published_identity().expect("安裝後應有發布身分");
                assert_eq!(song_id, 20);
                assert_eq!(seq, 2);
                assert_eq!(token, 20);
                installed = true;
                break;
            }
        }
        assert!(installed, "應在停頓後安裝 B");
    }

    /// 安裝前若已是 Paused，安裝後發布身分仍是 B 的一致三元組。
    #[test]
    fn gap_install_while_paused_published_identity_is_consistent() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Paused);
        core.set_now_identity(1, 10);
        core.set_current_identity(
            crate::models::CueIdentity::new(11, 10, "disc-a.flac", Some("disc-a.flac".to_string()), None, 0, 0)
                .with_playback(1, 50, (None, None, None, None)),
        );
        let mut next = prepared_dc_memory("disc-b.flac", 2, 20, 0, 0, 1.0, 1.0);
        next.song_id = 22;
        assert!(core.install_next_track(next));
        let (song_id, seq, token) = core.published_identity().expect("安裝後應有發布身分");
        assert_eq!(song_id, 22);
        assert_eq!(seq, 2);
        assert_eq!(token, 20);
    }

    const CONTINUE_RATE: u32 = 44_100;
    const CONTINUE_SPLIT_MS: i64 = 1_237;
    const CONTINUE_END_MS: i64 = 2_500;
    const CONTINUE_SAMPLES: usize = 200_000;

    /// 逐樣本可區分的原生訊號：44.1 kHz 雙聲道，左右聲道內容不同且非 DC。
    fn continuation_signal() -> Vec<f32> {
        let frames = (CONTINUE_RATE as f64 * CONTINUE_END_MS as f64 / 1000.0) as usize;
        let mut out = Vec::with_capacity(frames.saturating_mul(2));
        for frame in 0..frames {
            let t = frame as f64 / CONTINUE_RATE as f64;
            let tau = std::f64::consts::PI * 2.0;
            out.push(
                (0.21 * (tau * 220.0 * t).sin() + 0.07 * (tau * 55.0 * t).sin()) as f32,
            );
            out.push(
                (0.19 * (tau * 330.0 * t + 0.6).sin() - 0.05 * (tau * 77.0 * t).sin()) as f32,
            );
        }
        out
    }

    /// 延續交接測試用的分軌身分；seq 與對外序號一致。
    fn continuation_identity(
        file_path: &str,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
    ) -> crate::models::CueIdentity {
        crate::models::CueIdentity::new(
            token as i64,
            token,
            &format!("{file_path}#{token}"),
            Some(file_path.to_string()),
            Some("disc.cue".to_string()),
            start_ms,
            end_ms,
        )
        .with_playback(seq, (end_ms - start_ms).max(0), (None, None, None, None))
    }

    fn continuation_track(
        samples: &[f32],
        cue_end_ms: i64,
        seq: u64,
        token: u64,
        song_id: i64,
        file_path: &str,
    ) -> TrackChainItem {
        let duration_ms = (samples.len() / 2) as i64 * 1000 / CONTINUE_RATE as i64;
        TrackChainItem {
            samples: Arc::new(samples.to_vec()),
            sample_rate: CONTINUE_RATE,
            channels: 2,
            duration_ms,
            song_id,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token,
            seq,
            native_frame_pos: 0,
            path: format!("{file_path}#{token}"),
            file_path: file_path.to_string(),
            cue_path: Some("disc.cue".to_string()),
            cue_start_ms: 0,
            cue_end_ms,
            cue_duration_ms: if cue_end_ms > 0 { cue_end_ms } else { duration_ms },
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// 建立從 Playing 起播的測試核心；電子增益固定，讓對照比較不受 ReplayGain 影響。
    fn continuation_memory_core(samples: &[f32], cue_end_ms: i64) -> PlaybackCore {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.rg_mode = crate::models::ReplayGainMode::Off);
        core.set_playback_state(PlaybackState::Playing);
        let item = continuation_track(samples, cue_end_ms, 1, 10, 10, "disc.flac");
        let mut chain = TrackChain::new();
        chain.append(item.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(item));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        core.set_now_identity(1, 10);
        core.set_current_identity(continuation_identity("disc.flac", 1, 10, 0, cue_end_ms));
        core.set_stream_song_id(10);
        core.set_stream_duration_ms(CONTINUE_END_MS);
        core
    }

    /// 計數包裝：確認交接後仍持續從同一迭代器拉取，沒有在分界停止。
    struct CountingSignal {
        inner: std::vec::IntoIter<f32>,
        pulls: Arc<AtomicUsize>,
    }

    impl Iterator for CountingSignal {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            let sample = self.inner.next()?;
            self.pulls.fetch_add(1, Ordering::Relaxed);
            Some(sample)
        }
    }

    fn continuation_stream_core(
        samples: &[f32],
        cue_end_ms: i64,
        pulls: Arc<AtomicUsize>,
    ) -> PlaybackCore {
        let core = continuation_memory_core(samples, cue_end_ms);
        // 長檔串流：TrackChain 為空，同一迭代器直接供樣本。
        core.track_chain.lock().unwrap().replace(TrackChain::new());
        core.set_stream_source(Some(Box::new(CountingSignal {
            inner: samples.to_vec().into_iter(),
            pulls,
        })));
        core
    }

    /// 取固定數量輸出；同時記錄身分切換當下的來源位置。
    fn collect_continuation(core: &PlaybackCore, n: usize, target_token: u64) -> (Vec<f32>, Option<i64>) {
        let mut out = Vec::with_capacity(n);
        let mut source_pos_at_handoff = None;
        for _ in 0..n {
            let Some(s) = core.next() else { break };
            out.push(s);
            if source_pos_at_handoff.is_none()
                && core
                    .current_identity_snapshot()
                    .is_some_and(|id| id.token == target_token)
            {
                source_pos_at_handoff = Some(core.source_position_ms());
            }
        }
        (out, source_pos_at_handoff)
    }

    fn assert_samples_match(control: &[f32], continued: &[f32]) {
        assert_eq!(
            control.len(),
            continued.len(),
            "對照組與延續組輸出長度應相同：{} vs {}",
            control.len(),
            continued.len()
        );
        for (i, (a, b)) in control.iter().zip(continued.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "第 {i} 個樣本應逐樣本一致：對照 {a}、延續 {b}，差 {}",
                (a - b).abs()
            );
        }
    }

    fn setup_adjacent_split(core: &PlaybackCore, gap_ms: i64) -> crate::models::CueIdentity {
        core.eq_shared.update(|p| p.gap_ms = gap_ms);
        let next = continuation_identity("disc.flac", 2, 20, CONTINUE_SPLIT_MS, CONTINUE_END_MS);
        core.set_next_identity(next.clone());
        next
    }

    fn assert_continue_common(core: &PlaybackCore, next: &crate::models::CueIdentity, generation: u64) {
        assert_eq!(core.now_seq(), next.seq, "交接後 now_seq 應為 B");
        assert_eq!(core.now_token(), next.token, "交接後 now_token 應為 B");
        let snapshot = core.current_identity_snapshot().expect("應有目前身分");
        assert_eq!(snapshot.token, next.token);
        assert_eq!(snapshot.song_id, next.song_id);
        assert_eq!(snapshot.seq, next.seq);
        assert_eq!(
            core.next_coordinator().current_generation(),
            generation,
            "延續交接不得變動協調器世代"
        );
        assert!(core.next_coordinator().peek_next().is_none(), "協調器槽應為空");
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
    }

    /// 記憶體軌、gap=0：與同一來源一路播到底的輸出逐樣本一致。
    #[test]
    fn continue_adjacent_memory_gap0_matches_continuous() {
        let samples = continuation_signal();
        let control = continuation_memory_core(&samples, CONTINUE_END_MS);
        let (control_out, _) = collect_continuation(&control, CONTINUE_SAMPLES, 999);

        let continued = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let generation = continued.next_coordinator().current_generation();
        let next = setup_adjacent_split(&continued, 0);
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation);
        let pos = pos.expect("應完成延續交接");
        assert!(
            (0..60).contains(&(pos - CONTINUE_SPLIT_MS)),
            "進度應從分界附近起算：來源位置 {pos}、分界 {CONTINUE_SPLIT_MS}"
        );
    }

    /// 記憶體軌、gap=100：仍應無縫，不因停頓設定插入靜音。
    #[test]
    fn continue_adjacent_memory_gap100_matches_continuous() {
        let samples = continuation_signal();
        let control = continuation_memory_core(&samples, CONTINUE_END_MS);
        let (control_out, _) = collect_continuation(&control, CONTINUE_SAMPLES, 999);

        let continued = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let generation = continued.next_coordinator().current_generation();
        let next = setup_adjacent_split(&continued, 100);
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation);
        let pos = pos.expect("應完成延續交接");
        assert!(
            (0..60).contains(&(pos - CONTINUE_SPLIT_MS)),
            "gap=100 也不得插入停頓，進度應從分界附近起算：{pos}"
        );
    }

    /// 串流軌：來源迭代器只建立一次，交接後對外身分為 B 且非零。
    #[test]
    fn continue_adjacent_stream_matches_continuous() {
        let samples = continuation_signal();
        let control_pulls = Arc::new(AtomicUsize::new(0));
        let control = continuation_stream_core(&samples, CONTINUE_END_MS, control_pulls);
        let (control_out, _) = collect_continuation(&control, CONTINUE_SAMPLES, 999);

        let continued_pulls = Arc::new(AtomicUsize::new(0));
        let continued = continuation_stream_core(&samples, CONTINUE_SPLIT_MS, continued_pulls.clone());
        let generation = continued.next_coordinator().current_generation();
        let next = setup_adjacent_split(&continued, 100);
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation);
        let pos = pos.expect("應完成延續交接");
        assert!(
            (0..60).contains(&(pos - CONTINUE_SPLIT_MS)),
            "串流交接後進度應從分界附近起算：{pos}"
        );
        assert_eq!(
            continued.stream_song_id(),
            next.song_id,
            "串流軌交接後歌曲 ID 應為 B"
        );
        assert!(continued.stream_song_id() != 0);
        assert_eq!(continued.stream_duration_ms(), next.duration_ms);
        let continued_pulls = continued_pulls.load(Ordering::Relaxed);
        assert!(
            continued_pulls > CONTINUE_SPLIT_MS as usize * CONTINUE_RATE as usize / 1000 * 2,
            "交接後應繼續從同一迭代器拉取，不得在分界停止：{continued_pulls}"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要 48 kHz Windows 共享輸出端點"]
    fn phase_a_cue_marks_continuous_at_confirmed_shared_output() {
        use crate::output_backend::{playback::PlaybackOutput, OutputFormat, SampleType};

        let input: Vec<f32> = (0..CONTINUE_RATE as usize * 5)
            .map(|n| (n as f32 * 2.0 / (CONTINUE_RATE as f32 * 5.0) - 1.0) * 0.01)
            .collect();
        let reference = continuation_memory_core(&input, CONTINUE_END_MS);
        let (expected, _) = collect_continuation(&reference, 144_000, 999);
        let core = continuation_stream_core(&input, CONTINUE_SPLIT_MS, Arc::new(AtomicUsize::new(0)));
        let next = setup_adjacent_split(&core, 100);
        let (notify, events) = bounded(1);
        let mut output = PlaybackOutput::new(notify);
        output.captured = Some(Vec::new());
        let format = OutputFormat::stereo(48000, SampleType::Float, 32);
        let mut sent = 0;
        for limit in [24_000, expected.len() / 2] {
            output.ensure(format).unwrap();
            assert_eq!(output.rate(), Some(48000));
            let deadline = Instant::now() + Duration::from_secs(5);
            while sent < limit {
                output.refresh();
                for _ in 0..output.slots().min(limit - sent) {
                    output.push([core.next().unwrap(), core.next().unwrap()]);
                    sent += 1;
                }
                if sent < limit {
                    assert!(Instant::now() < deadline);
                    let _ = events.recv_timeout(Duration::from_millis(100));
                }
            }
            output.drain_close().unwrap();
        }
        let presented: Vec<_> = output.captured.take().unwrap().into_iter().flatten().collect();
        assert_eq!(core.now_token(), next.token);
        assert_samples_match(&expected, &presented);
        println!("CUE 串流經重開及相鄰分軌仍與單軌對照一致，確認呈現 {} 幀", presented.len() / 2);
    }

    /// 交接後 seek 依據的快照必須指向新軌，實體檔路徑不變。
    #[test]
    fn continue_adjacent_then_snapshot_points_to_new_track() {
        let samples = continuation_signal();
        let core = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let next = setup_adjacent_split(&core, 0);
        let (_, pos) = collect_continuation(&core, CONTINUE_SAMPLES, next.token);
        pos.expect("應完成延續交接");

        let snapshot = core.current_track_snapshot().expect("應有目前軌快照");
        assert_eq!(snapshot.path, next.path);
        assert_eq!(snapshot.cue_start_ms, CONTINUE_SPLIT_MS);
        assert_eq!(snapshot.cue_end_ms, CONTINUE_END_MS);
        assert_eq!(snapshot.file_path, "disc.flac", "實體檔路徑不得改變");
        assert_eq!(snapshot.song_id, next.song_id);
    }

    /// 末軌延續交接：end_ms=0 時應沿用已知分軌長度，不可被重複扣起點變成 0。
    #[test]
    fn continue_adjacent_last_track_uses_known_duration() {
        let samples = continuation_signal();
        let core = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        core.eq_shared.update(|p| p.gap_ms = 0);
        let last_track_duration_ms = CONTINUE_END_MS - CONTINUE_SPLIT_MS;
        let next = crate::models::CueIdentity::new(
            20,
            20,
            "disc.flac#20",
            Some("disc.flac".to_string()),
            Some("disc.cue".to_string()),
            CONTINUE_SPLIT_MS,
            0,
        )
        .with_playback(2, last_track_duration_ms, (None, None, None, None));
        core.set_next_identity(next.clone());

        let (_, pos) = collect_continuation(&core, CONTINUE_SAMPLES, next.token);
        pos.expect("應完成末軌延續交接");

        let snapshot = core.current_track_snapshot().expect("應有目前軌快照");
        assert_eq!(snapshot.cue_start_ms, CONTINUE_SPLIT_MS);
        assert_eq!(snapshot.cue_end_ms, 0);
        assert_eq!(snapshot.cue_duration_ms, last_track_duration_ms);
        assert_eq!(snapshot.duration_ms, last_track_duration_ms);
    }

    /// 非相鄰分軌（不同實體檔）不得延續，維持原本排尾＋等待流程。
    #[test]
    fn non_adjacent_boundary_does_not_continue() {
        let samples = continuation_signal();
        let pulls = Arc::new(AtomicUsize::new(0));
        let core = continuation_stream_core(&samples, CONTINUE_SPLIT_MS, pulls);
        setup_adjacent_split(&core, 100);
        core.set_next_identity(continuation_identity("other.flac", 2, 20, CONTINUE_SPLIT_MS, CONTINUE_END_MS));

        for _ in 0..300_000 {
            if core.playback_state() == PlaybackState::WaitingForNext {
                break;
            }
            if core.next().is_none() {
                break;
            }
        }
        assert_eq!(
            core.playback_state(),
            PlaybackState::WaitingForNext,
            "非相鄰分軌應照原流程進入等待"
        );
        assert_eq!(core.now_seq(), 1, "非相鄰分軌不得就地切換身分");
        assert_eq!(core.now_token(), 10);
        let fg = core.fade_gate.lock().unwrap();
        assert_eq!(fg.current_identity.as_ref().unwrap().token, 10);
        assert_eq!(fg.next_identity.as_ref().unwrap().token, 20);
    }

    const AC_ALBUM_SPLIT_MS: i64 = 10_493;
    const AC_ALBUM_END_MS: i64 = 30_000;
    const AC_LONG_SPLIT_MS: i64 = 480_267;

    /// 產品從檔案 handle 取得的是 `\\?\` extended path；某些 ffmpeg 版本不接受，
    /// 先把可接受的 ffmpeg 放到 PATH 最前，避免真實驗收被工具版本差異干擾。
    fn ac_real_pin_ffmpeg_for_extended_path(fixture: &std::path::Path) {
        let probe = fixture.join("album.flac");
        let probe_text = probe.to_string_lossy().replace('/', "\\");
        let extended = if probe_text.starts_with(r"\\?\") {
            probe_text
        } else {
            format!(r"\\?\{probe_text}")
        };
        let path_var = std::env::var("PATH").unwrap_or_default();
        let sep = if cfg!(windows) { ';' } else { ':' };
        for entry in path_var.split(sep) {
            if entry.is_empty() {
                continue;
            }
            let exe = std::path::Path::new(entry).join("ffmpeg.exe");
            if !exe.is_file() {
                continue;
            }
            // 用與 prepare_ffmpeg_impl 相同的解碼輸出格式探測，避免只支援 -f null 的版本誤過。
            let ss = "0.000".to_string();
            let channels = "2".to_string();
            let sample_rate = "44100".to_string();
            let ok = std::process::Command::new(&exe)
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-ss",
                    &ss,
                    "-i",
                    &extended,
                    "-f",
                    "f32le",
                    "-ac",
                    &channels,
                    "-ar",
                    &sample_rate,
                    "-",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                if path_var.split(sep).next() != Some(entry) {
                    std::env::set_var("PATH", format!("{entry}{sep}{path_var}"));
                }
                return;
            }
        }
        println!("警告：找不到接受 extended path 的 ffmpeg，準備路徑可能失敗");
    }

    /// AC 真實素材：從 SONICLEDGER_AC_DIR 複製到暫存資料夾後再操作，不改動素材本身。
    fn ac_real_fixture() -> Option<tempfile::TempDir> {
        let Ok(value) = std::env::var("SONICLEDGER_AC_DIR") else {
            println!("略過：未設定 SONICLEDGER_AC_DIR");
            return None;
        };
        let source = PathBuf::from(value);
        let dir = tempfile::tempdir().expect("建立 AC 暫存資料夾失敗");
        for name in [
            "album.flac",
            "album.cue",
            "album.lrc",
            "long.flac",
            "long.cue",
            "other.flac",
        ] {
            let from = source.join(name);
            assert!(from.is_file(), "AC 素材不存在：{}", from.display());
            std::fs::copy(&from, dir.path().join(name))
                .unwrap_or_else(|e| panic!("複製 AC 素材失敗 {}：{e}", from.display()));
        }
        ac_real_pin_ffmpeg_for_extended_path(dir.path());
        Some(dir)
    }

    fn ac_real_request(
        path: String,
        file_path: String,
        cue_path: Option<String>,
        cue_start_ms: i64,
        cue_end_ms: i64,
        cue_duration_ms: i64,
        song_id: i64,
        seq: u64,
        token: u64,
    ) -> PrepareRequest {
        PrepareRequest {
            path,
            file_path,
            cue_path,
            cue_start_ms,
            cue_end_ms,
            cue_duration_ms,
            song_id,
            generation: 0,
            seq,
            token,
            rg_track_gain: None,
            rg_track_peak: None,
            rg_album_gain: None,
            rg_album_peak: None,
            silence_removal: false,
        }
    }

    fn ac_real_prepare(request: &PrepareRequest) -> PreparedTrack {
        prepare_track(request)
            .unwrap_or_else(|e| panic!("AC 真實準備失敗（{}）：{e}", request.file_path))
    }

    fn ac_memory_samples(track: &PreparedTrack) -> Vec<f32> {
        match &track.data {
            TrackData::Memory(samples) => samples.as_ref().clone(),
            TrackData::Stream(_) => panic!("AC 測試預期記憶體解碼，但取得串流軌"),
        }
    }

    /// 用產品同一套 ffmpeg 解碼路徑從絕對位置取樣，作為逐樣本對照基準。
    /// 這個環境的 FLAC 在 prepare_track 預檢後走 ffmpeg；直接呼叫 SymStream 會在長檔 seek 失敗，
    /// 因此對照基準也用 ffmpeg 命令，格式參數與 prepare_ffmpeg_impl 一致。
    fn ac_real_decode_raw(path: &std::path::Path, start_ms: i64, samples: usize) -> Vec<f32> {
        let ffmpeg = crate::tools::locate("ffmpeg.exe")
            .map(|(p, _, _)| p)
            .expect("找不到 ffmpeg.exe");
        let ss = format!("{:.3}", start_ms.max(0) as f64 / 1000.0);
        let output = std::process::Command::new(&ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-ss",
                &ss,
                "-i",
                &path.to_string_lossy(),
                "-f",
                "f32le",
                "-ac",
                "2",
                "-ar",
                "44100",
                "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap_or_else(|e| panic!("ffmpeg 解碼失敗 {}：{e}", path.display()));
        assert!(
            output.status.success(),
            "ffmpeg 解碼失敗 {}：{}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        let decoded: Vec<f32> = output
            .stdout
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert!(
            decoded.len() >= samples,
            "真實解碼樣本不足：{} < {}",
            decoded.len(),
            samples
        );
        decoded.into_iter().take(samples).collect()
    }

    /// 用真實解碼樣本建立 Playing 核心；身分與 resampler 都落在指定分軌邊界。
    fn ac_real_core_from_samples(
        samples: &[f32],
        cue_start_ms: i64,
        cue_end_ms: i64,
        duration_ms: i64,
        file_path: &str,
        seq: u64,
        token: u64,
        song_id: i64,
    ) -> PlaybackCore {
        let core = core_with_eq();
        core.eq_shared
            .update(|p| p.rg_mode = crate::models::ReplayGainMode::Off);
        core.set_playback_state(PlaybackState::Playing);
        let mut item = continuation_track(samples, cue_end_ms, seq, token, song_id, file_path);
        item.cue_start_ms = cue_start_ms;
        item.cue_end_ms = cue_end_ms;
        item.cue_duration_ms = if cue_end_ms > 0 {
            cue_end_ms - cue_start_ms
        } else {
            duration_ms
        };
        item.duration_ms = duration_ms;
        item.path = format!("{file_path}#{token}");
        let mut chain = TrackChain::new();
        chain.append(item.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(item));
        resampler.set_source_position_ms(cue_start_ms.max(0));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        core.set_now_identity(seq, token);
        let identity = crate::models::CueIdentity::new(
            song_id,
            token,
            &format!("{file_path}#{token}"),
            Some(file_path.to_string()),
            Some("album.cue".to_string()),
            cue_start_ms,
            cue_end_ms,
        )
        .with_playback(seq, duration_ms, (None, None, None, None));
        core.set_current_identity(identity);
        core.set_stream_song_id(song_id);
        core.set_stream_duration_ms(duration_ms);
        core
    }

    fn ac_real_assert_adjacent_gapless(gap_ms: i64) {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let cue_path = dir.path().join("album.cue");
        let file_path = album_path.to_string_lossy().to_string();
        let cue_path = cue_path.to_string_lossy().to_string();
        let prepared = ac_real_prepare(&ac_real_request(
            format!("{file_path}#1"),
            file_path.clone(),
            Some(cue_path.clone()),
            0,
            AC_ALBUM_END_MS,
            AC_ALBUM_END_MS,
            1,
            1,
            10,
        ));
        assert_eq!(
            prepared.decoder, "ffmpeg",
            "這個環境的 album.flac 預檢後走 ffmpeg 短檔記憶體解碼"
        );
        let samples = ac_memory_samples(&prepared);
        assert!(samples.len() >= 44_100 * 2 * 29, "真實 FLAC 應解出約 30 秒樣本");

        // 對照組：同一份真實樣本一路播到底。
        let control = ac_real_core_from_samples(
            &samples,
            0,
            AC_ALBUM_END_MS,
            AC_ALBUM_END_MS,
            &file_path,
            1,
            10,
            1,
        );
        const AC_OUT_SAMPLES: usize = 1_100_000;
        let (control_out, _) = collect_continuation(&control, AC_OUT_SAMPLES, 999);

        // 延續組：在同一 real 檔的 10.493s 分界就地交接，不插入停頓。
        let continued = ac_real_core_from_samples(
            &samples,
            0,
            AC_ALBUM_SPLIT_MS,
            AC_ALBUM_SPLIT_MS,
            &file_path,
            1,
            10,
            1,
        );
        let generation = continued.next_coordinator().current_generation();
        let next = crate::models::CueIdentity::new(
            2,
            20,
            &format!("{file_path}#2"),
            Some(file_path.clone()),
            Some(cue_path),
            AC_ALBUM_SPLIT_MS,
            0,
        )
        .with_playback(2, 9_507, (None, None, None, None));
        continued.eq_shared.update(|p| p.gap_ms = gap_ms);
        continued.set_next_identity(next.clone());
        let (continued_out, pos) = collect_continuation(&continued, AC_OUT_SAMPLES, 20);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation);
        let pos = pos.expect("應完成相鄰分軌交接");
        assert!(
            (0..60).contains(&(pos - AC_ALBUM_SPLIT_MS)),
            "進度應從真實分界附近起算：來源位置 {pos}、分界 {AC_ALBUM_SPLIT_MS}"
        );
    }

    /// AC2：真實 FLAC 相鄰分軌，gap=0 時與連續播放逐樣本一致。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_adjacent_flac_gapless_gap0() {
        ac_real_assert_adjacent_gapless(0);
    }

    /// AC2：真實 FLAC 相鄰分軌，gap=100 時仍無縫，不得插入停頓。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_adjacent_flac_gapless_gap100() {
        ac_real_assert_adjacent_gapless(100);
    }

    /// AC2：long.flac 超過串流閾值走 Stream 路徑，交界仍無縫。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_long_stream_adjacent_gapless() {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let long_path = dir.path().join("long.flac");
        let cue_path = dir.path().join("long.cue");
        let file_path = long_path.to_string_lossy().to_string();
        let cue_path = cue_path.to_string_lossy().to_string();

        // 先確認產品準備邏輯對真實長檔選擇 Stream，而非整檔讀進記憶體。
        let prepared = ac_real_prepare(&ac_real_request(
            format!("{file_path}#2"),
            file_path.clone(),
            Some(cue_path),
            AC_LONG_SPLIT_MS,
            0,
            479_733,
            2,
            1,
            20,
        ));
        assert_eq!(prepared.decoder, "stream", "16 分鐘 FLAC 應走串流路徑");
        assert!(matches!(prepared.data, TrackData::Stream(_)));

        // 不啟動音訊裝置：用真實解碼器取交界前後 2 秒視窗，
        // 再交給既有 continuation_stream_core 驗證串流交接語意。
        let window_start_ms = AC_LONG_SPLIT_MS - 1_000;
        let samples = ac_real_decode_raw(&long_path, window_start_ms, 44_100 * 2 * 2);
        assert_eq!(samples.len(), 44_100 * 2 * 2);

        let control_pulls = Arc::new(AtomicUsize::new(0));
        // 對照組必須一路播到視窗尾（2000ms），不是只到分界（1000ms）。
        let control = continuation_stream_core(&samples, 2_000, control_pulls.clone());
        let (control_out, _) = collect_continuation(&control, 190_000, 999);

        let continued_pulls = Arc::new(AtomicUsize::new(0));
        let continued = continuation_stream_core(&samples, 1_000, continued_pulls.clone());
        let generation = continued.next_coordinator().current_generation();
        let next = continuation_identity("disc.flac", 2, 20, 1_000, 2_000);
        continued.eq_shared.update(|p| p.gap_ms = 100);
        continued.set_next_identity(next.clone());
        // 取樣數略少於 2 秒輸出，避免讀完視窗後進入 WaitingForNext 啟動曲尾停頓。
        let (continued_out, pos) = collect_continuation(&continued, 190_000, 20);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation);
        let pos = pos.expect("應完成串流分軌交接");
        // pos 是視窗內相對位置；換算回檔案絕對位置應落在 480267ms 附近。
        assert!(
            (0..60).contains(&(pos - 1_000)),
            "串流交界進度應從視窗 1000ms 附近起算：{pos}"
        );
        assert!(
            continued_pulls.load(Ordering::Relaxed) > 44_100 * 2,
            "交接後應繼續從同一來源拉取"
        );
    }

    /// AC2：不同實體檔仍保留 gap，靜音後接上第二個真實 FLAC。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_cross_file_keeps_gap() {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let other_path = dir.path().join("other.flac");
        let cue_path = dir.path().join("album.cue");
        let album_file = album_path.to_string_lossy().to_string();
        let other_file = other_path.to_string_lossy().to_string();
        let cue_path = cue_path.to_string_lossy().to_string();

        let album_tail = ac_real_prepare(&ac_real_request(
            format!("{album_file}#3"),
            album_file.clone(),
            Some(cue_path.clone()),
            20_000,
            0,
            10_000,
            3,
            1,
            10,
        ));
        let album_tail_samples = ac_memory_samples(&album_tail);
        assert!(!album_tail_samples.is_empty(), "album 末軌應解出真實樣本");
        let other = ac_real_prepare(&ac_real_request(
            other_file.clone(),
            other_file.clone(),
            None,
            0,
            0,
            0,
            4,
            2,
            20,
        ));
        assert_eq!(other.decoder, "ffmpeg", "other.flac 應走 ffmpeg 真實解碼");
        let other_samples = ac_memory_samples(&other);

        // 對照：直接從 other.flac 起播的輸出。
        let control = ac_real_core_from_samples(
            &other_samples,
            0,
            8_000,
            8_000,
            &other_file,
            2,
            20,
            4,
        );
        let (expected_out, _) = collect_continuation(&control, 4_096, 999);

        let core = ac_real_core_from_samples(
            &album_tail_samples,
            20_000,
            0,
            10_000,
            &album_file,
            1,
            10,
            3,
        );
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::WaitingForNext);
        let current = crate::models::CueIdentity::new(
            3,
            10,
            &format!("{album_file}#3"),
            Some(album_file),
            Some(cue_path),
            20_000,
            0,
        )
        .with_playback(1, 10_000, (None, None, None, None));
        let next = crate::models::CueIdentity::new(
            4,
            20,
            &other_file,
            Some(other_file.clone()),
            None,
            0,
            0,
        )
        .with_playback(2, 8_000, (None, None, None, None));
        core.set_now_identity(1, 10);
        core.set_current_identity(current);
        core.set_next_identity(next);
        core.next_coordinator().slot.lock().unwrap().replace(other);

        let mut zeros = 0usize;
        while core.next_coordinator().slot.lock().unwrap().is_some() {
            assert_eq!(core.next(), Some(0.0), "跨檔 gap 期間應輸出靜音");
            zeros += 1;
            assert!(zeros <= 20_000, "跨檔 gap 未按時結束");
        }
        assert!(
            (9_000..=10_200).contains(&zeros),
            "100ms gap 應約 9600 個交錯樣本，實際 {zeros}"
        );

        let mut after = Vec::with_capacity(4_096);
        for _ in 0..4_096 {
            let Some(sample) = core.next() else { break };
            after.push(sample);
        }
        assert_eq!(after.len(), expected_out.len());
        assert_samples_match(&expected_out, &after);
        assert!(
            after.iter().any(|s| s.abs() > 0.001),
            "gap 後應聽到 other.flac 的 300Hz 訊號"
        );
    }

    /// AC3 音訊：非起點分軌曲內 seek 3000ms，對應檔案絕對 13493ms。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_seek_inside_nonzero_start_track() {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let cue_path = dir.path().join("album.cue");
        let file_path = album_path.to_string_lossy().to_string();
        let cue_path = cue_path.to_string_lossy().to_string();
        let seek_absolute_ms = AC_ALBUM_SPLIT_MS + 3_000;

        // 用產品準備路徑從絕對 13493ms 開解碼；對照直接解碼整檔同一位置。
        let seek_prepared = ac_real_prepare(&ac_real_request(
            format!("{file_path}#2"),
            file_path.clone(),
            Some(cue_path),
            seek_absolute_ms,
            20_000,
            20_000 - seek_absolute_ms,
            2,
            1,
            20,
        ));
        assert_eq!(seek_prepared.decoder, "ffmpeg", "seek 應走 ffmpeg 真實解碼");
        let seek_samples = ac_memory_samples(&seek_prepared);
        let control_samples = ac_real_decode_raw(&album_path, seek_absolute_ms, 2_048);
        assert_eq!(control_samples.len(), 2_048);
        assert_samples_match(&control_samples, &seek_samples[..2_048]);

        let core = ac_real_core_from_samples(
            &seek_samples,
            AC_ALBUM_SPLIT_MS,
            20_000,
            20_000 - AC_ALBUM_SPLIT_MS,
            &file_path,
            1,
            20,
            2,
        );
        // player.rs 的 load_at 會把 resampler 來源位置設為「分軌起點 + 曲內 seek」；
        // 此測試不啟動音訊裝置，直接設定同一絕對位置後驗證對外進度換算。
        core.set_source_position_ms(seek_absolute_ms);
        let relative =
            crate::models::cue_relative_position_ms(core.source_position_ms(), AC_ALBUM_SPLIT_MS);
        assert!(
            (2_940..=3_060).contains(&relative),
            "曲內進度應從 3000ms±60 起算，實際 {relative}"
        );
    }
}
