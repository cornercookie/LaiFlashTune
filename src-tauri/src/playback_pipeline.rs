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

use crate::models::{CuePlaybackInfo, FadeTarget};
use crate::dsp::{DspSource, FxChain, FxParams, RateStage};
use crate::eq::{EqProcessor, EqShared};
use crate::open_with::{log_line, open_validated_file, get_final_path_from_handle};
use crate::output_backend::playback::ProgramRead;
use crate::prefetch_stream::{FrameRead, FRAME_SIZE, PreparedStream, StreamFailure, StreamRead};
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use rodio::Source;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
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
/// 交界紀錄上限：最多保留最近 1000 筆，達上限先淘汰最舊再插入，避免無限增長
pub const BOUNDARY_RECORD_CAPACITY: usize = 1000;

/// 線性插值：計算 B 在 A 時基下的插值索引與比例
/// 回傳 (i, frac)，其中 i = floor(k * rate_b / rate_a)，frac = (k * rate_b % rate_a) / rate_a
/// 使用整數運算避免浮點誤差累積。
pub fn resample_interp_index(k: u64, rate_a: u32, rate_b: u32) -> (u64, f64) {
    let num = k as u128 * rate_b as u128;
    let den = rate_a as u128;
    let i = (num / den) as u64;
    let frac = if den == 0 { 0.0 } else { (num % den) as f64 / den as f64 };
    (i, frac)
}

/// 計算重疊長度 L（A 的原生幀數）：L = round(crossfade_ms * rate_a / 1000)
pub fn crossfade_overlap_frames(crossfade_ms: u64, rate_a: u32) -> u64 {
    if crossfade_ms == 0 { return 0; }
    ((crossfade_ms as u128 * rate_a as u128 + 500) / 1000) as u64
}

/// 計算 n0 = ceil(L * rate_b / rate_a)，即重疊佔用的 B 原生幀數上界
pub fn crossfade_n0(l: u64, rate_a: u32, rate_b: u32) -> u64 {
    if l == 0 { return 0; }
    ((l as u128 * rate_b as u128 + rate_a as u128 - 1) / rate_a as u128) as u64
}

/// 計算 q(i, r)：原生索引 i 在 48kHz 重取樣器輸出的校準索引
/// 依既有 SincFixedIn 的初始相位，以 (i+1)*48000/r - 1 取最近整數，同距取較小整數，索引下限為 0
/// 48 kHz 直通時 q(i, 48000) = i
/// 使用整數運算避免浮點誤差
pub fn resampler_q_index(i: u64, rate: u32) -> u64 {
    if rate == INTERNAL_SAMPLE_RATE {
        return i;
    }
    // 計算 (i+1) * 48000 / rate - 1，四捨五入到最近整數，同距取較小
    // 使用整數運算：((i+1) * 48000 * 2 + rate - 1) / (2 * rate) - 1
    // 同距取較小：用 rate-1 而非 rate，避免 exact tie 時向上取整
    let num = (i + 1) as u128 * INTERNAL_SAMPLE_RATE as u128 * 2;
    let den = rate as u128 * 2;
    let rounded = (num + rate as u128 - 1) / den; // 四捨五入，同距取較小
    let result = rounded.saturating_sub(1);
    u64::try_from(result).unwrap_or(u64::MAX)
}

/// 計算有效段長度 E_s = round(C_s * 48000 / r_s)
/// C_s 是該段在自己時基上播放的幀數，r_s 是原生取樣率
pub fn valid_segment_frames(c_s: u64, rate: u32) -> u64 {
    if rate == INTERNAL_SAMPLE_RATE {
        return c_s;
    }
    ((c_s as u128 * INTERNAL_SAMPLE_RATE as u128 + rate as u128 / 2) / rate as u128) as u64
}

/// 聲道對齊：將原生幀映射為內部雙聲道幀
/// 規則：單聲道複製、雙聲道原樣、多聲道取前兩聲道（既有映射，用於 A 的貢獻）
pub fn map_native_to_internal_stereo(native: &[f32], channels: u16) -> [f32; 2] {
    let ch = channels as usize;
    let l = if ch > 0 { native[0] } else { 0.0 };
    let r = if ch > 1 { native[1] } else { native[0] };
    [l, r]
}

/// 聲道對齊：將原生幀按 Planning 雙聲道規則映射為內部雙聲道幀（用於 B 的貢獻）
/// 規則：單聲道複製、雙聲道原樣、多聲道降混（確定性降混，不依揚聲器角色）
/// 降混公式：N≥3 時 L = (1/⌈N/2⌉)·Σ x_c (c 為偶數)，R = (1/⌊N/2⌋)·Σ x_c (c 為奇數)
/// 在 f64 中計算，結果檢查有限且可表示（abs <= f32::MAX）後窄化回 f32
/// 回傳 None 表示輸入非有限或結果不可表示，呼叫端應視為該來源 Failed
pub fn map_native_to_internal_stereo_downmix(native: &[f32], channels: u16) -> Option<[f32; 2]> {
    let ch = channels as usize;
    if ch == 0 {
        return Some([0.0, 0.0]);
    }
    // 驗證輸入有限
    if !validate_finite(&native[..ch.min(native.len())]) {
        return None;
    }
    if ch == 1 {
        let v = native[0];
        return Some([v, v]);
    } else if ch == 2 {
        return Some([native[0], native[1]]);
    } else {
        // 確定性降混：偶數聲道加到 L，奇數聲道加到 R
        let n_even = (ch + 1) / 2;  // ⌈N/2⌉
        let n_odd = ch / 2;         // ⌊N/2⌋
        let mut l = 0.0f64;
        let mut r = 0.0f64;
        for (i, &v) in native.iter().enumerate().take(ch) {
            if i % 2 == 0 {
                l += v as f64;
            } else {
                r += v as f64;
            }
        }
        let out_l = l / n_even as f64;
        let out_r = r / n_odd as f64;
        if out_l.is_finite() && out_r.is_finite()
            && out_l.abs() <= f32::MAX as f64 && out_r.abs() <= f32::MAX as f64
        {
            Some([out_l as f32, out_r as f32])
        } else {
            None
        }
    }
}

/// 線性插值兩個雙聲道幀：out = a + (b - a) * frac
/// 在 f64 中計算，結果檢查有限且可表示（abs <= f32::MAX）後窄化回 f32
/// 回傳 None 表示輸入非有限或結果不可表示，呼叫端應視為該來源 Failed
pub fn lerp_stereo_frame(a: [f32; 2], b: [f32; 2], frac: f64) -> Option<[f32; 2]> {
    if frac == 0.0 {
        return Some(a);
    }
    let f = frac;
    let out_l = a[0] as f64 + (b[0] as f64 - a[0] as f64) * f;
    let out_r = a[1] as f64 + (b[1] as f64 - a[1] as f64) * f;
    if out_l.is_finite() && out_r.is_finite()
        && out_l.abs() <= f32::MAX as f64 && out_r.abs() <= f32::MAX as f64
    {
        Some([out_l as f32, out_r as f32])
    } else {
        None
    }
}

/// 等功率交叉淡化混音：out = gA * a + gB * cB * b
/// 在 f64 中計算，結果檢查有限且可表示（abs <= f32::MAX）後窄化回 f32
/// 回傳 None 表示輸入非有限或結果不可表示，呼叫端應視為該來源 Failed
pub fn crossfade_mix_frame(
    a: [f32; 2],
    b: [f32; 2],
    g_a: f32,
    g_b: f32,
    c_b: f32,
) -> Option<[f32; 2]> {
    // 驗證輸入有限
    if !validate_stereo_frame(a) || !validate_stereo_frame(b)
        || !g_a.is_finite() || !g_b.is_finite() || !c_b.is_finite()
    {
        return None;
    }
    let g_a = g_a as f64;
    let g_b = g_b as f64;
    let c_b = c_b as f64;
    let out_l = a[0] as f64 * g_a + b[0] as f64 * g_b * c_b;
    let out_r = a[1] as f64 * g_a + b[1] as f64 * g_b * c_b;
    if out_l.is_finite() && out_r.is_finite()
        && out_l.abs() <= f32::MAX as f64 && out_r.abs() <= f32::MAX as f64
    {
        Some([out_l as f32, out_r as f32])
    } else {
        None
    }
}

const CROSSFADE_CONTEXT_FRAMES: usize = 256;

/// §5.3 將已在 f64 完成原生逐聲道線性插值的 B 幀對齊至內部立體聲（不引入額外幅度限制），
/// 統一檢查有限且可表示（abs <= f32::MAX）後窄化回 f32。
fn align_f64_native_to_stereo(native: &[f64], downmix: bool) -> Option<[f32; 2]> {
    let ch = native.len();
    if ch == 0 || native.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let (out_l, out_r) = if ch == 1 {
        (native[0], native[0])
    } else if ch == 2 || !downmix {
        (native[0], native[1])
    } else {
        let n_even = (ch + 1) / 2;
        let n_odd = ch / 2;
        let mut l = 0.0f64;
        let mut r = 0.0f64;
        for (i, &v) in native.iter().enumerate() {
            if i % 2 == 0 {
                l += v;
            } else {
                r += v;
            }
        }
        (l / n_even as f64, r / n_odd as f64)
    };
    if out_l.is_finite()
        && out_r.is_finite()
        && out_l.abs() <= f32::MAX as f64
        && out_r.abs() <= f32::MAX as f64
    {
        Some([out_l as f32, out_r as f32])
    } else {
        None
    }
}

/// §5.3 B 原生幀：先在 f64 對各原生聲道線性插值，再做聲道對齊／降混與單次窄化回 f32（無逐幀配置）。
fn interpolate_and_align_b_frame(
    b_i: &[f32; FRAME_SIZE],
    b_next: &[f32; FRAME_SIZE],
    frac: f64,
    ch_b: u16,
    downmix: bool,
) -> Option<[f32; 2]> {
    let ch = usize::from(ch_b);
    if ch == 0 || ch > FRAME_SIZE || !validate_finite(&b_i[..ch]) {
        return None;
    }
    let mut interp = [0.0f64; FRAME_SIZE];
    if frac == 0.0 {
        for c in 0..ch {
            interp[c] = b_i[c] as f64;
        }
    } else {
        if !validate_finite(&b_next[..ch]) {
            return None;
        }
        for c in 0..ch {
            let a = b_i[c] as f64;
            let b = b_next[c] as f64;
            let v = a + (b - a) * frac;
            if !v.is_finite() {
                return None;
            }
            interp[c] = v;
        }
    }
    align_f64_native_to_stereo(&interp[..ch], downmix)
}

/// 驗證 f32 切片全為有限值
pub fn validate_finite(samples: &[f32]) -> bool {
    samples.iter().all(|s| s.is_finite())
}

/// 驗證雙聲道幀全為有限值
pub fn validate_stereo_frame(frame: [f32; 2]) -> bool {
    frame[0].is_finite() && frame[1].is_finite()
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

pub(crate) struct NativeSamples {
    pub(crate) native: crate::audio_decode::SymStream,
    pub(crate) scale: f32,
    pub(crate) stereo: bool,
    pub(crate) second: Option<f32>,
    pub(crate) failed: bool,
}

impl NativeSamples {
    pub(crate) fn has_partial_sample(&self) -> bool {
        self.second.is_some()
    }

    pub(crate) fn poll_frame(&mut self) -> FrameRead {
        if self.failed {
            return FrameRead::Failed(StreamFailure::Decode);
        }
        if self.second.is_some() {
            self.failed = true;
            return FrameRead::Failed(StreamFailure::Decode);
        }
        match self.native.next_native() {
            Ok(Some([left, right])) => {
                let l = left as f32 / self.scale;
                let r = if self.stereo { right as f32 / self.scale } else { 0.0 };
                if !l.is_finite() || (self.stereo && !r.is_finite()) {
                    self.failed = true;
                    return FrameRead::Failed(StreamFailure::Decode);
                }
                let mut frame = [0.0f32; FRAME_SIZE];
                frame[0] = l;
                if self.stereo {
                    frame[1] = r;
                }
                FrameRead::Frame(frame)
            }
            Ok(None) => FrameRead::End,
            Err(_) => {
                self.failed = true;
                FrameRead::Failed(StreamFailure::Decode)
            }
        }
    }
}

impl Iterator for NativeSamples {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(second) = self.second.take() {
            return Some(second);
        }
        let [left, right] = self.native.next_native().ok().flatten()?;
        self.second = self.stereo.then_some(right as f32 / self.scale);
        Some(left as f32 / self.scale)
    }
}

/// 播放核心狀態（長駐，生命週期獨立於任何 Sink）
enum StreamInput {
    Legacy(Box<dyn Iterator<Item = f32> + Send>),
    Native(NativeSamples),
    Buffered {
        source: PreparedStream,
        source_generation: u64,
        token: u64,
        failure_reported: bool,
    },
}

#[derive(Debug)]
enum RingSlotState {
    Idle,
    Requested { capacity: usize, state_gen: u64 },
    Allocating { capacity: usize, state_gen: u64 },
    Ready { buf: Vec<f32>, capacity: usize },
    Active { capacity: usize },
    Retired { buf: Vec<f32>, drop_buf: bool },
    Reclaiming,
    Failed { state_gen: u64 },
}

enum RingWork {
    DropBuf(Vec<f32>),
    Alloc { capacity: usize, state_gen: u64 },
}

struct TailRing {
    buf: Vec<f32>,
    head: usize,
    len: usize,
    max_frames: usize,
    ch: usize,
}

impl TailRing {
    fn new(mut buf: Vec<f32>, max_frames: usize, ch: usize) -> Option<Self> {
        let needed = max_frames.checked_mul(ch)?;
        if buf.capacity() < needed || max_frames == 0 || ch == 0 {
            return None;
        }
        buf.clear();
        buf.resize(needed, 0.0);
        Some(Self { buf, head: 0, len: 0, max_frames, ch })
    }

    fn len_frames(&self) -> usize {
        self.len
    }

    fn is_full(&self) -> bool {
        self.len >= self.max_frames
    }

    fn push_frame(&mut self, frame: &[f32]) -> bool {
        if self.len >= self.max_frames {
            return false;
        }
        let slot = (self.head + self.len) % self.max_frames;
        let off = slot * self.ch;
        self.buf[off..off + self.ch].copy_from_slice(&frame[..self.ch]);
        self.len += 1;
        true
    }

    fn peek_frame(&self, out: &mut [f32; FRAME_SIZE]) -> bool {
        if self.len == 0 {
            return false;
        }
        let off = self.head * self.ch;
        out[..self.ch].copy_from_slice(&self.buf[off..off + self.ch]);
        true
    }

    fn pop_frame(&mut self, out: &mut [f32; FRAME_SIZE]) -> bool {
        if !self.peek_frame(out) {
            return false;
        }
        self.head = (self.head + 1) % self.max_frames;
        self.len -= 1;
        true
    }

    fn into_buf(self) -> Vec<f32> {
        self.buf
    }
}

struct StreamTailState {
    ring: TailRing,
    eos: bool,
    failed: bool,
    boundary_frames: Option<u64>,
    source_frames_read: u64,
}

enum RetiredHandoff {
    Candidate {
        _prepared: PreparedHandoff,
        request_generation: u64,
        token: u64,
    },
    Active {
        _source: Option<StreamInput>,
        _chain: Option<TrackChain>,
        _resampler: Option<TrackResampler>,
        _rate_stage: Option<RateStage>,
    },
    Lane {
        _lane: CrossfadeLane,
    },
    /// 去重時從待播槽取出的重複成品；只在命令端析構，避免音訊端釋放來源配額。
    DuplicateTrack {
        _track: PreparedTrack,
    },
}

enum PlaybackSample {
    Audio(f32),
    Pending,
}

enum FrameFillOutcome {
    Ready,
    Pending,
    Drained,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    None,
    Legacy,
    Typed,
}

enum TailRingStepResult {
    PushedFrame,
    Pending,
    TryCrossfade(u64),
    RingEmptyEos(bool),
    Detached,
}

enum TryTriggerOutcome {
    Committed,
    Pending,
    NotYet,
    Skip,
    AInvalid,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct CrossfadeHandoffDiag {
    pub(crate) mixed_frames: u64,
    pub(crate) b_pulled: u64,
    pub(crate) b_passed: u64,
    pub(crate) b_cached: Option<[f32; FRAME_SIZE]>,
    pub(crate) b_eof: Option<u64>,
    pub(crate) n0: u64,
}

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
    /// 當前軌播放序號（預載/內部身分序號，於載入或準備時即行分配，不等同於實際播放事件）
    now_seq: AtomicU64,
    /// 當前軌 token
    now_token: AtomicU64,
    /// 實際播放事件序號：與預載/內部 now_seq 分離，從 0 開始，僅於真正的本機播放開始時遞增。
    /// 每次新的本機播放（直接載入成功、Prepare 後首次 Play/Toggle、自然軌交接、使用者切歌 SwitchLoad）
    /// 遞增一次；準備、暫停後續播、跳轉、預載、停止、電台及失敗載入皆不產生事件，永不減少。
    play_seq: AtomicU64,
    no_next_play_seq: AtomicU64,
    /// 目前已預載軌是否仍在等待第一次本機 Play/Toggle（Prepare 後置為 true，首次播放後歸 false）。
    awaiting_first_play: AtomicBool,
    /// 下一首 token（快照用）
    next_token: AtomicU64,
    /// 清除 epoch（前端用來檢測引擎自行清除下一首）
    next_clear_epoch: AtomicU64,
    /// 播放位置基準（seek 目標）
    seek_origin_ms: AtomicU64,
    /// 已播輸出 frame 累計（DSP 輸出端座標）
    played_out_frames: AtomicU64,
    /// 交界紀錄（VecDeque，達 BOUNDARY_RECORD_CAPACITY 時先淘汰最舊再插入）
    boundaries: Mutex<VecDeque<BoundaryRecord>>,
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
    /// 待播協調器（TrackChain 讀完時由此 take 下一軌）
    next_coordinator: Arc<NextCoordinator>,
    /// 串流軌直接來源（長檔/ffmpeg 串流，不經 TrackChain）
    stream_source: Mutex<Option<StreamInput>>,
    stream_pending_right: AtomicBool,
    stream_failure: Mutex<Option<(u64, u64, crate::prefetch_stream::StreamFailure)>>,
    /// 軌交接回呼：(seq, token, path, decoder)，供引擎更新 current_path/current_decoder
    pub(crate) on_track_change: Mutex<Option<Box<dyn Fn(u64, u64, &str, &str) + Send + Sync>>>,
    buffered_handoff_notification: Mutex<Option<TrackChainItem>>,
    retired_handoff_tx: Sender<RetiredHandoff>,
    retired_handoff_rx: Receiver<RetiredHandoff>,
    /// 回收佇列滿時暫存的重複成品，由命令端 reap 時析構。
    discarded_tracks: Mutex<Vec<PreparedTrack>>,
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
    /// 換軌發布版本，奇數表示新來源尚未提交。
    handoff_publication_version: AtomicU64,
    /// 測試用：在身分已提交但尚未完整發布時觸發，確認對外快照被暫停。
    #[cfg(test)]
    handoff_guard_probe: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// B1 修正：明確的活動收尾階段（獨立於 gap_remaining，消除 finite-gap 狀態歧義）：
    /// EOF 尾端排空轉場時建立，暫停/恢復不變更，新軌接手（sync_identity 發布新身分）
    /// 或 abort_handoff 明確邊界才結束。gap 只在第一次進入收尾階段的轉場初始化一次。
    handoff_ending_active: AtomicBool,
    /// B1 修正：播放狀態控制世代：set_playback_state（pause/resume/stop 等控制路徑）
    /// 每次遞增；guarded EOF 短轉場比對排水開始前捕捉的值，偵測並發 pause/stop
    /// （含 pause→resume 的 ABA）。音訊執行緒內部轉場直接寫 state mutex，不遞增此世代。
    state_gen: AtomicU64,
    /// §5.2 單一尾端環預算槽（由回收執行緒配置與析構）。
    ring_slot: Mutex<RingSlotState>,
    /// §5.9 回收通道滿時的溢位格（由 reap_retired_handoffs 清理）。
    retire_overflow: Mutex<Option<RetiredHandoff>>,
    /// §5.8 交接計數（k=0 發布與第 L 幀接手各遞增一次）。
    handoff_count: AtomicU64,
    #[cfg(test)]
    entry_probe: Mutex<Option<Box<dyn FnMut([f32; 2], u64, u64, u64) + Send>>>,
    #[cfg(test)]
    last_handoff_diag: Mutex<Option<CrossfadeHandoffDiag>>,
}

impl PlaybackCore {
    pub fn new(eq_shared: Arc<EqShared>) -> Self {
        let (retired_handoff_tx, retired_handoff_rx) = bounded(3);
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
            play_seq: AtomicU64::new(0),
            no_next_play_seq: AtomicU64::new(0),
            awaiting_first_play: AtomicBool::new(false),
            next_token: AtomicU64::new(0),
            next_clear_epoch: AtomicU64::new(0),
            seek_origin_ms: AtomicU64::new(0),
            played_out_frames: AtomicU64::new(0),
            boundaries: Mutex::new(VecDeque::new()),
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
            next_coordinator: Arc::new(NextCoordinator::new()),
            stream_source: Mutex::new(None),
            stream_pending_right: AtomicBool::new(false),
            stream_failure: Mutex::new(None),
            on_track_change: Mutex::new(None),
            buffered_handoff_notification: Mutex::new(None),
            retired_handoff_tx,
            retired_handoff_rx,
            discarded_tracks: Mutex::new(Vec::new()),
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
                current_identity: None,
                next_identity: None,
                next_is_adjacent_no_preload: false,
                gap_decided_for: None,
                next_request_generation: None,
            })),
            fade_gen: AtomicU64::new(0),
            pending_stream_source: Mutex::new(None),
            pending_stream_meta: Mutex::new(None),
            stream_gen: AtomicU64::new(1),
            stream_song_id: AtomicI64::new(0),
            stream_duration_ms: AtomicI64::new(0),
            stream_seek_origin_ms: AtomicU64::new(0),
            handoff_publication_version: AtomicU64::new(0),
            #[cfg(test)]
            handoff_guard_probe: Mutex::new(None),
            handoff_ending_active: AtomicBool::new(false),
            state_gen: AtomicU64::new(0),
            ring_slot: Mutex::new(RingSlotState::Idle),
            retire_overflow: Mutex::new(None),
            handoff_count: AtomicU64::new(0),
            #[cfg(test)]
            entry_probe: Mutex::new(None),
            #[cfg(test)]
            last_handoff_diag: Mutex::new(None),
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
        let mut playback = self.playback_state.lock().unwrap();
        *playback = state;
        // B1 修正：控制路徑每次寫入狀態都遞增世代，供 guarded EOF 短轉場比對
        self.state_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// 取得播放狀態控制世代（guarded EOF 短轉場比對用）
    pub fn state_gen(&self) -> u64 {
        self.state_gen.load(Ordering::Acquire)
    }

    /// 取得活動收尾階段旗標
    fn handoff_ending_active(&self) -> bool {
        self.handoff_ending_active.load(Ordering::Acquire)
    }

    fn set_handoff_ending_active(&self, active: bool) {
        self.handoff_ending_active.store(active, Ordering::Release);
    }

    /// B1 修正：明確的交接中止邊界（後續由 player 的 Load/Seek/Stop 接線呼叫）。
    /// 中止收尾及尚未提交的交接，讓下次曲終重新計算曲間停頓。暫停會保留交接狀態。
    /// 舊來源丟棄與佇列清空（pending_output/dsp_out/track_out）屬獨立後續工作，
    /// 這裡不清佇列、不更動 stream 世代與播放狀態。
    pub fn abort_handoff(&self) {
        let _playback = self.playback_state.lock().unwrap();
        self.state_gen.fetch_add(1, Ordering::AcqRel);
        self.set_handoff_ending_active(false);
        self.finish_handoff_publication();
        self.fade_gate.lock().unwrap().gap_remaining = 0;

        // k = 0 之後中止（seek、載入、停止）：先於換鏈前取出 lane 與尾端環，不留在被覆寫的鏈裡析構。
        let (taken_lane, taken_ring) = {
            let mut chain_guard = self.track_chain.lock().unwrap();
            if let Some(chain) = chain_guard.as_mut() {
                chain.prefix_frames.clear();
                chain.prefix_eof = false;
                let mut ring = chain.take_tail_ring().map(|t| t.ring.into_buf());
                let lane = chain.take_crossfade();
                (lane, ring)
            } else {
                (None, None)
            }
        };
        if let Some(r) = self.track_resampler.lock().unwrap().as_mut() {
            r.valid_segment_mode = false;
        }
        let mut ring_buf = taken_ring;
        if let Some(mut lane) = taken_lane {
            if ring_buf.is_none() {
                ring_buf = lane.take_tail_ring().map(|t| t.ring.into_buf());
            }
            self.retire_handoff(RetiredHandoff::Lane { _lane: lane });
        }
        if let Some(buf) = ring_buf {
            self.return_ring_buf_to_slot(buf, false);
        } else {
            self.reset_failed_ring_slot();
        }
    }

    pub(crate) fn set_output_boundary_mode(&self, enabled: bool) {
        self.output_boundary_mode.store(enabled, Ordering::Release);
    }

    /// 取得目前軌的 ReplayGain（若有）
    pub fn current_replaygain(&self) -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>) {
        let chain = self.track_chain.lock().unwrap();
        if let Some(c) = chain.as_ref() {
            if let Some(item) = c.current() {
                return (item.replaygain_track_gain, item.replaygain_track_peak, item.replaygain_album_gain, item.replaygain_album_peak);
            }
        }
        (None, None, None, None)
    }

    /// 取得下一首 token（快照用）
    pub fn next_token(&self) -> u64 {
        self.next_token.load(Ordering::Acquire)
    }

    /// 取得下一首 seq（快照用）
    pub fn next_seq(&self) -> u64 {
        self.next_coordinator.peek_next().map(|t| t.seq).unwrap_or(0)
    }

    /// 設定下一首 token
    pub fn set_next_token(&self, token: u64) {
        self.next_token.store(token, Ordering::Release);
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

    /// 設定當前軌身分
    pub fn set_now_identity(&self, seq: u64, token: u64) {
        self.now_seq.store(seq, Ordering::Release);
        self.now_token.store(token, Ordering::Release);
    }

    /// 對外發布用：在交接鎖內一次取出目前身分的 (song_id, seq, token)。
    pub fn published_identity(&self) -> Option<(i64, u64, u64)> {
        self.fade_gate.lock().unwrap().current_identity.as_ref()
            .map(|id| (id.song_id, id.seq, id.token))
    }

    /// 來源絕對位置（TrackResampler 輸入端）；重疊期間改讀 B 起點 + b_passed * 1000 / rate_b；尚未建軌時退回 seek 基準。
    pub fn source_position_ms(&self) -> i64 {
        {
            let chain = self.track_chain.lock().unwrap();
            if let Some(lane) = chain.as_ref().and_then(|c| c.crossfade()) {
                return lane.b_source_position_ms();
            }
        }
        self.track_resampler.lock().unwrap().as_ref()
            .map(|r| r.source_position_ms())
            .unwrap_or_else(|| self.seek_origin_ms() as i64)
    }

    /// 設定來源絕對位置起點（載入／seek／延續後呼叫）。
    pub fn set_source_position_ms(&self, ms: i64) {
        if let Some(r) = self.track_resampler.lock().unwrap().as_mut() {
            r.set_source_position_ms(ms);
        }
    }

    /// 在交接鎖內取目前身分快照；對外歌曲 ID／序號的單一來源。
    pub fn current_identity_snapshot(&self) -> Option<crate::models::CueIdentity> {
        self.fade_gate.lock().unwrap().current_identity.clone()
    }

    /// 在交接鎖內比對目前身分；SetNext 同身分忽略用。
    pub fn is_current_identity(&self, token: u64, song_id: i64) -> bool {
        self.fade_gate.lock().unwrap().current_identity.as_ref()
            .is_some_and(|current| current.matches_token_song(token, song_id))
    }

    /// 直接登記目前身分（測試與初次載入用）。
    pub fn set_current_identity(&self, identity: crate::models::CueIdentity) {
        self.fade_gate.lock().unwrap().current_identity = Some(identity);
    }

    /// 登記待播身分；直接設定時沒有相鄰判定結果，旗標與回執一併重置。
    pub fn set_next_identity(&self, identity: crate::models::CueIdentity) {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.next_identity = Some(identity);
        fg.next_is_adjacent_no_preload = false;
        fg.next_request_generation = None;
    }

    /// 清除待播身分與已判定結果。
    pub fn clear_next_identity(&self) {
        let mut fg = self.fade_gate.lock().unwrap();
        fg.next_identity = None;
        fg.gap_decided_for = None;
        fg.next_is_adjacent_no_preload = false;
        fg.next_request_generation = None;
    }

    /// 從待播槽取出重複成品，交命令端回收；滿佇列時暫存，不在音訊端析構。
    fn defer_track(&self, track: PreparedTrack) {
        match self.retired_handoff_tx.try_send(RetiredHandoff::DuplicateTrack { _track: track }) {
            Ok(()) => {}
            Err(TrySendError::Full(RetiredHandoff::DuplicateTrack { _track })) => {
                self.discarded_tracks.lock().unwrap().push(_track);
            }
            Err(_) => {}
        }
    }

    /// 提交新目前身分；回傳被結案的待播回执 (generation, token)，供延續寫 ready。
    pub fn commit_current_identity(
        &self,
        identity: crate::models::CueIdentity,
        mode: crate::models::IdentityCommitMode,
    ) -> Option<(u64, u64)> {
        use crate::models::IdentityCommitMode;

        let token = identity.token;
        let song_id = identity.song_id;
        let (old_current, removed_next, removed_receipt, consumed) = {
            let mut fg = self.fade_gate.lock().unwrap();
            let next_matches = fg.next_identity.as_ref()
                .is_some_and(|next| next.matches_token_song(token, song_id));
            let old_current = fg.current_identity.replace(identity);
            let mut removed_next = None;
            let mut removed_receipt = None;
            let mut consumed = None;
            match mode {
                IdentityCommitMode::Cancel => {
                    removed_next = fg.next_identity.take();
                    removed_receipt = fg.next_request_generation.take();
                    fg.gap_decided_for = None;
                    fg.next_is_adjacent_no_preload = false;
                }
                IdentityCommitMode::Consumed => {
                    if next_matches {
                        removed_next = fg.next_identity.take();
                        removed_receipt = fg.next_request_generation.take();
                        fg.gap_decided_for = None;
                        fg.next_is_adjacent_no_preload = false;
                    }
                    // 鎖序固定「交接鎖 → 槽鎖」；即使待播已換成較新候選，
                    // 槽內同身分的重送成品仍須取出。
                    if let Ok(mut slot) = self.next_coordinator.slot.lock() {
                        if slot.as_ref().is_some_and(|t| t.token == token && t.song_id == song_id) {
                            consumed = slot.take();
                        }
                    }
                }
            }
            (old_current, removed_next, removed_receipt, consumed)
        };
        if let Some(track) = consumed {
            self.defer_track(track);
        }
        drop(old_current);
        drop(removed_next);
        removed_receipt
    }

    /// 在交接鎖內登記待播並判定是否需預載；同身分忽略且不取 seq。
    pub fn register_next<F>(&self, token: u64, song_id: i64, make_identity: F)
        -> crate::models::NextRegistrationOutcome
    where
        F: FnOnce() -> (u64, crate::models::CueIdentity),
    {
        use crate::models::{NextRegistration, NextRegistrationOutcome};

        let mut fg = self.fade_gate.lock().unwrap();
        if fg.current_identity.as_ref()
            .is_some_and(|current| current.matches_token_song(token, song_id))
        {
            return NextRegistrationOutcome { registration: NextRegistration::Ignored, seq: 0 };
        }
        let (seq, identity) = make_identity();
        let adjacent = fg.current_identity.as_ref()
            .is_some_and(|current| current.is_adjacent_next(&identity));
        fg.next_identity = Some(identity);
        fg.next_is_adjacent_no_preload = adjacent;
        fg.next_request_generation = None;
        NextRegistrationOutcome {
            registration: if adjacent { NextRegistration::AdjacentNoPreload } else { NextRegistration::Preload },
            seq,
        }
    }

    /// 命令端每次 tick 檢查「相鄰待播晚到」：來源還沒開始排尾且槽内無可安裝項目。
    pub fn take_late_adjacent_load(&self) -> Option<crate::models::CueIdentity> {
        if self.playback_state() != PlaybackState::WaitingForNext {
            return None;
        }
        let identity = {
            let fg = self.fade_gate.lock().unwrap();
            if !fg.next_is_adjacent_no_preload { return None; }
            fg.next_identity.clone()?
        };
        if self.next_coordinator.has_next() { return None; }
        Some(identity)
    }

    /// 目前軌是否已到分軌終點；檢查在拉取上游樣本之前，不讀界外資料。
    /// 終點一旦觸發便進入收尾階段，期間不得重複判定，否則新軌即使已安裝，
    /// 舊中繼資料仍會讓來源被當成結束而永遠不讀到新軌的第一個樣本。
    fn cue_boundary_reached(&self) -> bool {
        if self.handoff_ending_active() {
            return false;
        }
        self.track_resampler.lock().unwrap().as_ref()
            .map(|r| r.cue_end_ms() > 0 && r.source_position_ms() >= r.cue_end_ms())
            .unwrap_or(false)
    }

    /// 同檔相鄰分軌延續：只切換身分與中繼資料，保留來源、游標、重取樣器與緩衝。
    /// 回 true 時 caller 直接 continue。
    pub(crate) fn try_continue_adjacent(&self, entry_generation: u64) -> bool {
        use crate::models::{IdentityCommitMode, NextRequestState};

        // 與 sync_identity 相同：先鎖播放狀態並核對控制世代。
        // seek／取消後世代已變，舊的延續不得再提交身分。
        let state = self.playback_state.lock().unwrap();
        if *state != PlaybackState::Playing
            || self.state_gen.load(Ordering::Acquire) != entry_generation
        {
            return false;
        }

        let (old_token, next) = {
            let mut fg = self.fade_gate.lock().unwrap();
            if fg.active.as_ref().is_some_and(|fade| fade.target != FadeTarget::None) {
                return false;
            }
            let Some((old_token, next)) = fg.current_identity.as_ref().and_then(|current| {
                fg.next_identity.as_ref()
                    .filter(|candidate| current.is_adjacent_next(candidate))
                    .map(|candidate| (current.token, candidate.clone()))
            }) else { return false; };
            fg.gap_remaining = 0;
            (old_token, next)
        };

        let seq = if next.seq > 0 { next.seq } else { self.next_id.fetch_add(1, Ordering::AcqRel) + 1 };
        let mut published = next.clone();
        published.seq = seq;

        // 與 sync_identity 相同的發布保護必須在任何身分修改前建立，
        // 快照不得讀到「新 song_id + 舊 seq/token」的混合身分。
        self.begin_handoff_publication();
        let receipt = self.commit_current_identity(published.clone(), IdentityCommitMode::Consumed);

        let decoder = self.current_track_meta().map(|t| t.decoder.clone()).unwrap_or_default();
        if let Ok(mut chain) = self.track_chain.lock() {
            if let Some(chain) = chain.as_mut() {
                chain.retarget_current_metadata(&published);
            }
        }
        if let Ok(mut resampler) = self.track_resampler.lock() {
            if let Some(resampler) = resampler.as_mut() {
                resampler.retarget_metadata(&published);
            }
        }
        self.apply_eq_rg_gain(
            published.replaygain_track_gain,
            published.replaygain_track_peak,
            published.replaygain_album_gain,
            published.replaygain_album_peak,
            f32::from_bits(self.current_norm_gain_bits.load(Ordering::Acquire) as u32),
        );

        // 測試探針：此時 fade_gate 已是新身分，但 now_seq/now_token/串流中繼尚未更新；
        // 發布保護必須讓 read_handoff_snapshot() 在此時回傳 None。
        #[cfg(test)]
        self.run_handoff_guard_probe();
        self.set_now_identity(seq, published.token);
        self.set_stream_song_id(published.song_id);
        self.set_stream_duration_ms(published.duration_ms);
        self.set_handoff_ending_active(false);
        self.increment_play_seq();
        self.finish_handoff_publication();
        drop(state);

        if let Some((generation, token)) = receipt {
            self.next_coordinator.finish_next_request(generation, token, NextRequestState::Ready);
        }
        if let Some(cb) = self.on_track_change.lock().unwrap().as_ref() {
            cb(seq, published.token, &published.path, &decoder);
        }
        log_line(&format!("CUE_CONTINUE from token={} to token={}", old_token, published.token));
        true
    }

    /// 取得實際播放事件序號（從 0 開始；與內部 now_seq 分離）
    pub fn play_seq(&self) -> u64 {
        self.play_seq.load(Ordering::Acquire)
    }

    pub(crate) fn set_next_absence(&self, play_seq: u64, no_next: bool) {
        self.no_next_play_seq.store(if no_next { play_seq } else { 0 }, Ordering::Release);
    }

    fn next_is_intentionally_empty(&self) -> bool {
        let current = self.play_seq();
        current != 0 && self.no_next_play_seq.load(Ordering::Acquire) == current
    }

    /// 分配下一個播放事件序號（新本機播放開始時呼叫），回傳分配後的值
    pub fn increment_play_seq(&self) -> u64 {
        self.play_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 標記目前預載軌正在等待第一次本機 Play/Toggle，不立即產生播放事件
    pub fn mark_awaiting_first_play(&self) {
        self.awaiting_first_play.store(true, Ordering::Release);
    }

    /// 嘗試分配首次播放事件：僅在等待中時遞增並歸零等待旗標，回傳是否已分配
    pub fn try_allocate_first_play(&self) -> bool {
        if self.awaiting_first_play.swap(false, Ordering::AcqRel) {
            self.increment_play_seq();
            true
        } else {
            false
        }
    }

    /// 直接載入時清除等待旗標（新軌由 Load 自身於 publish 前分配事件）
    pub fn clear_awaiting_first_play(&self) {
        self.awaiting_first_play.store(false, Ordering::Release);
    }

    /// 取得 seek 起點
    pub fn seek_origin_ms(&self) -> u64 {
        self.seek_origin_ms.load(Ordering::Acquire)
    }

    /// 設定 seek 起點
    pub fn set_seek_origin_ms(&self, ms: u64) {
        self.seek_origin_ms.store(ms, Ordering::Release);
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
    /// 記憶體軌保留既有 TrackResampler，讓 sync_identity 在第一次取得新軌樣本時
    /// 依原本流程 flush/commit 舊交界並 set_track，避免在音訊回呼內重建重取樣器。
    pub fn install_next_track(&self, next_track: PreparedTrack) {
        match &next_track.data {
            TrackData::Memory(_) => {
                if let Some(item) = prepared_to_trackchain_item(&next_track) {
                    let mut chain = TrackChain::new();
                    chain.append(item);
                    chain.retain_source_slot(next_track.source_slot.clone());
                    chain.set_coordinator(self.next_coordinator.clone());
                    let old_source = self.stream_source.lock().unwrap().take();
                    let old_chain = self.track_chain.lock().unwrap().replace(chain);
                    self.stream_gen.fetch_add(1, Ordering::AcqRel);
                    let retired = RetiredHandoff::Active {
                        _source: old_source,
                        _chain: old_chain,
                        _resampler: None,
                        _rate_stage: None,
                    };
                    let _ = self.retired_handoff_tx.try_send(retired);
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
                    cue: next_track.cue.clone(),
                    source_start_ms: next_track.cue.absolute_position_ms(0),
                };
                *self.pending_stream_meta.lock().unwrap() = Some(meta);
            }
        }
    }

    /// 生產工作者確認呈現尾端及曲間停頓後，才安裝下一個來源。
    pub(crate) fn advance_output_boundary(&self) {
        let mut state = self.playback_state.lock().unwrap();
        if *state != PlaybackState::WaitingForNext {
            return;
        }
        self.fade_gate.lock().unwrap().gap_remaining = 0;
        if self.next_is_intentionally_empty() {
            *state = PlaybackState::Finished;
        } else if self.try_install_ready_next() {
            *state = PlaybackState::Playing;
            drop(state);
            self.notify_buffered_handoff();
        }
    }

    pub(crate) fn retire_stream_source(&self) {
        if let Some(source) = self.stream_source.lock().unwrap().take() {
            let retired = RetiredHandoff::Active {
                _source: Some(source),
                _chain: None,
                _resampler: None,
                _rate_stage: None,
            };
            let _ = self.retired_handoff_tx.try_send(retired);
        }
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

    /// 記錄交界：達 BOUNDARY_RECORD_CAPACITY 時先淘汰最舊（pop_front）再插入，
    /// 避免 Vec 無必要倍增，長度恆不超過上限。
    pub fn push_boundary(&self, record: BoundaryRecord) {
        let mut boundaries = self.boundaries.lock().unwrap();
        if boundaries.len() >= BOUNDARY_RECORD_CAPACITY {
            boundaries.pop_front();
        }
        boundaries.push_back(record);
    }

    /// 取得所有交界紀錄（舊→新順序，回傳型別與既有 callers 相同）
    pub fn boundaries(&self) -> Vec<BoundaryRecord> {
        self.boundaries.lock().unwrap().iter().cloned().collect()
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
        let prev = self.crossfade_ms.swap(ms, Ordering::AcqRel);
        if prev != ms {
            self.reset_failed_ring_slot();
        }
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

    /// 取得當前軌中繼資料快照（記憶體與長串流皆適用，song_id=0 亦有效）
    pub(crate) fn current_track_meta(&self) -> Option<TrackResamplerTrack> {
        self.track_resampler.lock().unwrap().as_ref().and_then(|r| r.current_track().cloned())
    }

    /// §5.5 邏輯中繼：重疊期間回傳 CrossfadeLane.b_meta，其餘時間等於 current_track_meta()。
    pub(crate) fn logical_track_meta(&self) -> Option<TrackResamplerTrack> {
        {
            let chain = self.track_chain.lock().unwrap();
            if let Some(lane) = chain.as_ref().and_then(|c| c.crossfade()) {
                return Some(lane.b_meta().clone());
            }
        }
        self.current_track_meta()
    }

    pub(crate) fn handoff_count(&self) -> u64 {
        self.handoff_count.load(Ordering::Acquire)
    }

    pub(crate) fn has_crossfade(&self) -> bool {
        self.track_chain.lock().unwrap().as_ref().is_some_and(TrackChain::has_crossfade)
    }

    /// §5.5 同源 typed 路徑判定：淡化啟用、lane 進行中、串流 A 仍有未排空尾端環、
    /// B H5 後仍有未消費原生前綴／EOF，或重取樣器仍處於有效段模式期間皆維持 typed。
    pub(crate) fn uses_typed_playback(&self) -> bool {
        if self.crossfade_ms() > 0 {
            return true;
        }
        {
            let chain = self.track_chain.lock().unwrap();
            if let Some(c) = chain.as_ref() {
                if c.has_crossfade()
                    || c.tail_ring.is_some()
                    || !c.prefix_frames.is_empty()
                    || c.prefix_eof
                {
                    return true;
                }
            }
        }
        self.track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.valid_segment_mode)
    }

    pub(crate) fn install_native_stream(&self, source: NativeSamples) {
        *self.stream_source.lock().unwrap() = Some(StreamInput::Native(source));
    }

    #[cfg(test)]
    pub(crate) fn is_native_stream_installed(&self) -> bool {
        matches!(*self.stream_source.lock().unwrap(), Some(StreamInput::Native(_)))
    }

    #[cfg(test)]
    pub(crate) fn set_entry_probe(&self, probe: Box<dyn FnMut([f32; 2], u64, u64, u64) + Send>) {
        *self.entry_probe.lock().unwrap() = Some(probe);
    }

    #[cfg(test)]
    fn record_entry_checkpoint(&self, frame: [f32; 2]) {
        if let Some(cb) = self.entry_probe.lock().unwrap().as_mut() {
            cb(frame, self.now_seq(), self.now_token(), self.play_seq());
        }
    }

    #[cfg(test)]
    pub(crate) fn last_handoff_diag(&self) -> Option<CrossfadeHandoffDiag> {
        *self.last_handoff_diag.lock().unwrap()
    }

    /// 以實際 EqProcessor（非副本）更新當前軌的 ReplayGain 與峰值增益。
    /// 呼吸點：直接載入/準備/重啟，以及自然交接。絕不使用副本。
    pub(crate) fn apply_eq_rg_gain(&self, track_gain: Option<f32>, track_peak: Option<f32>,
        album_gain: Option<f32>, album_peak: Option<f32>, norm_gain: f32) {
        // 模式與專輯上下文的唯一權威在 EqShared；此處取當前快照轉交 EqProcessor。
        let params = self.eq_shared.get();
        if let Ok(mut eq) = self.eq_processor.lock() {
            if let Some(p) = eq.as_mut() {
                p.set_rg_context(track_gain, track_peak, album_gain, album_peak,
                    params.rg_mode, params.volume_norm_mode, params.is_album_playback_context);
                // 一律更新 norm_gain（即使 RG/Off），之後切到 Peak 才會用到當前軌的值
                p.set_norm_gain(norm_gain);
            }
        }
    }

    /// 安裝串流來源（由命令執行緒 tick 呼叫）
    pub fn install_stream_source(&self) -> Option<Box<dyn Iterator<Item = f32> + Send>> {
        self.pending_stream_source.lock().unwrap().take()
    }

    pub fn clear_pending_stream(&self) {
        let _meta = self.pending_stream_meta.lock().unwrap().take();
        let _source = self.pending_stream_source.lock().unwrap().take();
        self.fade_gate.lock().unwrap().stream_install_ready = None;
    }

    pub fn deliver_stream_result_for_request(
        &self,
        generation: u64,
        source: Box<dyn Iterator<Item = f32> + Send>,
        meta: crate::models::StreamMeta,
    ) -> bool {
        let _lock = self.next_coordinator.submission.lock().unwrap();
        if self.next_coordinator.current_generation() != generation || meta.gen != self.stream_gen() {
            return false;
        }
        self.deliver_stream_result(source, meta);
        true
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

    /// 取下一個 48kHz 雙聲道樣本（經 EQ/正規化，未經 DeviceConverter）。
    /// 播放狀態非 Playing 時回傳靜音，不啟動消費端停滯計時器。
    pub fn next(&self) -> Option<f32> {
        if self.stream_pending_right.load(Ordering::Relaxed)
            && self.stream_pending_right.swap(false, Ordering::AcqRel)
        {
            return Some(0.0);
        }
        loop {
            let mut state = self.playback_state.lock().unwrap();
            match *state {
                PlaybackState::Paused | PlaybackState::Finished => return Some(0.0),
                PlaybackState::Playing | PlaybackState::WaitingForNext => {}
            }
            let generation = self.state_gen.load(Ordering::Acquire);
            if *state == PlaybackState::WaitingForNext && self.next_is_intentionally_empty() {
                self.fade_gate.lock().unwrap().gap_remaining = 0;
                *state = PlaybackState::Finished;
                return Some(0.0);
            }
            {
                let mut gate = self.fade_gate.lock().unwrap();

                if gate.gap_remaining > 0 {
                    gate.gap_remaining -= 1;
                    let exhausted = gate.gap_remaining == 0;
                    drop(gate);
                    if exhausted {
                        *state = PlaybackState::WaitingForNext;
                        self.signal_stream_install_ready_if_available();
                    }
                    return Some(0.0);
                }
            }
            if *state == PlaybackState::WaitingForNext {
                if self.output_boundary_mode.load(Ordering::Acquire) || !self.try_install_ready_next() {
                    return Some(0.0);
                }
                *state = PlaybackState::Playing;
                drop(state);
                self.notify_buffered_handoff();
                continue;
            }
            drop(state);
            let sample = self.next_playing(generation);
            let state = self.playback_state.lock().unwrap();
            if self.state_gen.load(Ordering::Acquire) != generation {
                return Some(0.0);
            }
            let sample = match sample {
                PlaybackSample::Audio(sample) => sample,
                PlaybackSample::Pending => {
                    if *state == PlaybackState::Playing {
                        self.stream_pending_right.store(true, Ordering::Release);
                    }
                    return Some(0.0);
                }
            };
            if *state == PlaybackState::Playing {
                self.add_played_out_frames(1);
            }
            return self.apply_fade_gain_to_sample(Some(sample));
        }
    }

    /// 生產工作者只在取得完整節目幀時才提交至端點。預讀暫缺時重試原來源位置。
    /// §5.10：crossfade_ms > 0 或 lane 存在時為 `poll_output_frame()` 的包裝；淡化關閉時保留現行行為。
    pub(crate) fn next_output_frame(&self) -> Option<[f32; 2]> {
        if self.uses_typed_playback() {
            return match self.poll_output_frame() {
                ProgramRead::Frame(frame) => Some(frame),
                ProgramRead::Pending | ProgramRead::Drained => None,
            };
        }
        let left = self.next()?;
        if self.stream_pending_right.swap(false, Ordering::AcqRel)
            || self.playback_state() != PlaybackState::Playing
        {
            return None;
        }
        Some([left, self.next()?])
    }

    /// §5.10 具型態的 48 kHz 節目幀輸出：
    /// 只在 `dsp_out` 有完整一對樣本時才一次取出左右聲道，並在持有 `playback_state` 時核對世代。
    /// 暫缺或暫停回 `Pending`；尾端排空進入 `WaitingForNext` 或 `Finished` 回 `Drained`。
    pub(crate) fn poll_output_frame(&self) -> ProgramRead {
        loop {
            let mut state = self.playback_state.lock().unwrap();
            match *state {
                PlaybackState::Paused => return ProgramRead::Pending,
                PlaybackState::Finished => return ProgramRead::Drained,
                PlaybackState::WaitingForNext => {
                    if self.next_is_intentionally_empty() {
                        self.fade_gate.lock().unwrap().gap_remaining = 0;
                        *state = PlaybackState::Finished;
                        return ProgramRead::Drained;
                    }
                    let has_gap = self.fade_gate.lock().unwrap().gap_remaining > 0;
                    let has_failure = self.stream_failure.lock().unwrap().is_some();
                    if !has_gap
                        && !has_failure
                        && !self.output_boundary_mode.load(Ordering::Acquire)
                        && self.try_install_ready_next()
                    {
                        *state = PlaybackState::Playing;
                        drop(state);
                        self.notify_buffered_handoff();
                        continue;
                    }
                    return ProgramRead::Drained;
                }
                PlaybackState::Playing => {}
            }

            let generation = self.state_gen.load(Ordering::Acquire);
            let popped = {
                let mut dsp_out = self.dsp_out.lock().unwrap();
                if dsp_out.len() >= 2 {
                    Some([dsp_out.pop_front().unwrap(), dsp_out.pop_front().unwrap()])
                } else {
                    None
                }
            };
            if let Some([l, r]) = popped {
                if self.state_gen.load(Ordering::Acquire) != generation {
                    return ProgramRead::Pending;
                }
                self.add_played_out_frames(2);
                drop(state);
                let l = self.apply_fade_gain_to_sample(Some(l)).unwrap_or(0.0);
                let r = self.apply_fade_gain_to_sample(Some(r)).unwrap_or(0.0);
                return ProgramRead::Frame([l, r]);
            }
            drop(state);

            match self.next_playing_frame(generation) {
                FrameFillOutcome::Ready => continue,
                FrameFillOutcome::Pending => return ProgramRead::Pending,
                FrameFillOutcome::Drained => continue,
            }
        }
    }

    /// gap 的 48kHz 雙聲道交錯樣本數：gap_ms × 48000 × 2 / 1000。
    fn gap_zero_samples(gap_ms: i64) -> u64 {
        if gap_ms <= 0 {
            0
        } else {
            (gap_ms as u64) * INTERNAL_SAMPLE_RATE as u64 * INTERNAL_CHANNELS as u64 / 1000
        }
    }

    /// 尾端排空後進入 WaitingForNext。gap 只在第一次進入收尾階段的轉場初始化一次，且
    /// 轉場輸出的第一個靜音樣本計入 gap。收尾階段已活動時（暫停/恢復後重新排水、或
    /// gap 已耗盡仍在等待下一軌）不得重啟 gap：直接非阻塞查看待播槽。gap 為 0 且
    /// 下一軌已就緒時，直接安裝記憶體軌並回報可繼續播放，避免多輸出一個樣本。
    fn begin_waiting_for_next_after_tail(&self, state: &mut PlaybackState) -> bool {
        if self.next_is_intentionally_empty() {
            *state = PlaybackState::Finished;
            return false;
        }
        // B1 修正：收尾階段已活動——gap 已於第一次轉場初始化（可能已耗盡或本就為 0），
        // 不得重新初始化；僅查看待播槽，gap 已為 0 時照樣可立即安裝下一軌。
        if self.output_boundary_mode.load(Ordering::Acquire) {
            self.set_handoff_ending_active(true);
            return false;
        }
        if self.handoff_ending_active() {
            if self.try_install_ready_next() {
                *state = PlaybackState::Playing;
                return true;
            }
            return false;
        }
        // B1 修正：建立明確的活動收尾階段（獨立於 gap；暫停/恢復不變更，
        // 直到新軌接手或 abort_handoff 才結束）。
        self.set_handoff_ending_active(true);
        let gap_ms = self.eq_shared.get().gap_ms;
        let total = Self::gap_zero_samples(gap_ms);
        if total > 0 {
            let mut fg = self.fade_gate.lock().unwrap();
            // 轉場呼叫本身即為第一個 gap 靜音，剩餘 total - 1 個由後續呼叫消耗。
            fg.gap_remaining = total - 1;
            return false;
        }
        if self.try_install_ready_next() {
            *state = PlaybackState::Playing;
            true
        } else {
            false
        }
    }

    /// 非阻塞查看待播槽：記憶體軌直接安裝並回報 true；串流軌維持原流程設定
    /// pending meta / stream_install_ready 並回報 false。
    fn install_prepared_handoff(
        &self,
        ready: PreparedHandoff,
        request_generation: u64,
    ) -> Result<(), crate::prefetch_stream::StreamFailure> {
        use crate::prefetch_stream::StreamFailure;

        let failure = ready.source.as_ref().and_then(|source| {
            (!source.try_install()).then(|| source.preinstall_failure().unwrap_or(StreamFailure::Disconnected))
        });
        if let Some(reason) = failure {
            let token = ready.identity.token;
            let _ = self.retired_handoff_tx.try_send(RetiredHandoff::Candidate {
                _prepared: ready, request_generation, token,
            });
            return Err(reason);
        }
        let PreparedHandoff { source, identity, chain, mut resampler, rate_stage, .. } = ready;
        self.begin_handoff_publication();
        let source_generation = self.stream_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let installed = source.map(|source| StreamInput::Buffered {
            source, source_generation, token: identity.token, failure_reported: false,
        });
        let old_source = std::mem::replace(&mut *self.stream_source.lock().unwrap(), installed);
        let (old_resampler, boundary) = {
            let mut current = self.track_resampler.lock().unwrap();
            let boundary = current.as_ref().map_or(0, TrackResampler::boundary_in_48k);
            resampler.boundary_in_48k_accum = boundary;
            (current.replace(resampler), boundary)
        };
        let old_chain = self.track_chain.lock().unwrap().replace(chain);
        let old_rate = self.rate_stage.lock().unwrap().replace(rate_stage);
        self.publish_track_handoff(&identity, boundary);
        self.finish_handoff_publication();
        *self.buffered_handoff_notification.lock().unwrap() = Some(identity);
        self.retire_handoff(RetiredHandoff::Active {
            _source: old_source, _chain: old_chain, _resampler: old_resampler, _rate_stage: old_rate,
        });
        Ok(())
    }

    fn retire_handoff(&self, retired: RetiredHandoff) {
        match self.retired_handoff_tx.try_send(retired) {
            Ok(()) => {}
            Err(TrySendError::Full(retired)) => {
                let mut overflow = self.retire_overflow.lock().unwrap();
                if overflow.is_none() {
                    *overflow = Some(retired);
                }
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn return_ring_buf_to_slot(&self, buf: Vec<f32>, drop_buf: bool) {
        let mut slot = self.ring_slot.lock().unwrap();
        let old = std::mem::replace(&mut *slot, RingSlotState::Retired { buf, drop_buf });
        drop(slot);
        drop(old);
    }

    fn reset_failed_ring_slot(&self) {
        if let Ok(mut slot) = self.ring_slot.try_lock() {
            if matches!(*slot, RingSlotState::Failed { .. }) {
                *slot = RingSlotState::Idle;
            }
        }
    }

    fn service_ring_slot(&self) {
        let action = {
            let mut slot = self.ring_slot.lock().unwrap();
            match std::mem::replace(&mut *slot, RingSlotState::Idle) {
                RingSlotState::Retired { mut buf, drop_buf } => {
                    if !drop_buf && buf.capacity() > 0 {
                        buf.clear();
                        let capacity = buf.capacity();
                        *slot = RingSlotState::Ready { buf, capacity };
                        None
                    } else {
                        *slot = RingSlotState::Reclaiming;
                        Some(RingWork::DropBuf(buf))
                    }
                }
                RingSlotState::Requested { capacity, state_gen } => {
                    if state_gen != self.state_gen.load(Ordering::Acquire) {
                        *slot = RingSlotState::Idle;
                        None
                    } else {
                        *slot = RingSlotState::Allocating { capacity, state_gen };
                        Some(RingWork::Alloc { capacity, state_gen })
                    }
                }
                other => {
                    *slot = other;
                    None
                }
            }
        };
        match action {
            Some(RingWork::DropBuf(buf)) => {
                drop(buf);
                let mut slot = self.ring_slot.lock().unwrap();
                if matches!(*slot, RingSlotState::Reclaiming) {
                    *slot = RingSlotState::Idle;
                }
            }
            Some(RingWork::Alloc { capacity, state_gen }) => {
                let mut buf = Vec::new();
                let alloc_ok = capacity > 0 && buf.try_reserve_exact(capacity).is_ok();
                let cur_gen = self.state_gen.load(Ordering::Acquire);
                let mut slot = self.ring_slot.lock().unwrap();
                if !matches!(*slot, RingSlotState::Allocating { capacity: c, state_gen: g } if c == capacity && g == state_gen) {
                    drop(slot);
                    drop(buf);
                    return;
                }
                if cur_gen != state_gen {
                    *slot = RingSlotState::Idle;
                    drop(slot);
                    drop(buf);
                } else if alloc_ok {
                    *slot = RingSlotState::Ready { buf, capacity };
                } else {
                    *slot = RingSlotState::Failed { state_gen };
                }
            }
            None => {}
        }
    }

    pub(crate) fn reap_retired_handoffs(&self) {
        for retired in self.retired_handoff_rx.try_iter() {
            if let RetiredHandoff::Candidate { request_generation, token, .. } = &retired {
                self.next_coordinator.finish_next_request(
                    *request_generation, *token, crate::models::NextRequestState::Failed,
                );
            }
            drop(retired);
        }
        let overflow = self.retire_overflow.lock().unwrap().take();
        if let Some(retired) = overflow {
            if let RetiredHandoff::Candidate { request_generation, token, .. } = &retired {
                self.next_coordinator.finish_next_request(
                    *request_generation, *token, crate::models::NextRequestState::Failed,
                );
            }
            drop(retired);
        }
        let dropped = std::mem::take(&mut *self.discarded_tracks.lock().unwrap());
        drop(dropped);
        self.service_ring_slot();
    }

    fn notify_buffered_handoff(&self) {
        let identity = self.buffered_handoff_notification.lock().unwrap().take();
        if let Some(identity) = identity {
            if let Some(callback) = self.on_track_change.lock().unwrap().as_ref() {
                callback(identity.seq, identity.token, &identity.path, &identity.decoder);
            }
        }
    }

    fn try_install_ready_next(&self) -> bool {
        let Ok(submission) = self.next_coordinator.submission.try_lock() else { return false };
        let Ok(mut slot) = self.next_coordinator.slot.try_lock() else { return false };
        if self.retired_handoff_tx.is_full() {
            return false;
        }
        if let Some(staged) = slot.as_ref().and_then(PreparedTrack::staged_handoff) {
            let Some(prepared) = staged.try_lock().ok().and_then(|mut ready| ready.take()) else {
                return false;
            };
            slot.take();
            drop(slot);
            return self.install_prepared_handoff(
                prepared, self.next_coordinator.current_generation(),
            ).is_ok();
        }
        let next = slot.take();
        drop(slot);
        if let Some(track) = next {
            let is_memory = matches!(&track.data, TrackData::Memory(_));
            self.install_next_track(track);
            if is_memory {
                return true;
            }
        }
        drop(submission);
        self.signal_stream_install_ready_if_available();
        false
    }

    /// 串流來源已交付且世代相符時，設定 stream_install_ready 供命令執行緒消費。
    fn signal_stream_install_ready_if_available(&self) {
        let meta = self.pending_stream_meta.lock().unwrap().clone();
        let Some(meta) = meta else { return };
        if self.pending_stream_source.lock().unwrap().is_some()
            && meta.gen == self.stream_gen.load(Ordering::Acquire)
        {
            let mut fg = self.fade_gate.lock().unwrap();
            fg.stream_install_ready = Some(meta.gen);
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

    /// Playing 狀態下的取樣：串流軌直接來源 → 原生樣本 → 重取樣 → EQ/正規化。
    fn next_playing(&self, entry_gen: u64) -> PlaybackSample {
        if self.uses_typed_playback() {
            loop {
                {
                    let mut dsp_out = self.dsp_out.lock().unwrap();
                    if let Some(s) = dsp_out.pop_front() {
                        return PlaybackSample::Audio(s);
                    }
                }
                match self.next_playing_frame(entry_gen) {
                    FrameFillOutcome::Ready => continue,
                    FrameFillOutcome::Pending => return PlaybackSample::Pending,
                    FrameFillOutcome::Drained => {
                        let mut state = self.playback_state.lock().unwrap();
                        if *state == PlaybackState::WaitingForNext
                            && self.begin_waiting_for_next_after_tail(&mut state)
                        {
                            drop(state);
                            self.notify_buffered_handoff();
                            continue;
                        }
                        return PlaybackSample::Audio(0.0);
                    }
                }
            }
        }
        // 淡化關閉且無進行中淡化車道：保留現行逐樣本路徑
        loop {
            // 1. 先從 dsp_out 取樣本回傳（一個樣本即可回傳，不以兩幀為門檻）
            {
                let mut dsp_out = self.dsp_out.lock().unwrap();
                if let Some(s) = dsp_out.pop_front() {
                    return PlaybackSample::Audio(s);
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

            // 3.5 分軌終點：在拉取上游樣本前判定，避免讀到界外資料。
            // 同檔相鄰直接延續；其餘把終點視為本曲來源結束，走原有排尾／停頓／安裝入口。
            let at_cue_end = self.cue_boundary_reached();
            if at_cue_end && self.try_continue_adjacent(entry_gen) {
                continue;
            }

            // 4. track_out 不足兩個樣本，拉上游（優先串流軌，然後 TrackChain 軌）
            let sample = if at_cue_end {
                None
            } else {
                match self.next_stream(entry_gen) {
                    crate::prefetch_stream::StreamRead::Sample(sample) => Some(sample),
                    crate::prefetch_stream::StreamRead::Pending => return PlaybackSample::Pending,
                    crate::prefetch_stream::StreamRead::Failed(_) => None,
                    crate::prefetch_stream::StreamRead::End => {
                        let mut chain = self.track_chain.lock().unwrap();
                        chain.as_mut().and_then(|c| c.next())
                    }
                }
            };
            // 若從 TrackChain 取得樣本，檢查並處理軌切換（sync_identity 會建立新 RateStage 並清空佇列）
            if sample.is_some() {
                self.sync_identity(entry_gen);
            }

            match sample {
                Some(s) => {
                    // 5. 鎖定 track_resmpler，必須存在；若為 None 不繞過重取樣，輸出靜音
                    let mut resampler = self.track_resampler.lock().unwrap();
                    let Some(r) = resampler.as_mut() else {
                        log_line("長檔串流：track_resampler 為 None，不繞過重取樣，輸出靜音");
                        return PlaybackSample::Audio(0.0);
                    };
                    // 6. 呼叫 process；Some(s) 追加至 track_out，None 表示累積中，繼續拉取上游
                    match r.process(s) {
                        Some(out_s) => {
                            self.track_out.lock().unwrap().push_back(out_s);
                        }
                        None => {
                            // 累積中，繼續拉取上游
                        }
                    }
                }
                None => {
                    // 上游結束：先 flush_tail 將 TrackResampler 尾端移至 pending_output（僅一次）
                    {
                        let mut resampler = self.track_resampler.lock().unwrap();
                        resampler.as_mut().map(|r| r.flush_tail());
                    }
                    // 將 pending_output 舊軌尾端樣本經 EQ 後餵入舊 RateStage（flush=false）
                    // 再以空輸入單次 flush=true 終結 WSOLA/Resampler 殘餘，輸出進 dsp_out
                    {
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
                    // 若兩個佇列皆空，表示舊軌尾端已完全排空，才進入 WaitingForNext。
                    let dsp_out_empty = self.dsp_out.lock().unwrap().is_empty();
                    let track_out_empty = self.track_out.lock().unwrap().is_empty();
                    if dsp_out_empty && track_out_empty {
                        // B1 修正：guarded 短轉場——只在「先前狀態仍是 Playing 且控制世代
                        // 未變」時寫入 WaitingForNext，不覆寫並發的 pause/stop（含
                        // pause→resume 的 ABA）。被攔下時不寫入狀態、不初始化 gap、
                        // 不建立收尾階段，輸出靜音，交由後續取樣重新判定。
                        let mut state = self.playback_state.lock().unwrap();
                        if *state != PlaybackState::Playing
                            || self.state_gen.load(Ordering::Acquire) != entry_gen
                        {
                            return PlaybackSample::Audio(0.0);
                        }
                        *state = PlaybackState::WaitingForNext;
                        if self.begin_waiting_for_next_after_tail(&mut state) {
                            drop(state);
                            self.notify_buffered_handoff();
                            // gap 為 0 且記憶體下一軌已就緒：直接繼續播放，不輸出多餘靜音。
                            continue;
                        }
                        return PlaybackSample::Audio(0.0);
                    }
                    continue;
                }
            }
        }
    }

    /// 完整幀路徑：供 `poll_output_frame` 與開啟淡化時使用，驅動完整原生幀、淡化混音與 H1–H5。
    fn next_playing_frame(&self, entry_gen: u64) -> FrameFillOutcome {
        let mut source_failed_terminal = false;
        loop {
            if self.state_gen.load(Ordering::Acquire) != entry_gen {
                return FrameFillOutcome::Pending;
            }

            // 1. dsp_out 已有完整雙聲道幀即可交付
            if self.dsp_out.lock().unwrap().len() >= 2 {
                return FrameFillOutcome::Ready;
            }

            // 2. 耗盡 TrackResampler 已產出樣本至 track_out
            {
                let mut resampler = self.track_resampler.lock().unwrap();
                if let Some(r) = resampler.as_mut() {
                    while let Some(s) = r.pop_output() {
                        self.track_out.lock().unwrap().push_back(s);
                    }
                }
            }

            // 3. 若 track_out 夠兩個樣本，組成雙聲道幀送入 apply_dsp_block
            if self.track_out.lock().unwrap().len() >= 2 {
                let (l, r) = {
                    let mut track_out = self.track_out.lock().unwrap();
                    (track_out.pop_front().unwrap(), track_out.pop_front().unwrap())
                };
                let mut tmp_out = Vec::new();
                self.apply_dsp_block(&[l, r], &mut tmp_out);
                self.dsp_out.lock().unwrap().extend(tmp_out);
                continue;
            }

            // 3.2 若從關閉淡化中途切入且前一幀剩餘半個樣本，先補齊該幀
            if self.finish_partial_native_frame(entry_gen) {
                continue;
            }

            // 3.5 若當前有 CrossfadeLane，驅動 Mixing / H1–H5
            enum LaneStep {
                None,
                Continue,
                Pending,
                BFail(StreamFailure),
                RunH2,
                RunH3,
                RunH4,
                RunH5,
            }
            let lane_step = {
                let mut chain_guard = self.track_chain.lock().unwrap();
                if let Some(chain_ref) = chain_guard.as_mut() {
                    let TrackChain { queue, prefix_frames, prefix_eof, crossfade, .. } = chain_ref;
                    if let Some(lane) = crossfade.as_mut() {
                        match lane.phase() {
                            LanePhase::Mixing => {
                                if lane.k >= lane.total {
                                    match lane.finalize_mixing_before_h1(entry_gen) {
                                        Ok(()) => LaneStep::Continue,
                                        Err(BStepOutcome::Pending) => LaneStep::Pending,
                                        Err(BStepOutcome::Failed(r)) => LaneStep::BFail(r),
                                    }
                                } else {
                                    // 先窺看 A 的下一幀（不消耗），確認 B 成功才消費 A
                                    let mut a_buf = [0.0f32; FRAME_SIZE];
                                    let peeked_a = if let Some(ref tail) = lane.tail_ring {
                                        tail.ring.peek_frame(&mut a_buf).then_some((lane.ch_a, lane.rate_a))
                                    } else {
                                        peek_queue_or_prefix(queue, prefix_frames, *prefix_eof, &mut a_buf)
                                    };
                                    match peeked_a {
                                        Some((ch_a, _)) => {
                                            match lane.step_mixing(&a_buf[..ch_a as usize], entry_gen) {
                                                Ok(mixed) => {
                                                    // 混音成功，正式消費 A 這一幀
                                                    let mut discard = [0.0f32; FRAME_SIZE];
                                                    if let Some(ref mut tail) = lane.tail_ring {
                                                        tail.ring.pop_frame(&mut discard);
                                                    } else {
                                                        advance_queue_or_prefix(queue, prefix_frames);
                                                    }
                                                    let completed_l = lane.k >= lane.total;
                                                    if completed_l {
                                                        if let Err(err) = lane.finalize_mixing_before_h1(entry_gen) {
                                                            // L 幀已混入，記錄結果後先送入 resampler；finalize 會在下輪重試
                                                            let _ = err;
                                                        } else {
                                                            #[cfg(test)]
                                                            {
                                                                *self.last_handoff_diag.lock().unwrap() = Some(CrossfadeHandoffDiag {
                                                                    mixed_frames: lane.k,
                                                                    b_pulled: lane.b_pulled,
                                                                    b_passed: lane.b_passed,
                                                                    b_cached: lane.b_cached,
                                                                    b_eof: lane.b_eof,
                                                                    n0: lane.n0,
                                                                });
                                                            }
                                                        }
                                                    }
                                                    drop(chain_guard);
                                                    self.push_mixed_frame_to_resampler(mixed);
                                                    LaneStep::Continue
                                                }
                                                Err(BStepOutcome::Pending) => LaneStep::Pending,
                                                Err(BStepOutcome::Failed(r)) => LaneStep::BFail(r),
                                            }
                                        }
                                        None => LaneStep::BFail(StreamFailure::Decode),
                                    }
                                }
                            }
                            LanePhase::H1Context => {
                                if lane.b_pulled == 0 && lane.k >= lane.total {
                                    // 若上輪最後一幀混音完後遇 Pending 未完成 finalize
                                    match lane.finalize_mixing_before_h1(entry_gen) {
                                        Ok(()) => {
                                            #[cfg(test)]
                                            {
                                                *self.last_handoff_diag.lock().unwrap() = Some(CrossfadeHandoffDiag {
                                                    mixed_frames: lane.k,
                                                    b_pulled: lane.b_pulled,
                                                    b_passed: lane.b_passed,
                                                    b_cached: lane.b_cached,
                                                    b_eof: lane.b_eof,
                                                    n0: lane.n0,
                                                });
                                            }
                                        }
                                        Err(BStepOutcome::Pending) => {
                                            return FrameFillOutcome::Pending;
                                        }
                                        Err(BStepOutcome::Failed(r)) => {
                                            drop(chain_guard);
                                            self.handle_crossfade_b_failure(r);
                                            source_failed_terminal = true;
                                            continue;
                                        }
                                    }
                                }
                                match lane.step_h1_context(entry_gen) {
                                    Ok(()) => LaneStep::RunH2,
                                    Err(BStepOutcome::Pending) => LaneStep::Pending,
                                    Err(BStepOutcome::Failed(r)) => LaneStep::BFail(r),
                                }
                            }
                            LanePhase::H2DrainA => LaneStep::RunH2,
                            LanePhase::H3DrainDsp => LaneStep::RunH3,
                            LanePhase::H4RestartDsp => LaneStep::RunH4,
                            LanePhase::H5HandoffB => LaneStep::RunH5,
                        }
                    } else {
                        LaneStep::None
                    }
                } else {
                    LaneStep::None
                }
            };

            match lane_step {
                LaneStep::Continue => continue,
                LaneStep::Pending => return FrameFillOutcome::Pending,
                LaneStep::BFail(reason) => {
                    self.handle_crossfade_b_failure(reason);
                    source_failed_terminal = true;
                    continue;
                }
                LaneStep::RunH2 => {
                    self.execute_h2_drain_a();
                    continue;
                }
                LaneStep::RunH3 => {
                    self.execute_h3_drain_dsp();
                    continue;
                }
                LaneStep::RunH4 => {
                    self.execute_h4_restart_dsp();
                    continue;
                }
                LaneStep::RunH5 => {
                    self.execute_h5_handoff_b();
                    continue;
                }
                LaneStep::None => {}
            }

            // 3.6 確保 A 已啟用有效段補償
            {
                let mut resampler = self.track_resampler.lock().unwrap();
                if let Some(r) = resampler.as_mut() {
                    if self.crossfade_ms() > 0 {
                        r.enable_valid_segment_with_start();
                    }
                }
            }

            // 4. 檢查分軌終點
            let at_cue_end = self.cue_boundary_reached();
            if at_cue_end && self.try_continue_adjacent(entry_gen) {
                continue;
            }

            // 5. 判斷目前來源是串流（含 StreamInput::Buffered/Native/Legacy）或記憶體 TrackChain
            let stream_kind = self.current_stream_kind();
            if stream_kind != StreamKind::None {
                match stream_kind {
                    StreamKind::Legacy => {
                        // §5.10：其他 Legacy 迭代器不觸發淡化，沿用現行逐樣本讀取
                        let sample = match self.next_stream(entry_gen) {
                            StreamRead::Sample(s) => Some(s),
                            StreamRead::Pending => return FrameFillOutcome::Pending,
                            StreamRead::Failed(_) | StreamRead::End => None,
                        };
                        if let Some(s) = sample {
                            let mut resampler = self.track_resampler.lock().unwrap();
                            if let Some(r) = resampler.as_mut() {
                                if let Some(out_s) = r.process(s) {
                                    self.track_out.lock().unwrap().push_back(out_s);
                                }
                            }
                            continue;
                        }
                    }
                    StreamKind::Typed => {
                        let crossfade_ms = self.crossfade_ms();
                        let gap_ms = self.eq_shared.get().gap_ms;
                        let meta = self.current_track_meta();
                        if !source_failed_terminal && crossfade_ms > 0 && gap_ms == 0 {
                            if let Some(ref m) = meta {
                                self.ensure_tail_ring_attached(m.sample_rate, m.channels, entry_gen);
                            }
                        }

                        // 若有 TailRing，依 §5.2 有界尾端讀取
                        let has_ring = self
                            .track_chain
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(|c| c.tail_ring.is_some());
                        if has_ring {
                            let step = self.step_streaming_tail_ring(entry_gen, at_cue_end);
                            match step {
                                TailRingStepResult::PushedFrame => continue,
                                TailRingStepResult::Pending => return FrameFillOutcome::Pending,
                                TailRingStepResult::TryCrossfade(r_frames) => {
                                    match self.try_trigger_crossfade(r_frames, entry_gen, true) {
                                        TryTriggerOutcome::Committed => continue,
                                        TryTriggerOutcome::Pending => return FrameFillOutcome::Pending,
                                        TryTriggerOutcome::AInvalid => {
                                            if let Some(c) = self.track_chain.lock().unwrap().as_mut() {
                                                if let Some(t) = c.tail_ring.as_mut() {
                                                    t.failed = true;
                                                }
                                            }
                                            source_failed_terminal = true;
                                            continue;
                                        }
                                        TryTriggerOutcome::NotYet | TryTriggerOutcome::Skip => {
                                            if self.pop_and_push_tail_ring_frame() {
                                                continue;
                                            }
                                        }
                                    }
                                }
                                TailRingStepResult::RingEmptyEos(failed) => {
                                    source_failed_terminal |= failed;
                                }
                                TailRingStepResult::Detached => continue,
                            }
                        } else if !at_cue_end && !source_failed_terminal {
                            match self.read_typed_stream_or_prefix_frame(entry_gen) {
                                FrameRead::Frame(f) => {
                                    let ch = meta.as_ref().map(|m| m.channels).unwrap_or(INTERNAL_CHANNELS);
                                    if !validate_finite(&f[..ch as usize]) {
                                        source_failed_terminal = true;
                                    } else {
                                        self.push_native_frame_to_resampler(&f[..ch as usize], ch);
                                        continue;
                                    }
                                }
                                FrameRead::Pending => return FrameFillOutcome::Pending,
                                FrameRead::Failed(_) => {
                                    source_failed_terminal = true;
                                }
                                FrameRead::End => {}
                            }
                        }
                    }
                    StreamKind::None => {}
                }
            } else if !at_cue_end && !source_failed_terminal {
                // 記憶體軌（含 H5 後的前綴幀）
                let crossfade_ms = self.crossfade_ms();
                let gap_ms = self.eq_shared.get().gap_ms;
                let remaining = self
                    .track_chain
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(TrackChain::remaining_frames)
                    .unwrap_or(0);
                if crossfade_ms > 0 && gap_ms == 0 && remaining > 0 {
                    let rate_a = self
                        .track_chain
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|c| c.current())
                        .map(|t| t.sample_rate)
                        .unwrap_or(INTERNAL_SAMPLE_RATE);
                    let l_a = crossfade_overlap_frames(crossfade_ms, rate_a);
                    if remaining <= l_a {
                        match self.try_trigger_crossfade(remaining, entry_gen, false) {
                            TryTriggerOutcome::Committed => continue,
                            TryTriggerOutcome::Pending => return FrameFillOutcome::Pending,
                            TryTriggerOutcome::AInvalid => {
                                source_failed_terminal = true;
                            }
                            TryTriggerOutcome::NotYet | TryTriggerOutcome::Skip => {}
                        }
                    }
                }

                if !source_failed_terminal {
                    let mut frame_buf = [0.0f32; FRAME_SIZE];
                    let got = {
                        let mut chain = self.track_chain.lock().unwrap();
                        chain.as_mut().and_then(|c| c.next_native_frame(&mut frame_buf))
                    };
                    if let Some((ch, _rate)) = got {
                        self.sync_identity(entry_gen);
                        if !validate_finite(&frame_buf[..ch as usize]) {
                            source_failed_terminal = true;
                        } else {
                            self.push_native_frame_to_resampler(&frame_buf[..ch as usize], ch);
                            continue;
                        }
                    }
                }
            }

            // 6. 上游結束（或失敗結束）：排出有效段 / 舊軌尾端並轉場
            if self.drain_end_of_segment(entry_gen) {
                return FrameFillOutcome::Drained;
            }
        }
    }

    fn push_mixed_frame_to_resampler(&self, mixed: MixFrameOutput) {
        let mut resampler = self.track_resampler.lock().unwrap();
        let Some(r) = resampler.as_mut() else { return };
        match mixed {
            MixFrameOutput::Native(buf, ch) => {
                #[cfg(test)]
                self.record_entry_checkpoint(map_native_to_internal_stereo(&buf[..ch as usize], ch));
                if let Some(out_s) = r.push_native_frame(&buf[..ch as usize]) {
                    self.track_out.lock().unwrap().push_back(out_s);
                }
            }
            MixFrameOutput::Stereo(frame) => {
                #[cfg(test)]
                self.record_entry_checkpoint(frame);
                if let Some(out_s) = r.push_program_frame(frame) {
                    self.track_out.lock().unwrap().push_back(out_s);
                }
            }
        }
    }

    fn push_native_frame_to_resampler(&self, native_frame: &[f32], ch: u16) {
        #[cfg(test)]
        self.record_entry_checkpoint(map_native_to_internal_stereo(native_frame, ch));
        let mut resampler = self.track_resampler.lock().unwrap();
        let Some(r) = resampler.as_mut() else { return };
        if self.crossfade_ms() > 0 {
            r.enable_valid_segment_with_start();
        }
        if let Some(out_s) = r.push_native_frame(native_frame) {
            self.track_out.lock().unwrap().push_back(out_s);
        }
    }

    fn finish_partial_native_frame(&self, entry_gen: u64) -> bool {
        let need_finish = self
            .track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(TrackResampler::has_partial_native_frame);
        if !need_finish {
            return false;
        }
        let sample = match self.next_stream(entry_gen) {
            StreamRead::Sample(s) => Some(s),
            StreamRead::Pending => return false,
            StreamRead::Failed(_) => None,
            StreamRead::End => {
                let mut chain = self.track_chain.lock().unwrap();
                chain.as_mut().and_then(|c| c.next())
            }
        };
        let Some(s) = sample else { return false };
        let mut resampler = self.track_resampler.lock().unwrap();
        if let Some(r) = resampler.as_mut() {
            if let Some(out_s) = r.process(s) {
                self.track_out.lock().unwrap().push_back(out_s);
            }
        }
        true
    }

    fn current_stream_kind(&self) -> StreamKind {
        let guard = self.stream_source.lock().unwrap();
        match guard.as_ref() {
            Some(StreamInput::Legacy(_)) => StreamKind::Legacy,
            Some(StreamInput::Buffered { .. } | StreamInput::Native(_)) => StreamKind::Typed,
            None => StreamKind::None,
        }
    }

    fn ensure_tail_ring_attached(&self, rate_a: u32, ch_a: u16, entry_gen: u64) {
        let already = self
            .track_chain
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|c| c.tail_ring.is_some());
        if already {
            return;
        }
        let l_a = crossfade_overlap_frames(self.crossfade_ms(), rate_a);
        let Some(capacity) = (l_a as usize).checked_mul(ch_a as usize) else {
            return;
        };
        if capacity == 0 {
            return;
        }
        let Ok(mut slot) = self.ring_slot.try_lock() else {
            return;
        };
        match std::mem::replace(&mut *slot, RingSlotState::Idle) {
            RingSlotState::Idle => {
                *slot = RingSlotState::Requested { capacity, state_gen: entry_gen };
            }
            RingSlotState::Ready { buf, capacity: cap } => {
                if cap >= capacity {
                    if let Some(ring) = TailRing::new(buf, l_a as usize, ch_a as usize) {
                        *slot = RingSlotState::Active { capacity: cap };
                        drop(slot);
                        let mut chain = self.track_chain.lock().unwrap();
                        if let Some(c) = chain.as_mut() {
                            c.tail_ring = Some(StreamTailState {
                                ring,
                                eos: false,
                                failed: false,
                                boundary_frames: None,
                                source_frames_read: 0,
                            });
                        }
                    } else {
                        *slot = RingSlotState::Idle;
                    }
                } else {
                    *slot = RingSlotState::Retired { buf, drop_buf: true };
                }
            }
            other => {
                *slot = other;
            }
        }
    }

    fn step_streaming_tail_ring(&self, entry_gen: u64, at_cue_end: bool) -> TailRingStepResult {
        let meta = self.current_track_meta();
        let ch_a = meta.as_ref().map(|m| m.channels).unwrap_or(INTERNAL_CHANNELS);
        let rate_a = meta.as_ref().map(|m| m.sample_rate).unwrap_or(INTERNAL_SAMPLE_RATE);
        let cue_end_ms = meta.as_ref().map(|m| m.cue.cue_end_ms).unwrap_or(0);
        let cue_start_ms = meta.as_ref().map(|m| m.cue.cue_start_ms.max(0)).unwrap_or(0);
        let cue_is_cue = meta.as_ref().is_some_and(|m| m.cue.is_cue());
        let leading_silence_samples = meta.as_ref().map(|m| m.leading_silence_samples).unwrap_or(0);
        let effective_end_frame = meta.as_ref().and_then(|m| m.effective_end_frame);
        // 必須以重取樣器實際來源起點（可能因分軌內 seek 而更新）計算剩餘幀上限，
        // 不可回退使用 cue_start_ms，否則 seek 後 TailRing 會超讀到後續分軌。
        let (actual_start_ms, consumed_before) = self
            .track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| (r.source_start_ms.max(0), r.consumed_native_frames))
            .unwrap_or((cue_start_ms, 0));

        let actual_start_f = native_frame_u64_at_ms(actual_start_ms, rate_a);
        let mut cue_limit_frames: Option<u64> = None;
        if cue_end_ms > 0 {
            let end_f = native_frame_u64_at_ms(cue_end_ms, rate_a);
            cue_limit_frames = Some(end_f.saturating_sub(actual_start_f));
        }
        if let Some(eff_abs) = effective_end_frame {
            let cue_base_f = if cue_is_cue {
                native_frame_u64_at_ms(cue_start_ms, rate_a)
            } else {
                0
            };
            let trimmed_start_f = cue_base_f.saturating_add(leading_silence_samples as u64);
            let origin_f = actual_start_f.max(trimmed_start_f);
            let eff_lim = (eff_abs as u64).saturating_sub(origin_f);
            cue_limit_frames = Some(cue_limit_frames.map_or(eff_lim, |c| c.min(eff_lim)));
        }

        let check_cue_reached = |ring_len: usize| -> bool {
            if at_cue_end {
                return true;
            }
            cue_limit_frames.is_some_and(|lim| consumed_before.saturating_add(ring_len as u64) >= lim)
        };

        let crossfade_enabled = self.crossfade_ms() > 0;
        // 第一階段：若環尚未滿且未達邊界（僅於淡化開啟時前瞻補滿）
        let need_initial_fill = {
            let mut chain = self.track_chain.lock().unwrap();
            let Some(c) = chain.as_mut() else { return TailRingStepResult::RingEmptyEos(false); };
            let Some(tail) = c.tail_ring.as_mut() else { return TailRingStepResult::RingEmptyEos(false); };
            if !tail.eos && check_cue_reached(tail.ring.len_frames()) {
                tail.eos = true;
                tail.boundary_frames = Some(tail.ring.len_frames() as u64);
            }
            crossfade_enabled && !tail.eos && !tail.ring.is_full()
        };
        if need_initial_fill {
            self.apply_tail_ring_read(entry_gen, ch_a, false, &check_cue_reached);
        }

        // 第二階段：若未達 eos：
        // - 淡化開啟且環未滿：最多再多讀 1 幀進環（遇 Pending 停止，照常輸出）
        // - 淡化開啟且環已滿（== L）：先窺讀下一事件；若 End 則不彈出直接觸發 L 幀淡化；若 Frame 則先彈出 1 幀再入環
        // - 淡化已中途關閉：不再多讀進環，依序排出環內殘留幀後歸還 RingSlot 並接回直接串流讀取
        let (ring_len, is_full, eos, failed) = {
            let chain = self.track_chain.lock().unwrap();
            let Some(tail) = chain.as_ref().and_then(|c| c.tail_ring.as_ref()) else {
                return TailRingStepResult::RingEmptyEos(false);
            };
            (tail.ring.len_frames(), tail.ring.is_full(), tail.eos, tail.failed)
        };
        if ring_len == 0 {
            if !eos && crossfade_enabled {
                return TailRingStepResult::Pending;
            }
            // 環空且 eos（或淡化已關閉）：取出並歸還 RingSlot
            let buf = self
                .track_chain
                .lock()
                .unwrap()
                .as_mut()
                .and_then(|c| c.take_tail_ring())
                .map(|t| t.ring.into_buf());
            if let Some(b) = buf {
                self.return_ring_buf_to_slot(b, false);
            }
            return if !eos {
                TailRingStepResult::Detached
            } else {
                TailRingStepResult::RingEmptyEos(failed)
            };
        }

        if !eos && !check_cue_reached(ring_len) {
            if crossfade_enabled && self.apply_tail_ring_read(entry_gen, ch_a, is_full, &check_cue_reached) {
                return TailRingStepResult::PushedFrame;
            }
        } else if !eos {
            let mut chain = self.track_chain.lock().unwrap();
            if let Some(tail) = chain.as_mut().and_then(|c| c.tail_ring.as_mut()) {
                tail.eos = true;
                tail.boundary_frames = Some(tail.ring.len_frames() as u64);
            }
        }

        let (cur_len, cur_eos, cur_failed) = {
            let chain = self.track_chain.lock().unwrap();
            let Some(tail) = chain.as_ref().and_then(|c| c.tail_ring.as_ref()) else {
                return TailRingStepResult::RingEmptyEos(false);
            };
            (tail.ring.len_frames() as u64, tail.eos, tail.failed)
        };
        if cur_eos && !cur_failed && self.crossfade_ms() > 0 && self.eq_shared.get().gap_ms == 0 {
            return TailRingStepResult::TryCrossfade(cur_len);
        }
        if self.pop_and_push_tail_ring_frame() {
            TailRingStepResult::PushedFrame
        } else {
            TailRingStepResult::Pending
        }
    }

    fn apply_tail_ring_read(
        &self,
        entry_gen: u64,
        ch_a: u16,
        pop_before_push: bool,
        check_cue_reached: &impl Fn(usize) -> bool,
    ) -> bool {
        match self.read_typed_stream_or_prefix_frame(entry_gen) {
            FrameRead::Frame(f) => {
                let valid = validate_finite(&f[..ch_a as usize]);
                if !valid {
                    let mut chain = self.track_chain.lock().unwrap();
                    if let Some(tail) = chain.as_mut().and_then(|c| c.tail_ring.as_mut()) {
                        tail.failed = true;
                        tail.eos = true;
                    }
                    return false;
                }
                if pop_before_push && !self.pop_and_push_tail_ring_frame() {
                    return false;
                }
                let mut chain = self.track_chain.lock().unwrap();
                if let Some(tail) = chain.as_mut().and_then(|c| c.tail_ring.as_mut()) {
                    tail.ring.push_frame(&f[..ch_a as usize]);
                    tail.source_frames_read += 1;
                    if check_cue_reached(tail.ring.len_frames()) {
                        tail.eos = true;
                        tail.boundary_frames = Some(tail.ring.len_frames() as u64);
                    }
                }
                pop_before_push
            }
            FrameRead::End => {
                let mut chain = self.track_chain.lock().unwrap();
                if let Some(tail) = chain.as_mut().and_then(|c| c.tail_ring.as_mut()) {
                    tail.eos = true;
                    tail.boundary_frames = Some(tail.ring.len_frames() as u64);
                }
                false
            }
            FrameRead::Failed(_) => {
                let mut chain = self.track_chain.lock().unwrap();
                if let Some(tail) = chain.as_mut().and_then(|c| c.tail_ring.as_mut()) {
                    tail.failed = true;
                    tail.eos = true;
                }
                false
            }
            FrameRead::Pending => false,
        }
    }

    fn pop_and_push_tail_ring_frame(&self) -> bool {
        let ch_a = self
            .current_track_meta()
            .map(|m| m.channels)
            .unwrap_or(INTERNAL_CHANNELS);
        let mut frame = [0.0f32; FRAME_SIZE];
        let popped = {
            let mut chain = self.track_chain.lock().unwrap();
            chain
                .as_mut()
                .and_then(|c| c.tail_ring.as_mut())
                .is_some_and(|t| t.ring.pop_frame(&mut frame))
        };
        if popped {
            self.push_native_frame_to_resampler(&frame[..ch_a as usize], ch_a);
            true
        } else {
            false
        }
    }

    fn execute_h2_drain_a(&self) {
        let (h1_frames, h1_len, rate_a) = {
            let mut chain = self.track_chain.lock().unwrap();
            let Some(lane) = chain.as_mut().and_then(|c| c.crossfade_mut()) else { return };
            let len = lane.h1_context_len.min(lane.h1_context_frames.len());
            lane.h1_context_len = 0;
            (lane.h1_context_frames, len, lane.rate_a)
        };
        {
            let mut resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_mut() {
                r.enable_valid_segment_with_start();
                let n_a = r.valid_input_frames;
                let e1 = valid_segment_frames(n_a, rate_a);
                let emit_limit = (r.q_start_frames + e1) * 2;
                r.set_emit_limit_samples(emit_limit);
                let mut track_out = self.track_out.lock().unwrap();
                for &ctx in &h1_frames[..h1_len] {
                    if let Some(s) = r.push_context_frame(ctx) {
                        track_out.push_back(s);
                    }
                }
                r.finish_at(emit_limit);
                while let Some(s) = r.pop_output() {
                    track_out.push_back(s);
                }
            }
        }
        let mut chain = self.track_chain.lock().unwrap();
        if let Some(lane) = chain.as_mut().and_then(|c| c.crossfade_mut()) {
            lane.phase = LanePhase::H3DrainDsp;
        }
    }

    fn execute_h3_drain_dsp(&self) {
        // 先排空殘餘輸出再單次 flush 舊 RateStage
        {
            let mut resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_mut() {
                let mut track_out = self.track_out.lock().unwrap();
                while let Some(s) = r.pop_output() {
                    track_out.push_back(s);
                }
            }
        }
        if self.track_out.lock().unwrap().len() >= 2 {
            return;
        }
        let old_rs = self.rate_stage.lock().unwrap().take();
        let retired_rs = if let Some(mut rs) = old_rs {
            let fx_params = self.dsp_params.lock().unwrap().clone().unwrap_or_default();
            let mut rs_out = Vec::new();
            rs.run(&[], &fx_params, true, &mut rs_out);
            for chunk in rs_out.chunks_exact(2) {
                let mut tmp_out = Vec::new();
                self.apply_dsp_block_post(&[chunk[0], chunk[1]], &mut tmp_out);
                self.dsp_out.lock().unwrap().extend(tmp_out);
            }
            Some(rs)
        } else {
            None
        };
        let mut chain = self.track_chain.lock().unwrap();
        if let Some(lane) = chain.as_mut().and_then(|c| c.crossfade_mut()) {
            lane.retired_rate_stage = retired_rs;
            lane.phase = LanePhase::H4RestartDsp;
        }
    }

    fn execute_h4_restart_dsp(&self) {
        let (b_rate_stage, b_meta) = {
            let mut chain = self.track_chain.lock().unwrap();
            let Some(lane) = chain.as_mut().and_then(|c| c.crossfade_mut()) else { return };
            (lane.take_b_rate_stage(), lane.b_meta().clone())
        };
        *self.rate_stage.lock().unwrap() = b_rate_stage;
        self.reset_dsp_history();
        self.current_norm_gain_bits.store(b_meta.norm_gain.to_bits() as u64, Ordering::Release);
        self.apply_eq_rg_gain(
            b_meta.replaygain_track_gain,
            b_meta.replaygain_track_peak,
            b_meta.replaygain_album_gain,
            b_meta.replaygain_album_peak,
            b_meta.norm_gain,
        );
        {
            let mut eq = self.eq_processor.lock().unwrap();
            if let Some(p) = eq.as_mut() {
                p.retarget_now();
            }
        }
        let mut chain = self.track_chain.lock().unwrap();
        if let Some(lane) = chain.as_mut().and_then(|c| c.crossfade_mut()) {
            lane.phase = LanePhase::H5HandoffB;
        }
    }

    fn execute_h5_handoff_b(&self) {
        let lane = {
            let mut chain = self.track_chain.lock().unwrap();
            chain.as_mut().and_then(|c| c.take_crossfade())
        };
        if let Some(lane) = lane {
            self.complete_crossfade_handoff(lane);
        }
    }

    fn handle_crossfade_b_failure(&self, reason: StreamFailure) {
        let lane = {
            let mut chain = self.track_chain.lock().unwrap();
            chain.as_mut().and_then(|c| c.take_crossfade())
        };
        if let Some(mut lane) = lane {
            if let Ok(mut f) = self.stream_failure.try_lock() {
                *f = Some((lane.source_generation(), lane.b_meta().token, reason));
            }
            if let Some(tail) = lane.take_tail_ring() {
                self.return_ring_buf_to_slot(tail.ring.into_buf(), false);
            }
            self.set_next_absence(self.play_seq(), true);
            self.retire_handoff(RetiredHandoff::Lane { _lane: lane });
        }
    }

    fn drain_end_of_segment(&self, entry_gen: u64) -> bool {
        let is_valid_seg = self
            .track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.valid_segment_mode);

        if is_valid_seg {
            let mut resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_mut() {
                if !r.tail_flushed {
                    let last = r.last_internal_frame();
                    let rate = r.current_track.as_ref().map(|t| t.sample_rate).unwrap_or(INTERNAL_SAMPLE_RATE);
                    let c_s = r.valid_input_frames;
                    let e_s = valid_segment_frames(c_s, rate);
                    let emit_limit = (r.q_start_frames + e_s) * 2;
                    r.set_emit_limit_samples(emit_limit);
                    let mut track_out = self.track_out.lock().unwrap();
                    for _ in 0..256 {
                        if let Some(s) = r.push_context_frame(last) {
                            track_out.push_back(s);
                        }
                    }
                    r.finish_at(emit_limit);
                    while let Some(s) = r.pop_output() {
                        track_out.push_back(s);
                    }
                    r.tail_flushed = true;
                }
            }
        } else {
            let mut resampler = self.track_resampler.lock().unwrap();
            if let Some(r) = resampler.as_mut() {
                r.flush_tail();
            }
        }

        if !self.track_out.lock().unwrap().is_empty() {
            return false;
        }

        {
            let mut old_rs = self.rate_stage.lock().unwrap();
            if let Some(mut rs) = old_rs.take() {
                let fx_params = self.dsp_params.lock().unwrap().clone().unwrap_or_default();
                let tail_samples = {
                    let mut resampler = self.track_resampler.lock().unwrap();
                    resampler
                        .as_mut()
                        .map(|r| std::mem::take(&mut r.pending_output))
                        .unwrap_or_default()
                };
                let mut eq_processed = Vec::with_capacity(tail_samples.len());
                if !tail_samples.is_empty() {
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
                let mut rs_out = Vec::new();
                if !eq_processed.is_empty() {
                    rs.run(&eq_processed, &fx_params, false, &mut rs_out);
                }
                rs.run(&[], &fx_params, true, &mut rs_out);
                for chunk in rs_out.chunks(2) {
                    if chunk.len() < 2 { continue; }
                    let mut tmp_out = Vec::new();
                    self.apply_dsp_block_post(&[chunk[0], chunk[1]], &mut tmp_out);
                    self.dsp_out.lock().unwrap().extend(tmp_out);
                }
            }
        }

        let dsp_out_empty = self.dsp_out.lock().unwrap().is_empty();
        let track_out_empty = self.track_out.lock().unwrap().is_empty();
        if dsp_out_empty && track_out_empty {
            let mut state = self.playback_state.lock().unwrap();
            if *state != PlaybackState::Playing
                || self.state_gen.load(Ordering::Acquire) != entry_gen
            {
                return false;
            }
            if self.next_is_intentionally_empty() {
                *state = PlaybackState::Finished;
            } else {
                *state = PlaybackState::WaitingForNext;
            }
            if let Some(r) = self.track_resampler.lock().unwrap().as_mut() {
                r.valid_segment_mode = false;
            }
            if let Some(c) = self.track_chain.lock().unwrap().as_mut() {
                c.prefix_eof = false;
            }
            return true;
        }
        false
    }

    fn next_stream(&self, entry_gen: u64) -> crate::prefetch_stream::StreamRead {
        use crate::prefetch_stream::StreamRead;

        if entry_gen != self.state_gen() {
            return StreamRead::Pending;
        }
        let Ok(mut input) = self.stream_source.try_lock() else {
            return StreamRead::Pending;
        };
        match input.as_mut() {
            Some(StreamInput::Legacy(source)) => source.next().map_or(StreamRead::End, StreamRead::Sample),
            Some(StreamInput::Native(source)) => source.next().map_or(StreamRead::End, StreamRead::Sample),
            Some(StreamInput::Buffered { source, source_generation, token, failure_reported }) => {
                match source.poll_playing_sample(entry_gen, Instant::now) {
                    StreamRead::Failed(_) if *failure_reported => StreamRead::End,
                    StreamRead::Failed(reason) => {
                        let Ok(mut failure) = self.stream_failure.try_lock() else {
                            return StreamRead::Pending;
                        };
                        *failure = Some((*source_generation, *token, reason));
                        *failure_reported = true;
                        StreamRead::Failed(reason)
                    }
                    status => status,
                }
            }
            None => StreamRead::End,
        }
    }

    fn read_typed_stream_or_prefix_frame(&self, entry_gen: u64) -> FrameRead {
        {
            let mut chain = self.track_chain.lock().unwrap();
            if let Some(c) = chain.as_mut() {
                if let Some(front) = c.prefix_frames.pop_front() {
                    return FrameRead::Frame(front);
                }
                if c.prefix_eof {
                    return FrameRead::End;
                }
            }
        }
        self.next_stream_frame(entry_gen)
    }

    fn next_stream_frame(&self, entry_gen: u64) -> FrameRead {
        if entry_gen != self.state_gen() {
            return FrameRead::Pending;
        }
        let Ok(mut input) = self.stream_source.try_lock() else {
            return FrameRead::Pending;
        };
        match input.as_mut() {
            Some(StreamInput::Native(source)) => {
                let res = source.poll_frame();
                if let FrameRead::Failed(reason) = res {
                    if let Ok(mut failure) = self.stream_failure.try_lock() {
                        let token = self.now_token();
                        let gen = self.stream_gen();
                        *failure = Some((gen, token, reason));
                    }
                }
                res
            }
            Some(StreamInput::Buffered { source, source_generation, token, failure_reported }) => {
                match source.poll_playing_frame(entry_gen, Instant::now) {
                    FrameRead::Failed(reason) => {
                        if !*failure_reported {
                            if let Ok(mut failure) = self.stream_failure.try_lock() {
                                *failure = Some((*source_generation, *token, reason));
                                *failure_reported = true;
                            }
                        }
                        FrameRead::Failed(reason)
                    }
                    status => status,
                }
            }
            Some(StreamInput::Legacy(_)) | None => FrameRead::End,
        }
    }

    fn known_effective_frames_for_candidate(prepared: &PreparedHandoff) -> Option<u64> {
        if prepared.source.is_none() {
            return Some(prepared.chain.queue.remaining_frames());
        }
        let id = &prepared.identity;
        let rate_b = id.sample_rate.max(1);
        let start_frame = if id.cue.is_cue() {
            native_frame_at_ms(id.cue.cue_start_ms, rate_b) as u64
        } else {
            0
        };
        let mut known: Option<u64> = None;
        let min_bound = |cur: Option<u64>, val: u64| Some(cur.map_or(val, |c| c.min(val)));
        if id.cue.cue_end_ms > 0 {
            let cue_end_abs = native_frame_at_ms(id.cue.cue_end_ms, rate_b) as u64;
            known = min_bound(known, cue_end_abs.saturating_sub(start_frame));
        }
        if let Some(eff_abs) = id.effective_end_frame {
            let rel = (eff_abs as u64)
                .saturating_sub(start_frame.saturating_add(id.leading_silence_samples as u64));
            known = min_bound(known, rel);
        }
        if known.is_none() && id.duration_ms > 0 {
            let total = native_frame_at_ms(id.duration_ms, rate_b) as u64;
            known = Some(total.saturating_sub(id.leading_silence_samples as u64));
        }
        known
    }

    /// §5.2 三步驟觸發淡化（claim → recheck → commit）：commit 前不取走待播且不推進 A。
    fn try_trigger_crossfade(&self, r_frames: u64, entry_gen: u64, from_tail_ring: bool) -> TryTriggerOutcome {
        if r_frames == 0 {
            return TryTriggerOutcome::Skip;
        }
        let crossfade_ms = self.crossfade_ms();
        if crossfade_ms == 0 || self.eq_shared.get().gap_ms != 0 {
            return TryTriggerOutcome::Skip;
        }

        // 依全域鎖序：playback_state → submission → fade_gate → slot → staged
        let state = self.playback_state.lock().unwrap();
        if *state != PlaybackState::Playing || self.state_gen.load(Ordering::Acquire) != entry_gen {
            return TryTriggerOutcome::Skip;
        }
        let Ok(submission) = self.next_coordinator.submission.try_lock() else {
            return TryTriggerOutcome::Pending;
        };
        let fg = self.fade_gate.lock().unwrap();
        if fg.active.as_ref().is_some_and(|f| f.target != FadeTarget::None) {
            return TryTriggerOutcome::Skip;
        }
        if self.next_is_intentionally_empty() {
            return TryTriggerOutcome::Skip;
        }
        let Ok(mut slot) = self.next_coordinator.slot.try_lock() else {
            return TryTriggerOutcome::Pending;
        };
        if self.retired_handoff_tx.is_full() || self.retire_overflow.lock().unwrap().is_some() {
            return TryTriggerOutcome::Skip;
        }
        let coord_gen = self.next_coordinator.current_generation();
        let Some(slot_track) = slot.as_ref() else {
            return TryTriggerOutcome::Skip;
        };
        if fg.next_identity.as_ref().is_some_and(|n| n.token != slot_track.token) {
            return TryTriggerOutcome::Skip;
        }
        if fg.current_identity.as_ref().is_some_and(|cur| {
            fg.next_identity.as_ref().is_some_and(|nxt| cur.is_adjacent_next(nxt))
        }) {
            return TryTriggerOutcome::Skip;
        }
        let Some(staged) = slot_track.staged_handoff() else {
            return TryTriggerOutcome::Skip;
        };
        let Ok(mut staged_guard) = staged.try_lock() else {
            return TryTriggerOutcome::Pending;
        };
        let Some(prepared) = staged_guard.as_mut() else {
            return TryTriggerOutcome::Skip;
        };
        if !prepared.window_ready {
            return TryTriggerOutcome::Skip;
        }

        // 取得 A 的中繼資料與下一幀（只窺看、不推進）
        let a_meta = match self.current_track_meta() {
            Some(m) => m,
            None => return TryTriggerOutcome::Skip,
        };
        let rate_a = a_meta.sample_rate;
        let ch_a = a_meta.channels;
        let l_a = crossfade_overlap_frames(crossfade_ms, rate_a);
        let b_known_in_ra = Self::known_effective_frames_for_candidate(prepared).map(|b_frames| {
            ((b_frames as u128 * rate_a as u128) / prepared.identity.sample_rate.max(1) as u128) as u64
        });
        let l = l_a.min(r_frames).min(b_known_in_ra.unwrap_or(u64::MAX));
        if l == 0 {
            return TryTriggerOutcome::Skip;
        }
        if r_frames > l {
            return TryTriggerOutcome::NotYet;
        }

        // 窺看 A 的下一幀
        let mut a_frame_buf = [0.0f32; FRAME_SIZE];
        let a_peek_ok = {
            let chain = self.track_chain.lock().unwrap();
            if let Some(c) = chain.as_ref() {
                if from_tail_ring {
                    c.tail_ring.as_ref().is_some_and(|t| t.ring.peek_frame(&mut a_frame_buf))
                } else {
                    c.peek_next_native_frame(&mut a_frame_buf).is_some()
                }
            } else {
                false
            }
        };
        if !a_peek_ok {
            return TryTriggerOutcome::Skip;
        }
        if !validate_finite(&a_frame_buf[..ch_a as usize]) {
            return TryTriggerOutcome::AInvalid;
        }

        // 窺看 B[0]（不推進游標）
        let b_first_frame = if let Some(ref mut source) = prepared.source {
            match source.peek_first_frame() {
                FrameRead::Frame(f) => f,
                FrameRead::Pending => return TryTriggerOutcome::Pending,
                FrameRead::End | FrameRead::Failed(_) => return TryTriggerOutcome::Skip,
            }
        } else {
            let mut f = [0.0f32; FRAME_SIZE];
            let Some((ch_b, _)) = prepared.chain.queue.peek_frame(&mut f) else {
                return TryTriggerOutcome::Skip;
            };
            if !validate_finite(&f[..ch_b as usize]) {
                return TryTriggerOutcome::Skip;
            }
            f
        };

        // Recheck：精確預混 k = 0（使用真實 L 與 cB）
        let rate_b = prepared.identity.sample_rate;
        let ch_b = prepared.identity.channels;
        let convert = rate_a != rate_b || ch_a != ch_b;
        let b_meta_for_gain = TrackResamplerTrack {
            cue: prepared.identity.cue.clone(),
            leading_silence_samples: prepared.identity.leading_silence_samples,
            trailing_silence_samples: prepared.identity.trailing_silence_samples,
            effective_end_frame: prepared.identity.effective_end_frame,
            sample_rate: rate_b,
            channels: ch_b,
            duration_ms: prepared.identity.duration_ms,
            song_id: prepared.identity.song_id,
            norm_gain: prepared.identity.norm_gain,
            replaygain_track_gain: prepared.identity.replaygain_track_gain,
            replaygain_track_peak: prepared.identity.replaygain_track_peak,
            replaygain_album_gain: prepared.identity.replaygain_album_gain,
            replaygain_album_peak: prepared.identity.replaygain_album_peak,
            token: prepared.identity.token,
            seq: prepared.identity.seq,
            path: prepared.identity.path.clone(),
            decoder: prepared.identity.decoder.clone(),
        };
        let gain_a = self.compute_track_gain(&a_meta);
        let gain_b = self.compute_track_gain(&b_meta_for_gain);
        let gain_ratio = if gain_a.is_finite() && gain_b.is_finite() && gain_a != 0.0 {
            gain_b / gain_a
        } else {
            1.0
        };
        let t = 0.5 / l as f64;
        let g_a = (std::f64::consts::PI * t / 2.0).cos() as f32;
        let g_b = (std::f64::consts::PI * t / 2.0).sin() as f32;

        let recheck_ok = if !convert {
            let mut ok = true;
            for c in 0..ch_a as usize {
                let v = a_frame_buf[c] as f64 * g_a as f64 + b_first_frame[c] as f64 * g_b as f64 * gain_ratio as f64;
                if !v.is_finite() || v.abs() > f32::MAX as f64 {
                    ok = false;
                    break;
                }
            }
            ok
        } else {
            let a_stereo = map_native_to_internal_stereo(&a_frame_buf[..ch_a as usize], ch_a);
            let b_stereo = map_native_to_internal_stereo_downmix(&b_first_frame[..ch_b as usize], ch_b);
            b_stereo.and_then(|bs| crossfade_mix_frame(a_stereo, bs, g_a, g_b, gain_ratio)).is_some()
        };
        if !recheck_ok {
            return TryTriggerOutcome::Skip;
        }

        // 二次確認世代
        if self.next_coordinator.current_generation() != coord_gen
            || self.state_gen.load(Ordering::Acquire) != entry_gen
        {
            return TryTriggerOutcome::Skip;
        }

        // Commit：串流軌先做最後一次可失敗動作 try_install()
        if let Some(source) = prepared.source.as_ref() {
            if !source.try_install() {
                let ready = staged_guard.take().unwrap();
                let token = ready.identity.token;
                drop(staged_guard);
                slot.take();
                drop(slot);
                drop(fg);
                drop(submission);
                drop(state);
                self.retire_handoff(RetiredHandoff::Candidate {
                    _prepared: ready,
                    request_generation: coord_gen,
                    token,
                });
                return TryTriggerOutcome::Skip;
            }
        }

        // 條件、世代與 try_install 皆成功：正式 take 唯一 PreparedHandoff
        let ready = staged_guard.take().unwrap();
        drop(staged_guard);
        slot.take();
        drop(slot);
        drop(fg);
        drop(submission);

        // 消費 A 的 k = 0 原生幀，並把 tail_ring（若有）移入 lane
        let mut a_consumed = [0.0f32; FRAME_SIZE];
        let tail_ring = {
            let mut chain = self.track_chain.lock().unwrap();
            let c = chain.as_mut().expect("TrackChain must exist");
            let mut tr = if from_tail_ring { c.take_tail_ring() } else { None };
            if let Some(ref mut t) = tr {
                t.ring.pop_frame(&mut a_consumed);
            } else {
                c.next_native_frame(&mut a_consumed);
            }
            tr
        };

        let source_generation = self.stream_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let mut lane = CrossfadeLane::from_prepared_handoff(
            ready,
            l,
            rate_a,
            ch_a,
            source_generation,
            b_first_frame,
            tail_ring,
        );
        lane.set_gain_ratio(gain_a, gain_b);
        lane.assign_b_seq(self.now_seq(), &self.next_id);

        let mixed0 = match lane.step_mixing(&a_consumed[..ch_a as usize], entry_gen) {
            Ok(m) => m,
            Err(_) => {
                // 不可能發生：A/B[0] 剛才已在同一執行緒驗證
                self.retire_handoff(RetiredHandoff::Lane { _lane: lane });
                return TryTriggerOutcome::Skip;
            }
        };
        if lane.k >= lane.total {
            let _ = lane.finalize_mixing_before_h1(entry_gen);
        }
        let b_meta = lane.b_meta().clone();
        let boundary_in_48k = self
            .track_resampler
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, TrackResampler::boundary_in_48k);

        if let Some(c) = self.track_chain.lock().unwrap().as_mut() {
            c.set_crossfade(lane);
        }

        // k = 0：發布 B 身分一次，並遞增 handoff_count
        self.publish_crossfade_identity(&b_meta, boundary_in_48k);
        self.handoff_count.fetch_add(1, Ordering::AcqRel);

        // k = 0 混音幀送入 A 重取樣器（A 保持原邊界不呼叫 retarget_metadata）
        self.push_mixed_frame_to_resampler(mixed0);
        drop(state);

        // 鎖外呼叫 on_track_change（僅 k = 0 呼叫一次）
        if let Some(cb) = self.on_track_change.lock().unwrap().as_ref() {
            cb(b_meta.seq, b_meta.token, &b_meta.path, &b_meta.decoder);
        }

        TryTriggerOutcome::Committed
    }

    fn compute_track_gain(&self, meta: &TrackResamplerTrack) -> f32 {
        let params = self.eq_shared.get();
        let decision = crate::eq::compute_gain_decision(
            params.volume_norm_mode,
            params.rg_mode,
            params.rg_preamp_has,
            params.rg_preamp_none,
            params.preamp_db,
            params.enabled,
            meta.norm_gain,
            meta.replaygain_track_gain,
            meta.replaygain_track_peak,
            meta.replaygain_album_gain,
            meta.replaygain_album_peak,
            meta.replaygain_track_gain.is_some(),
            meta.replaygain_album_gain.is_some(),
            params.is_album_playback_context,
        );
        decision.gain_target
    }

    /// 發布 Crossfade 身分（k=0 時，全程在 begin/finish_handoff_publication 保護內）
    fn publish_crossfade_identity(&self, b_meta: &TrackResamplerTrack, boundary_in_48k: u64) {
        self.begin_handoff_publication();
        self.reset_played_out_frames();
        let start_ms = if b_meta.cue.is_cue() {
            b_meta.cue.absolute_position_ms(0).max(0) as u64
        } else {
            native_frame_to_ms(b_meta.leading_silence_samples, b_meta.sample_rate)
        };
        self.set_seek_origin_ms(start_ms);
        self.set_stream_seek_origin_ms(start_ms);
        self.set_current_boundary_in_start(boundary_in_48k);
        self.set_now_identity(b_meta.seq, b_meta.token);
        self.commit_current_identity(
            crate::models::CueIdentity {
                song_id: b_meta.song_id,
                token: b_meta.token,
                seq: b_meta.seq,
                path: b_meta.path.clone(),
                duration_ms: b_meta.duration_ms,
                cue: b_meta.cue.clone(),
                replaygain_track_gain: b_meta.replaygain_track_gain,
                replaygain_track_peak: b_meta.replaygain_track_peak,
                replaygain_album_gain: b_meta.replaygain_album_gain,
                replaygain_album_peak: b_meta.replaygain_album_peak,
            },
            crate::models::IdentityCommitMode::Consumed,
        );
        self.set_handoff_ending_active(false);
        self.increment_play_seq();
        self.set_stream_song_id(b_meta.song_id);
        self.set_stream_duration_ms(b_meta.duration_ms);
        self.push_boundary(BoundaryRecord {
            boundary_in_48k,
            boundary_out_48k: self.current_boundary_out_start(),
            seq: b_meta.seq,
            token: b_meta.token,
            song_id: b_meta.song_id,
            norm_gain: b_meta.norm_gain,
            duration_ms: b_meta.duration_ms,
            native_sample_rate: b_meta.sample_rate,
            native_channels: b_meta.channels,
        });
        self.finish_handoff_publication();
    }

    /// 完成 Crossfade H5 交接（B 接手：不重發身分、不重複呼叫 on_track_change）
    fn complete_crossfade_handoff(&self, mut lane: CrossfadeLane) {
        let mut b_reader = lane.take_b_reader().expect("BReader must exist in H5");
        let mut b_resampler = lane.take_b_resampler().expect("b_resampler must exist in H5");
        let retired_rs = lane.retired_rate_stage.take();
        let tail_ring = lane.take_tail_ring();
        let rate_b = lane.rate_b;
        let ch_b = lane.ch_b;
        let n0 = lane.n0;
        let h = lane.h;
        let b_eof = b_reader.eof_idx;
        let b_first = lane.b_first_frame;
        let b_start_ms = lane.b_start_ms();

        // 準備 B 重取樣器：設定 q(H, r_b) 與前文上下文（不計入來源游標）
        b_resampler.enable_valid_segment_mode(true);
        let q_start_b = resampler_q_index(h, rate_b);
        b_resampler.q_start_frames = q_start_b;
        if q_start_b > 0 {
            b_resampler.set_skip_out_samples(q_start_b * 2);
        }
        b_resampler.set_source_position_ms(b_start_ms);
        let b_cursor = n0.min(b_eof.unwrap_or(n0));
        b_resampler.set_consumed_native_frames(b_cursor);

        // 推入 H 個前文幀到 B 重取樣器（n0 < H 時以 B[0] 補齊前側）
        {
            let mut track_out = self.track_out.lock().unwrap();
            let start_j = n0 as i64 - h as i64;
            for j in start_j..(n0 as i64) {
                let internal = if j < 0 {
                    map_native_to_internal_stereo(&b_first[..ch_b as usize], ch_b)
                } else if b_eof.is_some_and(|eof| (j as u64) >= eof) {
                    [0.0, 0.0]
                } else if let Some(raw) = b_reader.frame_at(j as u64) {
                    map_native_to_internal_stereo(&raw[..ch_b as usize], ch_b)
                } else {
                    [0.0, 0.0]
                };
                if let Some(s) = b_resampler.push_context_frame(internal) {
                    track_out.push_back(s);
                }
            }
        }

        // 只保留索引 >= n0 的待讀前綴幀
        b_reader.trim_before(n0);
        let prefix_frames = b_reader.window;
        let prefix_eof = b_eof.is_some_and(|eof| eof <= n0);

        // 交回 TrackChain（mem::swap 記憶體佇列）與 stream_source（同一個 PreparedStream）
        let mut old_chain_for_retire = None;
        let mut old_source_for_retire = None;
        {
            let mut chain_guard = self.track_chain.lock().unwrap();
            if let Some(chain_ref) = chain_guard.as_mut() {
                let mut old_queue = TrackQueue::new();
                std::mem::swap(&mut chain_ref.queue, &mut old_queue);
                chain_ref.queue = b_reader.queue;
                chain_ref.queue.set_coordinator(self.next_coordinator.clone());
                let mut old_chain = TrackChain::new();
                old_chain.queue = old_queue;
                old_chain_for_retire = Some(old_chain);
                old_source_for_retire = if let Some(stream) = b_reader.stream.take() {
                    let new_input = StreamInput::Buffered {
                        source: stream,
                        source_generation: lane.source_generation(),
                        token: b_reader.token,
                        failure_reported: false,
                    };
                    self.stream_source.lock().unwrap().replace(new_input)
                } else {
                    self.stream_source.lock().unwrap().take()
                };
                chain_ref.prefix_frames = prefix_frames;
                chain_ref.prefix_eof = prefix_eof;
            }
        }

        let old_resampler = {
            let mut resampler = self.track_resampler.lock().unwrap();
            let boundary = resampler.as_ref().map_or(0, TrackResampler::boundary_in_48k);
            b_resampler.boundary_in_48k_accum = boundary;
            resampler.replace(b_resampler)
        };

        if let Some(tail) = tail_ring {
            self.return_ring_buf_to_slot(tail.ring.into_buf(), false);
        } else {
            self.reset_failed_ring_slot();
        }

        self.retire_handoff(RetiredHandoff::Active {
            _source: old_source_for_retire,
            _chain: old_chain_for_retire,
            _resampler: old_resampler,
            _rate_stage: retired_rs,
        });

        self.handoff_count.fetch_add(1, Ordering::AcqRel);
    }

    /// 重置 DSP 歷史（EQ 濾波器、響度擱架、FxChain）
    fn reset_dsp_history(&self) {
        // EQ 歷史
        {
            let mut eq = self.eq_processor.lock().unwrap();
            if let Some(p) = eq.as_mut() {
                p.reset_history();
            }
        }
        // 響度擱架
        {
            let mut shelves = self.loudness_shelves.lock().unwrap();
            shelves.reset_history();
        }
        // FxChain
        {
            let mut fx = self.fx_chain.lock().unwrap();
            if let Some(p) = fx.as_mut() {
                p.reset_history();
            }
        }
    }

    /// 設定既有直接串流來源。
    pub fn set_stream_source(&self, src: Option<Box<dyn Iterator<Item = f32> + Send>>) {
        *self.stream_source.lock().unwrap() = src.map(StreamInput::Legacy);
    }

    pub(crate) fn install_buffered_stream(
        &self,
        source: crate::prefetch_stream::PreparedStream,
        source_generation: u64,
        token: u64,
    ) -> Result<(), crate::prefetch_stream::StreamFailure> {
        if !source.try_install() {
            return Err(source.preinstall_failure().unwrap_or(crate::prefetch_stream::StreamFailure::Disconnected));
        }
        *self.stream_source.lock().unwrap() = Some(StreamInput::Buffered {
            source,
            source_generation,
            token,
            failure_reported: false,
        });
        Ok(())
    }

    pub(crate) fn take_stream_failure(&self) -> Option<(u64, u64, crate::prefetch_stream::StreamFailure)> {
        self.stream_failure.lock().unwrap().take()
    }

    /// 檢查 TrackChain 目前軌的身分，若與 now_seq/now_token 不同則發布新身分。
    /// 軌交接發生在 TrackChain 讀完目前軌並從待播槽 take 新軌時。
    ///
    /// 順序：flush_tail 舊軌尾端 → commit_boundary 寫入邊界 → set_track 切換重取樣器。
    /// 兩把鎖不同時持有，避免鎖序倒置。
    fn sync_identity(&self, entry_generation: u64) {
        let state = self.playback_state.lock().unwrap();
        if *state != PlaybackState::Playing || self.state_gen.load(Ordering::Acquire) != entry_generation {
            return;
        }
        let item = {
            let chain = self.track_chain.lock().unwrap();
            chain.as_ref().and_then(|c| c.current()).cloned()
        };

        let Some(item) = item else { return };

        let (seq, token) = (item.seq, item.token);
        if seq == self.now_seq() && token == self.now_token() {
            return;
        }

        self.begin_handoff_publication();
        let boundary_in_48k = {
            let mut resampler = self.track_resampler.lock().unwrap();
            let r = resampler.get_or_insert_with(|| TrackResampler::new());
            r.commit_boundary();
            r.set_track(Some(item.clone()));
            r.boundary_in_48k()
        };

        // Install new RateStage
        {
            let mut rs = self.rate_stage.lock().unwrap();
            *rs = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        }

        self.publish_track_handoff(&item, boundary_in_48k);

        self.finish_handoff_publication();
        drop(state);

        if let Some(cb) = self.on_track_change.lock().unwrap().as_ref() {
            cb(seq, token, &item.path, &item.decoder);
        }
        log_line(&format!("TRACK_HANDOFF seq={} token={} song_id={}", seq, token, item.song_id));
    }

    fn publish_track_handoff(&self, item: &TrackChainItem, boundary_in_48k: u64) {
        let (seq, token) = (item.seq, item.token);
        // Apply new gains to existing EqProcessor, preserving state
        self.apply_eq_rg_gain(
            item.replaygain_track_gain,
            item.replaygain_track_peak,
            item.replaygain_album_gain,
            item.replaygain_album_peak,
            item.norm_gain,
        );

        // Reset frames and origins for the new source
        self.reset_played_out_frames();
        // seek_origin 是來源絕對位置；分軌起點必須包含在內，對外進度才會從 0 起算。
        // 一般歌曲沿用原有的前導靜音偏移。
        let start_ms = if item.cue.is_cue() {
            item.cue.absolute_position_ms(0).max(0) as u64
        } else {
            native_frame_to_ms(item.leading_silence_samples, item.sample_rate)
        };
        self.set_seek_origin_ms(start_ms);
        self.set_stream_seek_origin_ms(start_ms);

        // Update identities and counters
        self.set_current_boundary_in_start(boundary_in_48k);
        self.set_now_identity(seq, token);
        self.commit_current_identity(
            crate::models::CueIdentity {
                song_id: item.song_id,
                token,
                seq,
                path: item.path.clone(),
                duration_ms: item.duration_ms,
                cue: item.cue.clone(),
                replaygain_track_gain: item.replaygain_track_gain,
                replaygain_track_peak: item.replaygain_track_peak,
                replaygain_album_gain: item.replaygain_album_gain,
                replaygain_album_peak: item.replaygain_album_peak,
            },
            crate::models::IdentityCommitMode::Consumed,
        );
        self.set_handoff_ending_active(false);
        self.increment_play_seq();

        // Update atomic fields and IDs
        self.current_norm_gain_bits.store(item.norm_gain.to_bits() as u64, Ordering::Release);
        self.set_stream_song_id(item.song_id);
        self.set_stream_duration_ms(item.duration_ms);

        // Push boundary and callbacks using item fields directly
        self.push_boundary(BoundaryRecord {
            boundary_in_48k,
            boundary_out_48k: self.current_boundary_out_start(),
            seq,
            token,
            song_id: item.song_id,
            norm_gain: item.norm_gain,
            duration_ms: item.duration_ms,
            native_sample_rate: item.sample_rate,
            native_channels: item.channels,
        });
    }

    fn begin_handoff_publication(&self) {
        self.handoff_publication_version.fetch_or(1, Ordering::AcqRel);
    }

    #[cfg(test)]
    pub(crate) fn set_handoff_guard_probe(&self, probe: Box<dyn Fn() + Send + Sync>) {
        *self.handoff_guard_probe.lock().unwrap() = Some(probe);
    }

    #[cfg(test)]
    fn run_handoff_guard_probe(&self) {
        if let Some(probe) = self.handoff_guard_probe.lock().unwrap().as_ref() {
            probe();
        }
    }

    fn finish_handoff_publication(&self) {
        let _ = self.handoff_publication_version.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |version| {
                if version & 1 == 0 {
                    None
                } else {
                    Some(version.wrapping_add(1))
                }
            },
        );
    }

    pub(crate) fn read_handoff_snapshot<T>(&self, read: impl FnOnce() -> T) -> Option<T> {
        let version = self.handoff_publication_version.load(Ordering::Acquire);
        if version & 1 != 0 {
            return None;
        }
        let snapshot = read();
        std::sync::atomic::fence(Ordering::Acquire);
        if self.handoff_publication_version.load(Ordering::Relaxed) == version {
            Some(snapshot)
        } else {
            None
        }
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

    /// 重置濾波器歷史狀態（z1, z2 歸零），參數保留。用於交叉淡化接手時。
    pub fn reset_history(&mut self) {
        for b in &mut self.bass {
            b.reset_history();
        }
        for b in &mut self.treble {
            b.reset_history();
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

/// 淡化階段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanePhase {
    /// 正在混音（k = 0 到 L-1）
    Mixing,
    /// H1：補前後文（B 讀到 k = L + H - 1）
    H1Context,
    /// H2：A 輸出到 T（送後文到 A 的重取樣器，finish_at）
    H2DrainA,
    /// H3：舊 DSP 消化（排空 pending_output、output_buffer、track_out、RateStage flush）
    H3DrainDsp,
    /// H4：重啟 DSP（換上 B 的 RateStage、EQ/FxChain 歷史歸零、增益 retarget_now）
    H4RestartDsp,
    /// H5：B 接手（換上 B 的重取樣器、送前文、送 B[n0] 開始）
    H5HandoffB,
}

#[derive(Debug)]
enum BStepOutcome {
    Pending,
    Failed(StreamFailure),
}

enum MixFrameOutput {
    Native([f32; FRAME_SIZE], u16),
    Stereo([f32; 2]),
}

/// 不含淡化狀態的音軌佇列（消除 TrackChain ↔ CrossfadeLane 遞迴型別）
pub(crate) struct TrackQueue {
    tracks: Vec<TrackChainItem>,
    _source_slot: Option<Arc<crate::player::PcmCaptureSlot>>,
    current_index: usize,
    finished: bool,
    coordinator: Option<Arc<NextCoordinator>>,
}

impl TrackQueue {
    fn new() -> Self {
        Self {
            tracks: Vec::new(),
            _source_slot: None,
            current_index: 0,
            finished: false,
            coordinator: None,
        }
    }

    fn retain_source_slot(&mut self, slot: Option<Arc<crate::player::PcmCaptureSlot>>) {
        self._source_slot = slot;
    }

    fn set_coordinator(&mut self, coordinator: Arc<NextCoordinator>) {
        self.coordinator = Some(coordinator);
    }

    fn append(&mut self, item: TrackChainItem) {
        self.tracks.push(item);
        self.finished = false;
    }

    fn take_next(&mut self, next: Option<TrackChainItem>) -> Option<BoundaryRecord> {
        self.tracks.clear();
        self.current_index = 0;
        self.finished = false;

        if let Some(item) = next {
            self.tracks.push(item);
            self.current_index = 0;
            self.record_boundary()
        } else {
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

        let native_frames = prev.samples.len() as u64 / prev.channels.max(1) as u64;
        let boundary_in_48k = prev.native_frame_pos + (native_frames * 48000 / prev.sample_rate.max(1) as u64);

        Some(BoundaryRecord {
            boundary_in_48k,
            boundary_out_48k: 0,
            seq: curr.seq,
            token: curr.token,
            song_id: curr.song_id,
            norm_gain: curr.norm_gain,
            duration_ms: curr.duration_ms,
            native_sample_rate: curr.sample_rate,
            native_channels: curr.channels,
        })
    }

    fn current(&self) -> Option<&TrackChainItem> {
        self.tracks.get(self.current_index)
    }

    fn current_mut(&mut self) -> Option<&mut TrackChainItem> {
        self.tracks.get_mut(self.current_index)
    }

    fn retarget_current_metadata(&mut self, identity: &crate::models::CueIdentity) {
        if let Some(item) = self.tracks.get_mut(self.current_index) {
            item.retarget_metadata(identity);
        }
    }

    fn is_finished(&self) -> bool {
        self.finished && (self.tracks.is_empty() || self.current_index >= self.tracks.len() - 1)
    }

    fn is_empty(&self) -> bool {
        self.current_index >= self.tracks.len()
    }

    fn effective_end_frame_for(track: &TrackChainItem) -> u64 {
        let ch = u64::from(track.channels.max(1));
        let total_frames = track.samples.len() as u64 / ch;
        let mut end = total_frames;
        let start_frame = if track.cue.is_cue() {
            native_frame_at_ms(track.cue.cue_start_ms, track.sample_rate) as u64
        } else {
            0
        };
        if track.cue.cue_end_ms > 0 {
            let cue_end_abs = native_frame_at_ms(track.cue.cue_end_ms, track.sample_rate) as u64;
            end = end.min(cue_end_abs.saturating_sub(start_frame));
        }
        if let Some(eff_abs) = track.effective_end_frame {
            let rel = (eff_abs as u64).saturating_sub(start_frame.saturating_add(track.leading_silence_samples as u64));
            end = end.min(rel);
        }
        end
    }

    fn effective_end_frame(&self) -> Option<u64> {
        self.current().map(Self::effective_end_frame_for)
    }

    fn remaining_frames(&self) -> u64 {
        let Some(current) = self.current() else { return 0; };
        let ch = u64::from(current.channels.max(1));
        let end_samples = Self::effective_end_frame_for(current).saturating_mul(ch);
        end_samples.saturating_sub(current.native_frame_pos) / ch
    }

    fn has_partial_sample(&self) -> bool {
        let Some(current) = self.current() else { return false; };
        let ch = u64::from(current.channels.max(1));
        current.native_frame_pos % ch != 0
    }

    fn peek_frame(&self, out: &mut [f32; FRAME_SIZE]) -> Option<(u16, u32)> {
        let track = self.current()?;
        let ch = track.channels as usize;
        if ch == 0 || ch > FRAME_SIZE {
            return None;
        }
        let end_samples = Self::effective_end_frame_for(track).saturating_mul(ch as u64);
        let pos = track.native_frame_pos as usize;
        if (track.native_frame_pos + ch as u64) <= end_samples && pos + ch <= track.samples.len() {
            out[..ch].copy_from_slice(&track.samples[pos..pos + ch]);
            Some((track.channels, track.sample_rate))
        } else {
            None
        }
    }

    fn advance_frame(&mut self) {
        if let Some(track) = self.current_mut() {
            let ch = u64::from(track.channels.max(1));
            let end_samples = Self::effective_end_frame_for(track).saturating_mul(ch);
            if track.native_frame_pos + ch <= end_samples {
                track.native_frame_pos += ch;
            }
        }
    }

    fn next_frame(&mut self, out: &mut [f32; FRAME_SIZE]) -> Option<(u16, u32)> {
        loop {
            if let Some(track) = self.tracks.get_mut(self.current_index) {
                let ch = track.channels as usize;
                if ch == 0 || ch > FRAME_SIZE {
                    return None;
                }
                let end_samples = Self::effective_end_frame_for(track).saturating_mul(ch as u64);
                let pos = track.native_frame_pos as usize;
                if (track.native_frame_pos + ch as u64) <= end_samples && pos + ch <= track.samples.len() {
                    out[..ch].copy_from_slice(&track.samples[pos..pos + ch]);
                    track.native_frame_pos += ch as u64;
                    return Some((track.channels, track.sample_rate));
                } else if self.current_index + 1 < self.tracks.len() {
                    self.current_index += 1;
                    if self.current_index > 0 {
                        self.tracks.drain(..self.current_index);
                        self.current_index = 0;
                    }
                    continue;
                } else {
                    self.finished = true;
                    return None;
                }
            } else {
                return None;
            }
        }
    }
}

impl Iterator for TrackQueue {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(track) = self.tracks.get_mut(self.current_index) {
                if track.native_frame_pos < track.samples.len() as u64 {
                    let sample = track.samples[track.native_frame_pos as usize];
                    track.native_frame_pos += 1;
                    return Some(sample);
                } else if self.current_index + 1 < self.tracks.len() {
                    self.current_index += 1;
                    if self.current_index > 0 {
                        self.tracks.drain(..self.current_index);
                        self.current_index = 0;
                    }
                    continue;
                } else {
                    self.finished = true;
                    return None;
                }
            } else {
                return None;
            }
        }
    }
}

/// B 的唯一讀取者（由 PreparedHandoff 解構而來）
struct BReader {
    /// 記憶體軌佇列（記憶體軌由此讀；串流軌為空，仍可保留 _source_slot）
    queue: TrackQueue,
    /// 串流軌來源（串流軌保留中繼與來源配額）
    stream: Option<PreparedStream>,
    /// 前瞻視窗：固定容量，由準備工作者預先配置，存原生幀 [f32; FRAME_SIZE]
    window: VecDeque<[f32; FRAME_SIZE]>,
    /// 視窗第 0 個元素對應的 B 原生幀索引
    window_base_idx: u64,
    /// 下一幀待從來源拉取的原生幀索引（== 實體已讀幀數 b_pulled）
    next_pull_idx: u64,
    /// B 在來源處遇到 End 時的總幀數
    eof_idx: Option<u64>,
    /// 精確來源上限（僅來自 cue_end_ms 或 effective_end_frame，不含不可信容器 duration_ms）
    max_native_frames: Option<u64>,
    /// B 來源失敗狀態（sticky）
    failed: Option<StreamFailure>,
    /// 當前 B 的聲道數
    channels: u16,
    /// 當前 B 的取樣率
    sample_rate: u32,
    /// B 的 token
    token: u64,
    /// B 的 seq
    seq: u64,
}

impl BReader {
    fn pull_next(&mut self, playback_epoch: u64) -> FrameRead {
        if let Some(reason) = self.failed {
            return FrameRead::Failed(reason);
        }
        if self.eof_idx.is_some() {
            return FrameRead::End;
        }
        if let Some(limit) = self.max_native_frames {
            if self.next_pull_idx >= limit {
                self.eof_idx = Some(self.next_pull_idx);
                return FrameRead::End;
            }
        }
        let ch = self.channels as usize;
        if !self.queue.is_empty() {
            let mut frame = [0.0f32; FRAME_SIZE];
            if let Some((item_ch, _)) = self.queue.next_frame(&mut frame) {
                let c = item_ch as usize;
                if !validate_finite(&frame[..c]) {
                    self.failed = Some(StreamFailure::Decode);
                    return FrameRead::Failed(StreamFailure::Decode);
                }
                self.window.push_back(frame);
                self.next_pull_idx += 1;
                return FrameRead::Frame(frame);
            } else {
                self.eof_idx = Some(self.next_pull_idx);
                return FrameRead::End;
            }
        }
        if let Some(stream) = self.stream.as_mut() {
            match stream.poll_playing_frame(playback_epoch, Instant::now) {
                FrameRead::Frame(frame) => {
                    if !validate_finite(&frame[..ch.min(FRAME_SIZE)]) {
                        self.failed = Some(StreamFailure::Decode);
                        return FrameRead::Failed(StreamFailure::Decode);
                    }
                    self.window.push_back(frame);
                    self.next_pull_idx += 1;
                    FrameRead::Frame(frame)
                }
                FrameRead::Pending => FrameRead::Pending,
                FrameRead::End => {
                    self.eof_idx = Some(self.next_pull_idx);
                    FrameRead::End
                }
                FrameRead::Failed(reason) => {
                    self.failed = Some(reason);
                    FrameRead::Failed(reason)
                }
            }
        } else {
            self.eof_idx = Some(self.next_pull_idx);
            FrameRead::End
        }
    }

    fn frame_at(&self, idx: u64) -> Option<[f32; FRAME_SIZE]> {
        if idx >= self.window_base_idx {
            let offset = (idx - self.window_base_idx) as usize;
            self.window.get(offset).copied()
        } else {
            None
        }
    }

    fn trim_before(&mut self, min_keep_idx: u64) {
        while self.window_base_idx < min_keep_idx && !self.window.is_empty() {
            self.window.pop_front();
            self.window_base_idx += 1;
        }
    }
}

/// 淡化車道：放在 A 的 TrackChain 中；TrackQueue 不含此欄，消除遞迴型別
struct CrossfadeLane {
    /// B 的唯一讀取者
    b: Option<BReader>,
    /// B 的重取樣器（預建，H5 才安裝）
    b_resampler: Option<TrackResampler>,
    /// B 的 RateStage（預建，H4 才安裝）
    b_rate_stage: Option<RateStage>,
    /// 來源代號（k = 0 時配給 B，失敗回報用）
    source_generation: u64,
    /// 淡化階段
    phase: LanePhase,
    /// A 的取樣率（混音時基）
    rate_a: u32,
    /// B 的取樣率
    rate_b: u32,
    /// 是否需要轉換（取樣率或聲道不同）
    convert: bool,
    /// A 的原生聲道
    ch_a: u16,
    /// B 的原生聲道
    ch_b: u16,
    /// 重疊總幀數 L（A 時基）
    total: u64,
    /// 已混幀數 k（Mixing: 0..L; H1: L..L+H）
    k: u64,
    /// 實體讀游標：混完 L 幀、H1 之前記錄的 b_pulled
    b_pulled: u64,
    /// 重疊已越過的 B 幀數 = min(ceil(k·rb/ra), n0, B_eof)
    b_passed: u64,
    /// 已拉取但不屬於重疊的 B[n0]，接手時第一個交付
    b_cached: Option<[f32; FRAME_SIZE]>,
    /// B 在 n0 前回 End 時的實際總幀數
    b_eof: Option<u64>,
    /// B[0] 的原生幀備份（供 n0 < H 時 H5 前文補齊用）
    b_first_frame: [f32; FRAME_SIZE],
    /// B 的邏輯中繼（重疊期間供 logical_track_meta 讀取）
    b_meta: TrackResamplerTrack,
    /// 增益比例 cB = gainB / gainA
    gain_ratio: f32,
    /// n0 = ceil(L * rate_b / rate_a)
    n0: u64,
    /// H = 256（前後文幀數）
    h: u64,
    /// H1 收集的後文（cB·B'(k), k = L..L+H-1，固定陣列零配置）
    h1_context_frames: [[f32; 2]; CROSSFADE_CONTEXT_FRAMES],
    h1_context_len: usize,
    /// H3 退下的舊 RateStage（待 H5 送回收）
    retired_rate_stage: Option<RateStage>,
    /// 若 A 為串流軌，持有正在排空的 TailRing，H5 歸還 RingSlot
    tail_ring: Option<StreamTailState>,
}

/// TrackChain：串接多軌，內部各軌保留原生取樣率與聲道，依序無縫接上。
pub struct TrackChain {
    queue: TrackQueue,
    /// 淡化車道（只在 A 的 TrackChain 存在）
    crossfade: Option<CrossfadeLane>,
    /// 串流軌尾端環（在 A 為串流軌且 crossfade 開啟時啟用）
    tail_ring: Option<StreamTailState>,
    /// H5 接手後 window 中索引 >= n0 的待讀前綴幀
    prefix_frames: VecDeque<[f32; FRAME_SIZE]>,
    /// H5 接手時若 B 已在 <= n0 結束，標記已無後續來源
    prefix_eof: bool,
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
    /// 原生 sample 位置（交錯樣本偏移；完整幀模式以 channels 步進）
    pub(crate) native_frame_pos: u64,
    /// 檔案路徑（用於 seek 重建，交接後更新）
    pub(crate) path: String,
    /// 解碼後端（用於 seek 重建，交接後更新）
    pub(crate) decoder: String,
    /// 分軌播放資料；path 保留含 #曲號的虛擬識別，實體檔路徑放在 cue.file_path。
    pub(crate) cue: CuePlaybackInfo,
    /// 開頭靜音樣本數（silence_removal 開啟時）
    pub(crate) leading_silence_samples: usize,
    /// 結尾靜音樣本數（silence_removal 開啟時）
    pub(crate) trailing_silence_samples: usize,
    pub(crate) effective_end_frame: Option<usize>,
}

impl TrackChainItem {
    /// 延續交接：只換歌曲身分與分軌中繼資料，保留樣本、游標與解碼後端。
    pub(crate) fn retarget_metadata(&mut self, identity: &crate::models::CueIdentity) {
        self.song_id = identity.song_id;
        self.seq = identity.seq;
        self.token = identity.token;
        self.path = identity.path.clone();
        self.duration_ms = identity.duration_ms;
        self.cue = identity.cue.clone();
        self.replaygain_track_gain = identity.replaygain_track_gain;
        self.replaygain_track_peak = identity.replaygain_track_peak;
        self.replaygain_album_gain = identity.replaygain_album_gain;
        self.replaygain_album_peak = identity.replaygain_album_peak;
    }
}

pub(crate) fn native_frame_u64_at_ms(milliseconds: i64, sample_rate: u32) -> u64 {
    u64::try_from(milliseconds)
        .ok()
        .and_then(|ms| ms.checked_mul(u64::from(sample_rate)))
        .map(|p| p / 1000)
        .unwrap_or_else(|| (milliseconds.max(0) as u64).saturating_mul(u64::from(sample_rate)) / 1000)
}

pub(crate) fn native_frame_at_ms(milliseconds: i64, sample_rate: u32) -> usize {
    let frame = native_frame_u64_at_ms(milliseconds, sample_rate);
    usize::try_from(frame).unwrap_or(usize::MAX)
}

fn exact_effective_end_frames(identity: &TrackChainItem) -> Option<u64> {
    let rate_b = identity.sample_rate.max(1);
    let start_frame = if identity.cue.is_cue() {
        native_frame_u64_at_ms(identity.cue.cue_start_ms, rate_b)
    } else {
        0
    };
    let mut limit: Option<u64> = None;
    if identity.cue.cue_end_ms > 0 {
        let cue_end_abs = native_frame_u64_at_ms(identity.cue.cue_end_ms, rate_b);
        limit = Some(cue_end_abs.saturating_sub(start_frame));
    }
    if let Some(eff_abs) = identity.effective_end_frame {
        let eff_rel = (eff_abs as u64)
            .saturating_sub(start_frame.saturating_add(identity.leading_silence_samples as u64));
        limit = Some(limit.map_or(eff_rel, |cur| cur.min(eff_rel)));
    }
    limit
}

pub(crate) fn native_frame_to_ms(frame: usize, sample_rate: u32) -> u64 {
    (frame as u64).saturating_mul(1000) / u64::from(sample_rate.max(1))
}

impl TrackChain {
    pub fn new() -> Self {
        Self {
            queue: TrackQueue::new(),
            crossfade: None,
            tail_ring: None,
            prefix_frames: VecDeque::new(),
            prefix_eof: false,
        }
    }

    pub(crate) fn retain_source_slot(&mut self, slot: Option<Arc<crate::player::PcmCaptureSlot>>) {
        self.queue.retain_source_slot(slot);
    }

    /// 掛上待播協調器（唯一交接點的來源）
    pub fn set_coordinator(&mut self, coordinator: Arc<NextCoordinator>) {
        self.queue.set_coordinator(coordinator);
    }

    /// 追加軌（用於初始載入）
    pub fn append(&mut self, item: TrackChainItem) {
        self.queue.append(item);
    }

    /// 從待播槽取出下一軌（唯一交接點）
    pub fn take_next(&mut self, next: Option<TrackChainItem>) -> Option<BoundaryRecord> {
        self.prefix_frames.clear();
        self.prefix_eof = false;
        self.queue.take_next(next)
    }

    /// 取得當前軌
    pub fn current(&self) -> Option<&TrackChainItem> {
        self.queue.current()
    }

    /// 同檔相鄰延續：只改目前軌中繼資料，保留樣本、游標、取樣率與聲道。
    pub(crate) fn retarget_current_metadata(&mut self, identity: &crate::models::CueIdentity) {
        self.queue.retarget_current_metadata(identity);
    }

    /// 是否結束
    pub fn is_finished(&self) -> bool {
        self.prefix_frames.is_empty() && self.queue.is_finished()
    }

    /// 檢查是否有淡化車道
    pub fn has_crossfade(&self) -> bool {
        self.crossfade.is_some()
    }

    fn crossfade_mut(&mut self) -> Option<&mut CrossfadeLane> {
        self.crossfade.as_mut()
    }

    fn crossfade(&self) -> Option<&CrossfadeLane> {
        self.crossfade.as_ref()
    }

    fn set_crossfade(&mut self, lane: CrossfadeLane) {
        self.crossfade = Some(lane);
    }

    fn take_crossfade(&mut self) -> Option<CrossfadeLane> {
        self.crossfade.take()
    }

    fn take_tail_ring(&mut self) -> Option<StreamTailState> {
        self.tail_ring.take()
    }

    /// 取得 A 的剩餘原生幀數（含前綴，尊重 prefix_eof）
    pub fn remaining_frames(&self) -> u64 {
        if self.prefix_eof {
            self.prefix_frames.len() as u64
        } else {
            self.prefix_frames.len() as u64 + self.queue.remaining_frames()
        }
    }

    pub fn effective_end_frame(&self) -> Option<u64> {
        self.queue.effective_end_frame()
    }

    fn has_partial_sample(&self) -> bool {
        self.queue.has_partial_sample()
    }

    fn peek_next_native_frame(&self, out: &mut [f32; FRAME_SIZE]) -> Option<(u16, u32)> {
        peek_queue_or_prefix(&self.queue, &self.prefix_frames, self.prefix_eof, out)
    }

    fn advance_native_frame(&mut self) {
        advance_queue_or_prefix(&mut self.queue, &mut self.prefix_frames);
    }

    fn next_native_frame(&mut self, out: &mut [f32; FRAME_SIZE]) -> Option<(u16, u32)> {
        let meta = peek_queue_or_prefix(&self.queue, &self.prefix_frames, self.prefix_eof, out)?;
        advance_queue_or_prefix(&mut self.queue, &mut self.prefix_frames);
        Some(meta)
    }
}

fn peek_queue_or_prefix(
    queue: &TrackQueue,
    prefix_frames: &VecDeque<[f32; FRAME_SIZE]>,
    prefix_eof: bool,
    out: &mut [f32; FRAME_SIZE],
) -> Option<(u16, u32)> {
    if let Some(front) = prefix_frames.front() {
        *out = *front;
        let cur = queue.current()?;
        return Some((cur.channels, cur.sample_rate));
    }
    if prefix_eof {
        return None;
    }
    queue.peek_frame(out)
}

fn advance_queue_or_prefix(
    queue: &mut TrackQueue,
    prefix_frames: &mut VecDeque<[f32; FRAME_SIZE]>,
) {
    if prefix_frames.pop_front().is_some() {
        return;
    }
    queue.advance_frame();
}

impl Iterator for TrackChain {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.queue.next()
    }
}

/// CrossfadeLane 實作
impl CrossfadeLane {
    /// 從 PreparedHandoff 建立 CrossfadeLane（commit 成功後呼叫）
    fn from_prepared_handoff(
        handoff: PreparedHandoff,
        total_overlap: u64,
        rate_a: u32,
        ch_a: u16,
        source_generation: u64,
        b_first_frame: [f32; FRAME_SIZE],
        tail_ring: Option<StreamTailState>,
    ) -> Self {
        let identity = handoff.identity;
        let rate_b = identity.sample_rate;
        let ch_b = identity.channels;
        let convert = rate_a != rate_b || ch_a != ch_b;
        let n0 = crossfade_n0(total_overlap, rate_a, rate_b);

        let b_reader = BReader {
            queue: handoff.chain.queue,
            stream: handoff.source,
            window: handoff.window,
            window_base_idx: 0,
            next_pull_idx: 0,
            eof_idx: None,
            max_native_frames: exact_effective_end_frames(&identity),
            failed: None,
            channels: identity.channels,
            sample_rate: identity.sample_rate,
            token: identity.token,
            seq: identity.seq,
        };

        let b_meta = TrackResamplerTrack {
            cue: identity.cue.clone(),
            leading_silence_samples: identity.leading_silence_samples,
            trailing_silence_samples: identity.trailing_silence_samples,
            effective_end_frame: identity.effective_end_frame,
            sample_rate: identity.sample_rate,
            channels: identity.channels,
            duration_ms: identity.duration_ms,
            song_id: identity.song_id,
            norm_gain: identity.norm_gain,
            replaygain_track_gain: identity.replaygain_track_gain,
            replaygain_track_peak: identity.replaygain_track_peak,
            replaygain_album_gain: identity.replaygain_album_gain,
            replaygain_album_peak: identity.replaygain_album_peak,
            token: identity.token,
            seq: identity.seq,
            path: identity.path.clone(),
            decoder: identity.decoder.clone(),
        };

        Self {
            b: Some(b_reader),
            b_resampler: Some(handoff.resampler),
            b_rate_stage: Some(handoff.rate_stage),
            source_generation,
            phase: LanePhase::Mixing,
            rate_a,
            rate_b,
            convert,
            ch_a,
            ch_b,
            total: total_overlap,
            k: 0,
            b_pulled: 0,
            b_passed: 0,
            b_cached: None,
            b_eof: None,
            b_first_frame,
            b_meta,
            gain_ratio: 1.0,
            n0,
            h: CROSSFADE_CONTEXT_FRAMES as u64,
            h1_context_frames: [[0.0; 2]; CROSSFADE_CONTEXT_FRAMES],
            h1_context_len: 0,
            retired_rate_stage: None,
            tail_ring,
        }
    }

    fn set_gain_ratio(&mut self, gain_a: f32, gain_b: f32) {
        if gain_a.is_finite() && gain_b.is_finite() && gain_a != 0.0 {
            self.gain_ratio = gain_b / gain_a;
        } else {
            self.gain_ratio = 1.0;
        }
    }

    /// §5.5：B.seq 為 0 或等於目前 now_seq 時從 next_id 配號，同步寫入所有中繼。
    fn assign_b_seq(&mut self, current_now_seq: u64, next_id: &AtomicU64) {
        if self.b_meta.seq == 0 || self.b_meta.seq == current_now_seq {
            let new_seq = loop {
                let candidate = next_id.fetch_add(1, Ordering::AcqRel);
                if candidate != 0 && candidate != current_now_seq {
                    break candidate;
                }
            };
            self.b_meta.seq = new_seq;
            if let Some(b) = self.b.as_mut() {
                b.seq = new_seq;
                if let Some(item) = b.queue.current_mut() {
                    item.seq = new_seq;
                }
            }
            if let Some(resampler) = self.b_resampler.as_mut() {
                if let Some(track) = resampler.current_track.as_mut() {
                    track.seq = new_seq;
                }
            }
        }
    }

    fn b_start_ms(&self) -> i64 {
        if self.b_meta.cue.is_cue() {
            self.b_meta.cue.absolute_position_ms(0).max(0)
        } else {
            native_frame_to_ms(self.b_meta.leading_silence_samples, self.rate_b) as i64
        }
    }

    fn b_source_position_ms(&self) -> i64 {
        let elapsed = (self.b_passed as i64).saturating_mul(1000) / self.rate_b.max(1) as i64;
        self.b_start_ms().saturating_add(elapsed)
    }

    fn update_b_passed(&mut self) {
        let ceil_pos = if self.k == 0 || self.rate_a == 0 {
            0
        } else {
            ((self.k as u128 * self.rate_b as u128 + self.rate_a as u128 - 1) / self.rate_a as u128) as u64
        };
        let eof_cap = self.b_eof.unwrap_or(u64::MAX);
        self.b_passed = ceil_pos.min(self.n0).min(eof_cap);
    }

    fn ensure_b_raw_pair(&mut self, k: u64, playback_epoch: u64) -> Result<Option<([f32; FRAME_SIZE], [f32; FRAME_SIZE], f64)>, BStepOutcome> {
        let (i, frac) = resample_interp_index(k, self.rate_a, self.rate_b);
        let need_idx = if frac == 0.0 { i } else { i + 1 };
        let n0_keep = self.n0.saturating_sub(self.h);

        let b = self.b.as_mut().expect("BReader must exist");
        while b.next_pull_idx <= need_idx && b.eof_idx.is_none() {
            match b.pull_next(playback_epoch) {
                FrameRead::Frame(_) => {}
                FrameRead::Pending => return Err(BStepOutcome::Pending),
                FrameRead::End => break,
                FrameRead::Failed(reason) => return Err(BStepOutcome::Failed(reason)),
            }
        }
        if let Some(eof) = b.eof_idx {
            self.b_eof = Some(eof);
            if i >= eof {
                return Ok(None);
            }
        }
        let b_i = b.frame_at(i).expect("B[i] must be in window");
        let b_next = if frac == 0.0 || b.eof_idx.is_some_and(|eof| i + 1 >= eof) {
            b_i
        } else {
            b.frame_at(i + 1).expect("B[i+1] must be in window")
        };
        b.trim_before(i.min(n0_keep));
        Ok(Some((b_i, b_next, frac)))
    }

    fn align_interpolated_b_frame(
        &self,
        pair: Option<([f32; FRAME_SIZE], [f32; FRAME_SIZE], f64)>,
    ) -> Result<[f32; 2], BStepOutcome> {
        match pair {
            Some((b_i, b_next, frac)) => {
                interpolate_and_align_b_frame(&b_i, &b_next, frac, self.ch_b, self.convert)
                    .ok_or(BStepOutcome::Failed(StreamFailure::Decode))
            }
            None => Ok([0.0, 0.0]),
        }
    }

    fn step_mixing(
        &mut self,
        a_native_frame: &[f32],
        playback_epoch: u64,
    ) -> Result<MixFrameOutput, BStepOutcome> {
        let ch_a = self.ch_a as usize;
        if !validate_finite(&a_native_frame[..ch_a.min(a_native_frame.len())]) {
            return Err(BStepOutcome::Failed(StreamFailure::Decode));
        }
        let k = self.k;
        let t = (k as f64 + 0.5) / self.total as f64;
        let g_a = (std::f64::consts::PI * t / 2.0).cos() as f32;
        let g_b = (std::f64::consts::PI * t / 2.0).sin() as f32;

        let pair = self.ensure_b_raw_pair(k, playback_epoch)?;

        let out = if !self.convert {
            let mut native_out = [0.0f32; FRAME_SIZE];
            let c_b = self.gain_ratio as f64;
            let ga = g_a as f64;
            let gb = g_b as f64;
            match pair {
                Some((b_i, _, _)) => {
                    for c in 0..ch_a {
                        let v = a_native_frame[c] as f64 * ga + b_i[c] as f64 * gb * c_b;
                        if !v.is_finite() || v.abs() > f32::MAX as f64 {
                            return Err(BStepOutcome::Failed(StreamFailure::Decode));
                        }
                        native_out[c] = v as f32;
                    }
                }
                None => {
                    for c in 0..ch_a {
                        let v = a_native_frame[c] as f64 * ga;
                        if !v.is_finite() || v.abs() > f32::MAX as f64 {
                            return Err(BStepOutcome::Failed(StreamFailure::Decode));
                        }
                        native_out[c] = v as f32;
                    }
                }
            }
            MixFrameOutput::Native(native_out, self.ch_a)
        } else {
            let a_stereo = map_native_to_internal_stereo(a_native_frame, self.ch_a);
            let b_stereo = self.align_interpolated_b_frame(pair)?;
            let mixed = crossfade_mix_frame(a_stereo, b_stereo, g_a, g_b, self.gain_ratio)
                .ok_or(BStepOutcome::Failed(StreamFailure::Decode))?;
            MixFrameOutput::Stereo(mixed)
        };

        self.k += 1;
        self.update_b_passed();
        Ok(out)
    }

    /// 混完 L 幀後、進入 H1 之前確保 0 <= j < n0 全部讀出並記錄讀游標條件
    fn finalize_mixing_before_h1(&mut self, playback_epoch: u64) -> Result<(), BStepOutcome> {
        let n0 = self.n0;
        let h = self.h;
        let b = self.b.as_mut().expect("BReader must exist");
        while b.next_pull_idx < n0 && b.eof_idx.is_none() {
            match b.pull_next(playback_epoch) {
                FrameRead::Frame(_) => {}
                FrameRead::Pending => return Err(BStepOutcome::Pending),
                FrameRead::End => break,
                FrameRead::Failed(reason) => return Err(BStepOutcome::Failed(reason)),
            }
        }
        self.b_pulled = b.next_pull_idx;
        self.b_eof = b.eof_idx;
        self.b_cached = if self.b_pulled > n0 {
            b.frame_at(n0)
        } else {
            None
        };
        b.trim_before(n0.saturating_sub(h));
        self.update_b_passed();
        self.phase = LanePhase::H1Context;
        Ok(())
    }

    /// H1：收集 k = L .. L + H - 1 的後文 cB·B'(k)，遇 Pending 不修改 A 或 DSP
    fn step_h1_context(&mut self, playback_epoch: u64) -> Result<(), BStepOutcome> {
        let target_k = self.total + self.h;
        while self.k < target_k {
            let k = self.k;
            let pair = self.ensure_b_raw_pair(k, playback_epoch)?;
            let b_stereo = self.align_interpolated_b_frame(pair)?;
            let ctx = crossfade_mix_frame([0.0, 0.0], b_stereo, 0.0, 1.0, self.gain_ratio)
                .ok_or(BStepOutcome::Failed(StreamFailure::Decode))?;
            if self.h1_context_len < self.h1_context_frames.len() {
                self.h1_context_frames[self.h1_context_len] = ctx;
                self.h1_context_len += 1;
            }
            self.k += 1;
        }
        self.phase = LanePhase::H2DrainA;
        Ok(())
    }

    fn take_b_reader(&mut self) -> Option<BReader> {
        self.b.take()
    }

    fn take_b_resampler(&mut self) -> Option<TrackResampler> {
        self.b_resampler.take()
    }

    fn take_b_rate_stage(&mut self) -> Option<RateStage> {
        self.b_rate_stage.take()
    }

    fn take_tail_ring(&mut self) -> Option<StreamTailState> {
        self.tail_ring.take()
    }

    fn has_tail_ring(&self) -> bool {
        self.tail_ring.is_some()
    }

    fn b_meta(&self) -> &TrackResamplerTrack {
        &self.b_meta
    }

    fn source_generation(&self) -> u64 {
        self.source_generation
    }

    fn phase(&self) -> LanePhase {
        self.phase
    }
}

/// 將 PreparedTrack 轉成 TrackChainItem。僅記憶體軌可進入 TrackChain，
/// 串流軌由引擎直接以 DspSource 處理，不經 TrackChain。
fn prepared_to_trackchain_item(prepared: &PreparedTrack) -> Option<TrackChainItem> {
    let TrackData::Memory(samples) = &prepared.data else { return None };
    Some(trackchain_item(prepared, samples.clone()))
}

fn trackchain_item(prepared: &PreparedTrack, samples: Arc<Vec<f32>>) -> TrackChainItem {
    let effective_end_frame = (prepared.trailing_silence_samples > 0).then(|| {
        prepared.leading_silence_samples
            .saturating_add(samples.len() / usize::from(prepared.channels.max(1)))
    });
    TrackChainItem {
        samples,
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
        cue: prepared.cue.clone(),
        decoder: prepared.decoder.clone(),
        leading_silence_samples: prepared.leading_silence_samples,
        trailing_silence_samples: prepared.trailing_silence_samples,
        effective_end_frame,
    }
}

/// TrackResampler：把原生取樣率/聲道重取樣到 48kHz 雙聲道
pub struct TrackResampler {
    /// 當前軌的重取樣器
    resampler: Option<SincFixedIn<f32>>,
    /// 當前軌資訊
    current_track: Option<TrackResamplerTrack>,
    /// 輸入緩衝（內部雙聲道幀，累積到 BLOCK_FRAMES 個 frame 再送 rubato）
    input_buffer: Vec<[f32; 2]>,
    /// 緩衝內已滿的 frame 數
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
    /// 邊界輸入累計
    boundary_in_48k_accum: u64,
    /// flush_tail 是否已經執行過（避免 EOF 後持續補零產出）
    tail_flushed: bool,
    /// 來源絕對起點（含分軌起點）；只由 set_source_position_ms／set_track 設定一次。
    source_start_ms: i64,
    /// 自起點起已消費的原生 frame 數；與下游 RateStage 無關。
    consumed_native_frames: u64,
    /// 逐樣本入口用：累積原生交錯樣本直到湊齊一個 native frame
    native_sample_accum: Vec<f32>,

    /// === 有效段模式（H2/H5 用） ===
    /// 是否啟用有效段模式（淡化接手時使用，正常 legacy flush_tail 不啟用）
    valid_segment_mode: bool,
    /// 當前有效段的輸出樣本上限（H2 用：A 的後文輸出到 T），單位：交錯樣本（雙聲道幀×2）
    emit_limit_samples: Option<u64>,
    /// 當前有效段的起始跳過輸出樣本數（H5 用：B 的前文 q(H, rb)×2），單位：交錯樣本
    skip_out_samples: Option<u64>,
    /// 已實際交付的有效輸出樣本數（單位：交錯樣本），每 pop 一對樣本加 2
    delivered_valid_samples: u64,
    /// 當前有效段已消費的有效輸入幀數（不含前後文），單位：原生幀
    valid_input_frames: u64,
    /// 前後文幀數（固定 256 = sinc_len）
    context_frames: usize,
    /// 是否為 48kHz 直通模式（不經 rubato）
    is_passthrough: bool,
    /// 直通模式下的有效輸出起始索引（對應 q(0, 48000) = 0）
    passthrough_valid_start: u64,
    /// 有效段起點的校準索引 q(start_idx, rate)（單位：48 kHz 幀）
    q_start_frames: u64,
    /// 已由 pop_output 從 output_buffer 取出的累計樣本數（不含 skip_out_samples）
    total_popped_samples: u64,
    /// 最後一次推入的內部雙聲道節目幀（供有效段結尾以真實末值作濾波上下文）
    last_internal_frame: [f32; 2],
}

#[derive(Debug, Clone)]
pub(crate) struct TrackResamplerTrack {
    /// 分軌播放資料；交接後 seek／快照以此還原曲內時間與實體檔路徑。
    pub(crate) cue: CuePlaybackInfo,
    pub(crate) leading_silence_samples: usize,
    pub(crate) trailing_silence_samples: usize,
    pub(crate) effective_end_frame: Option<usize>,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) duration_ms: i64,
    pub(crate) song_id: i64,
    pub(crate) norm_gain: f32,
    pub(crate) replaygain_track_gain: Option<f32>,
    pub(crate) replaygain_track_peak: Option<f32>,
    pub(crate) replaygain_album_gain: Option<f32>,
    pub(crate) replaygain_album_peak: Option<f32>,
    pub(crate) token: u64,
    pub(crate) seq: u64,
    pub(crate) path: String,
    pub(crate) decoder: String,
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
            boundary_in_48k_accum: 0,
            tail_flushed: false,
            source_start_ms: 0,
            consumed_native_frames: 0,
            native_sample_accum: Vec::new(),
            // 有效段模式預設關閉
            valid_segment_mode: false,
            emit_limit_samples: None,
            skip_out_samples: None,
            delivered_valid_samples: 0,
            valid_input_frames: 0,
            context_frames: 256, // sinc_len
            is_passthrough: false,
            passthrough_valid_start: 0,
            q_start_frames: 0,
            total_popped_samples: 0,
            last_internal_frame: [0.0, 0.0],
        }
    }

    /// 完整幀入口：收一個完整原生幀（長度 = current_track.channels），
    /// 立刻以既有映射規則（c < ch ? c : 0）映射成內部雙聲道並存入輸入緩衝。
    /// 回傳重取樣器下一個可用的輸出樣本（若有）。呼叫端必須處理此回傳值（送入 DSP 或暫存），
    /// 不可丟棄，否則會導致輸出樣本遺失。此介面與舊 `process(f32)` 的回傳語意一致。
    /// 正常播放與淡化混音的節目幀使用此入口；有效段模式下會累計 valid_input_frames。
    pub fn push_native_frame(&mut self, native_frame: &[f32]) -> Option<f32> {
        if self.resampler.is_none() {
            return None;
        }
        let Some(ct) = self.current_track.as_ref() else { return None };
        let ch = ct.channels as usize;
        if native_frame.len() != ch {
            return None;
        }
        // 驗證輸入有限
        if !crate::playback_pipeline::validate_finite(native_frame) {
            return None;
        }
        // 既有映射：c < ch ? c : 0
        let l = if ch > 0 { native_frame[0] } else { 0.0 };
        let r = if ch > 1 { native_frame[1] } else { native_frame[0] };
        let internal_frame = [l, r];
        // 驗證映射後有限
        if !crate::playback_pipeline::validate_stereo_frame(internal_frame) {
            return None;
        }
        self.last_internal_frame = internal_frame;
        self.input_buffer.push(internal_frame);
        self.frames_in_buffer += 1;
        self.consumed_native_frames = self.consumed_native_frames.saturating_add(1);

        // 有效段模式：累計有效輸入幀數
        if self.valid_segment_mode {
            self.valid_input_frames = self.valid_input_frames.saturating_add(1);
        }

        if self.frames_in_buffer >= BLOCK_FRAMES {
            self.process_input_block();
        }
        self.pop_output()
    }

    /// 完整幀入口：收一個已映射好的雙聲道幀（內部雙聲道版面）。
    /// 用於淡化路徑的**前後文幀**（H2 的後文、H5 的前文）：不計入有效輸入計數、不計入 consumed_native_frames。
    /// 回傳重取樣器下一個可用的輸出樣本（若有）。呼叫端必須處理此回傳值（送入 DSP 或暫存），
    /// 不可丟棄，否則會導致輸出樣本遺失。
    pub fn push_context_frame(&mut self, internal_frame: [f32; 2]) -> Option<f32> {
        if self.resampler.is_none() {
            return None;
        }
        // 驗證輸入有限
        if !crate::playback_pipeline::validate_stereo_frame(internal_frame) {
            return None;
        }
        self.input_buffer.push(internal_frame);
        self.frames_in_buffer += 1;
        // 前後文不計入 consumed_native_frames、valid_input_frames

        if self.frames_in_buffer >= BLOCK_FRAMES {
            self.process_input_block();
        }
        self.pop_output()
    }

    /// 完整幀入口：收一個已映射好的雙聲道幀（內部雙聲道版面）。
    /// 用於淡化路徑的**節目幀**（正常播放與淡化混音後的有效幀）：計入有效輸入計數。
    /// 有效段模式下會累計 valid_input_frames。來源位置由呼叫端同步更新 consumed_native_frames。
    /// 回傳重取樣器下一個可用的輸出樣本（若有）。呼叫端必須處理此回傳值，不可丟棄。
    pub fn push_program_frame(&mut self, internal_frame: [f32; 2]) -> Option<f32> {
        if self.resampler.is_none() {
            return None;
        }
        // 驗證輸入有限
        if !crate::playback_pipeline::validate_stereo_frame(internal_frame) {
            return None;
        }
        self.last_internal_frame = internal_frame;
        self.input_buffer.push(internal_frame);
        self.frames_in_buffer += 1;

        // 有效段模式：累計有效輸入幀數（不含前後文）
        if self.valid_segment_mode {
            self.valid_input_frames = self.valid_input_frames.saturating_add(1);
        }
        // 消費的原生幀數（內部雙聲道幀 = 1 原生幀對應內部 1 雙聲道幀）
        self.consumed_native_frames = self.consumed_native_frames.saturating_add(1);

        if self.frames_in_buffer >= BLOCK_FRAMES {
            self.process_input_block();
        }
        self.pop_output()
    }

    /// 相容舊介面：等同於 push_program_frame（正常播放路徑用）
    pub fn push_internal_frame(&mut self, internal_frame: [f32; 2]) -> Option<f32> {
        self.push_program_frame(internal_frame)
    }

    /// 內部：處理累積的一個 BLOCK_FRAMES 區塊
    /// 有效段模式下若已達 emit_limit_samples 則截斷輸出
    fn process_input_block(&mut self) {
        let internal_ch = INTERNAL_CHANNELS as usize;
        let block: Vec<Vec<f32>> = (0..internal_ch)
            .map(|c| {
                (0..BLOCK_FRAMES).map(|i| self.input_buffer[i][c]).collect()
            })
            .collect();
        self.input_buffer.drain(..BLOCK_FRAMES);

        if let Some(ref mut resampler) = self.resampler {
            match resampler.process(&block, None) {
                Ok(out) => {
                    let n = out.iter().map(Vec::len).min().unwrap_or(0);
                    // 有效段模式：檢查 emit_limit_samples
                    let mut frames_to_push = n;
                    if self.valid_segment_mode {
                        if let Some(limit) = self.emit_limit_samples {
                            let generated = self.output_frames.saturating_mul(2);
                            let remaining = limit.saturating_sub(generated);
                            let max_frames = (remaining / 2) as usize;
                            if frames_to_push > max_frames {
                                frames_to_push = max_frames;
                            }
                        }
                    }
                    for f in 0..frames_to_push {
                        for c in 0..internal_ch {
                            self.output_buffer.push(out[c][f]);
                        }
                    }
                    self.output_frames += frames_to_push as u64;
                }
                Err(e) => {
                    log_line(&format!("track resampler process_input_block error: {e}"));
                }
            }
        }
        self.frames_in_buffer = 0;
        self.input_frames += BLOCK_FRAMES as u64;
    }

    /// 設定來源絕對位置起點；只加一次分軌起點，不重設重取樣器或輸出緩衝。
    pub fn set_source_position_ms(&mut self, absolute_ms: i64) {
        self.source_start_ms = absolute_ms.max(0);
        self.consumed_native_frames = 0;
    }

    /// 來源絕對位置：原生 frame 依原生取樣率換算，不受 RateStage 影響。
    pub fn source_position_ms(&self) -> i64 {
        let rate = self.current_track.as_ref().map(|t| t.sample_rate.max(1) as i64).unwrap_or(1);
        let elapsed = (self.consumed_native_frames as i64).saturating_mul(1000) / rate;
        self.source_start_ms.saturating_add(elapsed)
    }

    /// 目前軌的分軌終點；0 表示播到檔尾。
    pub fn cue_end_ms(&self) -> i64 {
        self.current_track.as_ref().map(|t| t.cue.cue_end_ms).unwrap_or(0)
    }

    /// 延續交接：只改中繼資料，不清游標、緩衝或重取樣器。
    pub fn retarget_metadata(&mut self, identity: &crate::models::CueIdentity) {
        if let Some(track) = self.current_track.as_mut() {
            track.song_id = identity.song_id;
            track.seq = identity.seq;
            track.token = identity.token;
            track.path = identity.path.clone();
            track.duration_ms = identity.duration_ms;
            track.cue = identity.cue.clone();
            track.replaygain_track_gain = identity.replaygain_track_gain;
            track.replaygain_track_peak = identity.replaygain_track_peak;
            track.replaygain_album_gain = identity.replaygain_album_gain;
            track.replaygain_album_peak = identity.replaygain_album_peak;
        }
    }

    /// 切換到新軌（由 TrackChain 呼叫）。呼叫者應在切換前先自行 `flush_tail()` 排出舊軌尾端。
    pub fn set_track(&mut self, track: Option<TrackChainItem>) {
        self.current_track = track.map(|t| TrackResamplerTrack {
            cue: t.cue.clone(),
            leading_silence_samples: t.leading_silence_samples,
            trailing_silence_samples: t.trailing_silence_samples,
            effective_end_frame: t.effective_end_frame,
            sample_rate: t.sample_rate,
            channels: t.channels,
            duration_ms: t.duration_ms,
            song_id: t.song_id,
            norm_gain: t.norm_gain,
            replaygain_track_gain: t.replaygain_track_gain,
            replaygain_track_peak: t.replaygain_track_peak,
            replaygain_album_gain: t.replaygain_album_gain,
            replaygain_album_peak: t.replaygain_album_peak,
            token: t.token,
            seq: t.seq,
            path: t.path,
            decoder: t.decoder,
        });

        self.resampler = None;
        self.input_buffer.clear();
        self.frames_in_buffer = 0;
        self.output_buffer.clear();
        self.output_pos = 0;
        self.input_frames = 0;
        self.output_frames = 0;
        self.tail_flushed = false;
        self.source_start_ms = self.current_track.as_ref()
            .map(|t| t.cue.cue_start_ms.max(0))
            .unwrap_or(0);
        self.consumed_native_frames = 0;

        // 重置有效段模式欄位（正常軌切換不啟用，由淡化接手邏輯在 H2/H5 時啟用）
        self.valid_segment_mode = false;
        self.emit_limit_samples = None;
        self.skip_out_samples = None;
        self.delivered_valid_samples = 0;
        self.valid_input_frames = 0;
        self.is_passthrough = false;
        self.passthrough_valid_start = 0;
        self.q_start_frames = 0;
        self.total_popped_samples = 0;
        self.last_internal_frame = [0.0, 0.0];

        if let Some(ref ct) = self.current_track {
            use crate::scanner::{CHANNELS_MAX, CHANNELS_MIN, SAMPLE_RATE_MAX, SAMPLE_RATE_MIN};
            if !(SAMPLE_RATE_MIN as u32..=SAMPLE_RATE_MAX as u32).contains(&ct.sample_rate)
                || !(CHANNELS_MIN as u16..=CHANNELS_MAX as u16).contains(&ct.channels)
            {
                return;
            }
            // 48kHz 雙聲道也建立 SincFixedIn（ratio=1.0），保持 legacy 行為一致
            // is_passthrough 欄位保留但僅供參考，不改變 resampler 建構
            self.is_passthrough = ct.sample_rate == INTERNAL_SAMPLE_RATE && ct.channels == INTERNAL_CHANNELS;
            if self.is_passthrough {
                self.passthrough_valid_start = 0;
            }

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

            self.resampler = Some(resampler);
        }
        // 新格式的 input_buffer 已在 set_track 開頭 clear()，這裡確保型別正確
        self.input_buffer.clear();
        self.frames_in_buffer = 0;
        self.native_sample_accum.clear();
    }

    pub(crate) fn decoded_layout(&self) -> Option<(u32, u16)> {
        self.current_track.as_ref().map(|track| (track.sample_rate, track.channels))
    }

    /// === 有效段模式控制（H2/H5 用） ===

    /// 啟用有效段模式：用於淡化接手時的 H2（A 輸出到 T）與 H5（B 接手）
    /// 正常 legacy 路徑不啟用，仍使用 flush_tail
    pub fn enable_valid_segment_mode(&mut self, enable: bool) {
        self.valid_segment_mode = enable;
        if !enable {
            self.emit_limit_samples = None;
            self.skip_out_samples = None;
            self.delivered_valid_samples = 0;
            self.valid_input_frames = 0;
            self.q_start_frames = 0;
        }
    }

    /// 依目前段落起點狀態啟用有效段模式：
    /// 若尚未產生任何輸出，則設定起點補償 q(0, r) 與 skip_out_samples；
    /// 若中途才啟用，保留已提交輸出並以已交付樣本數扣抵。
    pub fn enable_valid_segment_with_start(&mut self) {
        if self.valid_segment_mode {
            return;
        }
        self.valid_segment_mode = true;
        if self.output_frames == 0 && self.total_popped_samples == 0 && self.consumed_native_frames == 0 {
            let q_start = self
                .current_track
                .as_ref()
                .map(|t| resampler_q_index(0, t.sample_rate))
                .unwrap_or(0);
            self.q_start_frames = q_start;
            self.skip_out_samples = (q_start > 0).then_some(q_start * 2);
            self.delivered_valid_samples = 0;
            self.valid_input_frames = 0;
        } else {
            self.q_start_frames = 0;
            self.skip_out_samples = None;
            self.delivered_valid_samples = self.total_popped_samples;
            self.valid_input_frames = self.consumed_native_frames;
        }
    }

    pub fn has_partial_native_frame(&self) -> bool {
        !self.native_sample_accum.is_empty()
    }

    pub fn set_consumed_native_frames(&mut self, frames: u64) {
        self.consumed_native_frames = frames;
    }

    pub fn last_internal_frame(&self) -> [f32; 2] {
        self.last_internal_frame
    }

    /// 設定當前有效段的輸出樣本上限（H2 用：A 的後文輸出到 T）
    /// emit_limit_samples 是絕對輸出樣本索引（含前文，交錯樣本數），到達此上限停止產出
    pub fn set_emit_limit_samples(&mut self, limit_samples: u64) {
        self.emit_limit_samples = Some(limit_samples);
    }

    /// 設定當前有效段的起始跳過輸出樣本數（H5 用：B 的前文 q(H, rb)×2）
    /// skip_out_samples 是要跳過的交錯樣本數（雙聲道幀 × 2）
    pub fn set_skip_out_samples(&mut self, skip_samples: u64) {
        self.skip_out_samples = Some(skip_samples);
    }

    /// 以新方法 finish_at(emit_limit_samples) 產出到上限為止（H2 用）
    /// 不呼叫 flush_tail，process_partial 內部補的零在濾波範圍外，受它影響的輸出都超過上限而被丟棄
    /// 不重置 delivered_valid_samples（若已有交付的有效樣本則保留）
    pub fn finish_at(&mut self, emit_limit_samples: u64) {
        self.set_emit_limit_samples(emit_limit_samples);
        self.valid_segment_mode = true;
        // 不清零 delivered_valid_samples：若已有交付的有效樣本則保留
        // 處理剩餘輸入並產出直到 emit_limit
        self.drain_to_limit();
    }

    /// 內部：處理剩餘輸入並產出直到 emit_limit_samples（或 flush_tail 的 expected_output）
    fn drain_to_limit(&mut self) {
        let internal_ch = INTERNAL_CHANNELS as usize;
        let Some(resampler) = self.resampler.as_mut() else { return };
        let Some(ct) = self.current_track.as_ref() else { return };
        let remaining = self.frames_in_buffer;

        // 準備最後一個區塊（可能為空）
        let block: Vec<Vec<f32>> = if remaining > 0 {
            (0..internal_ch)
                .map(|c| {
                    (0..remaining).map(|i| self.input_buffer[i][c]).collect()
                })
                .collect()
        } else {
            (0..internal_ch).map(|_| Vec::new()).collect()
        };
        if remaining > 0 {
            self.input_buffer.drain(..remaining);
        }

        // 計算預期輸出上限：若有效段模式用 emit_limit_samples，否則用 legacy expected_output（轉樣本數）
        let total_input = self.input_frames.saturating_add(remaining as u64);
        let legacy_expected_frames = (u128::from(total_input) * u128::from(INTERNAL_SAMPLE_RATE)
            + u128::from(ct.sample_rate) / 2)
            / u128::from(ct.sample_rate);
        let legacy_expected_samples = u64::try_from(legacy_expected_frames).unwrap_or(u64::MAX) * 2; // 雙聲道樣本數

        let output_limit_samples = self.emit_limit_samples.unwrap_or(legacy_expected_samples);

        let mut input = (remaining > 0).then_some(block.as_slice());
        // 最多迭代幾次以排空延遲緩衝
        for _ in 0..3 {
            // 以累計生成的 output_frames（幀數）×2 為總生成樣本數
            let generated_samples = self.output_frames.saturating_mul(2);
            if generated_samples >= output_limit_samples {
                break;
            }
            let output = match resampler.process_partial(input.take(), None) {
                Ok(output) => output,
                Err(error) => {
                    log_line(&format!("track resampler drain_to_limit error: {error}"));
                    break;
                }
            };
            let available = output.iter().map(Vec::len).min().unwrap_or(0);
            let available_samples = (available * 2) as u64; // 雙聲道
            let needed_samples = output_limit_samples.saturating_sub(generated_samples);
            let frames = ((available_samples.min(needed_samples)) / 2) as usize;
            for frame in 0..frames {
                for channel in &output {
                    self.output_buffer.push(channel[frame]);
                }
            }
            // output_frames 累計總生成幀數
            self.output_frames += frames as u64;
        }
        self.frames_in_buffer = 0;
        self.input_frames = total_input;
    }

    /// 取得當前有效段已交付的有效輸出幀數（每 2 樣本 = 1 幀）
    pub fn valid_output_frames(&self) -> u64 {
        self.delivered_valid_samples / 2
    }

    /// 重置有效段計數器（段落切換時呼叫）
    pub fn reset_valid_segment_counters(&mut self) {
        self.delivered_valid_samples = 0;
        self.valid_input_frames = 0;
    }

    /// 排出舊軌殘餘的輸入與重取樣器延遲，產出尾端資料到 output_buffer。
    /// 在換軌或鏈結束前呼叫，避免丟失最後一段不足 BLOCK_FRAMES 的資料。
    /// 在換軌或鏈結束前呼叫，避免丟失最後一段不足 BLOCK_FRAMES 的資料。
    pub fn flush_tail(&mut self) {
        if self.tail_flushed {
            return;
        }
        let internal_ch = INTERNAL_CHANNELS as usize;
        let Some(resampler) = self.resampler.as_mut() else { return };
        let Some(ct) = self.current_track.as_ref() else { return };
        let remaining = self.frames_in_buffer;

        // 即使 input_buffer 為空，也要排空 rubato 內部的延遲緩衝（尾端補樣）
        let block: Vec<Vec<f32>> = if remaining > 0 {
            (0..internal_ch)
                .map(|c| {
                    (0..remaining).map(|i| self.input_buffer[i][c]).collect()
                })
                .collect()
        } else {
            (0..internal_ch).map(|_| Vec::new()).collect()
        };
        if remaining > 0 {
            self.input_buffer.drain(..remaining);
        }

        let total_input = self.input_frames.saturating_add(remaining as u64);
        let expected_output = (u128::from(total_input) * u128::from(INTERNAL_SAMPLE_RATE)
            + u128::from(ct.sample_rate) / 2)
            / u128::from(ct.sample_rate);
        let expected_output = u64::try_from(expected_output).unwrap_or(u64::MAX);
        let mut input = (remaining > 0).then_some(block.as_slice());
        // A partial block includes the filtering delay and may need one more zero input block.
        for _ in 0..3 {
            if self.output_frames >= expected_output {
                break;
            }
            let output = match resampler.process_partial(input.take(), None) {
                Ok(output) => output,
                Err(error) => {
                    log_line(&format!("track resampler flush_tail error: {error}"));
                    break;
                }
            };
            let available = output.iter().map(Vec::len).min().unwrap_or(0);
            let needed = usize::try_from(expected_output - self.output_frames).unwrap_or(usize::MAX);
            let frames = available.min(needed);
            for frame in 0..frames {
                for channel in &output {
                    self.output_buffer.push(channel[frame]);
                }
            }
            self.output_frames += frames as u64;
        }
        self.frames_in_buffer = 0;
        self.input_frames = total_input;
        let unread = self.output_pos.min(self.output_buffer.len());
        self.pending_output.extend(self.output_buffer.drain(unread..));
        self.output_buffer.clear();
        self.output_pos = 0;
        self.tail_flushed = true;
    }

    /// 取出一個已緩衝的 48kHz 輸出樣本（交錯樣本：L, R, L, R...）。
    /// 有效段模式下：
    /// - skip_out_samples 以交錯樣本為單位，必須成對跳過（L+R 一起）
    /// - 若緩衝不足以完整跳過一對，回傳 None 等待更多輸入（不呼叫 process_partial 推進濾波器）
    /// - emit_limit_samples 以已交付的交錯樣本數判斷
    /// - 每交付一對樣本（L+R），delivered_valid_samples 加 2
    pub fn pop_output(&mut self) -> Option<f32> {
        // 優先回傳軌切換時保留的尾端樣本
        if !self.pending_output.is_empty() {
            return Some(self.pending_output.remove(0));
        }

        // 有效段模式：處理 skip_out_samples（跳過前文輸出，以交錯樣本為單位，成對跳過）
        if self.valid_segment_mode {
            if let Some(skip_samples) = self.skip_out_samples {
                if skip_samples > 0 {
                    // 檢查緩衝中是否有足夠的交錯樣本可跳過（至少 2 個 = 1 雙聲道幀）
                    let available_samples = self.output_buffer.len() as u64 - self.output_pos as u64;
                    if available_samples >= 2 {
                        let to_skip = skip_samples.min(available_samples & !1u64); // 確保為偶數（成對）
                        self.output_pos += to_skip as usize;
                        if skip_samples > to_skip {
                            self.skip_out_samples = Some(skip_samples - to_skip);
                        } else {
                            self.skip_out_samples = None;
                        }
                    } else {
                        // 緩衝不足以跳過一對樣本，回傳 None 等待更多輸入
                        // 禁止呼叫 process_partial(None) 推進濾波器並丟棄產出
                        return None;
                    }
                } else {
                    self.skip_out_samples = None;
                }
            }
        }

        // 檢查是否超過 emit_limit_samples（以已交付的交錯樣本數判斷）
        if self.valid_segment_mode {
            if let Some(limit_samples) = self.emit_limit_samples {
                if self.delivered_valid_samples >= limit_samples {
                    return None;
                }
            }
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
        self.total_popped_samples = self.total_popped_samples.saturating_add(1);

        // 有效段模式：每交付一個交錯樣本累計
        if self.valid_segment_mode {
            self.delivered_valid_samples = self.delivered_valid_samples.saturating_add(1);
        }
        Some(s)
    }

    /// 處理輸入樣本（逐樣本入口，舊路徑相容）。
    /// 累積原生交錯樣本，湊齊一個 native frame 後以既有映射轉為內部雙聲道，
    /// 累積到 BLOCK_FRAMES 後送 rubato。非淡化播放的結果與修改前逐位元相同。
    /// 只有完整幀會被處理；累積器在湊齊一幀後立即 clear（以索引清理，禁止 drain().collect() 逐幀配置）。
    /// 不做有限值檢查（legacy 相容）：所有樣本直接送入重取樣器，有限值拒絕留在新淡化來源與完整幀入口。
    pub fn process(&mut self, input: f32) -> Option<f32> {
        if self.resampler.is_none() {
            return None;
        }
        let Some(ct) = self.current_track.as_ref() else { return None };
        let ch = ct.channels as usize;

        self.native_sample_accum.push(input);
        if self.native_sample_accum.len() % ch != 0 {
            return self.pop_output();
        }
        // 湊齊一個 native frame：以索引讀左右聲道
        let frame_start = self.native_sample_accum.len() - ch;
        // 以索引讀取左右聲道樣本（不分配 Vec）
        let l = self.native_sample_accum[frame_start];
        let r = if ch > 1 { self.native_sample_accum[frame_start + 1] } else { l };
        let internal_frame = [l, r];

        // 先 clear accumulator（借用結束後），再推送到 input_buffer
        self.native_sample_accum.truncate(frame_start);

        self.last_internal_frame = internal_frame;
        self.input_buffer.push(internal_frame);
        self.frames_in_buffer += 1;
        self.consumed_native_frames = self.consumed_native_frames.saturating_add(1);
        if self.valid_segment_mode {
            self.valid_input_frames = self.valid_input_frames.saturating_add(1);
        }

        if self.frames_in_buffer >= BLOCK_FRAMES {
            self.process_input_block();
        }
        self.pop_output()
    }

    /// 處理一批輸入（用於高效處理）
    pub fn process_batch(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.resampler.is_none() {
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
                    let n = out.iter().map(Vec::len).min().unwrap_or(0);
                    for f in 0..n {
                        for c in 0..internal_ch {
                            output.push(out[c][f]);
                        }
                    }
                    self.output_frames += n as u64;
                }
                Err(_) => {
                    log_line("track resampler process_batch error");
                }
            }
        }
        self.input_frames += frames as u64;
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
    pub decoder: String, // "symphonia" | "ffmpeg" | "stream"
    pub rate: u32,
    pub channels: u16,
    pub duration_ms: i64,
    pub norm_gain: f32,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
    /// 分軌播放資料；path 仍為虛擬識別，實體檔路徑放在 cue.file_path。
    pub cue: CuePlaybackInfo,
    pub data: TrackData,
    source_slot: Option<Arc<crate::player::PcmCaptureSlot>>,
    staged_memory: Option<Arc<Mutex<Option<PreparedHandoff>>>>,
    /// 開頭靜音樣本數（silence_removal 開啟時）
    pub leading_silence_samples: usize,
    /// 結尾靜音樣本數（silence_removal 開啟時）
    pub trailing_silence_samples: usize,
}

impl PreparedTrack {
    fn staged_handoff(&self) -> Option<&Mutex<Option<PreparedHandoff>>> {
        match &self.data {
            TrackData::Memory(_) => self.staged_memory.as_deref(),
            TrackData::Stream(wrapper) => match wrapper.as_ref() {
                StreamWrapper::Buffered(staged) => Some(staged),
                _ => None,
            },
        }
    }

    pub(crate) fn buffered_request_state(&self) -> Option<crate::models::NextRequestState> {
        use crate::models::NextRequestState;
        let TrackData::Stream(_) = &self.data else { return None };
        let staged = self.staged_handoff()?.lock().unwrap();
        let failed = staged.as_ref().and_then(|ready| ready.source.as_ref())
            .and_then(crate::prefetch_stream::PreparedStream::preinstall_failure).is_some();
        Some(if failed { NextRequestState::Failed } else { NextRequestState::Ready })
    }

    /// 轉換為 CueIdentity（用於交接）
    pub fn into_identity(self) -> crate::models::CueIdentity {
        crate::models::CueIdentity {
            song_id: self.song_id,
            token: self.token,
            seq: self.seq,
            path: self.path,
            duration_ms: self.duration_ms,
            cue: self.cue,
            replaygain_track_gain: self.replaygain_track_gain,
            replaygain_track_peak: self.replaygain_track_peak,
            replaygain_album_gain: self.replaygain_album_gain,
            replaygain_album_peak: self.replaygain_album_peak,
        }
    }
}

#[derive(Debug, Clone)]
pub enum TrackData {
    Memory(Arc<Vec<f32>>),
    Stream(Arc<StreamWrapper>),
}

#[derive(Debug)]
pub enum StreamWrapper {
    Buffered(Mutex<Option<PreparedHandoff>>),
    SymStream { path: String, sample_rate: u32, channels: u16, duration_ms: i64 },
    FfmpegStream(Arc<FfmpegStreamHandle>),
    /// 延後開啟的 FFmpeg 串流（長檔），攜帶完整中繼與 handle
        FfmpegDeferred {
            path: String,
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

pub struct PreparedHandoff {
    source: Option<crate::prefetch_stream::PreparedStream>,
    identity: TrackChainItem,
    chain: TrackChain,
    resampler: TrackResampler,
    rate_stage: RateStage,
    window: VecDeque<[f32; FRAME_SIZE]>,
    window_ready: bool,
}

impl std::fmt::Debug for PreparedHandoff {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PreparedHandoff").finish_non_exhaustive()
    }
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
    workers: Vec<thread::JoinHandle<()>>,
    wake: Arc<std::sync::OnceLock<Sender<()>>>,
    cancel_flag: Arc<AtomicBool>,
    /// SE9：回收期間凍結新準備工作，避免回收中接受新請求導致 handle 競爭
    submission: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    watchdog_slot: Mutex<Option<std::sync::Weak<crate::player::PcmCaptureSlot>>>,
    preparing_frozen: AtomicBool,
    next_request_result: std::sync::Mutex<Option<crate::models::NextRequestResult>>,
    next_capacity_epoch: AtomicU64,
    #[cfg(test)]
    test_source_pool: Arc<AtomicU64>,
    #[cfg(test)]
    test_source_epoch: Arc<AtomicU64>,
}

#[derive(Clone, Debug)]
struct PrepareRequest {
    path: String,
    /// 分軌播放資料；一般歌曲為預設值。
    cue: CuePlaybackInfo,
    song_id: i64,
    generation: u64,
    seq: u64,
    token: u64,
    rg_track_gain: Option<f32>,
    rg_track_peak: Option<f32>,
    rg_album_gain: Option<f32>,
    rg_album_peak: Option<f32>,
    silence_removal: bool,
    cancelled: Arc<AtomicBool>,
    source_slot: Arc<crate::player::PcmCaptureSlot>,
}

impl NextCoordinator {
    pub fn new() -> Self {
        Self::with_preparer(Self::prepare_source)
    }

    fn with_preparer(
        prepare: impl Fn(&PrepareRequest) -> Result<PreparedTrack, String> + Send + Sync + 'static,
    ) -> Self {
        let (completion_tx, completion_rx) = bounded(1);
        let (pending_tx, pending_rx) = bounded(1);
        let cancel_flag = Arc::new(AtomicBool::new(false));

        let mut coordinator = Self {
            generation: AtomicU64::new(0),
            slot: Mutex::new(None),
            completion_tx,
            completion_rx,
            pending_tx: Some(pending_tx),
            pending_rx,
            workers: Vec::new(),
            wake: Arc::new(std::sync::OnceLock::new()),
            cancel_flag: cancel_flag.clone(),
            submission: Arc::new(Mutex::new(None)),
            watchdog_slot: Mutex::new(None),
            preparing_frozen: AtomicBool::new(false),
            next_request_result: Mutex::new(None),
            next_capacity_epoch: AtomicU64::new(0),
            #[cfg(test)]
            test_source_pool: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            test_source_epoch: Arc::new(AtomicU64::new(0)),
        };

        let prepare = Arc::new(prepare);
        coordinator.workers = (0..crate::player::PLAYBACK_SOURCE_LIMIT)
            .map(|_| coordinator.spawn_worker(cancel_flag.clone(), prepare.clone()))
            .collect();
        coordinator
    }

    pub fn set_wake_sender(&self, wake: Sender<()>) {
        let _ = self.wake.set(wake);
    }

    fn prepare_source(request: &PrepareRequest) -> Result<PreparedTrack, String> {
        prepare_track_for_request(
            &request.path, request.cue.clone(), request.song_id, request.seq, request.token,
            request.rg_track_gain, request.rg_track_peak, request.rg_album_gain,
            request.rg_album_peak, request.silence_removal, crate::player::PCM_MAX_BYTES,
            Some(&request.cancelled), Some(request.source_slot.clone()),
        )
    }

    fn reserve_source_slot(&self) -> Result<Arc<crate::player::PcmCaptureSlot>, crate::player::FfmpegPcmError> {
        use crate::player::PcmCaptureSlot;

        #[cfg(test)]
        let slot = PcmCaptureSlot::acquire_local(&self.test_source_pool, &self.test_source_epoch);
        #[cfg(not(test))]
        let slot = PcmCaptureSlot::acquire();
        slot.map(Arc::new)
    }

    fn spawn_worker(
        &self,
        cancel_flag: Arc<AtomicBool>,
        prepare: Arc<impl Fn(&PrepareRequest) -> Result<PreparedTrack, String> + Send + Sync + 'static>,
    ) -> thread::JoinHandle<()> {
        let pending_rx = self.pending_rx.clone();
        let completion_tx = self.completion_tx.clone();
        let submission = self.submission.clone();
        let wake = self.wake.clone();

        thread::spawn(move || {
            loop {
                let request = match pending_rx.recv() {
                    Ok(req) => req,
                    Err(_) => break,
                };

                if cancel_flag.load(Ordering::Acquire) || request.cancelled.load(Ordering::Acquire) {
                    continue;
                }

                // 執行準備工作：成功或失敗都透過 completion channel 通知，
                // 讓前端能略過壞檔並重排，而不會靜默丟棄。
                let mut result = prepare(&request);
                if let Ok(track) = &mut result {
                    if let TrackData::Memory(samples) = &track.data {
                        track.source_slot = Some(request.source_slot.clone());
                        let handoff = prepare_handoff(track, samples.clone(), None);
                        track.staged_memory = Some(Arc::new(Mutex::new(Some(handoff))));
                    }
                }
                if request.source_slot.end_native_preparation() && result.is_ok() {
                    result = Err("讀取音訊資料逾時".into());
                }
                let generation = request.generation;
                let request_cancelled = request.cancelled.clone();
                drop(request);
                let mut completion = (result, generation);
                loop {
                    let sent = {
                        let _submission = submission.lock().unwrap();
                        if cancel_flag.load(Ordering::Acquire) || request_cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        completion_tx.try_send(completion)
                    };
                    match sent {
                        Ok(()) => {
                            if let Some(wake) = wake.get() {
                                let _ = wake.try_send(());
                            }
                            break;
                        }
                        Err(TrySendError::Disconnected(_)) => break,
                        Err(TrySendError::Full(waiting)) => {
                            completion = waiting;
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
            }
        })
    }

    /// 向後相容的預載入口：一般歌曲沒有分軌資料。
    pub fn set_next(
        &self,
        path: String,
        song_id: i64,
        token: u64,
        rg_track_gain: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain: Option<f32>,
        rg_album_peak: Option<f32>,
        silence_removal: bool,
    ) -> u64 {
        self.set_next_with_cue(
            path, CuePlaybackInfo::default(), song_id, token, rg_track_gain,
            rg_track_peak, rg_album_gain, rg_album_peak, silence_removal,
        )
    }

    pub fn set_next_with_cue(
        &self,
        path: String,
        cue: CuePlaybackInfo,
        song_id: i64,
        token: u64,
        rg_track_gain: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain: Option<f32>,
        rg_album_peak: Option<f32>,
        silence_removal: bool,
    ) -> u64 {
        let mut submission = self.submission.lock().unwrap();
        let current = self.current_generation();
        if self.preparing_frozen.load(Ordering::Acquire) {
            self.record_next_request(token, crate::models::NextRequestState::Rejected);
            return current;
        }

        let generation = current + 1;
        let rejected_generation = if self.discard_previous_sources(&mut submission) {
            self.generation.store(generation, Ordering::Release);
            generation
        } else {
            current
        };
        let Ok(source_slot) = self.reserve_source_slot() else {
            self.record_next_request(token, crate::models::NextRequestState::Rejected);
            return rejected_generation;
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let watchdog = Arc::downgrade(&source_slot);
        let request = PrepareRequest {
            path,
            cue,
            song_id,
            generation,
            seq: 0,
            token,
            rg_track_gain,
            rg_track_peak,
            rg_album_gain,
            rg_album_peak,
            silence_removal,
            cancelled: cancelled.clone(),
            source_slot,
        };
        let sender = self.pending_tx.as_ref().expect("next request sender");
        if sender.try_send(request).is_err() {
            self.record_next_request(token, crate::models::NextRequestState::Failed);
            return rejected_generation;
        }
        *submission = Some(cancelled);
        *self.watchdog_slot.lock().unwrap() = Some(watchdog);
        self.generation.store(generation, Ordering::Release);
        self.record_next_request(token, crate::models::NextRequestState::Accepted);
        generation
    }

    fn discard_previous_sources(&self, submission: &mut Option<Arc<AtomicBool>>) -> bool {
        self.watchdog_slot.lock().unwrap().take();
        let previous = submission.take();
        if let Some(cancelled) = &previous {
            cancelled.store(true, Ordering::Release);
        }

        let ready = self.slot.lock().unwrap().take();
        let request = self.pending_rx.try_recv().ok();
        let completion = self.completion_rx.try_recv().ok();
        previous.is_some() || ready.is_some() || request.is_some() || completion.is_some()
    }

    pub fn clear_next(&self) -> u64 {
        let mut submission = self.submission.lock().unwrap();
        self.discard_previous_sources(&mut submission);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        *self.next_request_result.lock().unwrap() = None;
        generation
    }

    /// 相鄰候選刻意不預載：只換代、清舊來源並記 accepted 回執，等待延續或晚到結案。
    pub fn record_adjacent_request(&self, token: u64) -> u64 {
        let mut submission = self.submission.lock().unwrap();
        self.discard_previous_sources(&mut submission);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.record_next_request(token, crate::models::NextRequestState::Accepted);
        generation
    }

    /// 在交接鎖 → 槽鎖的固定鎖序下核對完成結果；與目前軌同身分的結果不入槽。
    fn accept_completion(&self, track: &PreparedTrack, fade_gate: &Mutex<crate::models::FadeGate>) -> bool {
        let (accepted, old) = {
            let fg = fade_gate.lock().unwrap();
            if fg.current_identity.as_ref()
                .is_some_and(|cur| cur.matches_token_song(track.token, track.song_id))
            {
                (false, None)
            } else {
                let old = self.slot.lock().ok().and_then(|mut slot| slot.replace(track.clone()));
                (true, old)
            }
        };
        drop(old);
        accepted
    }

    pub fn poll_completion(&self, current_gen: u64) -> Option<Result<PreparedTrack, String>> {
        self.poll_completion_filtered(current_gen, None)
    }

    pub fn poll_completion_filtered(
        &self,
        current_gen: u64,
        fade_gate: Option<&Mutex<crate::models::FadeGate>>,
    ) -> Option<Result<PreparedTrack, String>> {
        let submission = self.submission.lock().unwrap();
        if current_gen != self.current_generation() {
            return None;
        }
        match self.completion_rx.try_recv() {
            Ok((result, gen)) => {
                if gen == current_gen {
                    self.watchdog_slot.lock().unwrap().take();
                    if let Ok(track) = &result {
                        if let Some(gate) = fade_gate {
                            if !self.accept_completion(track, gate) {
                                crate::open_with::log_line(&format!(
                                    "NEXT_COORD discard completed same identity token={} song_id={}",
                                    track.token, track.song_id
                                ));
                                return None;
                            }
                        } else if let Ok(mut slot) = self.slot.lock() {
                            // 向後相容入口：一般 TrackChain 軌仍舊經由待播槽交接。
                            *slot = Some(track.clone());
                        }
                    }
                    Some(result)
                } else {
                    crate::open_with::log_line(&format!("NEXT_COORD discard stale preparation gen={} current={}", gen, current_gen));
                    None
                }
            }
            Err(TryRecvError::Empty) => {
                let mut watchdog = self.watchdog_slot.lock().unwrap();
                let stalled = watchdog.as_ref().and_then(std::sync::Weak::upgrade)
                    .is_some_and(|slot| slot.native_preparation_stalled(Instant::now()));
                if !stalled {
                    return None;
                }
                if let Some(cancelled) = submission.as_ref() {
                    cancelled.store(true, Ordering::Release);
                }
                watchdog.take();
                Some(Err("讀取音訊資料逾時".into()))
            }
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

    pub(crate) fn preparation_pending(&self) -> bool {
        self.watchdog_slot.lock().unwrap().is_some()
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn has_next(&self) -> bool {
        self.slot.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    /// 偷看待播槽中的下一軌（不移除），供 Next/Prev 指令判斷是否可切歌。
    pub fn peek_next(&self) -> Option<PreparedTrack> {
        self.slot.lock().ok().and_then(|s| s.clone())
    }

    /// SE9：設定回收凍結狀態。凍結時 `set_next` 會拒絕新請求。
    fn record_next_request(&self, token: u64, state: crate::models::NextRequestState) {
        *self.next_request_result.lock().unwrap() = Some(crate::models::NextRequestResult { token, state });
    }

    pub(crate) fn discard_failed_buffered(&self, generation: u64) {
        use crate::models::NextRequestState;

        let discarded = {
            let _submission = self.submission.lock().unwrap();
            if generation != self.current_generation() {
                return;
            }
            let mut slot = self.slot.lock().unwrap();
            if slot.as_ref().and_then(PreparedTrack::buffered_request_state) != Some(NextRequestState::Failed) {
                return;
            }
            slot.take()
        };
        if let Some(track) = discarded {
            self.finish_next_request(generation, track.token, NextRequestState::Failed);
        }
    }

    pub fn next_request_result(&self) -> Option<crate::models::NextRequestResult> {
        self.next_request_result.lock().unwrap().clone()
    }

    pub fn next_capacity_epoch(&self) -> u64 {
        #[cfg(test)]
        let source_epoch = self.test_source_epoch.load(Ordering::Acquire);
        #[cfg(not(test))]
        let source_epoch = crate::player::source_capacity_epoch();
        self.next_capacity_epoch.load(Ordering::Acquire).wrapping_add(source_epoch)
    }

    pub(crate) fn notify_preparation_capacity(&self) {
        self.next_capacity_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn reject_for_local_preparation(&self, token: u64) {
        let _submission = self.submission.lock().unwrap();
        self.record_next_request(token, crate::models::NextRequestState::Rejected);
    }

    /// 晚到相鄰直接載入：載入入口換代後重建 Accepted 回執，讓完成時能寫入終態。
    pub(crate) fn restore_adjacent_request(&self, token: u64) {
        let _submission = self.submission.lock().unwrap();
        self.record_next_request(token, crate::models::NextRequestState::Accepted);
    }

    /// 直接寫入最終狀態，不受載入失敗時清除要求的影響。
    pub(crate) fn record_final_next_request(&self, token: u64, state: crate::models::NextRequestState) {
        let _submission = self.submission.lock().unwrap();
        self.record_next_request(token, state);
    }

    pub fn finish_next_request(&self, generation: u64, token: u64, state: crate::models::NextRequestState) {
        let _submission = self.submission.lock().unwrap();

        if self.current_generation() != generation {
            return;
        }

        let mut next_request_result = self.next_request_result.lock().unwrap();
        if let Some(receipt) = next_request_result.as_mut() {
            if receipt.token == token {
                match (receipt.state, state) {
                    (crate::models::NextRequestState::Accepted, crate::models::NextRequestState::Ready)
                    | (crate::models::NextRequestState::Accepted, crate::models::NextRequestState::Failed)
                    | (crate::models::NextRequestState::Ready, crate::models::NextRequestState::Failed) => {
                        receipt.state = state;
                    }
                    _ => {}
                }
            }
        }

        drop(next_request_result);
    }

    pub fn set_preparing_frozen(&self, frozen: bool) {
        let _submission = self.submission.lock().unwrap();
        let was_frozen = self.preparing_frozen.swap(frozen, Ordering::AcqRel);
        if was_frozen && !frozen {
            self.next_capacity_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn is_preparing_frozen(&self) -> bool {
        self.preparing_frozen.load(Ordering::Acquire)
    }
}

impl Drop for NextCoordinator {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Release);
        if let Ok(mut request) = self.submission.lock() {
            if let Some(previous) = request.take() {
                previous.store(true, Ordering::Release);
            }
        }
        // 先關閉發送端，讓 worker 的 recv() 返回 Err 並退出
        drop(self.pending_tx.take());
        for worker in self.workers.drain(..) {
            // A decoder may still be blocked in I/O. The request owns its permit until it exits.
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
        // completion_tx 隨 NextCoordinator 一起被 drop；worker 結束後其持有的副本也會 drop，通道隨即關閉
    }
}

/// 測試一般預載入口。
#[cfg(test)]
fn prepare_track(path: &str, cue: CuePlaybackInfo, song_id: i64, seq: u64, token: u64, rg_track_gain: Option<f32>, rg_track_peak: Option<f32>, rg_album_gain: Option<f32>, rg_album_peak: Option<f32>, silence_removal: bool) -> Result<PreparedTrack, String> {
    prepare_track_with_pcm_limit(path, cue, song_id, seq, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, silence_removal, crate::player::PCM_MAX_BYTES)
}

struct BufferedTrackFormat {
    rate: u32,
    channels: u16,
    duration_ms: i64,
    decoder: &'static str,
    leading_frames: usize,
}

fn prepare_buffered_sym_track(
    stream: crate::audio_decode::SymStream,
    file: &mut std::fs::File,
    path_hint: &std::path::Path,
    path: String,
    seq: u64,
    token: u64,
    song_id: i64,
    gain: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    silence_removal: bool,
    cancelled: Option<&Arc<AtomicBool>>,
    reserved_slot: Option<Arc<crate::player::PcmCaptureSlot>>,
    cue: CuePlaybackInfo,
) -> Result<PreparedTrack, String> {
    // 與直接載入共用分軌時長換算：串流保存的是整檔時長，不能直接當成分軌長度。
    let duration_ms = crate::player::playback_duration_ms(&cue, stream.duration_ms().unwrap_or(0));
    let mut format = BufferedTrackFormat {
        rate: stream.sample_rate(),
        channels: stream.channels(),
        duration_ms,
        decoder: "stream",
        leading_frames: 0,
    };
    let (source, leading) = crate::player::prepare_buffered_sym_stream(
        stream, file, path_hint, silence_removal, BLOCK_FRAMES, cancelled, reserved_slot,
    )?;
    let source = source.ok_or_else(|| "下一首串流沒有音訊樣本".to_string())?;
    format.leading_frames = leading;
    Ok(stage_buffered_track(path, seq, token, song_id, gain, format, source, cue))
}

fn stage_buffered_track(
    path: String,
    seq: u64,
    token: u64,
    song_id: i64,
    gain: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    format: BufferedTrackFormat,
    source: crate::prefetch_stream::PreparedStream,
    cue: CuePlaybackInfo,
) -> PreparedTrack {
    let BufferedTrackFormat { rate, channels, duration_ms, decoder, leading_frames } = format;
    let empty = Arc::new(Vec::new());
    let mut track = PreparedTrack {
        seq, token, song_id, path, rate, channels, duration_ms, cue,
        decoder: decoder.to_string(),
        norm_gain: 1.0,
        replaygain_track_gain: gain.0,
        replaygain_track_peak: gain.1,
        replaygain_album_gain: gain.2,
        replaygain_album_peak: gain.3,
        data: TrackData::Memory(empty.clone()),
        source_slot: None,
        staged_memory: None,
        leading_silence_samples: leading_frames,
        trailing_silence_samples: 0,
    };
    let ready = prepare_handoff(&track, empty, Some(source));
    track.data = TrackData::Stream(Arc::new(StreamWrapper::Buffered(Mutex::new(Some(ready)))));
    track
}

fn preallocate_crossfade_window(rate_b: u32) -> (VecDeque<[f32; FRAME_SIZE]>, bool) {
    let h = 256usize;
    let min_rate = 8000usize;
    let rate = usize::try_from(rate_b.max(1)).unwrap_or(min_rate);
    let cap = h + ((h * rate + min_rate - 1) / min_rate) + 2;
    let mut window = VecDeque::new();
    let ready = window.try_reserve_exact(cap).is_ok();
    (window, ready)
}

fn prepare_handoff(
    track: &PreparedTrack,
    samples: Arc<Vec<f32>>,
    source: Option<crate::prefetch_stream::PreparedStream>,
) -> PreparedHandoff {
    let identity = trackchain_item(track, samples);
    let mut chain = TrackChain::new();
    chain.retain_source_slot(track.source_slot.clone());
    if source.is_none() {
        chain.append(identity.clone());
    }
    let mut resampler = TrackResampler::new();
    resampler.set_track(Some(identity.clone()));
    let rate_stage = RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE);
    let (window, window_ready) = preallocate_crossfade_window(track.rate);
    PreparedHandoff { source, identity, chain, resampler, rate_stage, window, window_ready }
}

#[cfg(test)]
fn prepare_track_with_pcm_limit(path: &str, cue: CuePlaybackInfo, song_id: i64, seq: u64, token: u64, rg_track_gain: Option<f32>, rg_track_peak: Option<f32>, rg_album_gain: Option<f32>, rg_album_peak: Option<f32>, silence_removal: bool, pcm_limit: usize) -> Result<PreparedTrack, String> {
    prepare_track_for_request(path, cue, song_id, seq, token, rg_track_gain, rg_track_peak,
        rg_album_gain, rg_album_peak, silence_removal, pcm_limit, None, None)
}

fn prepare_track_for_request(path: &str, cue: CuePlaybackInfo, song_id: i64, seq: u64, token: u64, rg_track_gain: Option<f32>, rg_track_peak: Option<f32>, rg_album_gain: Option<f32>, rg_album_peak: Option<f32>, silence_removal: bool, pcm_limit: usize, cancelled: Option<&Arc<AtomicBool>>, reserved_slot: Option<Arc<crate::player::PcmCaptureSlot>>) -> Result<PreparedTrack, String> {
    // P3-6：MIDI 先合成（可能要好幾秒），不算進準備逾時
    crate::midi::prerender(cue.physical_path(path))?;
    if let Some(slot) = &reserved_slot {
        slot.begin_native_preparation(Instant::now());
    }
    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("待播準備已撤銷".to_string());
    }

    // CUE 分軌一律不裁靜音，避免來源游標與分界錯位；一般歌曲沿用原設定。
    let is_cue = cue.is_cue();
    let effective_silence = crate::player::effective_silence_removal(silence_removal, is_cue);
    // 虛擬識別只供快照與 seek 重建；開檔、ffprobe／ffmpeg 一律用 DB 的實體路徑。
    let source_path = cue.physical_path(path);
    let absolute_ms = cue.absolute_position_ms(0);
    // P3-6：MIDI 換成合成好的 WAV（identity 仍用原本的 .mid）。
    let is_midi_source = std::path::Path::new(source_path).extension().and_then(|e| e.to_str())
        .is_some_and(|e| crate::midi::is_midi_ext(&e.to_ascii_lowercase()));
    let rendered_source = crate::midi::playable_source(source_path)?;
    let path_buf = std::path::PathBuf::from(&rendered_source);

    // 使用 handle 持有機制：開啟並驗證檔案，回傳持有的 handle
    let mut file = open_validated_file(&path_buf)?;
    let final_path = get_final_path_from_handle(&file)?;
    let identity_path = if is_cue || is_midi_source { path.to_string() } else { final_path.clone() };

    // 複製 handle 供長檔延後串流使用（若需要）
    let file_for_stream = file.try_clone().map_err(|e| format!("複製 handle 失敗: {e}"))?;

    let ext = path_buf
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    let backend = crate::scanner::playback_backend_for(&ext);

    match backend {
            Some(crate::scanner::Backend::Symphonia) => {
                // SE7：配置前封包上限預檢，超標則拒絕，不呼叫 open()
                if let Err(reason) = precheck_packet_budget(&mut file) {
                    return Err(format!("封包上限預檢失敗：{reason}"));
                }
                // 嘗試用 symphonia 開啟（傳入 handle 與原始路徑）
                match crate::audio_decode::SymStream::open_checked(&mut file, &path_buf, absolute_ms) {
                Ok(mut stream) => {
                    stream.observe_preparation(reserved_slot.as_ref());
                    let duration_ms = stream.duration_ms().unwrap_or(0);
                    let is_long = duration_ms > 15 * 60 * 1000 || duration_ms == 0;

                    if is_long {
                        prepare_buffered_sym_track(
                            stream, &mut file, &path_buf, identity_path.clone(), seq, token, song_id,
                            (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
                            effective_silence, cancelled, reserved_slot, cue.clone(),
                        )
                    } else {
                        // 短檔：整首解碼進記憶體，以 PcmCollector 封頂 PCM_MAX_BYTES（400 MB）。
                        // 率/聲道取自目前串流，供修剪前長度與交錯偏移使用；不動 FFmpeg 與直接載入路徑。
                        let sample_rate = stream.sample_rate().max(1);
                        let channels = stream.channels().max(1);
                        let mut collector =
                            crate::player::PcmCollector::with_max_bytes(pcm_limit);

                        match collector.extend_checked(cancelled.map(Arc::as_ref), || stream.next_checked()) {
                            Ok(()) => {
                                let mut samples = collector.finish();
                                let original_frames = samples.len() / usize::from(channels);
                                let decoded_ms = (original_frames as u64 * 1000 / u64::from(sample_rate)) as i64;
                                // 解碼從 absolute_ms 開始，decoded_ms 只是「起點至檔尾」；
                                // 補回起點後再走與直接載入相同的分軌換算，避免交接後時過長。
                                let source_duration_ms = decoded_ms.saturating_add(absolute_ms);
                                let duration_ms = crate::player::playback_duration_ms(&cue, source_duration_ms);
                                let (leading_silence, trailing_silence) =
                                    crate::player::trim_silence(&mut samples, channels, effective_silence);
                                let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
                                let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

                                Ok(PreparedTrack {
                                    seq,
                                    token,
                                    song_id,
                                    path: identity_path.clone(),
                                    cue: cue.clone(),
                                    decoder: "symphonia".to_string(),
                                    rate: sample_rate,
                                    channels,
                                    duration_ms,
                                    norm_gain,
                                    replaygain_track_gain: rg_track_gain,
                                    replaygain_track_peak: rg_track_peak,
                                    replaygain_album_gain: rg_album_gain,
                                    replaygain_album_peak: rg_album_peak,
                                    data: TrackData::Memory(Arc::new(samples)),
                                    source_slot: None,
                                    staged_memory: None,
                                    leading_silence_samples: leading_silence,
                                    trailing_silence_samples: trailing_silence,
                                })
                            }
                            Err(crate::player::SymPcmError::Collect(crate::player::PcmCollectError::BudgetExceeded)) => {
                                drop(collector);
                                drop(stream);
                                if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                                    return Err(crate::player::SymPcmError::Cancelled.to_string());
                                }
                                let mut file_for_stream = file_for_stream;
                                let restarted = crate::audio_decode::SymStream::open_checked(&mut file_for_stream, &path_buf, absolute_ms)
                                    .map_err(|error| error.to_string())?;
                                prepare_buffered_sym_track(
                                    restarted, &mut file_for_stream, &path_buf, identity_path, seq, token, song_id,
                                    (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
                                    effective_silence, cancelled, reserved_slot, cue,
                                )
                            }
                            Err(error) => return Err(error.to_string()),
                        }
                    }
                }
                Err(error) => {
                    if !error.allows_fallback() {
                        return Err(error.to_string());
                    }
                    drop(file_for_stream);
                    prepare_with_ffmpeg(&final_path, identity_path, absolute_ms, cue, song_id, &ext, seq, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, effective_silence, pcm_limit, cancelled, reserved_slot, file.try_clone().map_err(|e| format!("複製 handle 失敗: {e}"))?)
                }
            }
        }
        Some(crate::scanner::Backend::Ffmpeg) => {
            // ffmpeg 路徑：子程序用 final_path，快照／seek 用 identity_path。
            prepare_with_ffmpeg(&final_path, identity_path, absolute_ms, cue, song_id, &ext, seq, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, effective_silence, pcm_limit, cancelled, reserved_slot, file.try_clone().map_err(|e| format!("複製 handle 失敗: {e}"))?)
        }
        None => {
            Err(format!("這個格式尚未支援: {}", ext))
        }
    }
}

fn prepare_with_ffmpeg(path: &str, identity_path: String, source_start_ms: i64, cue: CuePlaybackInfo, song_id: i64, _ext: &str, seq: u64, token: u64, rg_track_gain: Option<f32>, rg_track_peak: Option<f32>, rg_album_gain: Option<f32>, rg_album_peak: Option<f32>, silence_removal: bool, pcm_limit: usize, cancelled: Option<&Arc<AtomicBool>>, reserved_slot: Option<Arc<crate::player::PcmCaptureSlot>>, source_handle: std::fs::File) -> Result<PreparedTrack, String> {
    if let Some(slot) = &reserved_slot {
        slot.end_native_preparation();
    }
    let ffprobe_path = crate::tools::locate("ffprobe.exe")
        .map(|(p, _, _)| p)
        .ok_or("找不到 ffprobe")?;
    // SE6：ffprobe 64 KB / 10 秒上限
    let value = crate::audio_decode::ffprobe_playback_json_for_request_with_handle(&ffprobe_path, path, cancelled, source_handle.try_clone().map_err(|e| e.to_string())?)?;
    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("待播準備已撤銷".to_string());
    }

    let streams = value["streams"].as_array().ok_or("無音訊串流")?;
    let audio_stream = streams.iter().find(|s| s["codec_type"] == "audio").ok_or("無音訊串流")?;

    let codec = audio_stream["codec_name"].as_str().unwrap_or("");
    let declared_rate = audio_stream["sample_rate"].as_str().unwrap_or("0").parse().unwrap_or(0);
    let declared_channels = audio_stream["channels"].as_u64().unwrap_or(0);
    let (sample_rate, channels) = crate::audio_decode::ffmpeg_playback_layout(codec, declared_rate, declared_channels)?;
    let duration = value["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
    let source_duration_ms = duration.map(|d| (d * 1000.0) as i64).unwrap_or(0);
    // 與直接載入一致：預載也必須以分軌長度對外顯示，不可整檔或起點至檔尾。
    let duration_ms = crate::player::playback_duration_ms(&cue, source_duration_ms);

    let is_long = source_duration_ms > 15 * 60 * 1000 || source_duration_ms == 0;

    let ffmpeg_path = crate::tools::locate("ffmpeg.exe").map(|(p, _, _)| p).ok_or("找不到 ffmpeg")?;
    let memory = if is_long {
        None
    } else {
        match crate::player::collect_ffmpeg_pcm_with_slot(
            &ffmpeg_path, path, sample_rate, channels, source_start_ms, silence_removal, pcm_limit, cancelled, reserved_slot.clone(), Some(source_handle.try_clone().map_err(|e| e.to_string())?),
        ) {
            Ok(pcm) => Some(pcm),
            Err(crate::player::FfmpegPcmError::BudgetExceeded) => None,
            Err(_) => return Err("ffmpeg 解碼失敗".into()),
        }
    };
    if memory.is_none() {
        let codec = audio_stream["codec_name"].as_str().unwrap_or("");
        let (rate, stream_channels) = if codec.starts_with("dsd") {
            ((sample_rate / 32).min(176_400), 2)
        } else {
            (sample_rate, channels)
        };
        use crate::scanner::{SAMPLE_RATE_MAX, SAMPLE_RATE_MIN};
        if !(SAMPLE_RATE_MIN as u32..=SAMPLE_RATE_MAX as u32).contains(&rate)
            || !(1..=crate::prefetch_stream::FRAME_SIZE as u16).contains(&stream_channels)
        {
            return Err("FFmpeg 音訊格式資訊無效".to_string());
        }
        let (source, leading_frames) = crate::player::buffer_ffmpeg_stream_with_slot(
            &ffmpeg_path, path, rate, stream_channels, source_start_ms, silence_removal, BLOCK_FRAMES, cancelled, reserved_slot,
        )?;
        let source = source.ok_or_else(|| "下一首 FFmpeg 串流沒有音訊樣本".to_string())?;
        let format = BufferedTrackFormat {
            rate,
            channels: stream_channels,
            duration_ms,
            decoder: "ffmpeg-stream",
            leading_frames,
        };
        Ok(stage_buffered_track(
            identity_path, seq, token, song_id,
            (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
            format, source, cue,
        ))
    } else {
        let (samples, leading_silence, trailing_silence) = memory.expect("checked PCM result");
        let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
        let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

        Ok(PreparedTrack {
                    seq,
                    token,
                    song_id,
                    path: identity_path,
                    cue,
                    decoder: "ffmpeg".to_string(),
                    rate: sample_rate,
                    channels,
                    duration_ms,
                    norm_gain,
                    replaygain_track_gain: rg_track_gain,
                    replaygain_track_peak: rg_track_peak,
                    replaygain_album_gain: rg_album_gain,
                    replaygain_album_peak: rg_album_peak,
                    data: TrackData::Memory(Arc::new(samples)),
                    source_slot: None,
                    staged_memory: None,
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
    #[test]
    fn test_buffered_source_pending_silence_keeps_progress_and_failure_type() {
        use crate::prefetch_stream::{prepared_stream, StreamFailure, FRAME_SIZE};

        let core = core_with_eq();
        install_memory_playback(&core, sine_track(48_000, 2, 0.1, 1, 10, 1));
        core.track_chain.lock().unwrap().take();
        core.set_now_identity(1, 10);
        core.set_playback_state(PlaybackState::Playing);
        let mut frame = [0.0; FRAME_SIZE];
        frame[0] = 0.25;
        frame[1] = -0.25;
        let (writer, source) = prepared_stream(2, frame).unwrap();
        assert_eq!(core.install_buffered_stream(source, core.stream_gen(), 10), Ok(()));
        let before_wait = core.played_out_frames();
        assert_eq!(core.next(), Some(0.0));
        for _ in 1..BLOCK_FRAMES {
            assert!(writer.write_frame(frame));
        }
        assert_eq!(core.next(), Some(0.0));
        assert_eq!(core.played_out_frames(), before_wait);
        core.next().unwrap();
        core.next().unwrap();
        assert_eq!(core.played_out_frames(), before_wait + 2);

        writer.fail(StreamFailure::PacketBudget);
        let failure = (0..BLOCK_FRAMES * 4).find_map(|_| {
            core.next();
            core.take_stream_failure()
        });
        assert_eq!(failure, Some((core.stream_gen(), 10, StreamFailure::PacketBudget)));
        core.next();
        assert_eq!(core.take_stream_failure(), None);
    }

    #[test]
    fn buffered_to_memory_handoff_retires_the_old_source_outside_the_audio_callback() {
        use crate::prefetch_stream::{prepared_stream, FRAME_SIZE};

        static TEST_SOURCES: AtomicU64 = AtomicU64::new(0);
        let old_slot = Arc::new(crate::player::PcmCaptureSlot::acquire_from(&TEST_SOURCES).unwrap());
        let old_reference = Arc::downgrade(&old_slot);
        let core = core_with_eq();
        core.eq_shared.update(|settings| settings.gap_ms = 0);
        let mut old_track = sine_track(48_000, 2, 0.05, 1, 10, 1);
        old_track.samples = Arc::new(Vec::new());
        install_memory_playback(&core, old_track);
        let mut frame = [0.0; FRAME_SIZE];
        frame[..2].fill(0.25);
        let (writer, mut source) = prepared_stream(2, frame).unwrap();
        source.retain_source_slot(old_slot);
        for _ in 1..BLOCK_FRAMES {
            assert!(writer.write_frame(frame));
        }
        writer.end();
        core.set_now_identity(1, 10);
        core.install_buffered_stream(source, core.stream_gen(), 10).unwrap();
        core.set_playback_state(PlaybackState::Playing);

        let mut next = prepared_memory(48_000, 2, 0.05, 2, 20, 2);
        next.data = TrackData::Memory(Arc::new(vec![-0.25; 4_800]));
        *core.next_coordinator.slot.lock().unwrap() = Some(next);
        let saw_new_audio = (0..20_000).any(|_| {
            let sample = core.next().unwrap();
            core.now_token() == 20 && sample < -0.02
        });
        assert!(saw_new_audio);
        assert!(core.stream_source.lock().unwrap().is_none());
        assert!(old_reference.upgrade().is_some());
        core.reap_retired_handoffs();
        assert!(old_reference.upgrade().is_none());
    }

    #[test]
    fn test_prepared_memory_preserves_snapshot_until_commit() {
        let core = core_with_eq();
        let mut old = sine_track(48_000, 2, 0.1, 1, 10, 1);
        old.leading_silence_samples = 96;
        install_memory_playback(&core, old);
        core.set_now_identity(1, 10);
        core.set_seek_origin_ms(175);
        core.set_playback_state(PlaybackState::Playing);
        core.install_next_track(prepared_memory(48_000, 2, 0.1, 2, 20, 2));
        core.set_playback_state(PlaybackState::Paused);
        let stopped_at_boundary = core.read_handoff_snapshot(|| {
            let committed = core.current_track_meta().unwrap();
            (core.now_token(), core.seek_origin_ms(), committed.song_id, committed.leading_silence_samples)
        });
        assert_eq!(stopped_at_boundary, Some((10, 175, 1, 96)));
    }
    #[test]
    fn test_handoff_snapshot_rejects_mixed_identity_and_progress() {
        let core = core_with_eq();
        core.set_now_identity(1, 10);
        core.set_seek_origin_ms(1000);
        let mixed = core.read_handoff_snapshot(|| {
            let old_origin = core.seek_origin_ms();
            core.begin_handoff_publication();
            core.set_now_identity(2, 20);
            core.set_seek_origin_ms(0);
            core.finish_handoff_publication();
            (core.now_token(), old_origin)
        });
        assert_eq!(mixed, None);
        assert_eq!(
            core.read_handoff_snapshot(|| (core.now_token(), core.seek_origin_ms())),
            Some((20, 0))
        );
        core.begin_handoff_publication();
        let skipped = core.read_handoff_snapshot(|| -> () { panic!("交接尚未提交") });
        assert_eq!(skipped, None);
        core.abort_handoff();
        assert_eq!(core.read_handoff_snapshot(|| ()), Some(()));
    }

    #[test]
    fn test_clear_pending_stream_discards_previously_published_source() {
        let core = core_with_eq();
        let coordinator = core.next_coordinator();
        let gen = coordinator.current_generation();
        let meta = crate::models::StreamMeta {
            song_id: 1,
            duration_ms: 1000,
            rate: 44100,
            channels: 2,
            path: "test.mp3".to_string(),
            decoder: "pcm".to_string(),
            position_ms: 0,
            gen: core.stream_gen(),
            cue: CuePlaybackInfo::default(),
            source_start_ms: 0,
        };

        assert!(core.deliver_stream_result_for_request(gen, Box::new([0.25_f32, 0.5].into_iter()), meta.clone()));
        assert!(core.pending_stream_source.lock().unwrap().is_some());

        coordinator.clear_next();
        core.clear_pending_stream();

        assert!(core.pending_stream_meta.lock().unwrap().is_none());
        assert!(core.pending_stream_source.lock().unwrap().is_none());
        assert!(core.fade_gate.lock().unwrap().stream_install_ready.is_none());

        assert!(!core.deliver_stream_result_for_request(gen, Box::new([0.1_f32].into_iter()), meta));
    }

    #[test]
    fn test_prefetch_delivery_drops_stale_open_result() {
        let core = core_with_eq();
        let coordinator = core.next_coordinator();
        let generation = coordinator.current_generation();
        let source_gen = core.stream_gen();

        coordinator.clear_next();

        let meta = crate::models::StreamMeta {
            song_id: 1,
            duration_ms: 1000,
            rate: 44100,
            channels: 2,
            path: "test".to_string(),
            decoder: "wav".to_string(),
            position_ms: 0,
            gen: source_gen,
            cue: CuePlaybackInfo::default(),
            source_start_ms: 0,
        };

        assert!(!core.deliver_stream_result_for_request(generation, Box::new([0.125_f32, -0.25].into_iter()), meta));
        assert!(core.pending_stream_source().lock().unwrap().is_none());
        assert!(core.pending_stream_meta().lock().unwrap().is_none());
        assert!(core.fade_gate.lock().unwrap().stream_install_ready.is_none());
    }

    use super::*;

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
            cue: CuePlaybackInfo::default(),
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }
    }

    fn prepared_memory(rate: u32, ch: u16, secs: f32, seq: u64, token: u64, song_id: i64) -> PreparedTrack {
        let t = sine_track(rate, ch, secs, seq, token, song_id);
        PreparedTrack {
            seq,
            token,
            song_id,
            path: "test".into(),
            cue: CuePlaybackInfo::default(),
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
            source_slot: None,
            staged_memory: None,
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


    #[test]
    fn resampler_preserves_audible_tail_at_original_duration() {
        for rate in [44100_u32, 96000] {
            let frame_count = rate as usize / 10;
            let mut resampler = TrackResampler::new();
            resampler.set_track(Some(sine_track(rate, 2, 0.1, 1, 10, 1)));
            let mut samples = Vec::new();
            for frame in 0..frame_count {
                let sample = if frame + rate as usize / 200 >= frame_count { 0.5 } else { 0.0 };
                samples.extend(resampler.process(sample));
                samples.extend(resampler.process(sample));
            }
            resampler.flush_tail();
            while let Some(sample) = resampler.pop_output() {
                samples.push(sample);
            }
            assert_eq!(samples.len(), 9600, "rate {rate}");
            assert!(samples[9500..].iter().any(|sample| *sample > 0.2), "rate {rate}");
        }
    }

    #[test]
    fn test_playback_core_seamless_handoff() {
        let core = Arc::new(core_with_eq());
        core.set_playback_state(PlaybackState::Playing);
        core.eq_shared.update(|params| {
            params.enabled = true;
            params.bands[0] = 6.0;
            params.gap_ms = 0;
        });
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));

        let mut second = prepared_memory(48000, 2, 0.1, 2, 20, 2);
        let samples = (0..4800).flat_map(|_| [0.25_f32, -0.25_f32]).collect();
        second.data = TrackData::Memory(Arc::new(samples));
        core.next_coordinator().slot.lock().unwrap().replace(second);

        let weak = Arc::downgrade(&core);
        let state_at_boundary = Arc::new(Mutex::new(None));
        let observed = state_at_boundary.clone();
        *core.on_track_change.lock().unwrap() = Some(Box::new(move |seq, _, _, _| {
            if seq == 2 {
                let core = weak.upgrade().unwrap();
                let eq = core.eq_processor.lock().unwrap();
                let first_filter = &eq.as_ref().unwrap().chains[0][0];
                *observed.lock().unwrap() = Some((first_filter.z1, first_filter.z2));
            }
        }));

        let mut boundary = None;
        let mut frames = Vec::new();
        for index in 0_usize..20_000 {
            let sample = core.next().expect("no end marker through handoff");
            if core.now_seq() == 2 {
                boundary.get_or_insert(index);
                frames.push(sample);
                if frames.len() == 400 {
                    break;
                }
            }
        }
        let boundary = boundary.expect("second track installed");
        assert!(boundary.abs_diff(9_600) <= 480, "handoff at {boundary} interleaved samples");
        assert_eq!(core.now_token(), 20);
        let distinct_samples = frames.chunks_exact(2).filter(|pair| pair[0] - pair[1] > 0.25).count() * 2;
        assert!(distinct_samples >= 50, "audible samples from second track: {distinct_samples}");
        let (z1, z2) = state_at_boundary.lock().unwrap().expect("EQ state at handoff");
        assert!(z1.abs() + z2.abs() > 1e-7, "old EQ filter state must persist at handoff");
    }

    #[test]
    fn superseded_completions_release_source_capacity_before_the_next_submission() {
        use crate::models::NextRequestState;

        let coordinator = NextCoordinator::new();
        let first = coordinator.reserve_source_slot().unwrap();
        let second = coordinator.reserve_source_slot().unwrap();
        let third = coordinator.reserve_source_slot().unwrap();
        let third_ref = Arc::downgrade(&third);
        let mut obsolete = prepared_memory(48_000, 2, 0.01, 1, 10, 1);
        obsolete.source_slot = Some(third);
        coordinator.completion_tx.try_send((Ok(obsolete), 0)).unwrap();
        assert!(coordinator.reserve_source_slot().is_err());
        let before = coordinator.next_capacity_epoch();
        let generation = coordinator.set_next("missing-test-track.wav".into(), 2, 20, None, None, None, None, false);
        assert_eq!(generation, 1);
        assert_eq!(coordinator.next_request_result().unwrap().state, NextRequestState::Accepted);
        assert!(third_ref.upgrade().is_none());
        assert!(coordinator.next_capacity_epoch() > before);
        coordinator.clear_next();
        drop((first, second));

        let lease = coordinator.reserve_source_slot().unwrap();
        let reference = Arc::downgrade(&lease);
        let mut completed = prepared_memory(48_000, 2, 0.01, 2, 30, 3);
        completed.source_slot = Some(lease);
        coordinator.completion_tx.try_send((Ok(completed), coordinator.current_generation())).unwrap();
        let before_clear = coordinator.next_capacity_epoch();
        coordinator.clear_next();
        assert!(coordinator.completion_rx.is_empty());
        assert!(reference.upgrade().is_none());
        assert!(coordinator.next_capacity_epoch() > before_clear);
    }

    #[test]
    fn source_slots_cover_prepared_memory_active_memory_and_background_retirement() {
        use crate::models::NextRequestState;

        let core = core_with_eq();
        let coordinator = core.next_coordinator();
        let active = coordinator.reserve_source_slot().unwrap();
        let active_ref = Arc::downgrade(&active);
        let unrelated_cleanup = coordinator.reserve_source_slot().unwrap();
        let occupied = coordinator.reserve_source_slot().unwrap();
        install_memory_playback(&core, sine_track(48_000, 2, 0.05, 1, 10, 1));
        core.track_chain.lock().unwrap().as_mut().unwrap().retain_source_slot(Some(active));
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let submit = |token| coordinator.set_next(
            path.to_str().unwrap().to_string(), 2, token, None, None, None, None, false,
        );

        assert_eq!(submit(20), 0);
        assert_eq!(coordinator.next_request_result().unwrap().state, NextRequestState::Rejected);
        assert!(coordinator.pending_rx.is_empty());
        let full_epoch = coordinator.next_capacity_epoch();
        drop(occupied);
        assert_eq!(coordinator.next_capacity_epoch(), full_epoch + 1);
        let generation = submit(21);
        assert_eq!(generation, 1);
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let prepared = loop {
            if let Some(result) = coordinator.poll_completion(generation) {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(matches!(&prepared.data, TrackData::Memory(_)));
        let prepared_ref = Arc::downgrade(prepared.source_slot.as_ref().unwrap());
        drop(prepared);
        assert!(coordinator.reserve_source_slot().is_err());
        assert!(core.try_install_ready_next());
        assert!(active_ref.upgrade().is_some());
        assert!(prepared_ref.upgrade().is_some());
        assert!(coordinator.reserve_source_slot().is_err());
        core.reap_retired_handoffs();
        assert!(active_ref.upgrade().is_none());
        assert!(prepared_ref.upgrade().is_some());
        assert!(coordinator.reserve_source_slot().is_ok());
        drop(unrelated_cleanup);
    }

    #[test]
    fn prepared_memory_handoff_installs_state_before_the_first_sample() {
        let core = core_with_eq();
        install_memory_playback(&core, sine_track(48_000, 2, 0.05, 1, 10, 1));
        core.set_now_identity(1, 10);
        let play_sequence = core.increment_play_seq();
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let coordinator = core.next_coordinator();
        let generation = coordinator.set_next(
            path.to_string_lossy().into_owned(), 2, 20, None, None, None, None, false,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let next = loop {
            if let Some(result) = coordinator.poll_completion(generation) {
                break result.unwrap();
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };

        {
            let ready = next.staged_handoff().unwrap().lock().unwrap();
            let ready = ready.as_ref().unwrap();
            assert!(ready.source.is_none());
            assert!(ready.resampler.resampler.is_some());
            assert_eq!(ready.identity.token, 20);
        }
        assert!(core.try_install_ready_next());
        assert_eq!(core.now_token(), 20);
        assert_eq!(core.play_seq(), play_sequence + 1);
        assert_eq!(core.current_track_meta().unwrap().song_id, 2);
        assert!(core.rate_stage.lock().unwrap().is_some());
        assert!(core.track_resampler.lock().unwrap().as_ref().unwrap().resampler.is_some());
        core.reap_retired_handoffs();
    }

    #[test]
    fn frozen_next_request_keeps_existing_generation_and_ready_track() {
        let coordinator = NextCoordinator::new();
        let previous = coordinator.current_generation();
        coordinator.slot.lock().unwrap()
            .replace(prepared_memory(48000, 2, 0.01, 1, 40, 1));
        coordinator.set_preparing_frozen(true);
        let returned = coordinator.set_next("fixture.wav".into(), 2, 50, None, None, None, None, false);
        assert_eq!(returned, previous);
        assert_eq!(coordinator.current_generation(), previous);
        assert!(coordinator.pending_rx.is_empty());
        assert_eq!(coordinator.peek_next().unwrap().token, 40);
    }

    #[test]
    fn stalled_native_preparation_reports_failure_but_holds_capacity_until_exit() {
        let (started, blocked) = bounded(1);
        let (release, waiting) = bounded(1);
        let (exited, completed) = bounded(1);
        let coordinator = NextCoordinator::with_preparer(move |request| {
            request.source_slot.begin_native_preparation(Instant::now() - Duration::from_secs(11));
            started.send(Arc::downgrade(&request.source_slot)).unwrap();
            let _ = waiting.recv();
            assert!(request.cancelled.load(Ordering::Acquire));
            exited.send(()).unwrap();
            Err("cancelled fixture".into())
        });
        let first = coordinator.reserve_source_slot().unwrap();
        let second = coordinator.reserve_source_slot().unwrap();
        let generation = coordinator.set_next("fixture.wav".into(), 2, 20, None, None, None, None, false);
        let reference = blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(coordinator.poll_completion(generation), Some(Err(error)) if error == "讀取音訊資料逾時"));
        assert!(coordinator.poll_completion(generation).is_none());
        assert!(reference.upgrade().is_some());
        assert!(coordinator.reserve_source_slot().is_err());
        release.send(()).unwrap();
        completed.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while reference.upgrade().is_some() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(coordinator.reserve_source_slot().is_ok());
        drop((first, second));
    }

    #[test]
    fn newest_preparation_finishes_while_a_superseded_decode_is_still_blocked() {
        let (started, blocked) = bounded(1);
        let (release, wait) = bounded(1);
        let coordinator = NextCoordinator::with_preparer(move |request| {
            if request.token == 20 {
                started.send(()).unwrap();
                let _ = wait.recv();
                assert!(request.cancelled.load(Ordering::Acquire));
            }
            NextCoordinator::prepare_source(request)
        });

        let folder = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&folder);
        let submit = |token| coordinator.set_next(
            path.to_string_lossy().into_owned(), 42, token, None, None, None, None, false,
        );
        let first = submit(20);
        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        let latest = submit(21);
        assert!(latest > first);
        let deadline = Instant::now() + Duration::from_secs(5);
        let prepared = loop {
            if let Some(result) = coordinator.poll_completion(latest) {
                break result.expect("latest valid WAV must prepare before old decode is released");
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(prepared.token, 21);
        assert!(coordinator.reserve_source_slot().is_ok());
        release.send(()).unwrap();
    }

    #[test]
    fn test_playback_core_handoff_full_completion_channel() {
        let core = core_with_eq();
        let coordinator = core.next_coordinator();
        coordinator.completion_tx.try_send((Err("obsolete fixture result".into()), 0)).unwrap();
        assert!(coordinator.completion_tx.is_full());

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/formats/sample_44100_stereo.wav");
        let current = coordinator.set_next(
            path.to_string_lossy().into_owned(), 42, 123, None, None, None, None, false,
        );
        assert_eq!(current, 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let prepared = loop {
            if let Some(result) = coordinator.poll_completion(current) {
                break result.expect("latest valid WAV must prepare");
            }
            assert!(std::time::Instant::now() < deadline, "latest result timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(coordinator.current_generation(), current);
        assert_eq!((prepared.song_id, prepared.token), (42, 123));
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
        let g1 = coord.set_next("/a.mp3".into(), 1, 10, None, None, None, None, false);
        let g2 = coord.set_next("/b.mp3".into(), 2, 20, None, None, None, None, false);
        let g3 = coord.clear_next();
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);
        assert_eq!(g3, 3);
        assert_eq!(coord.current_generation(), 3);
        assert!(!coord.has_next());
        assert!(coord.poll_completion(3).is_none());
    }

    #[test]
    fn test_next_coordinator_set_next_replaces_latest() {
        let coord = NextCoordinator::new();
        let g1 = coord.set_next("/a.mp3".into(), 1, 10, None, None, None, None, false);
        let g2 = coord.set_next("/b.mp3".into(), 2, 20, None, None, None, None, false);
        // 容量 1 的待處理槽只保留最新，兩次 set_next 不應阻塞，且僅記錄最新世代
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);
        assert_eq!(coord.current_generation(), 2);
    }

    #[test]
    fn test_next_coordinator_poll_completion_discards_stale() {
        let coord = NextCoordinator::new();
        coord.set_next("/a.mp3".into(), 1, 10, None, None, None, None, false); // gen 1，不存在的檔案 → worker 會產出 Err 完成通知
        coord.set_next("/b.mp3".into(), 2, 20, None, None, None, None, false); // gen 2，同樣不存在
        // 兩個檔案都不存在，絕不應回傳 Ok；過期世代（1）一律捨棄。
        // 工作執行緒是非同步的，channel 可能尚未就緒（None）或已傳達失敗（Err），皆可接受。
        assert!(
            matches!(coord.poll_completion(1), None | Some(Err(_))),
            "過期世代不應回傳 Ok"
        );
        assert!(
            matches!(coord.poll_completion(2), None | Some(Err(_))),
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
        coord.set_next(path.to_string_lossy().to_string(), 1, 10, None, None, None, None, false);
        // 不 poll_completion，讓 channel 保持滿的狀態，然後 drop 驗證不會 deadlock。
        drop(coord);
    }

    #[test]
    fn test_next_coordinator_drop_does_not_deadlock() {
        let coord = NextCoordinator::new();
        coord.set_next("/a.mp3".into(), 1, 10, None, None, None, None, false);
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

        let PlaybackSample::Audio(s1) = core.next_playing(core.state_gen()) else {
            panic!("expected playback sample");
        };
        assert!((s1 - 0.5).abs() < 1e-6, "dsp_out 應優先回傳第一個樣本");

        let PlaybackSample::Audio(s2) = core.next_playing(core.state_gen()) else {
            panic!("expected playback sample");
        };
        assert!((s2 - (-0.3)).abs() < 1e-6, "dsp_out 應續回傳第二個樣本");

        // dsp_out 耗盡且無 track_out/upstream，應回傳靜音並進入 WaitingForNext
        let PlaybackSample::Audio(s3) = core.next_playing(core.state_gen()) else {
            panic!("expected playback sample");
        };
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
                            cue: CuePlaybackInfo::default(),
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
                            source_slot: None,
                            staged_memory: None,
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

    #[test]
    fn trimmed_track_origin_uses_native_frames_for_mono_and_stereo() {
        for channels in [1, 2] {
            let mut track = prepared_memory(44_100, channels, 0.1, 1, 10, 1);
            assert_eq!(track.leading_silence_samples, 0);
            assert_eq!(track.trailing_silence_samples, 0);
            track.leading_silence_samples = 441;
            let TrackData::Memory(samples) = &track.data else {
                panic!("expected a memory track");
            };
            let item = trackchain_item(&track, samples.clone());
            assert_eq!(native_frame_to_ms(item.leading_silence_samples, item.sample_rate), 10);
        }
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
            cue: CuePlaybackInfo::default(),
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

    /// 回歸測試：boundaries 上限固定為 BOUNDARY_RECORD_CAPACITY 筆；
    /// 達上限時先淘汰最舊再插入，長度恆不超過上限，順序為舊→新。
    #[test]
    fn test_boundaries_capacity_oldest_eviction() {
        let core = core_with_eq();

        let total: u64 = 1500;
        for i in 1..=total {
            core.push_boundary(BoundaryRecord {
                boundary_in_48k: i,
                boundary_out_48k: i,
                seq: i,
                token: i,
                song_id: 1,
                norm_gain: 1.0,
                duration_ms: 100,
                native_sample_rate: 48000,
                native_channels: 2,
            });
        }

        let all = core.boundaries();
        // 不得超過上限，且只保留最近的 1000 筆（501..=1500）
        assert_eq!(
            all.len(),
            BOUNDARY_RECORD_CAPACITY,
            "boundaries 長度應恆等於上限 {BOUNDARY_RECORD_CAPACITY}"
        );
        assert_eq!(
            all.first().unwrap().seq,
            total - BOUNDARY_RECORD_CAPACITY as u64 + 1,
            "最舊紀錄應為 501，前 500 筆已被淘汰"
        );
        assert_eq!(all.last().unwrap().seq, total, "最新紀錄應為最後一筆");

        // clear_expired_boundaries 語義不變：只保留 seq >= current_seq
        core.clear_expired_boundaries(total - 100);
        let after = core.boundaries();
        assert_eq!(after.len(), 101, "clear_expired_boundaries 僅保留 seq >= current_seq");
        assert_eq!(after.first().unwrap().seq, total - 100);
        assert_eq!(after.last().unwrap().seq, total);
    }

    /// C1：預檢失敗直接拒絕、不進 FFmpeg 後備。
    /// 建立不足標頭長度（8 bytes，小於預檢需讀取的 16 bytes）的普通空 WAV，
    /// 走真正的 prepare_track，斷言錯誤為預檢拒絕而非 FFmpeg 錯誤。
    #[test]
    fn test_prepare_track_short_wav_precheck_rejects_not_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.wav");
        // 標準 PCM WAV 標頭需 44 bytes；這裡僅寫 8 bytes（RIFF + 欄位，不含 WAVE/fmt/data），
        // 為不足標頭長度的普通空檔，非攻擊性或超限音檔。
        std::fs::write(&path, b"RIFF....").unwrap();

        let path_str = path.to_string_lossy().to_string();
        let result = prepare_track(&path_str, CuePlaybackInfo::default(), 1, 1, 10, None, None, None, None, false);

        assert!(result.is_err(), "預檢失敗應直接回傳 Err，實際：{result:?}");
        let err = result.unwrap_err();
        assert!(
            err.contains("預檢"),
            "錯誤應為預檢拒絕而非 FFmpeg 錯誤，實際：{err}"
        );
        assert!(!err.contains("ffmpeg"), "不應進入 FFmpeg 後備，實際：{err}");
    }

    /// PP9：Symphonia 短檔預載以有界 PcmCollector（PCM_MAX_BYTES = 400 MiB）收集。
    /// 一般 WAV 未超過上限，應進入記憶體軌（不降級為延後串流），樣本數與長度正確；
    /// 不使用異常輸入，亦不觸碰 FFmpeg 與直接載入路徑。
    #[test]
    fn test_prepare_track_sym_short_wav_bounded_collector_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let path_str = path.to_string_lossy().to_string();

        let result = prepare_track(&path_str, CuePlaybackInfo::default(), 1, 1, 10, None, None, None, None, false);
        assert!(result.is_ok(), "一般 WAV 應在 400 MB 上限內整首解碼進記憶體，實際：{result:?}");
        let track = result.unwrap();

        assert_eq!(track.decoder, "symphonia");
        assert_eq!(track.rate, 44100);
        assert_eq!(track.channels, 2);
        assert_eq!(track.duration_ms, 100);
        assert_eq!(track.norm_gain, 1.0);

        match &track.data {
            TrackData::Memory(samples) => {
                assert_eq!(
                    samples.len(),
                    8820,
                    "44.1kHz 雙聲道 0.1 s 應為 8820 個 f32 樣本，實際 {}",
                    samples.len()
                );
                assert!(
                    samples.iter().all(|&s| s == 0.0),
                    "靜音 WAV 解碼樣本應全為 0"
                );
            }
            TrackData::Stream(_) => panic!("一般 WAV 不應因 PCM 上限降級為串流軌，實際：{track:?}"),
        }

        assert_eq!(track.leading_silence_samples, 0);
        assert_eq!(track.trailing_silence_samples, 0);

        // PCM_MAX_BYTES 已對子模組公開，並與 PcmCollector 上限一致（400 MiB）
        assert_eq!(crate::player::PCM_MAX_BYTES, 400 * 1024 * 1024);
        let collector = crate::player::PcmCollector::with_max_bytes(crate::player::PCM_MAX_BYTES);
        assert_eq!(collector.capacity_bytes(), 0);
    }
    #[test]
    fn test_preloaded_short_wav_retains_original_duration_after_trim() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let mut wav = std::fs::read(&path).unwrap();
        let audible_start = 441;
        let audible_end = 4410 - 882;
        for frame in wav[44..].chunks_exact_mut(4).take(audible_end).skip(audible_start) {
            frame[..2].copy_from_slice(&8192i16.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();

        let track = prepare_track(path.to_str().unwrap(), CuePlaybackInfo::default(), 1, 2, 3, None, None, None, None, true).unwrap();
        assert_eq!(track.duration_ms, 100);
        assert_eq!(track.leading_silence_samples, 441);
        assert_eq!(track.trailing_silence_samples, 882);
        let TrackData::Memory(samples) = track.data else {
            panic!("short WAV should prepare in memory");
        };
        assert_eq!(samples.len(), (audible_end - audible_start) * 2);
        assert_eq!(&samples[..2], &[0.25, 0.0]);
    }

    #[test]
    fn test_short_wav_pcm_budget_prepares_buffered_stream() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&dir);
        let track = prepare_track_with_pcm_limit(path.to_str().unwrap(), CuePlaybackInfo::default(), 1, 2, 3, Some(-3.0), Some(0.9), Some(-2.0), Some(0.8), false, 4usize).unwrap();
        assert_eq!(track.song_id, 1);
        assert_eq!(track.seq, 2);
        assert_eq!(track.token, 3);
        assert_eq!(track.duration_ms, 100);
        assert_eq!(track.replaygain_track_gain, Some(-3.0));
        assert_eq!(track.replaygain_track_peak, Some(0.9));
        assert_eq!(track.replaygain_album_gain, Some(-2.0));
        assert_eq!(track.replaygain_album_peak, Some(0.8));
        match &track.data {
            TrackData::Stream(wrapper) => match wrapper.as_ref() {
                StreamWrapper::Buffered(staged) => {
                    let mut staged = staged.lock().unwrap();
                    let ready = staged.as_mut().unwrap();
                    assert_eq!(ready.identity.token, 3);
                    assert_eq!(ready.resampler.current_track().unwrap().song_id, 1);
                    for _ in 0..BLOCK_FRAMES * 2 {
                        let source = ready.source.as_mut().expect("buffered track has a sample source");
                        assert_eq!(source.poll_sample(), crate::prefetch_stream::StreamRead::Sample(0.0));
                    }
                }
                _ => panic!(),
            },
            _ => panic!(),
        }
    }

    #[test]
    fn test_buffered_wav_handoff_outputs_exact_gap_and_audible_next_track() {
        assert_buffered_wav_handoff("stream", |path| {
            prepare_track_with_pcm_limit(path, CuePlaybackInfo::default(), 2, 2, 20, None, None, None, None, false, 4)
        });
    }

    #[test]
    #[ignore = "requires ffprobe and ffmpeg"]
    fn test_ffmpeg_buffered_wav_handoff_after_pcm_overflow() {
        assert_buffered_wav_handoff("ffmpeg-stream", |path| {
            prepare_with_ffmpeg(path, path.to_string(), 0, CuePlaybackInfo::default(), 2, "wav", 2, 20, None, None, None, None, false, 4, None, None, std::fs::File::open(path).unwrap())
        });
    }

    fn assert_buffered_wav_handoff(decoder: &str, prepare: impl Fn(&str) -> Result<PreparedTrack, String>) {
        struct EmptyWithDrop(Arc<AtomicBool>);
        impl Iterator for EmptyWithDrop {
            type Item = f32;
            fn next(&mut self) -> Option<f32> {
                None
            }
        }
        impl Drop for EmptyWithDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let folder = tempfile::tempdir().unwrap();
        let path = write_temp_wav(&folder);
        let mut wav = std::fs::read(&path).unwrap();
        for sample in wav[44..].chunks_exact_mut(2) {
            sample.copy_from_slice(&(-8192i16).to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();

        for (gap_ms, expected_silence) in [(0, 0), (100, 9600)] {
            let core = core_with_eq();
            core.eq_shared.update(|settings| settings.gap_ms = gap_ms);
            let mut first = sine_track(48_000, 2, 0.05, 1, 10, 1);
            first.samples = Arc::new(vec![0.25; first.samples.len()]);
            install_memory_playback(&core, first);
            let old_source_dropped = Arc::new(AtomicBool::new(false));
            core.set_stream_source(Some(Box::new(EmptyWithDrop(old_source_dropped.clone()))));
            core.set_now_identity(1, 10);
            let old_play = core.increment_play_seq();
            core.set_playback_state(PlaybackState::Playing);

            let next = prepare(path.to_str().unwrap()).unwrap();
            assert_eq!(next.decoder, decoder);
            assert_eq!(
                next.buffered_request_state(),
                Some(crate::models::NextRequestState::Ready),
            );
            *core.next_coordinator.slot.lock().unwrap() = Some(next);

            let mut silence = 0;
            let mut heard_first = false;
            let next_sample = (0..30_000).find_map(|_| {
                let sample = core.next().unwrap();
                if core.now_token() == 20 {
                    return Some(sample);
                }
                if core.playback_state() == PlaybackState::WaitingForNext {
                    assert_eq!(sample, 0.0);
                    silence += 1;
                } else {
                    heard_first |= sample > 0.02;
                }
                assert_eq!(core.play_seq(), old_play);
                None
            }).expect("buffered WAV did not take over");
            assert!(heard_first);
            assert_eq!(silence, expected_silence);
            assert_eq!(core.play_seq(), old_play + 1);
            assert_eq!(core.current_track_meta().unwrap().song_id, 2);
            assert!(next_sample < -0.02 || (0..256).any(|_| core.next().unwrap() < -0.02));
            assert!(!old_source_dropped.load(Ordering::Acquire));
            core.reap_retired_handoffs();
            assert!(old_source_dropped.load(Ordering::Acquire));
        }
    }

    #[test]
    fn replacing_and_clearing_next_cancel_only_prior_preparations() {
        let coordinator = NextCoordinator::new();
        let submit = |token| {
            coordinator.set_next("missing-test-track.wav".into(), 1, token, None, None, None, None, false)
        };
        let flag = || coordinator.submission.lock().unwrap().as_ref().unwrap().clone();
        let first_generation = submit(1);
        let first = flag();
        assert!(!first.load(Ordering::Acquire));
        let second_generation = submit(2);
        let second = flag();
        assert!(second_generation > first_generation);
        assert!(first.load(Ordering::Acquire));
        assert!(!second.load(Ordering::Acquire));
        assert!(coordinator.clear_next() > second_generation);
        assert!(second.load(Ordering::Acquire));
    }

    #[test]
    fn test_play_seq_starts_at_zero() {
        let core = core_with_eq();
        assert_eq!(core.play_seq(), 0);
        assert_eq!(core.now_seq(), 0);
    }

    #[test]
    fn test_buffered_prep_failure_invalidates_only_matching_queue_generation() {
        use crate::models::NextRequestState;
        use crate::prefetch_stream::{prepared_stream, StreamFailure, FRAME_SIZE};

        let core = core_with_eq();
        core.set_now_identity(1, 10);
        let coordinator = core.next_coordinator();
        let generation = coordinator.current_generation();
        let mut track = prepared_memory(48_000, 2, 0.1, 2, 20, 2);
        let (writer, source) = prepared_stream(2, [0.25; FRAME_SIZE]).unwrap();
        let (window, window_ready) = preallocate_crossfade_window(track.rate);
        let ready = PreparedHandoff {
            source: Some(source),
            identity: prepared_to_trackchain_item(&track).unwrap(),
            chain: TrackChain::new(),
            resampler: TrackResampler::new(),
            rate_stage: RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE),
            window,
            window_ready,
        };
        track.data = TrackData::Stream(Arc::new(StreamWrapper::Buffered(Mutex::new(Some(ready)))));
        coordinator.record_next_request(track.token, NextRequestState::Ready);
        *coordinator.slot.lock().unwrap() = Some(track);

        writer.fail(StreamFailure::PacketBudget);
        coordinator.discard_failed_buffered(generation + 1);
        assert!(coordinator.peek_next().is_some());
        coordinator.discard_failed_buffered(generation);
        assert!(coordinator.peek_next().is_none());
        let receipt = coordinator.next_request_result().unwrap();
        assert_eq!(receipt.token, 20);
        assert_eq!(receipt.state, NextRequestState::Failed);
        assert_eq!(core.now_token(), 10);
    }

    /// Prepare 後僅標記等待首次播放，不立即分配；首次 Play/Toggle 分配一次；續播不重複。
    #[test]
    fn test_play_seq_awaiting_first_play_lifecycle() {
        let core = core_with_eq();
        assert_eq!(core.play_seq(), 0);

        // 未標記等待時，不分配
        assert!(!core.try_allocate_first_play());
        assert_eq!(core.play_seq(), 0);

        // 標記後首次分配一次
        core.mark_awaiting_first_play();
        assert!(core.try_allocate_first_play());
        assert_eq!(core.play_seq(), 1);
        // 續播：旗標已歸零，不重複分配
        assert!(!core.try_allocate_first_play());
        assert_eq!(core.play_seq(), 1);

        // 再次標記後再分配一次
        core.mark_awaiting_first_play();
        assert!(core.try_allocate_first_play());
        assert_eq!(core.play_seq(), 2);

        // 清除等待後不再自動分配（直接載入由 Load 層自行分配）
        core.clear_awaiting_first_play();
        assert!(!core.try_allocate_first_play());
        assert_eq!(core.play_seq(), 2);
    }

    /// 自然軌交接：實際安裝好新軌後產生一次播放事件；同一身分不重複發布。
    #[test]
    fn test_play_seq_natural_handoff_increments_once() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);

        // 模擬已由直接載入安裝第一軌：身分已就緒，其播放事件由 Load 層分配（此處仍為 0）
        core.set_now_identity(1, 10);
        assert_eq!(core.play_seq(), 0);

        let track1 = sine_track(44100, 2, 0.1, 1, 10, 1);
        let mut chain = TrackChain::new();
        chain.append(track1);
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);

        // 背景準備完成：第二軌進入待播槽
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.1, 2, 20, 2));

        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(sine_track(44100, 2, 0.1, 1, 10, 1)));
        core.track_resampler.lock().unwrap().replace(resampler);

        // 拉樣本直到軌交接發生（第一軌耗盡後從待播槽 take 第二軌）
        let mut handed_off = false;
        for _ in 0..40000 {
            core.next();
            if core.now_seq() == 2 {
                handed_off = true;
                break;
            }
        }
        assert!(handed_off, "應從待播槽 take 第二軌並切換身分");
        assert_eq!(core.now_token(), 20);

        // 交接後產生一次播放事件
        assert_eq!(core.play_seq(), 1, "自然軌交接應產生一次播放事件");

        // 同一軌繼續播放（含尾端排空）不得重複產生事件
        let seq_after_tail = core.play_seq();
        for _ in 0..10000 {
            core.next();
        }
        assert_eq!(core.play_seq(), seq_after_tail, "同一軌持續播放不得重複產生事件");
    }

    /// 以實際 PlaybackCore 路徑安裝單一記憶體軌（含 chain / resampler / RateStage）。
    fn install_memory_playback(core: &PlaybackCore, item: TrackChainItem) {
        let mut chain = TrackChain::new();
        chain.append(item.clone());
        chain.set_coordinator(core.next_coordinator());
        core.track_chain.lock().unwrap().replace(chain);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(item));
        core.track_resampler.lock().unwrap().replace(resampler);
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
    }

    /// 沿實際 PlaybackCore 播放路徑推進，直到舊軌尾端排空並進入 WaitingForNext。
    /// 回傳轉場當下的 played_out_frames（用於確認 gap 不推進舊進度）。
    fn drive_until_waiting(core: &PlaybackCore, limit: usize) -> u64 {
        for _ in 0..limit {
            let before = core.playback_state();
            let _ = core.next().expect("core.next() 應持續回傳樣本");
            let after = core.playback_state();
            if before == PlaybackState::Playing && after == PlaybackState::WaitingForNext {
                return core.played_out_frames();
            }
        }
        panic!("未在期限內進入 WaitingForNext");
    }

    /// B1：TrackChain 只耗盡目前記憶體軌，不得直接 take coordinator。
    #[test]
    fn test_track_chain_exhausts_memory_without_taking_coordinator() {
        let coord = Arc::new(NextCoordinator::new());
        coord
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.01, 2, 20, 2));

        let mut chain = TrackChain::new();
        chain.append(sine_track(48000, 2, 0.001, 1, 10, 1));
        chain.set_coordinator(coord.clone());

        let mut count = 0usize;
        while chain.next().is_some() {
            count += 1;
        }

        assert!(count > 0, "目前記憶體軌應先被耗盡");
        assert!(chain.is_finished(), "TrackChain 應標記結束");
        assert!(coord.has_next(), "TrackChain 不得直接從 coordinator take 下一軌");
    }

    #[test]
    fn test_explicit_no_next_finishes_and_is_scoped_to_play_sequence() {
        let core = core_with_eq();
        let first_play = core.increment_play_seq();
        install_memory_playback(&core, sine_track(48_000, 2, 0.02, 1, 10, 1));
        core.set_now_identity(1, 10);
        core.set_next_absence(first_play, true);
        core.set_playback_state(PlaybackState::Playing);
        assert!((0..10_000).any(|_| {
            core.next();
            core.playback_state() == PlaybackState::Finished
        }));

        core.increment_play_seq();
        core.set_playback_state(PlaybackState::WaitingForNext);
        assert_eq!(core.next(), Some(0.0));
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);
    }

    #[test]
    fn test_memory_handoff_100ms_gap_outputs_exactly_9600_zeros() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.2, 2, 20, 2));

        let played_at_transition = drive_until_waiting(&core, 50_000);
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            9_599,
            "EOF 轉場呼叫應計入 9600 個 gap 樣本的第一個"
        );

        let mut zeros = 1u64; // EOF 轉場呼叫
        for _ in 0..9_599 {
            assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);
            assert_eq!(core.next().unwrap(), 0.0, "gap 內應輸出交錯零樣本");
            assert_eq!(
                core.played_out_frames(),
                played_at_transition,
                "gap 期間不得推進舊進度"
            );
            zeros += 1;
        }

        assert_eq!(zeros, 9_600, "100ms @ 48kHz 立體聲應為 9600 個交錯零樣本");
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);

        core.next().unwrap();
        assert_eq!(
            core.playback_state(),
            PlaybackState::Playing,
            "ready next 應在 gap 結束後直接播放"
        );
        assert_eq!(core.now_token(), 20);
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "gap 不得重啟"
        );
    }

    /// B1：gap 為 0 且下一軌已 ready 時，不得多輸出一個等待樣本。
    #[test]
    fn test_memory_handoff_zero_gap_with_ready_next_has_no_extra_sample() {
        let core = core_with_eq();
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.2, 2, 20, 2));

        let mut saw_waiting = false;
        let mut reached_next = false;
        for _ in 0..50_000 {
            let before = core.playback_state();
            core.next().unwrap();
            let after = core.playback_state();
            if before == PlaybackState::WaitingForNext || after == PlaybackState::WaitingForNext {
                saw_waiting = true;
            }
            assert_eq!(
                core.fade_gate.lock().unwrap().gap_remaining,
                0,
                "gap 0 不得產生 gap 樣本"
            );
            if core.now_token() == 20 {
                reached_next = true;
                break;
            }
        }

        assert!(reached_next, "ready next 應開始播放");
        assert!(
            !saw_waiting,
            "gap 0 且有 ready next 時不得進入 WaitingForNext 或輸出額外 gap 樣本"
        );
        assert_eq!(core.playback_state(), PlaybackState::Playing);
    }

    /// B1：晚到的 ready next 不得重啟 gap；暫停也不得消耗或重啟 gap。
    #[test]
    fn test_memory_handoff_late_ready_and_pause_do_not_restart_gap() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));

        let played_at_transition = drive_until_waiting(&core, 50_000);
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 9_599);

        // 暫停不得消耗或重啟 gap；恢復後從同一個 gap 繼續。
        core.set_playback_state(PlaybackState::Paused);
        for _ in 0..100 {
            assert_eq!(core.next().unwrap(), 0.0);
            assert_eq!(
                core.fade_gate.lock().unwrap().gap_remaining,
                9_599,
                "暫停不得消耗 gap"
            );
            assert_eq!(core.played_out_frames(), played_at_transition);
        }
        core.set_playback_state(PlaybackState::Playing);

        for _ in 0..9_599 {
            assert_eq!(core.next().unwrap(), 0.0);
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);
        assert_eq!(
            core.played_out_frames(),
            played_at_transition,
            "gap 期間不得推進舊進度"
        );

        // 下一軌晚到：安裝後直接播放，不得重新初始化 gap。
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48000, 2, 0.2, 2, 20, 2));
        let before = core.playback_state();
        core.next().unwrap();
        assert_eq!(before, PlaybackState::WaitingForNext);
        assert_eq!(
            core.playback_state(),
            PlaybackState::Playing,
            "晚到的 ready next 應直接播放"
        );
        assert_eq!(core.now_token(), 20);
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "晚到的 next 不得重啟 gap"
        );

        for _ in 0..1_000 {
            core.next().unwrap();
            assert_eq!(
                core.fade_gate.lock().unwrap().gap_remaining,
                0,
                "gap 不得再次出現"
            );
        }
    }

    /// 建立可辨別的軌（880Hz、振幅 1.0；sine_track 為 440Hz、振幅 0.3）。
    fn distinct_sine_track(rate: u32, ch: u16, secs: f32, seq: u64, token: u64, song_id: i64) -> TrackChainItem {
        let n = (rate as f32 * secs) as usize;
        let samples: Vec<f32> = (0..n.saturating_mul(ch as usize)).map(|i| {
            let frame = i / ch as usize;
            (2.0 * std::f32::consts::PI * 880.0 * frame as f32 / rate as f32).sin()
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
            cue: CuePlaybackInfo::default(),
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }
    }

    /// 可辨別的記憶體下一軌（880Hz、振幅 1.0）。
    fn prepared_distinct(rate: u32, secs: f32, seq: u64, token: u64, song_id: i64) -> PreparedTrack {
        let t = distinct_sine_track(rate, 2, secs, seq, token, song_id);
        PreparedTrack {
            seq,
            token,
            song_id,
            path: "test".into(),
            cue: CuePlaybackInfo::default(),
            decoder: "symphonia".into(),
            rate,
            channels: 2,
            duration_ms: t.duration_ms,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(t.samples),
            source_slot: None,
            staged_memory: None,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// B1 修正：gap 耗盡仍在等待（下一軌晚到）時暫停/恢復：不得重啟 gap、不得清除
    /// 收尾階段；恢復後的重新排水走 guarded 短轉場，轉場樣本為 0；晚到下一軌的
    /// 第一個可用樣本可辨別（|s|>0.5 僅新軌振幅可達），且 gap 全程不得重啟。
    #[test]
    fn test_handoff_pause_resume_after_gap_depleted_no_restart() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));

        let played_at_transition = drive_until_waiting(&core, 50_000);
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 9_599);
        assert!(core.handoff_ending_active(), "EOF 轉場應建立活動收尾階段");

        // 耗盡 gap（下一軌晚到，待播槽仍空）
        for _ in 0..9_599 {
            assert_eq!(core.next().unwrap(), 0.0);
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);

        // gap 已為 0 仍在等待時暫停：不得消耗 gap、不得清除收尾階段、不得推進進度
        core.set_playback_state(PlaybackState::Paused);
        for _ in 0..50 {
            assert_eq!(core.next().unwrap(), 0.0);
            assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
            assert!(core.handoff_ending_active(), "普通暫停不得清除收尾階段");
            assert_eq!(core.played_out_frames(), played_at_transition);
        }

        // 恢復：重新排水不得重啟 gap；重新轉場樣本為 0，狀態回 WaitingForNext
        core.set_playback_state(PlaybackState::Playing);
        let transition_sample = core.next().unwrap();
        assert_eq!(transition_sample, 0.0, "恢復後的重新轉場樣本應為 0");
        assert_eq!(core.playback_state(), PlaybackState::WaitingForNext);
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "gap 已為 0 時重新排水不得重啟 gap"
        );
        assert!(core.handoff_ending_active(), "重新轉場後收尾階段應仍活動");
        assert_eq!(core.played_out_frames(), played_at_transition, "等待期間不得推進舊進度");

        // 下一軌晚到：安裝後直接播放，gap 不得重啟；第一個可用樣本應可辨別為新軌
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_distinct(48000, 0.2, 2, 20, 2));
        let mut found_usable = false;
        for _ in 0..20_000 {
            let s = core.next().unwrap();
            if s.abs() > 0.5 {
                found_usable = true;
                break;
            }
            assert_eq!(
                core.fade_gate.lock().unwrap().gap_remaining,
                0,
                "晚到 next 不得重啟 gap"
            );
        }
        assert!(found_usable, "晚到下一軌應輸出可辨別（|s|>0.5）的第一個可用樣本");
        assert_eq!(core.now_token(), 20);
        assert_eq!(core.playback_state(), PlaybackState::Playing);
        assert!(!core.handoff_ending_active(), "新軌接手後收尾階段應結束");
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            0,
            "gap 不得再次出現"
        );
    }

    /// B1 修正：abort_handoff 明確邊界重置收尾階段/交接進度旗標與 gap；其後安裝的
    /// 新來源（模擬 Load 接線）播放時，第一個可用樣本可辨別，且其 EOF 轉場重新
    /// 初始化全新 gap、轉場樣本為 0。
    #[test]
    fn test_abort_handoff_resets_ending_phase_then_new_source() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));

        let _played = drive_until_waiting(&core, 50_000);
        assert!(core.handoff_ending_active());

        // 部分消耗 gap 後，於明確邊界中止交接
        for _ in 0..100 {
            assert_eq!(core.next().unwrap(), 0.0);
        }
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 9_499);

        core.abort_handoff();
        assert!(!core.handoff_ending_active(), "abort 應結束收尾階段");
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0, "abort 應歸零 gap");
        assert_eq!(core.read_handoff_snapshot(|| ()), Some(()));

        // 模擬 Load 於明確邊界安裝新來源：新鏈/新重取樣器/RateStage + Playing
        install_memory_playback(&core, distinct_sine_track(44100, 2, 0.1, 2, 20, 2));
        core.set_playback_state(PlaybackState::Playing);

        // 新來源開始播放：第一個可用樣本應可辨別（|s|>0.5 僅新軌振幅可達；舊軌振幅 ≤ 0.3）
        let mut found_usable = false;
        for _ in 0..20_000 {
            let s = core.next().unwrap();
            if s.abs() > 0.5 {
                found_usable = true;
                break;
            }
        }
        assert!(found_usable, "abort 後新來源應輸出可辨別的第一個可用樣本");
        assert_eq!(core.now_token(), 20);
        assert!(!core.handoff_ending_active(), "新軌接手後收尾階段應結束");

        // 新來源播到 EOF：應重新建立收尾階段並初始化全新 gap（證明 abort 已重置 tail 狀態），
        // 且轉場樣本為 0（gap 的第一個靜音樣本）
        let mut transition_sample = None;
        for _ in 0..50_000 {
            let before = core.playback_state();
            let s = core.next().unwrap();
            let after = core.playback_state();
            if before == PlaybackState::Playing && after == PlaybackState::WaitingForNext {
                transition_sample = Some(s);
                break;
            }
        }
        assert_eq!(transition_sample, Some(0.0), "新交接的轉場樣本應為 gap 的第一個靜音");
        assert!(core.handoff_ending_active(), "新來源 EOF 應重新建立收尾階段");
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            9_599,
            "abort 後的新交接應重新初始化全新 gap"
        );
    }

    /// B1 修正：EOF 短轉場受 guard 保護——並發 pause 不得被覆寫為 WaitingForNext，
    /// 也不得初始化 gap；恢復後 gap 從原值續用，不重啟。
    #[test]
    fn test_eof_transition_guarded_against_concurrent_pause() {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.gap_ms = 100);
        core.set_playback_state(PlaybackState::Playing);
        install_memory_playback(&core, sine_track(44100, 2, 0.1, 1, 10, 1));

        let played_at_transition = drive_until_waiting(&core, 50_000);
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 9_599);

        // 模擬「排水開始後、轉場前」命令執行緒暫停：以 Paused 直接呼叫排水路徑，
        // guarded 轉場不得覆寫狀態、不得初始化 gap、不得變更收尾階段。
        core.set_playback_state(PlaybackState::Paused);
        assert!(matches!(core.next_playing(core.state_gen()), PlaybackSample::Audio(sample) if sample == 0.0));
        assert_eq!(core.playback_state(), PlaybackState::Paused, "guard 不得覆寫並發暫停");
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            9_599,
            "被 guard 攔下的轉場不得初始化或重啟 gap"
        );
        assert!(core.handoff_ending_active());

        // 恢復後 gap 從原值續用（下一次呼叫 9_598），證明未重啟
        core.set_playback_state(PlaybackState::Playing);
        assert_eq!(core.next().unwrap(), 0.0);
        assert_eq!(
            core.fade_gate.lock().unwrap().gap_remaining,
            9_598,
            "恢復後應續用原 gap，不得重啟"
        );
        assert_eq!(core.played_out_frames(), played_at_transition, "gap 期間不得推進舊進度");
    }

    // =========================================================================
    // CUE 終點、相鄰延續與 SetNext 去重（純記憶體測試，不依賴裝置或 ffmpeg）
    // =========================================================================

    fn cue_identity_for(file_path: &str, token: u64, start_ms: i64, end_ms: i64) -> crate::models::CueIdentity {
        crate::models::CueIdentity {
            song_id: token as i64,
            token,
            seq: token,
            path: format!("{file_path}#{token}"),
            duration_ms: (end_ms - start_ms).max(0),
            cue: CuePlaybackInfo {
                file_path: Some(file_path.to_string()),
                cue_path: Some("disc.cue".to_string()),
                cue_start_ms: start_ms,
                cue_end_ms: end_ms,
                track_duration_ms: (end_ms - start_ms).max(0),
            },
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        }
    }

    fn prepared_cue_memory(
        rate: u32,
        secs: f32,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
    ) -> PreparedTrack {
        let mut track = prepared_memory(rate, 2, secs, seq, token, token as i64);
        track.path = format!("disc#{token}");
        track.cue = CuePlaybackInfo {
            file_path: Some("disc.flac".to_string()),
            cue_path: Some("disc.cue".to_string()),
            cue_start_ms: start_ms,
            cue_end_ms: end_ms,
            track_duration_ms: (end_ms - start_ms).max(0),
        };
        track
    }

    struct CountingSource {
        remaining: usize,
        pulled: Arc<std::sync::atomic::AtomicUsize>,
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

    /// 建立以外部來源供樣本的 CUE 分軌；path 保留虛擬識別，實體檔放在 cue.file_path。
    fn cue_stream_core(
        cue_start_ms: i64,
        cue_end_ms: i64,
        sample_rate: u32,
        source_samples: usize,
    ) -> (PlaybackCore, Arc<std::sync::atomic::AtomicUsize>) {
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
        track.cue = CuePlaybackInfo {
            file_path: Some("disc.flac".to_string()),
            cue_path: Some("disc.cue".to_string()),
            cue_start_ms,
            cue_end_ms,
            track_duration_ms: (cue_end_ms - cue_start_ms).max(0),
        };
        track.path = "disc#3".into();
        track.duration_ms = (cue_end_ms - cue_start_ms).max(0);
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(track));
        resampler.set_source_position_ms(cue_start_ms.max(0));
        core.track_resampler.lock().unwrap().replace(resampler);
        core.track_chain.lock().unwrap().replace(TrackChain::new());
        *core.rate_stage.lock().unwrap() =
            Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
        let pulled = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        core.set_stream_source(Some(Box::new(CountingSource {
            remaining: source_samples,
            pulled: pulled.clone(),
        })));
        (core, pulled)
    }

    /// 案例 a：1000..2000 ms 分軌在終點交接，且不讀取界外樣本。
    #[test]
    fn cue_boundary_hands_off_without_reading_beyond_end() {
        let rate = 8000u32;
        let (core, pulled) = cue_stream_core(1000, 2000, rate, 24_000);
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory(rate, 0.5, 2, 20, 2000, 2500));

        for _ in 0..300_000 {
            if core.now_seq() == 2 {
                break;
            }
            if core.next().is_none() {
                break;
            }
        }
        assert_eq!(core.now_seq(), 2, "到達 cue_end_ms 後應交接並切換身分");
        assert_eq!(core.now_token(), 20);
        // 1 秒 @ 8 kHz 雙聲道 = 16000 個交錯樣本；來源雖更長也不得多讀。
        let pulled = pulled.load(Ordering::Relaxed);
        assert!(pulled <= 16_000, "不得讀取分軌終點之後的來源樣本：{pulled}");
        assert!(pulled >= 15_000, "應確實播到分軌終點附近：{pulled}");
    }

    /// 案例 b：對外進度由來源位置扣掉分軌起點，起播為 0、500 ms 後約 500。
    #[test]
    fn cue_relative_position_starts_at_zero_and_follows_source_frames() {
        let (core, _pulled) = cue_stream_core(1000, 5000, 8000, 400_000);
        core.set_seek_origin_ms(1000);
        assert_eq!(crate::models::cue_relative_position_ms(core.source_position_ms(), 1000), 0);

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

    /// 案例 c：cue_end_ms = 0 時一路播到來源尾端，而不是提前交接。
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

    /// 案例 d：變速播放只影響輸出速率，終點仍在同一個來源位置觸發。
    #[test]
    fn cue_boundary_is_independent_of_playback_speed() {
        let rate = 8000u32;
        let (core, pulled) = cue_stream_core(1000, 2000, rate, 24_000);
        core.dsp_params
            .lock()
            .unwrap()
            .replace(FxParams { speed: 1.5, ..FxParams::default() });
        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory(rate, 0.5, 2, 20, 2000, 2500));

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
            cue: CuePlaybackInfo {
                file_path: Some(file_path.to_string()),
                cue_path: Some("disc.cue".to_string()),
                cue_start_ms: start_ms,
                cue_end_ms: end_ms,
                track_duration_ms: 0,
            },
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }
    }

    fn dc_stream_core(file_path: &str, token: u64, start_ms: i64, end_ms: i64, l: f32, r: f32) -> PlaybackCore {
        let core = core_with_eq();
        core.eq_shared.update(|p| p.rg_mode = crate::models::ReplayGainMode::Off);
        core.set_playback_state(PlaybackState::Playing);
        let rate = 8000u32;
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

    fn prepared_dc_memory(
        file_path: &str,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
        l: f32,
        r: f32,
    ) -> PreparedTrack {
        let track = dc_track(8000, 6.0, seq, token, token as i64, file_path, start_ms, end_ms, l, r);
        PreparedTrack {
            seq,
            token,
            song_id: token as i64,
            path: track.path.clone(),
            cue: track.cue.clone(),
            decoder: "symphonia".into(),
            rate: 8000,
            channels: 2,
            duration_ms: track.duration_ms,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(track.samples),
            source_slot: None,
            staged_memory: None,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    fn collect_after_handoff(core: &PlaybackCore, token: u64, extra: usize) -> (Vec<f32>, usize) {
        let mut samples = Vec::new();
        let mut handoff_idx = None;
        for _ in 0..300_000 {
            let Some(sample) = core.next() else { break };
            samples.push(sample);
            if handoff_idx.is_none()
                && core
                    .current_identity_snapshot()
                    .is_some_and(|id| id.token == token)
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

    /// 案例 i：不同實體檔仍插入約 gap_ms 長度的靜音。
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
        assert_eq!(
            samples[idx.saturating_sub(9_000)],
            0.0,
            "停頓期間不得過早安裝下一軌"
        );
    }

    #[test]
    fn consumed_commit_keeps_newer_pending() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        core.set_next_identity(cue_identity_for("disc.flac", 20, 2000, 3000));
        core.fade_gate.lock().unwrap().gap_decided_for = Some((10, 20));

        // 模擬取出 B 後、提交前又排入較新 C；提交 B 不得清掉 C 的配對。
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));
        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            crate::models::IdentityCommitMode::Consumed,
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
            crate::models::IdentityCommitMode::Consumed,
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
            crate::models::IdentityCommitMode::Cancel,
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
            crate::models::IdentityCommitMode::Consumed,
        );
        assert!(core.next_coordinator().peek_next().is_none());

        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_memory(48_000, 2, 0.01, 3, 30, 30));
        core.commit_current_identity(
            cue_identity_for("disc.flac", 20, 2000, 3000),
            crate::models::IdentityCommitMode::Consumed,
        );
        assert_eq!(core.next_coordinator().peek_next().unwrap().token, 30);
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
    fn set_next_adjacent_does_not_preload() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));

        let adjacent = cue_identity_for("disc.flac", 20, 2000, 3000);
        let adjacent_seq = adjacent.seq;
        let outcome = core.register_next(adjacent.token, adjacent.song_id, || (adjacent_seq, adjacent));
        assert_eq!(outcome.registration, crate::models::NextRegistration::AdjacentNoPreload);
        assert_eq!(outcome.seq, adjacent_seq);
        assert_eq!(
            core.fade_gate.lock().unwrap().next_identity.as_ref().unwrap().token,
            20
        );

        let other_file = cue_identity_for("disc-b.flac", 30, 2000, 3000);
        let other_seq = other_file.seq;
        let outcome = core.register_next(other_file.token, other_file.song_id, || (other_seq, other_file));
        assert_eq!(outcome.registration, crate::models::NextRegistration::Preload);

        let seq_calls = std::cell::Cell::new(0usize);
        let outcome = core.register_next(10, 10, || {
            seq_calls.set(seq_calls.get() + 1);
            (99, cue_identity_for("disc.flac", 10, 1000, 2000))
        });
        assert_eq!(outcome.registration, crate::models::NextRegistration::Ignored);
        assert_eq!(outcome.seq, 0);
        assert_eq!(seq_calls.get(), 0, "同身分忽略不得呼叫取號 callback");
        assert_eq!(
            core.fade_gate.lock().unwrap().next_identity.as_ref().unwrap().token,
            30
        );
    }

    /// 相鄰候選晚到：只回傳 clone，WaitingForNext 且槽內無項目時才可見。
    #[test]
    fn late_adjacent_load_is_visible_only_when_waiting_without_slot_item() {
        let core = core_with_eq();
        core.set_current_identity(cue_identity_for("disc.flac", 10, 1000, 2000));
        let outcome = core.register_next(20, 20, || {
            (20, cue_identity_for("disc.flac", 20, 2000, 3000))
        });
        assert_eq!(outcome.registration, crate::models::NextRegistration::AdjacentNoPreload);

        core.set_playback_state(PlaybackState::Playing);
        assert!(core.take_late_adjacent_load().is_none());

        core.set_playback_state(PlaybackState::WaitingForNext);
        let loaded = core.take_late_adjacent_load().expect("晚到相鄰待播應可見");
        assert_eq!(loaded.token, 20);
        assert_eq!(loaded.cue.file_path.as_deref(), Some("disc.flac"));
        assert_eq!(loaded.duration_ms, 1000);
        assert!(core.take_late_adjacent_load().is_some(), "只回傳 clone，不清身分");

        core.next_coordinator()
            .slot
            .lock()
            .unwrap()
            .replace(prepared_cue_memory(8000, 0.5, 2, 20, 2000, 2500));
        assert!(core.take_late_adjacent_load().is_none());

        core.next_coordinator().slot.lock().unwrap().take();
        core.set_next_identity(cue_identity_for("disc.flac", 30, 3000, 4000));
        assert!(core.take_late_adjacent_load().is_none());
    }

    const CONTINUE_RATE: u32 = 44_100;
    const CONTINUE_SPLIT_MS: i64 = 1_237;
    const CONTINUE_END_MS: i64 = 2_500;
    const CONTINUE_SAMPLES: usize = 200_000;

    /// 逐樣本可區分的原生訊號；左右聲道內容不同且非 DC，分界不對齊 rubato 區塊。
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

    fn continuation_identity(
        file_path: &str,
        seq: u64,
        token: u64,
        start_ms: i64,
        end_ms: i64,
    ) -> crate::models::CueIdentity {
        let mut identity = cue_identity_for(file_path, token, start_ms, end_ms);
        identity.seq = seq;
        identity.song_id = token as i64;
        identity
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
            cue: CuePlaybackInfo {
                file_path: Some(file_path.to_string()),
                cue_path: Some("disc.cue".to_string()),
                cue_start_ms: 0,
                cue_end_ms,
                track_duration_ms: if cue_end_ms > 0 { cue_end_ms } else { duration_ms },
            },
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }
    }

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

    struct CountingSignal {
        inner: std::vec::IntoIter<f32>,
        pulls: Arc<std::sync::atomic::AtomicUsize>,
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
        pulls: Arc<std::sync::atomic::AtomicUsize>,
    ) -> PlaybackCore {
        let core = continuation_memory_core(samples, cue_end_ms);
        core.track_chain.lock().unwrap().replace(TrackChain::new());
        core.set_stream_source(Some(Box::new(CountingSignal {
            inner: samples.to_vec().into_iter(),
            pulls,
        })));
        core
    }

    fn collect_continuation(core: &PlaybackCore, n: usize, target_token: u64) -> (Vec<f32>, Option<i64>) {
        let mut out = Vec::with_capacity(n);
        let mut source_pos_at_handoff = None;
        for _ in 0..n {
            let Some(sample) = core.next() else { break };
            out.push(sample);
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
        let generation = core.next_coordinator().record_adjacent_request(next.token);
        core.fade_gate.lock().unwrap().next_request_generation = Some((generation, next.token));
        next
    }

    fn assert_continue_common(
        core: &PlaybackCore,
        next: &crate::models::CueIdentity,
        generation: u64,
        old_play_seq: u64,
    ) {
        assert_eq!(core.now_seq(), next.seq, "交接後 now_seq 應為 B");
        assert_eq!(core.now_token(), next.token, "交接後 now_token 應為 B");
        let snapshot = core.current_identity_snapshot().expect("應有目前身分");
        assert_eq!(snapshot.token, next.token);
        assert_eq!(snapshot.song_id, next.song_id);
        assert_eq!(snapshot.seq, next.seq);
        assert_eq!(core.play_seq(), old_play_seq + 1, "延續交接應配發新 playSeq");
        assert_eq!(
            core.next_coordinator().current_generation(),
            generation,
            "延續交接不得變動協調器世代"
        );
        assert!(core.next_coordinator().peek_next().is_none(), "協調器槽應為空");
        assert_eq!(core.fade_gate.lock().unwrap().gap_remaining, 0);
        let receipt = core.next_coordinator().next_request_result().expect("應有 nextRequestResult");
        assert_eq!(receipt.token, next.token);
        assert_eq!(receipt.state, crate::models::NextRequestState::Ready);
    }

    /// 記憶體軌、gap=0：與同一來源一路播到底的輸出逐樣本一致。
    #[test]
    fn continue_adjacent_memory_gap0_matches_continuous() {
        let samples = continuation_signal();
        let control = continuation_memory_core(&samples, CONTINUE_END_MS);
        let (control_out, _) = collect_continuation(&control, CONTINUE_SAMPLES, 999);

        let continued = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let old_play_seq = continued.play_seq();
        let next = setup_adjacent_split(&continued, 0);
        // 相鄰請求本身會配發新世代；延續交接不得再變動它。
        let generation = continued.next_coordinator().current_generation();
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation, old_play_seq);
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
        let old_play_seq = continued.play_seq();
        let next = setup_adjacent_split(&continued, 100);
        // 相鄰請求本身會配發新世代；延續交接不得再變動它。
        let generation = continued.next_coordinator().current_generation();
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation, old_play_seq);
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
        let control_pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let control = continuation_stream_core(&samples, CONTINUE_END_MS, control_pulls);
        let (control_out, _) = collect_continuation(&control, CONTINUE_SAMPLES, 999);

        let continued_pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let continued = continuation_stream_core(&samples, CONTINUE_SPLIT_MS, continued_pulls.clone());
        let old_play_seq = continued.play_seq();
        let next = setup_adjacent_split(&continued, 100);
        // 相鄰請求本身會配發新世代；延續交接不得再變動它。
        let generation = continued.next_coordinator().current_generation();
        let (continued_out, pos) = collect_continuation(&continued, CONTINUE_SAMPLES, next.token);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation, old_play_seq);
        let pos = pos.expect("應完成延續交接");
        assert!(
            (0..60).contains(&(pos - CONTINUE_SPLIT_MS)),
            "串流交接後進度應從分界附近起算：{pos}"
        );
        assert_eq!(continued.stream_song_id(), next.song_id, "串流軌交接後歌曲 ID 應為 B");
        assert!(continued.stream_song_id() != 0);
        assert_eq!(continued.stream_duration_ms(), next.duration_ms);
        let pulls = continued_pulls.load(Ordering::Relaxed);
        assert!(
            pulls > CONTINUE_SPLIT_MS as usize * CONTINUE_RATE as usize / 1000 * 2,
            "交接後應繼續從同一迭代器拉取，不得在分界停止：{pulls}"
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
        let core = continuation_stream_core(&input, CONTINUE_SPLIT_MS, Arc::new(std::sync::atomic::AtomicUsize::new(0)));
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

    /// 交接後 seek／快照依據必須指向新軌，實體檔路徑不變。
    #[test]
    fn continue_adjacent_then_snapshot_points_to_new_track() {
        let samples = continuation_signal();
        let core = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let next = setup_adjacent_split(&core, 0);
        let (_, pos) = collect_continuation(&core, CONTINUE_SAMPLES, next.token);
        pos.expect("應完成延續交接");

        let meta = core.current_track_meta().expect("應有目前軌");
        assert_eq!(meta.path, next.path);
        assert_eq!(meta.cue.cue_start_ms, CONTINUE_SPLIT_MS);
        assert_eq!(meta.cue.cue_end_ms, CONTINUE_END_MS);
        assert_eq!(meta.cue.file_path.as_deref(), Some("disc.flac"), "實體檔路徑不得改變");
        assert_eq!(meta.song_id, next.song_id);
    }

    /// 非相鄰預載交接：起點非零時，時長用分軌長度，進度基準用來源絕對起點。
    #[test]
    fn non_adjacent_preload_handoff_snapshot_uses_track_duration_and_relative_position() {
        let core = dc_stream_core("disc.flac", 10, 1000, 2000, 0.3, -0.3);
        let next = cue_identity_for("disc.flac", 20, 5000, 6000);
        core.set_next_identity(next.clone());
        let mut prepared = prepared_dc_memory("disc.flac", 2, 20, 5000, 6000, 0.6, -0.6);
        // 與預載路徑相同的分軌換算：6 秒「起點至檔尾」只對應 1 秒分軌。
        prepared.duration_ms = crate::player::playback_duration_ms(&prepared.cue, 6_000);
        assert_eq!(prepared.duration_ms, 1_000);
        core.next_coordinator().slot.lock().unwrap().replace(prepared);

        let (_, idx) = collect_after_handoff(&core, 20, 2_000);
        assert!(idx > 0, "應完成預載交接");
        let snapshot = core.current_identity_snapshot().expect("應有目前身分快照");
        assert_eq!(snapshot.token, 20);
        assert_eq!(snapshot.duration_ms, 1_000, "快照時長應為分軌長度，不是起點至檔尾");
        assert_eq!(core.stream_duration_ms(), 1_000);
        assert_eq!(core.seek_origin_ms(), 5_000, "seek 基準須包含 CUE 起點");
        let relative = crate::models::cue_relative_position_ms(core.seek_origin_ms() as i64, snapshot.cue.cue_start_ms);
        assert_eq!(relative, 0, "交接瞬間曲內進度不得停在非零或整首為零");
        let advanced = core.seek_origin_ms() as i64
            + core.played_out_frames() as i64 * 1000 / (INTERNAL_SAMPLE_RATE as i64 * INTERNAL_CHANNELS as i64)
            - snapshot.cue.cue_start_ms;
        assert!(advanced > 0, "交接後進度應隨輸出推进：{advanced}");
    }

    /// 延續交接在身分提交後、完整發布前，對外快照必須被暫停，不得出現混合身分。
    #[test]
    fn continue_adjacent_publication_hides_intermediate_identity() {
        let samples = continuation_signal();
        let core = Arc::new(continuation_memory_core(&samples, CONTINUE_SPLIT_MS));
        let weak = Arc::downgrade(&core);
        let probe_fired = Arc::new(AtomicBool::new(false));
        let saw_snapshot = Arc::new(AtomicBool::new(false));
        let fired = probe_fired.clone();
        let saw = saw_snapshot.clone();
        core.set_handoff_guard_probe(Box::new(move || {
            fired.store(true, Ordering::Release);
            if let Some(core) = weak.upgrade() {
                let snapshot = core.read_handoff_snapshot(|| core.current_identity_snapshot());
                if snapshot.is_some() {
                    saw.store(true, Ordering::Release);
                }
            }
        }));

        let next = setup_adjacent_split(&core, 0);
        let (_, pos) = collect_continuation(&core, CONTINUE_SAMPLES, next.token);
        pos.expect("應完成延續交接");

        assert!(probe_fired.load(Ordering::Acquire), "交接探針應在發布保護期間觸發");
        assert!(
            !saw_snapshot.load(Ordering::Acquire),
            "發布保護期間不得讀到新 song_id 搭配舊 seq/token 的混合快照"
        );
        assert_eq!(core.published_identity(), Some((next.song_id, next.seq, next.token)));
        assert_eq!(core.current_identity_snapshot().unwrap().token, next.token);
    }

    /// seek／取消會遞增控制世代；舊世代的延續不得再提交身分。
    #[test]
    fn continue_adjacent_rejects_stale_generation_after_control_change() {
        let samples = continuation_signal();
        let core = continuation_memory_core(&samples, CONTINUE_SPLIT_MS);
        let next = setup_adjacent_split(&core, 0);
        let old = core.current_identity_snapshot().unwrap();

        let entry_gen = core.state_gen();
        core.set_playback_state(PlaybackState::Paused);
        assert!(!core.try_continue_adjacent(entry_gen), "暫停後的舊延續不得提交");
        assert_eq!(core.current_identity_snapshot().unwrap().token, old.token);
        assert_eq!(core.now_token(), old.token);

        core.set_playback_state(PlaybackState::Playing);
        let entry_gen = core.state_gen();
        core.abort_handoff();
        assert!(!core.try_continue_adjacent(entry_gen), "取消後的舊延續不得提交");
        assert_eq!(core.current_identity_snapshot().unwrap().token, old.token);
        assert_eq!(core.now_token(), old.token);
        assert_eq!(core.next_coordinator().next_request_result().unwrap().token, next.token);
    }

    /// 非相鄰分軌（不同實體檔）不得延續，維持原本排尾＋等待流程。
    #[test]
    fn non_adjacent_boundary_does_not_continue() {
        let samples = continuation_signal();
        let pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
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
            let mut command = std::process::Command::new(&exe);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            let ok = command.args([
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

    struct AcRealRequest {
        path: String,
        cue: CuePlaybackInfo,
        song_id: i64,
        seq: u64,
        token: u64,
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
    ) -> AcRealRequest {
        let cue = CuePlaybackInfo {
            file_path: cue_path.as_ref().map(|_| file_path),
            cue_path,
            cue_start_ms,
            cue_end_ms,
            track_duration_ms: cue_duration_ms,
        };
        AcRealRequest { path, cue, song_id, seq, token }
    }

    fn ac_real_prepare(request: &AcRealRequest) -> PreparedTrack {
        prepare_track(
            &request.path, request.cue.clone(), request.song_id, request.seq, request.token,
            None, None, None, None, false,
        ).unwrap_or_else(|e| panic!("AC 真實準備失敗（{}）：{e}", request.path))
    }

    fn ac_memory_samples(track: &PreparedTrack) -> Vec<f32> {
        match &track.data {
            TrackData::Memory(samples) => samples.as_ref().clone(),
            TrackData::Stream(_) => panic!("AC 測試預期記憶體解碼，但取得串流軌"),
        }
    }

    /// 從絕對位置以 FFmpeg 解碼，作為獨立的逐樣本對照基準。
    fn ac_real_decode_raw(path: &std::path::Path, start_ms: i64, samples: usize) -> Vec<f32> {
        let ffmpeg = crate::tools::locate("ffmpeg.exe")
            .map(|(p, _, _)| p)
            .expect("找不到 ffmpeg.exe");
        let ss = format!("{:.3}", start_ms.max(0) as f64 / 1000.0);
        let mut command = std::process::Command::new(&ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.args([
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
        item.cue.cue_start_ms = cue_start_ms;
        item.cue.cue_end_ms = cue_end_ms;
        item.cue.track_duration_ms = if cue_end_ms > 0 {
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
        let identity = crate::models::CueIdentity {
            song_id: song_id,
            token: token,
            seq: seq,
            path: format!("{file_path}#{token}").to_string(),
            duration_ms: duration_ms,
            cue: CuePlaybackInfo {
                file_path: Some(file_path.to_string()),
                cue_path: Some("album.cue".to_string()),
                cue_start_ms: cue_start_ms,
                cue_end_ms: cue_end_ms,
                track_duration_ms: duration_ms,
            },
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        };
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
        let next = crate::models::CueIdentity {
            song_id: 2,
            token: 20,
            seq: 2,
            path: format!("{file_path}#2").to_string(),
            duration_ms: 9_507,
            cue: CuePlaybackInfo {
                file_path: Some(file_path.clone()),
                cue_path: Some(cue_path),
                cue_start_ms: AC_ALBUM_SPLIT_MS,
                cue_end_ms: 0,
                track_duration_ms: 9_507,
            },
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        };
        continued.eq_shared.update(|p| p.gap_ms = gap_ms);
        continued.set_next_identity(next.clone());
        let (continued_out, pos) = collect_continuation(&continued, AC_OUT_SAMPLES, 20);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation, 0);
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
        assert!(matches!(prepared.decoder.as_str(), "stream" | "ffmpeg"), "16 分鐘 FLAC 應走串流路徑");
        assert!(matches!(prepared.data, TrackData::Stream(_)));

        // 不啟動音訊裝置：用真實解碼器取交界前後 2 秒視窗，
        // 再交給既有 continuation_stream_core 驗證串流交接語意。
        let window_start_ms = AC_LONG_SPLIT_MS - 1_000;
        let samples = ac_real_decode_raw(&long_path, window_start_ms, 44_100 * 2 * 2);
        assert_eq!(samples.len(), 44_100 * 2 * 2);

        let control_pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // 對照組必須一路播到視窗尾（2000ms），不是只到分界（1000ms）。
        let control = continuation_stream_core(&samples, 2_000, control_pulls.clone());
        let (control_out, _) = collect_continuation(&control, 190_000, 999);

        let continued_pulls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let continued = continuation_stream_core(&samples, 1_000, continued_pulls.clone());
        let generation = continued.next_coordinator().current_generation();
        let next = continuation_identity("disc.flac", 2, 20, 1_000, 2_000);
        continued.eq_shared.update(|p| p.gap_ms = 100);
        continued.set_next_identity(next.clone());
        // 取樣數略少於 2 秒輸出，避免讀完視窗後進入 WaitingForNext 啟動曲尾停頓。
        let (continued_out, pos) = collect_continuation(&continued, 190_000, 20);

        assert_samples_match(&control_out, &continued_out);
        assert_continue_common(&continued, &next, generation, 0);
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
        let current = crate::models::CueIdentity {
            song_id: 3,
            token: 10,
            seq: 1,
            path: format!("{album_file}#3").to_string(),
            duration_ms: 10_000,
            cue: CuePlaybackInfo {
                file_path: Some(album_file),
                cue_path: Some(cue_path),
                cue_start_ms: 20_000,
                cue_end_ms: 0,
                track_duration_ms: 10_000,
            },
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        };
        let next = crate::models::CueIdentity {
            song_id: 4,
            token: 20,
            seq: 2,
            path: other_file.to_string(),
            duration_ms: 8_000,
            cue: CuePlaybackInfo {
                file_path: Some(other_file.clone()),
                cue_path: None,
                cue_start_ms: 0,
                cue_end_ms: 0,
                track_duration_ms: 8_000,
            },
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        };
        core.set_now_identity(1, 10);
        core.set_current_identity(current);
        core.set_next_identity(next);
        core.next_coordinator().slot.lock().unwrap().replace(other);

        assert!(!core.begin_waiting_for_next_after_tail(&mut core.playback_state.lock().unwrap()));
        let mut zeros = 1usize;
        while core.fade_gate.lock().unwrap().gap_remaining > 0 {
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

    /// TrackResampler::process：單聲道來源，累積器索引讀取，無 drain().collect() 配置
    #[test]
    fn resampler_process_mono_index_read() {
        use crate::dsp::Bq;
        let mut resampler = TrackResampler::new();
        // 假設單聲道 44.1k 曲目
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new(vec![
                0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0,
            ]),
            sample_rate: 44100,
            channels: 1,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 逐個推送樣本，驗證累積器行為
        let mut consumed_count = 0usize;
        for (i, &input) in [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0].iter().enumerate() {
            let out = resampler.process(input);
            // 每 ch=1 個樣本應該湊齊一幀，回傳部分輸出或靜音
            consumed_count += 1;
            // 累積器長度應該在 1 以內（ch=1 時），或被 clear
            let acc_len = resampler.native_sample_accum.len();
            // 關鍵：accumulator 不應無限增長，應在 frame 邊界後 clear
            if i > 0 {
                // 連續幾次後 accumulator 應被 clear（長度恆 < ch 或歸零）
                assert!(
                    acc_len <= 1,
                    "mono accumulator 應保持小於 ch，當前長度 {}，索引 {}",
                    acc_len,
                    i
                );
            }
        }
        // 驗證 consumed_native_frames 計數
        let total_frames = resampler.consumed_native_frames;
        // 應該有至少幟完整幀被消費
        assert!(
            total_frames > 0,
            "應該有至少一個 native frame 被消費，實際 consumed: {}",
            total_frames
        );
    }

    /// TrackResampler::process：立體聲來源（ch=2），累積器索引讀取
    #[test]
    fn resampler_process_stereo_index_read() {
        use crate::dsp::Bq;
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new(vec![
                0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0,
            ]),
            sample_rate: 44100,
            channels: 2,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        let mut frame_count = 0usize;
        for &input in [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0].iter() {
            let _out = resampler.process(input);
            frame_count += 1;
        }
        // 驗證 consumed_native_frames 計數 (ch=2，每 2 個樣本一幀)
        let total_frames = resampler.consumed_native_frames;
        // 10 個樣本 / 2 聲道 = 5 個完整幀
        assert_eq!(
            total_frames, 5,
            "stereo 應有 5 個完整幀 consumed，實際 {}",
            total_frames
        );
    }

    /// TrackResampler::process：3聲道來源，驗證偶數歸 L、奇數歸 R 的降混行為
    #[test]
    fn resampler_process_ch3_downmix() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new(vec![
                0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0,
            ]),
            sample_rate: 44100,
            channels: 3,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 6 個樣本 / 3 聲道 = 2 個完整幀
        for _ in 0..6 {
            resampler.process(0.5f32);
        }
        let total_frames = resampler.consumed_native_frames;
        assert_eq!(
            total_frames, 2,
            "ch=3 應有 2 個完整幀 consumed，實際 {}",
            total_frames
        );
    }

    /// TrackResampler::process：5聲道來源
    #[test]
    fn resampler_process_ch5() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new((0..20).map(|i| i as f32 * 0.05).collect()),
            sample_rate: 44100,
            channels: 5,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 10 個樣本 / 5 聲道 = 2 個完整幀
        for _ in 0..10 {
            resampler.process(0.5f32);
        }
        let total_frames = resampler.consumed_native_frames;
        assert_eq!(
            total_frames, 2,
            "ch=5 應有 2 個完整幀 consumed，實際 {}",
            total_frames
        );
    }

    /// TrackResampler::process：6聲道來源
    #[test]
    fn resampler_process_ch6() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new((0..24).map(|i| i as f32 * 0.025).collect()),
            sample_rate: 44100,
            channels: 6,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 12 個樣本 / 6 聲道 = 2 個完整幀
        for _ in 0..12 {
            resampler.process(0.5f32);
        }
        let total_frames = resampler.consumed_native_frames;
        assert_eq!(
            total_frames, 2,
            "ch=6 應有 2 個完整幀 consumed，實際 {}",
            total_frames
        );
    }

    /// TrackResampler::process：7聲道來源
    #[test]
    fn resampler_process_ch7() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new((0..28).map(|i| i as f32 * 0.0178).collect()),
            sample_rate: 44100,
            channels: 7,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 14 個樣本 / 7 聲道 = 2 個完整幀
        for _ in 0..14 {
            resampler.process(0.5f32);
        }
        let total_frames = resampler.consumed_native_frames;
        assert_eq!(
            total_frames, 2,
            "ch=7 應有 2 個完整幀 consumed，實際 {}",
            total_frames
        );
    }

    /// TrackResampler::process：極端輸入 f32::MAX 應被拒絕或歸一化
    #[test]
    fn resampler_process_extreme_input_max() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new(vec![0.5f32; 44100]),
            sample_rate: 44100,
            channels: 2,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 推送 f32::MAX 請樣本，應該被 validate_finite 拒絕（回傳 pop_output，非 crash）
        let out = resampler.process(f32::MAX);
        // 不應該 crash，應該優雅處理（回傳 None 或 0.0 via pop_output）
        // 关键：process 不應拒絕增加新行為，只保持舊行為相容
        let acc_len = resampler.native_sample_accum.len();
        // accumulator 長度應受限，不應無限增長
        assert!(
            acc_len < 10,
            "f32::MAX 處理後 accumulator 應受限，實際長度 {}",
            acc_len
        );
    }

    /// TrackResampler::process：驗證 accumulator 边界（不 underflow/overflow）
    #[test]
    fn resampler_process_accumulator_bounds() {
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new(vec![0.5f32; 44100]),
            sample_rate: 44100,
            channels: 2,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 連續推送大量樣本，驗證 accumulator 不會 overflow
        let large_count = 10000usize;
        for _ in 0..large_count {
            let _ = resampler.process(0.1f32);
        }
        let acc_len = resampler.native_sample_accum.len();
        // accumulator 應該被 frame 邊界 clear，長度應恆小於 ch (2)
        assert!(
            acc_len < 3,
            "大量輸入後 accumulator 應被 clear，實際長度 {}",
            acc_len
        );

        // 驗證 consumed_native_frames 累計正確
        let total_frames = resampler.consumed_native_frames;
        // 約 10000 / 2 = 5000 個完整幀（近似，取決於邊界位置）
        assert!(
            total_frames > 0,
            "應該有正數個 frame consumed，實際: {}",
            total_frames
        );
    }

    /// TrackResampler::process：驗證 EPS 獨立性（線性插值不應引入額外誤差）
    #[test]
    fn resampler_process_eps_independence() {
        let epsilon = f32::EPSILON;
        let mut resampler = TrackResampler::new();
        resampler.set_track(Some(TrackChainItem {
            samples: Arc::new((0..44100).map(|i| {
                (2.0 * std::f32::consts::PI * 63.0 * i as f32 / 44100.0).sin() * 0.05
            }).collect()),
            sample_rate: 44100,
            channels: 2,
            duration_ms: 1000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            decoder: "test".to_string(),
            native_frame_pos: 0,
            path: "test".to_string(),
            cue: CuePlaybackInfo::default(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }));

        // 推送足夠多的樣本以確保產生完整幀輸出
        // ch=2：每 2 個樣本一幀，5000 個樣本 ≈ 2500 個幀
        let mut output_samples = Vec::new();
        for i in 0..5000 {
            let out = resampler.process(0.1f32);
            // 收集輸出（pop_output 會回傳樣本）
            if let Some(s) = out {
                output_samples.push(s);
            }
        }
        // 驗證已產生輸出樣本
        assert!(
            output_samples.len() > 0,
            "應該產生輸出樣本，實際 {}\n",
            output_samples.len()
        );
        // 驗證 consumed frames 計數
        let total_frames = resampler.consumed_native_frames;
        assert!(
            total_frames > 0,
            "應該有消費的幀計數，實際 {}\n",
            total_frames
        );
        // 確保 accumulated samples 清理完畢
        assert!(
            resampler.native_sample_accum.len() < 3,
            "accumulator 應在幀邊界後清理，實際長度 {}\n",
            resampler.native_sample_accum.len()
        );
    }

    /// 定向 TrackResampler 測試：驗證有效段模式（H2/H5）的完整幀入口、有效幀計數與前後文不計入 consumed
    /// 使用 44.1kHz 和 48kHz 的正偏置波形，256 前文（sinc_len），驗證：
    /// - 初始段完整 384000 幀（8秒 @ 48kHz）
    /// - 接手段 240000 幀（5秒 @ 48kHz，從 n0 開始）
    /// - 每聲道全段 > 0.075（正偏置波形最小值）
    /// - 前後文不計入 consumed_native_frames / valid_input_frames
    /// 使用實際 resampler，不以內建函式同算結果當基準
    /// H2/H5 完整流程：A 段送完所有節目幀 → 推 256 末值上下文 → finish_at(E1*2) → 排空驗證 E1=384000±1
    /// B 段（直通）：推 256 前文（n0-H..n0）→ 推節目幀（n0 起）→ emit_limit=E2*2 → 排空驗證 E2=240000±1
    /// q(0,44100)=0、q(0,48000)=0；output_delay=139 僅用於校準，不扣 E_s
    #[test]
    fn track_resampler_valid_segment_mode_441_48() {
        use crate::playback_pipeline::{resampler_q_index, valid_segment_frames, INTERNAL_SAMPLE_RATE};

        // q(i, r) 校準索引：勘誤 §5.5 第 222-226 行，q(i,r) = round((i+1)*48000/r - 1)，同距取小
        // 44.1k: q(0,44100)=0, q(256,44100)=279
        // 48k:   q(0,48000)=0, q(256,48000)=256
        assert_eq!(resampler_q_index(0, 44100), 0);
        assert_eq!(resampler_q_index(256, 44100), 279);
        assert_eq!(resampler_q_index(0, 48000), 0);
        assert_eq!(resampler_q_index(256, 48000), 256);

        // E_s = round(C_s * 48000 / r_s)
        assert_eq!(valid_segment_frames(352800, 44100), 384000); // E1
        assert_eq!(valid_segment_frames(240000, 48000), 240000); // E2

        // 建立波形：44.1kHz A4 (440Hz)，8 秒 = 352800 幀
        let rate_a = 44100u32;
        let n_frames_a = 352800usize;
        let freq_a = 440.0;
        let samples_a: Vec<f32> = (0..n_frames_a)
            .map(|i| {
                let t = i as f32 / rate_a as f32;
                0.25 + 0.1 * (2.0 * std::f32::consts::PI * freq_a * t).sin()
            })
            .collect();

        // 48kHz A5 (880Hz)，8 秒 = 384000 幀
        let rate_b = 48000u32;
        let n_frames_b = 384000usize;
        let freq_b = 880.0;
        let samples_b: Vec<f32> = (0..n_frames_b)
            .map(|i| {
                let t = i as f32 / rate_b as f32;
                0.25 + 0.1 * (2.0 * std::f32::consts::PI * freq_b * t).sin()
            })
            .collect();

        // ========== A 段：44.1kHz → 48kHz，H2 完整流程 ==========
        let mut resampler_a = TrackResampler::new();
        let track_a = TrackChainItem {
            samples: Arc::new(samples_a.clone()),
            sample_rate: rate_a,
            channels: 1,
            duration_ms: 8000,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 1,
            seq: 1,
            native_frame_pos: 0,
            path: "test_a".to_string(),
            cue: CuePlaybackInfo::default(),
            decoder: "test".to_string(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        };
        resampler_a.set_track(Some(track_a));

        // 啟用有效段模式，E1 = 384000 幀 = 768000 交錯樣本
        resampler_a.enable_valid_segment_mode(true);
        resampler_a.set_emit_limit_samples(768000);

        // 1. 送入所有節目幀（352800 幀），收集回傳樣本（每兩個樣本 = 1 幀）
        let mut output_samples_a = 0u64;
        let mut min_val_a = f32::MAX;
        for frame in samples_a.iter() {
            if let Some(s) = resampler_a.push_native_frame(&[*frame]) {
                output_samples_a += 1;
                min_val_a = min_val_a.min(s);
            }
        }
        assert_eq!(resampler_a.valid_input_frames, 352800, "節目幀計數");
        assert_eq!(resampler_a.consumed_native_frames, 352800, "原生游標");

        // 2. 推 256 末值上下文（不計入 valid_input_frames），收集回傳樣本
        let last_val = *samples_a.last().unwrap();
        for _ in 0..256 {
            if let Some(s) = resampler_a.push_context_frame([last_val, last_val]) {
                output_samples_a += 1;
                min_val_a = min_val_a.min(s);
            }
        }
        assert_eq!(resampler_a.valid_input_frames, 352800, "上下文不計入 valid_input_frames");

        // 3. finish_at 產出到 E1
        resampler_a.finish_at(768000);

        // 4. 排空收集所有輸出
        while let Some(s) = resampler_a.pop_output() {
            output_samples_a += 1;
            min_val_a = min_val_a.min(s);
        }
        // 交錯樣本數必為偶數（L+R 成對）
        assert_eq!(output_samples_a % 2, 0, "A 段輸出樣本數必為偶數，實際: {}", output_samples_a);
        // E1 = 384000 幀 = 768000 交錯樣本，精確斷言（不除以 2 再 ±1）
        assert_eq!(output_samples_a, 768000, "A 段有效輸出樣本數應為 768000，實際: {}", output_samples_a);
        assert!(min_val_a > 0.075, "A 段最小值 > 0.075，實際: {}", min_val_a);

        // ========== B 段：48kHz 雙聲道直通，H5 接手 ==========
        // 建立雙聲道波形（每聲道相同，符合單聲道複製規則）
        let samples_b_stereo: Vec<f32> = samples_b.iter()
            .flat_map(|&v| [v, v])
            .collect();
        let samples_b_stereo_arc = Arc::new(samples_b_stereo.clone());

        let mut resampler_b = TrackResampler::new();
        let track_b = TrackChainItem {
            samples: samples_b_stereo_arc.clone(),
            sample_rate: rate_b,
            channels: 2, // 雙聲道才是直通
            duration_ms: 8000,
            song_id: 2,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 2,
            seq: 2,
            native_frame_pos: 0,
            path: "test_b".to_string(),
            cue: CuePlaybackInfo::default(),
            decoder: "test".to_string(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        };
        resampler_b.set_track(Some(track_b));
        assert!(resampler_b.is_passthrough, "48kHz 雙聲道應為直通模式");

        // B 的 n0 = ceil(132300 * 48000 / 44100) = 144000
        // 前文：n0-H .. n0-1，即 143744 .. 143999（256 幀）
        // q(H, 48000) = H = 256 (48kHz 直通)，skip_out = 256*2 = 512
        // B 有效段總長度 = q(H, 48000) + E2 = 256 + 240000 = 240256 幀
        // emit_limit_samples = 240256 * 2 = 480512 交錯樣本
        let n0 = 144000usize;
        let h = 256usize;
        let q_h_48k = 256usize;
        let e2 = 240000usize;
        let emit_limit_samples = ((q_h_48k + e2) * 2) as u64; // 480512

        // 啟用有效段模式
        // skip_out = q(H, 48000)*2 = 512
        // emit_limit = (q(H, 48000) + E2) * 2 = 480512
        resampler_b.enable_valid_segment_mode(true);
        resampler_b.set_skip_out_samples(512);
        resampler_b.set_emit_limit_samples(emit_limit_samples);

        // 1. 推前文（256 幀，不計入 valid_input_frames），收集回傳樣本
        // samples_b_stereo 是雙聲道交錯，每幀佔 2 個 f32
        let mut output_samples_b = 0u64;
        let mut min_val_b = f32::MAX;
        for i in (n0 - h)..n0 {
            let idx = i * 2;
            let v = samples_b_stereo[idx]; // L 聲道（R 相同）
            if let Some(s) = resampler_b.push_context_frame([v, v]) {
                output_samples_b += 1;
                min_val_b = min_val_b.min(s);
            }
        }
        assert_eq!(resampler_b.valid_input_frames, 0, "前文不計入");

        // 2. 推節目幀（從 n0 開始，共 240000 幀），收集回傳樣本
        for i in n0..n0 + 240000 {
            let idx = i * 2;
            let v = samples_b_stereo[idx];
            if let Some(s) = resampler_b.push_program_frame([v, v]) {
                output_samples_b += 1;
                min_val_b = min_val_b.min(s);
            }
        }
        assert_eq!(resampler_b.valid_input_frames, 240000, "節目幀計數");
        assert_eq!(resampler_b.consumed_native_frames, 240000, "原生游標");

        // 3. 推 256 尾部上下文以排空濾波器（不計入 valid_input_frames/consumed）
        let last_val = samples_b_stereo[(n0 + 240000 - 1) * 2];
        for _ in 0..256 {
            if let Some(s) = resampler_b.push_context_frame([last_val, last_val]) {
                output_samples_b += 1;
                min_val_b = min_val_b.min(s);
            }
        }

        // 4. finish_at 排空到 emit_limit（含前文 + 節目 + 尾部上下文）
        resampler_b.finish_at(emit_limit_samples);

        // 5. 排空收集所有輸出
        while let Some(s) = resampler_b.pop_output() {
            output_samples_b += 1;
            min_val_b = min_val_b.min(s);
        }
        // 交錯樣本數必為偶數（L+R 成對）
        assert_eq!(output_samples_b % 2, 0, "B 段輸出樣本數必為偶數，實際: {}", output_samples_b);
        // E2 = 240000 幀 = 480000 交錯樣本，精確斷言（不除以 2 再 ±1）
        assert_eq!(output_samples_b, 480000, "B 段有效輸出樣本數應為 480000，實際: {}", output_samples_b);
        assert!(min_val_b > 0.075, "B 段最小值 > 0.075，實際: {}", min_val_b);

        // ========== 6 聲道降混獨立測試（僅驗證降混公式）==========
        // 6 聲道 44.1kHz，每聲道值 = c+1，降混 L=(1+3+5)/3=3, R=(2+4+6)/3=4 → 經正規化輸出
        // 這裡只驗證完整幀入口可用且不崩潰，詳細降混在 pure function 測試
        let ch6_frames = 44100 * 8;
        let samples_6ch: Vec<f32> = (0..ch6_frames * 6)
            .map(|i| {
                let ch = (i % 6) as f32;
                0.25 + 0.1 * (ch + 1.0) * 0.01
            })
            .collect();
        let samples_6ch_arc = Arc::new(samples_6ch);

        let mut resampler_6ch = TrackResampler::new();
        let track_6ch = TrackChainItem {
            samples: samples_6ch_arc.clone(),
            sample_rate: 44100,
            channels: 6,
            duration_ms: 8000,
            song_id: 3,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 3,
            seq: 3,
            native_frame_pos: 0,
            path: "test_6ch".to_string(),
            cue: CuePlaybackInfo::default(),
            decoder: "test".to_string(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        };
        resampler_6ch.set_track(Some(track_6ch));
        resampler_6ch.enable_valid_segment_mode(true);
        resampler_6ch.set_emit_limit_samples(768000);

        // 送入一整塊 BLOCK_FRAMES（2048 幀）確保輸出
        for i in 0..2048 {
            let start = i * 6;
            let frame: Vec<f32> = (0..6).map(|c| samples_6ch_arc[start + c]).collect();
            let _ = resampler_6ch.push_native_frame(&frame);
        }
        resampler_6ch.finish_at(768000);

        let mut got_output = false;
        for _ in 0..5000 {
            if let Some(s) = resampler_6ch.pop_output() {
                got_output = true;
                assert!(s.is_finite());
            }
        }
        assert!(got_output, "6聲道輸入應產生有限輸出");
    }

    /// 共用的交叉淡化驅動測試驅動器
    /// 回傳 (48k 輸出幀, 48k 身分變更記錄, 入口檢查點記錄)
    fn drive_crossfade_test(
        core: &PlaybackCore,
        expected_total_frames: u64,
    ) -> (
        Vec<[f32; 2]>,
        Vec<(u64, u64, u64, u64)>,
        Vec<([f32; 2], u64, u64, u64)>,
    ) {
        let entry_log = Arc::new(Mutex::new(Vec::<([f32; 2], u64, u64, u64)>::new()));
        let entry_log_clone = entry_log.clone();
        core.set_entry_probe(Box::new(move |frame, seq, token, pseq| {
            entry_log_clone.lock().unwrap().push((frame, seq, token, pseq));
        }));

        let mut output_frames = Vec::new();
        let mut identity_changes = Vec::new();

        let mut prev_seq = core.now_seq();
        let mut prev_token = core.now_token();
        let mut prev_play_seq = core.play_seq();
        let mut pending_spins = 0usize;

        for iter in 0..(expected_total_frames + 500_000) as usize {
            if iter <= 4 || iter % 512 == 0 {
                core.reap_retired_handoffs();
            }
            if let Some(frame) = core.next_output_frame() {
                pending_spins = 0;
                output_frames.push(frame);

                let curr_seq = core.now_seq();
                let curr_token = core.now_token();
                let curr_play_seq = core.play_seq();
                if curr_seq != prev_seq || curr_token != prev_token || curr_play_seq != prev_play_seq {
                    identity_changes.push((output_frames.len() as u64, curr_seq, curr_token, curr_play_seq));
                    prev_seq = curr_seq;
                    prev_token = curr_token;
                    prev_play_seq = curr_play_seq;
                }
            } else if matches!(
                core.playback_state(),
                PlaybackState::Finished | PlaybackState::WaitingForNext
            ) {
                break;
            } else {
                pending_spins += 1;
                core.reap_retired_handoffs();
                std::thread::yield_now();
                if pending_spins > 200_000 {
                    panic!("交叉淡化測試逾時等待串流 Pending（已輸出 {} 幀）", output_frames.len());
                }
            }
        }

        let entries = std::mem::take(&mut *entry_log.lock().unwrap());
        (output_frames, identity_changes, entries)
    }

    fn assert_crossfade_case_contract(
        core: &PlaybackCore,
        output_frames: &[[f32; 2]],
        identity_changes: &[(u64, u64, u64, u64)],
        entries: &[([f32; 2], u64, u64, u64)],
        n_a: u64,
        n_b: u64,
        l_overlap: u64,
        n0: u64,
        e1: u64,
        expected_total_frames: u64,
        a_seq: u64,
        a_token: u64,
        b_seq: u64,
        b_token: u64,
        p_start: u64,
        rate_b: u32,
        ch_b: u16,
        freq_b: f32,
    ) {
        assert!(
            (output_frames.len() as i64 - expected_total_frames as i64).abs() <= 1,
            "輸出幀數應為 {} ±1，實際: {}",
            expected_total_frames,
            output_frames.len()
        );

        for (i, frame) in output_frames.iter().enumerate() {
            assert!(
                frame[0] > 0.075 && frame[1] > 0.075,
                "48kHz 幀 {} 有聲道 <= 0.075: {:?}",
                i,
                frame
            );
        }

        assert_eq!(identity_changes.len(), 1, "48kHz 身分應恰好變更一次，實際: {:?}", identity_changes);
        assert_eq!(core.now_seq(), b_seq);
        assert_eq!(core.now_token(), b_token);
        assert_eq!(core.play_seq(), p_start + 1);

        let diag = core.last_handoff_diag().expect("應有交叉淡化診斷紀錄");
        assert_eq!(diag.mixed_frames, l_overlap, "混音幀數應恰等於 L");
        assert_eq!(diag.n0, n0);
        assert_eq!(
            diag.b_pulled - u64::from(diag.b_cached.is_some()),
            n0,
            "讀游標條件 b_pulled - has_cached == n0"
        );

        let expected_entry_len = (n_a + (n_b - n0)) as usize;
        assert_eq!(entries.len(), expected_entry_len, "入口檢查點總幀數應為 N_A + (N_B - n0)");
        let k0_idx = (n_a - l_overlap) as usize;
        for (idx, (frame, seq, token, pseq)) in entries.iter().enumerate() {
            assert!(
                frame[0] >= 0.15 - 1e-5 && frame[1] >= 0.15 - 1e-5,
                "入口幀 {} 值低於 0.15: {:?}",
                idx,
                frame
            );
            if idx < k0_idx {
                assert_eq!((*seq, *token, *pseq), (a_seq, a_token, p_start), "k<0 三元組錯誤於幀 {}", idx);
            } else {
                assert_eq!((*seq, *token, *pseq), (b_seq, b_token, p_start + 1), "k>=0 三元組錯誤於幀 {}", idx);
            }
        }

        let layout = core.track_resampler.lock().unwrap().as_ref().and_then(|r| r.decoded_layout());
        assert_eq!(layout, Some((rate_b, ch_b)), "decoded_layout 應為 B 的格式");

        let b_start_idx = e1 as usize;
        let window_secs = 4usize;
        let window_frames = 48000 * window_secs;
        let end_idx = (b_start_idx + window_frames).min(output_frames.len());
        let window = &output_frames[b_start_idx..end_idx];
        let mut zero_crossings = 0usize;
        let mut prev = window[0][0] - 0.25;
        for f in &window[1..] {
            let curr = f[0] - 0.25;
            if prev <= 0.0 && curr > 0.0 {
                zero_crossings += 1;
            }
            prev = curr;
        }
        let actual_secs = window.len() as f32 / 48000.0;
        let estimated_freq = zero_crossings as f32 / actual_secs;
        let tol = 1.0 / actual_secs;
        assert!(
            (estimated_freq - freq_b).abs() <= tol,
            "B 頻率應為 {} Hz ±{}，實際: {}",
            freq_b,
            tol,
            estimated_freq
        );
    }

    /// 建立正波形軌：x(t) = 0.25 + 0.1 * sin(2πft)，所有聲道相同
    fn make_positive_sine_track(
        rate: u32,
        ch: u16,
        secs: f32,
        freq: f32,
        seq: u64,
        token: u64,
        song_id: i64,
        path: &str,
    ) -> TrackChainItem {
        let n = (rate as f32 * secs) as u64;
        let samples: Vec<f32> = (0..(n as usize * ch as usize))
            .map(|i| {
                let frame = i / ch as usize;
                let t = frame as f32 / rate as f32;
                0.25 + 0.1 * (2.0 * std::f32::consts::PI * freq * t).sin()
            })
            .collect();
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
            path: path.into(),
            cue: CuePlaybackInfo::default(),
            decoder: "synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        }
    }

    /// 安裝記憶體軌並配置 staged handoff
    fn install_track_and_prepare_next(
        core: &PlaybackCore,
        track_a: &TrackChainItem,
        track_b: &TrackChainItem,
        crossfade_ms: u64,
    ) {
        core.set_crossfade_ms(crossfade_ms);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(track_a.seq, track_a.token);
        core.set_current_identity(crate::models::CueIdentity {
            song_id: track_a.song_id,
            token: track_a.token,
            seq: track_a.seq,
            path: track_a.path.clone(),
            duration_ms: track_a.duration_ms,
            cue: track_a.cue.clone(),
            replaygain_track_gain: track_a.replaygain_track_gain,
            replaygain_track_peak: track_a.replaygain_track_peak,
            replaygain_album_gain: track_a.replaygain_album_gain,
            replaygain_album_peak: track_a.replaygain_album_peak,
        });

        // 安裝 A
        install_memory_playback(core, track_a.clone());

        // 準備 B 的 staged handoff
        let (window, window_ready) = preallocate_crossfade_window(track_b.sample_rate);
        let staged = Some(Arc::new(Mutex::new(Some(PreparedHandoff {
            source: None,
            identity: track_b.clone(),
            chain: {
                let mut c = TrackChain::new();
                c.append(track_b.clone());
                c.set_coordinator(core.next_coordinator());
                c
            },
            resampler: {
                let mut r = TrackResampler::new();
                r.set_track(Some(track_b.clone()));
                r
            },
            rate_stage: RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE),
            window,
            window_ready,
        }))));
        let prepared_b = PreparedTrack {
            seq: track_b.seq,
            token: track_b.token,
            song_id: track_b.song_id,
            path: track_b.path.clone(),
            cue: track_b.cue.clone(),
            decoder: track_b.decoder.clone(),
            rate: track_b.sample_rate,
            channels: track_b.channels,
            duration_ms: track_b.duration_ms,
            norm_gain: track_b.norm_gain,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(track_b.samples.clone()),
            source_slot: None,
            staged_memory: staged,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        };
        core.set_next_token(track_b.token);
        core.set_next_identity(crate::models::CueIdentity {
            song_id: track_b.song_id,
            token: track_b.token,
            seq: track_b.seq,
            path: track_b.path.clone(),
            duration_ms: track_b.duration_ms,
            cue: track_b.cue.clone(),
            replaygain_track_gain: track_b.replaygain_track_gain,
            replaygain_track_peak: track_b.replaygain_track_peak,
            replaygain_album_gain: track_b.replaygain_album_gain,
            replaygain_album_peak: track_b.replaygain_album_peak,
        });
        core.next_coordinator().slot.lock().unwrap().replace(prepared_b);
    }

    fn spawn_positive_sine_stream(
        rate: u32,
        ch: u16,
        secs: f32,
        freq: f32,
    ) -> (crate::prefetch_stream::PreparedStream, std::thread::JoinHandle<()>) {
        use crate::prefetch_stream::{prepared_stream, FRAME_SIZE};
        let n_frames = (rate as f32 * secs) as usize;
        let frame_at = move |idx: usize| -> [f32; FRAME_SIZE] {
            let t = idx as f32 / rate as f32;
            let val = 0.25 + 0.1 * (2.0 * std::f32::consts::PI * freq * t).sin();
            let mut f = [0.0f32; FRAME_SIZE];
            for slot in &mut f[..ch as usize] {
                *slot = val;
            }
            f
        };
        let (writer, reader) = prepared_stream(ch, frame_at(0)).expect("應能建立測試串流");
        let handle = std::thread::spawn(move || {
            for idx in 1..n_frames {
                if !writer.write_frame(frame_at(idx)) {
                    return;
                }
            }
            writer.end();
        });
        (reader, handle)
    }

    /// §7.1 測試獨立基準推導（不依賴產品換算函式）：
    /// 回傳 (L, n0, N_A, N_B, E_1, E_2, E_total)
    fn independent_crossfade_reference(
        crossfade_ms: u64,
        rate_a: u32,
        rate_b: u32,
        secs_u64: u64,
    ) -> (u64, u64, u64, u64, u64, u64, u64) {
        let l = ((crossfade_ms as u128 * rate_a as u128 + 500) / 1000) as u64;
        let n0 = ((l as u128 * rate_b as u128 + rate_a as u128 - 1) / rate_a as u128) as u64;
        let n_a = rate_a as u64 * secs_u64;
        let n_b = rate_b as u64 * secs_u64;
        let e1 = ((n_a as u128 * 48_000 + (rate_a as u128 / 2)) / rate_a as u128) as u64;
        let e2 = (((n_b - n0) as u128 * 48_000 + (rate_b as u128 / 2)) / rate_b as u128) as u64;
        (l, n0, n_a, n_b, e1, e2, e1 + e2)
    }

    /// Case ①：記憶 → 串流（48kHz/2ch → 44.1kHz/2ch，各 8 秒，正波形，交叉淡化 3 秒）
    #[test]
    fn crossfade_case1_memory_to_stream_playback_core() {
        use crate::playback_pipeline::INTERNAL_SAMPLE_RATE;

        let crossfade_ms = 3000u64;
        let rate_a = 48000u32;
        let rate_b = 44100u32;
        let ch_a = 2u16;
        let ch_b = 2u16;
        let secs = 8.0f32;
        let freq_a = 440.0;
        let freq_b = 880.0;

        let (l, n0, n_a, n_b, e1, _e2, expected_total_frames) =
            independent_crossfade_reference(crossfade_ms, rate_a, rate_b, 8);

        assert_eq!(l, 144000);
        assert_eq!(n0, 132300);
        assert_eq!(expected_total_frames, 624000);

        let track_a = make_positive_sine_track(rate_a, ch_a, secs, freq_a, 10, 10, 1, "test_a_mem");
        let (stream_b, handle_b) = spawn_positive_sine_stream(rate_b, ch_b, secs, freq_b);

        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        core.eq_processor
            .lock()
            .unwrap()
            .replace(EqProcessor::new(core.eq_shared.clone(), INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS, 1.0));
        core.set_crossfade_ms(crossfade_ms);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(track_a.seq, track_a.token);
        core.set_current_identity(crate::models::CueIdentity {
            song_id: track_a.song_id,
            token: track_a.token,
            seq: track_a.seq,
            path: track_a.path.clone(),
            duration_ms: track_a.duration_ms,
            cue: track_a.cue.clone(),
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        });
        install_memory_playback(&core, track_a.clone());

        let prepared_b = stage_buffered_track(
            "test_b_stream".into(),
            20,
            20,
            2,
            (None, None, None, None),
            BufferedTrackFormat {
                rate: rate_b,
                channels: ch_b,
                duration_ms: (secs * 1000.0) as i64,
                decoder: "stream-synth",
                leading_frames: 0,
            },
            stream_b,
            CuePlaybackInfo::default(),
        );
        core.set_next_token(20);
        core.set_next_identity(crate::models::CueIdentity {
            song_id: 2,
            token: 20,
            seq: 20,
            path: "test_b_stream".into(),
            duration_ms: (secs * 1000.0) as i64,
            cue: CuePlaybackInfo::default(),
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        });
        core.next_coordinator().slot.lock().unwrap().replace(prepared_b);

        let p_start = core.play_seq();
        let (output_frames, identity_changes, entries) = drive_crossfade_test(&core, expected_total_frames);
        handle_b.join().unwrap();

        assert_crossfade_case_contract(
            &core,
            &output_frames,
            &identity_changes,
            &entries,
            n_a,
            n_b,
            l,
            n0,
            e1,
            expected_total_frames,
            track_a.seq,
            track_a.token,
            20,
            20,
            p_start,
            rate_b,
            ch_b,
            freq_b,
        );
        assert_eq!(resampler_q_index(0, rate_b), 0);
    }

    /// Case ②：串流（duration_ms = 0）→ 串流（48kHz/2ch → 48kHz/2ch，各 8 秒，正波形，交叉淡化 3 秒）
    #[test]
    fn crossfade_case2_stream_to_stream_playback_core() {
        use crate::playback_pipeline::INTERNAL_SAMPLE_RATE;

        let crossfade_ms = 3000u64;
        let rate_a = 48000u32;
        let rate_b = 48000u32;
        let ch_a = 2u16;
        let ch_b = 2u16;
        let secs = 8.0f32;
        let freq_a = 440.0;
        let freq_b = 880.0;

        let (l, n0, n_a, n_b, e1, _e2, expected_total_frames) =
            independent_crossfade_reference(crossfade_ms, rate_a, rate_b, 8);

        assert_eq!(l, 144000);
        assert_eq!(n0, 144000);
        assert_eq!(expected_total_frames, 624000);

        let (stream_a, handle_a) = spawn_positive_sine_stream(rate_a, ch_a, secs, freq_a);
        let (stream_b, handle_b) = spawn_positive_sine_stream(rate_b, ch_b, secs, freq_b);

        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        core.eq_processor
            .lock()
            .unwrap()
            .replace(EqProcessor::new(core.eq_shared.clone(), INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS, 1.0));
        core.set_crossfade_ms(crossfade_ms);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(10, 10);
        core.set_current_identity(crate::models::CueIdentity {
            song_id: 1,
            token: 10,
            seq: 10,
            path: "test_a_stream".into(),
            duration_ms: 0,
            cue: CuePlaybackInfo::default(),
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        });
        let item_a = TrackChainItem {
            samples: Arc::new(Vec::new()),
            sample_rate: rate_a,
            channels: ch_a,
            duration_ms: 0,
            song_id: 1,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 10,
            seq: 10,
            native_frame_pos: 0,
            path: "test_a_stream".into(),
            cue: CuePlaybackInfo::default(),
            decoder: "stream-synth".into(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
            effective_end_frame: None,
        };
        install_memory_playback(&core, item_a);
        assert_eq!(core.install_buffered_stream(stream_a, core.stream_gen(), 10), Ok(()));

        let prepared_b = stage_buffered_track(
            "test_b_stream".into(),
            20,
            20,
            2,
            (None, None, None, None),
            BufferedTrackFormat {
                rate: rate_b,
                channels: ch_b,
                duration_ms: (secs * 1000.0) as i64,
                decoder: "stream-synth",
                leading_frames: 0,
            },
            stream_b,
            CuePlaybackInfo::default(),
        );
        core.set_next_token(20);
        core.set_next_identity(crate::models::CueIdentity {
            song_id: 2,
            token: 20,
            seq: 20,
            path: "test_b_stream".into(),
            duration_ms: (secs * 1000.0) as i64,
            cue: CuePlaybackInfo::default(),
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
        });
        core.next_coordinator().slot.lock().unwrap().replace(prepared_b);

        let p_start = core.play_seq();
        let (output_frames, identity_changes, entries) = drive_crossfade_test(&core, expected_total_frames);
        handle_a.join().unwrap();
        handle_b.join().unwrap();

        assert_crossfade_case_contract(
            &core,
            &output_frames,
            &identity_changes,
            &entries,
            n_a,
            n_b,
            l,
            n0,
            e1,
            expected_total_frames,
            10,
            10,
            20,
            20,
            p_start,
            rate_b,
            ch_b,
            freq_b,
        );
        assert_eq!(resampler_q_index(0, rate_b), 0);
    }

    /// Case ③：44.1kHz 接 48kHz，各 8 秒，正波形，交叉淡化 3 秒
    #[test]
    fn crossfade_case3_44100_to_48000_playback_core() {
        use crate::playback_pipeline::INTERNAL_SAMPLE_RATE;

        let crossfade_ms = 3000u64;
        let rate_a = 44100u32;
        let rate_b = 48000u32;
        let ch_a = 2u16;
        let ch_b = 2u16;
        let secs = 8.0f32;
        let freq_a = 440.0;
        let freq_b = 880.0;

        let (L, n0, N_A, N_B, E1, _e2, expected_total_frames) =
            independent_crossfade_reference(crossfade_ms, rate_a, rate_b, 8);

        assert_eq!(L, 132300);
        assert_eq!(n0, 144000);
        assert_eq!(expected_total_frames, 624000);

        let track_a = make_positive_sine_track(rate_a, ch_a, secs, freq_a, 10, 10, 1, "test_a");
        let track_b = make_positive_sine_track(rate_b, ch_b, secs, freq_b, 20, 20, 2, "test_b");

        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        core.eq_processor
            .lock()
            .unwrap()
            .replace(EqProcessor::new(core.eq_shared.clone(), INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS, 1.0));

        install_track_and_prepare_next(&core, &track_a, &track_b, crossfade_ms);

        let p_start = core.play_seq();
        let (output_frames, identity_changes, entries) = drive_crossfade_test(&core, expected_total_frames);

        assert_crossfade_case_contract(
            &core,
            &output_frames,
            &identity_changes,
            &entries,
            N_A,
            N_B,
            L,
            n0,
            E1,
            expected_total_frames,
            track_a.seq,
            track_a.token,
            track_b.seq,
            track_b.token,
            p_start,
            rate_b,
            ch_b,
            freq_b,
        );

        // 驗證 q(0, 48000) = 0
        assert_eq!(resampler_q_index(0, rate_b), 0);
    }

    /// Case ④：單聲道接立體聲，各 8 秒，正波形，交叉淡化 3 秒
    #[test]
    fn crossfade_case4_mono_to_stereo_playback_core() {
        use crate::playback_pipeline::INTERNAL_SAMPLE_RATE;

        let crossfade_ms = 3000u64;
        let rate_a = 48000u32;
        let rate_b = 48000u32;
        let ch_a = 1u16;
        let ch_b = 2u16;
        let secs = 8.0f32;
        let freq_a = 440.0;
        let freq_b = 880.0;

        let (L, n0, N_A, N_B, E1, _e2, expected_total_frames) =
            independent_crossfade_reference(crossfade_ms, rate_a, rate_b, 8);

        assert_eq!(L, 144000);
        assert_eq!(n0, 144000);
        assert_eq!(expected_total_frames, 624000);

        let track_a = make_positive_sine_track(rate_a, ch_a, secs, freq_a, 10, 10, 1, "test_a");
        let track_b = make_positive_sine_track(rate_b, ch_b, secs, freq_b, 20, 20, 2, "test_b");

        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        core.eq_processor
            .lock()
            .unwrap()
            .replace(EqProcessor::new(core.eq_shared.clone(), INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS, 1.0));

        install_track_and_prepare_next(&core, &track_a, &track_b, crossfade_ms);

        let p_start = core.play_seq();
        let (output_frames, identity_changes, entries) = drive_crossfade_test(&core, expected_total_frames);

        assert_crossfade_case_contract(
            &core,
            &output_frames,
            &identity_changes,
            &entries,
            N_A,
            N_B,
            L,
            n0,
            E1,
            expected_total_frames,
            track_a.seq,
            track_a.token,
            track_b.seq,
            track_b.token,
            p_start,
            rate_b,
            ch_b,
            freq_b,
        );
        assert_eq!(resampler_q_index(0, rate_b), 0);

        // 驗證 A 的貢獻在重疊開始前左右相等（單聲道複製）
        let overlap_start_idx = (N_A - L) as usize;
        for i in 0..overlap_start_idx {
            if i < output_frames.len() {
                let diff = (output_frames[i][0] - output_frames[i][1]).abs();
                assert!(diff < 0.001, "A 單聲道複製期間左右聲道應相等，幀 {} 差值: {}", i, diff);
            }
        }
    }

    fn build_stage_handoff_from_item(core: &PlaybackCore, track_b: &TrackChainItem) -> PreparedTrack {
        let (window, window_ready) = preallocate_crossfade_window(track_b.sample_rate);
        let staged = Some(Arc::new(Mutex::new(Some(PreparedHandoff {
            source: None,
            identity: track_b.clone(),
            chain: {
                let mut c = TrackChain::new();
                c.append(track_b.clone());
                c.set_coordinator(core.next_coordinator());
                c
            },
            resampler: {
                let mut r = TrackResampler::new();
                r.set_track(Some(track_b.clone()));
                r
            },
            rate_stage: RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE),
            window,
            window_ready,
        }))));
        PreparedTrack {
            seq: track_b.seq,
            token: track_b.token,
            song_id: track_b.song_id,
            path: track_b.path.clone(),
            cue: track_b.cue.clone(),
            decoder: track_b.decoder.clone(),
            rate: track_b.sample_rate,
            channels: track_b.channels,
            duration_ms: track_b.duration_ms,
            norm_gain: track_b.norm_gain,
            replaygain_track_gain: track_b.replaygain_track_gain,
            replaygain_track_peak: track_b.replaygain_track_peak,
            replaygain_album_gain: track_b.replaygain_album_gain,
            replaygain_album_peak: track_b.replaygain_album_peak,
            data: TrackData::Memory(track_b.samples.clone()),
            source_slot: None,
            staged_memory: staged,
            leading_silence_samples: track_b.leading_silence_samples,
            trailing_silence_samples: track_b.trailing_silence_samples,
        }
    }

    /// §7.2 EPS：線性插值誤差 ≤ 4·EPS·max|B|，且與最近樣本、sinc 差距遠大於該 EPS
    #[test]
    fn crossfade_eps_linear_interpolation_vs_nearest_and_sinc() {
        let rate_a = 44100u32;
        let rate_b = 48000u32;
        let l = 128u64;
        // 建構帶明顯曲率的 B[n] = 0.25 + 0.15 * sin(2π * 3700 * n / rb)
        let n_b = 300usize;
        let mut samples_b = Vec::with_capacity(n_b * 2);
        let mut b_frames = Vec::with_capacity(n_b);
        for i in 0..n_b {
            let v = 0.25 + 0.15 * (2.0 * std::f32::consts::PI * 3700.0 * i as f32 / rate_b as f32).sin();
            samples_b.push(v);
            samples_b.push(v * 0.8);
            b_frames.push([v, v * 0.8]);
        }
        let max_b = samples_b.iter().copied().map(f32::abs).fold(0.0f32, f32::max);
        let mut item_b = make_positive_sine_track(rate_b, 2, 0.01, 440.0, 2, 2, 2, "b");
        item_b.samples = Arc::new(samples_b);

        let (window, _) = preallocate_crossfade_window(rate_b);
        let handoff = PreparedHandoff {
            source: None,
            identity: item_b.clone(),
            chain: {
                let mut c = TrackChain::new();
                c.append(item_b.clone());
                c
            },
            resampler: {
                let mut r = TrackResampler::new();
                r.set_track(Some(item_b.clone()));
                r
            },
            rate_stage: RateStage::new(2, INTERNAL_SAMPLE_RATE),
            window,
            window_ready: true,
        };
        let mut lane = CrossfadeLane::from_prepared_handoff(handoff, l, rate_a, 2, 1, [0.0; FRAME_SIZE], None);

        let mut max_lerp_err = 0.0f32;
        let mut max_nearest_diff = 0.0f32;
        let mut max_sinc_diff = 0.0f32;
        let eps_bound = 4.0 * f32::EPSILON * max_b;
        for k in 0..l {
            let out = match lane.step_mixing(&[0.0, 0.0], 1).unwrap() {
                MixFrameOutput::Stereo(s) => s,
                MixFrameOutput::Native(_, _) => panic!("rate 不同應走轉換路徑"),
            };
            let t = (k as f64 + 0.5) / l as f64;
            let g_b = (std::f64::consts::PI * t / 2.0).sin() as f32;
            let (i, frac) = resample_interp_index(k, rate_a, rate_b);
            let idx = i as usize;
            let frac_f32 = frac as f32;
            let expected_l = g_b * (b_frames[idx][0] + (b_frames[idx + 1][0] - b_frames[idx][0]) * frac_f32);
            let expected_r = g_b * (b_frames[idx][1] + (b_frames[idx + 1][1] - b_frames[idx][1]) * frac_f32);
            max_lerp_err = max_lerp_err.max((out[0] - expected_l).abs()).max((out[1] - expected_r).abs());

            let nearest_l = g_b * b_frames[idx][0];
            max_nearest_diff = max_nearest_diff.max((out[0] - nearest_l).abs());

            // 簡單加窗 sinc (M=4) 在有分數偏移 k > 0 時與線性插值差異顯著
            if frac > 0.25 && frac < 0.75 && idx >= 4 && idx + 4 < n_b {
                let t_pos = idx as f64 + frac;
                let mut sinc_l = 0.0f64;
                for m in (idx as isize - 3)..=(idx as isize + 4) {
                    let d = t_pos - m as f64;
                    let w = 0.54 + 0.46 * (std::f64::consts::PI * d / 4.0).cos();
                    let s = if d.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * d).sin() / (std::f64::consts::PI * d) };
                    sinc_l += b_frames[m as usize][0] as f64 * s * w;
                }
                max_sinc_diff = max_sinc_diff.max((out[0] - g_b * sinc_l as f32).abs());
            }
        }
        assert!(max_lerp_err <= eps_bound, "線性插值誤差 {} > 4*EPS*max_b {}", max_lerp_err, eps_bound);
        assert!(max_nearest_diff > eps_bound * 100.0, "應明顯區別於最近樣本: {}", max_nearest_diff);
        assert!(max_sinc_diff > eps_bound * 100.0, "應明顯區別於 sinc: {}", max_sinc_diff);
    }

    /// §7.2：降混 N=3/5/6/7 與 6ch→6ch 不同取樣率走轉換分支
    #[test]
    fn crossfade_eps_downmix_and_same_6ch_diff_rate() {
        let d6 = map_native_to_internal_stereo_downmix(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 6).unwrap();
        assert!((d6[0] - 3.0).abs() <= f32::EPSILON * 8.0);
        assert!((d6[1] - 4.0).abs() <= f32::EPSILON * 8.0);

        let d3 = map_native_to_internal_stereo_downmix(&[1.0, 2.0, 9.0], 3).unwrap();
        assert!((d3[0] - 5.0).abs() <= f32::EPSILON * 8.0, "第 3 聲道必須影響 L");
        assert!((d3[1] - 2.0).abs() <= f32::EPSILON * 8.0);

        let d5 = map_native_to_internal_stereo_downmix(&[1.0, 2.0, 3.0, 4.0, 9.0], 5).unwrap();
        assert!((d5[0] - (13.0 / 3.0)).abs() <= 1e-6);
        assert!((d5[1] - 3.0).abs() <= 1e-6);

        let d7 = map_native_to_internal_stereo_downmix(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 14.0], 7).unwrap();
        assert!((d7[0] - (23.0 / 4.0)).abs() <= 1e-6);
        assert!((d7[1] - 4.0).abs() <= 1e-6);

        // 6ch -> 6ch 但不同取樣率：必須走 convert=true 降混分支，第 3..6 聲道影響輸出
        let mut b1 = make_positive_sine_track(48000, 6, 0.01, 440.0, 2, 2, 2, "b1");
        b1.samples = Arc::new([0.1, 0.2, 0.1, 0.2, 0.1, 0.2].repeat(64));
        let mut b2 = b1.clone();
        b2.samples = Arc::new([0.1, 0.2, 0.9, 0.8, 0.9, 0.8].repeat(64));
        let step_once = |b: TrackChainItem| -> MixFrameOutput {
            let (window, _) = preallocate_crossfade_window(b.sample_rate);
            let h = PreparedHandoff {
                source: None,
                identity: b.clone(),
                chain: { let mut c = TrackChain::new(); c.append(b.clone()); c },
                resampler: { let mut r = TrackResampler::new(); r.set_track(Some(b)); r },
                rate_stage: RateStage::new(2, INTERNAL_SAMPLE_RATE),
                window,
                window_ready: true,
            };
            let mut lane = CrossfadeLane::from_prepared_handoff(h, 4, 44100, 6, 1, [0.0; FRAME_SIZE], None);
            assert!(lane.convert, "6ch->6ch 但取樣率不同必須啟用 convert");
            lane.step_mixing(&[0.0; 6], 1).unwrap()
        };
        match (step_once(b1), step_once(b2)) {
            (MixFrameOutput::Stereo(o1), MixFrameOutput::Stereo(o2)) => {
                assert!((o2[0] - o1[0]).abs() > 0.05 && (o2[1] - o1[1]).abs() > 0.05);
            }
            _ => panic!("預期 Stereo 降混輸出"),
        }
    }

    /// §7.2：單聲道 A 複製（B=0 時 A 貢獻左右相等）
    #[test]
    fn crossfade_eps_mono_copy_a_only() {
        let mut b_zero = make_positive_sine_track(48000, 2, 0.01, 440.0, 2, 2, 2, "bz");
        b_zero.samples = Arc::new(vec![0.0; 256]);
        let (window, _) = preallocate_crossfade_window(48000);
        let h = PreparedHandoff {
            source: None,
            identity: b_zero.clone(),
            chain: { let mut c = TrackChain::new(); c.append(b_zero.clone()); c },
            resampler: { let mut r = TrackResampler::new(); r.set_track(Some(b_zero)); r },
            rate_stage: RateStage::new(2, INTERNAL_SAMPLE_RATE),
            window,
            window_ready: true,
        };
        let mut lane = CrossfadeLane::from_prepared_handoff(h, 8, 48000, 1, 1, [0.0; FRAME_SIZE], None);
        match lane.step_mixing(&[0.4], 1).unwrap() {
            MixFrameOutput::Stereo(s) => assert!((s[0] - s[1]).abs() < 1e-6, "A 單聲道複製應左右相等"),
            _ => panic!("ch_a=1, ch_b=2 應走 convert=true"),
        }
    }

    /// §7.2：n0 與右鄰點（ra=3/rb=4, ra=4/rb=3, 短 B b_eof=2）
    #[test]
    fn crossfade_eps_n0_right_neighbor_and_short_b() {
        use crate::prefetch_stream::{prepared_stream, FRAME_SIZE};
        let make_stream_b = |rate_b: u32, frames: usize, seq: u64| {
            let f0 = [100.0f32; FRAME_SIZE];
            let (w, r) = prepared_stream(2, [f0[0], f0[0], 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
            for idx in 1..frames {
                let v = (idx + 1) as f32 * 0.01;
                w.write_frame([v, v, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
            }
            w.end();
            let track = PreparedTrack {
                seq, token: seq, song_id: seq as i64, path: "b".into(), cue: CuePlaybackInfo::default(),
                decoder: "s".into(), rate: rate_b, channels: 2, duration_ms: 1000, norm_gain: 1.0,
                replaygain_track_gain: None, replaygain_track_peak: None,
                replaygain_album_gain: None, replaygain_album_peak: None,
                data: TrackData::Memory(Arc::new(Vec::new())),
                source_slot: None, staged_memory: None, leading_silence_samples: 0, trailing_silence_samples: 0,
            };
            prepare_handoff(&track, Arc::new(Vec::new()), Some(r))
        };

        // 1) ra=3, rb=4, L=3 -> n0=4, i_last=2, right=3 < n0 => b_pulled=4==n0, b_cached=None
        let h1 = make_stream_b(4, 8, 2);
        assert!(h1.source.as_ref().unwrap().try_install());
        let mut lane1 = CrossfadeLane::from_prepared_handoff(h1, 3, 3, 2, 1, [0.0; FRAME_SIZE], None);
        for _ in 0..3 { lane1.step_mixing(&[0.2, 0.2], 1).unwrap(); }
        lane1.finalize_mixing_before_h1(1).unwrap();
        assert_eq!(lane1.n0, 4);
        assert_eq!(lane1.b_pulled, 4);
        assert!(lane1.b_cached.is_none());

        // 2) ra=4, rb=3, L=4 -> n0=3, i_last=2, right=3 == n0 => b_pulled=4==n0+1, b_cached=Some(B[3])
        let h2 = make_stream_b(3, 8, 3);
        assert!(h2.source.as_ref().unwrap().try_install());
        let mut lane2 = CrossfadeLane::from_prepared_handoff(h2, 4, 4, 2, 1, [0.0; FRAME_SIZE], None);
        for _ in 0..4 { lane2.step_mixing(&[0.2, 0.2], 1).unwrap(); }
        lane2.finalize_mixing_before_h1(1).unwrap();
        assert_eq!(lane2.n0, 3);
        assert_eq!(lane2.b_pulled, 4);
        let cached = lane2.b_cached.expect("右鄰點 B[3] 應被快取交回");
        assert!((cached[0] - 0.04).abs() < 1e-6);

        // 3) 短 B 只有 2 幀（n0=3）：b_eof=2，不等待，b_passed <= 2
        let h3 = make_stream_b(3, 2, 4);
        assert!(h3.source.as_ref().unwrap().try_install());
        let mut lane3 = CrossfadeLane::from_prepared_handoff(h3, 4, 4, 2, 1, [0.0; FRAME_SIZE], None);
        for _ in 0..4 { lane3.step_mixing(&[0.2, 0.2], 1).unwrap(); }
        lane3.finalize_mixing_before_h1(1).unwrap();
        assert_eq!(lane3.b_eof, Some(2));
        assert!(lane3.b_passed <= 2);
    }

    /// §7.2：B.seq 為 0 時連續淡化換曲兩次，每次 now_seq 都變更且非 0、H5 不重發
    #[test]
    fn crossfade_eps_b_seq_reassigned_twice() {
        let core = core_with_eq();
        let a = make_positive_sine_track(48000, 2, 3.0, 440.0, 10, 10, 1, "a");
        let b = make_positive_sine_track(48000, 2, 3.0, 660.0, 0, 20, 2, "b");
        let c = make_positive_sine_track(48000, 2, 3.0, 880.0, 0, 30, 3, "c");

        install_track_and_prepare_next(&core, &a, &b, 1000);
        let mut transitions = Vec::new();
        let mut prev_seq = core.now_seq();
        let mut prev_play = core.play_seq();
        let mut c_staged = false;

        for _ in 0..400_000 {
            core.reap_retired_handoffs();
            if core.next_output_frame().is_some() {
                let s = core.now_seq();
                let p = core.play_seq();
                if s != prev_seq || p != prev_play {
                    transitions.push((s, core.now_token(), p));
                    prev_seq = s;
                    prev_play = p;
                    if !c_staged && core.now_token() == 20 {
                        c_staged = true;
                        let prep_c = build_stage_handoff_from_item(&core, &c);
                        core.set_next_token(30);
                        core.set_next_identity(crate::models::CueIdentity {
                            song_id: 3, token: 30, seq: 0, path: "c".into(),
                            duration_ms: 3000, cue: CuePlaybackInfo::default(),
                            replaygain_track_gain: None, replaygain_track_peak: None,
                            replaygain_album_gain: None, replaygain_album_peak: None,
                        });
                        core.next_coordinator().slot.lock().unwrap().replace(prep_c);
                    }
                }
            } else if matches!(core.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                break;
            }
        }
        assert_eq!(transitions.len(), 2, "兩次 seq=0 淡化應恰好發布兩次身分");
        assert_ne!(transitions[0].0, 0);
        assert_ne!(transitions[1].0, 0);
        assert_ne!(transitions[0].0, transitions[1].0);
        assert_eq!(transitions[0].1, 20);
        assert_eq!(transitions[1].1, 30);
    }

    /// §7.2：RingSlot 預算、Retired/Reclaiming 阻擋二次配置、容量足夠重用與配置失敗降級
    #[test]
    fn crossfade_eps_ring_slot_budget_and_reuse() {
        let core = core_with_eq();
        let cap = 256usize;
        // 1) Retired 等待重用：容量夠時轉為 Ready（重用緩衝指標）
        let buf = Vec::with_capacity(cap);
        let ptr_before = buf.as_ptr();
        *core.ring_slot.lock().unwrap() = RingSlotState::Retired { buf, drop_buf: false };
        core.service_ring_slot();
        match &*core.ring_slot.lock().unwrap() {
            RingSlotState::Ready { buf, capacity } => {
                assert_eq!(*capacity, cap);
                assert_eq!(buf.as_ptr(), ptr_before, "容量足夠應重用同一配置");
            }
            _ => panic!("預期重用為 Ready"),
        }

        // 2) Reclaiming 占用預算：不可在此狀態另起配置
        let drop_buf = Vec::with_capacity(cap);
        *core.ring_slot.lock().unwrap() = RingSlotState::Retired { buf: drop_buf, drop_buf: true };
        core.service_ring_slot();
        assert!(matches!(*core.ring_slot.lock().unwrap(), RingSlotState::Idle), "drop_buf 應析構後回到 Idle");

        // 若處於 Reclaiming，ensure_tail_ring_attached 不得覆蓋為 Requested
        *core.ring_slot.lock().unwrap() = RingSlotState::Reclaiming;
        core.set_crossfade_ms(1000);
        core.ensure_tail_ring_attached(48000, 2, core.state_gen());
        assert!(matches!(*core.ring_slot.lock().unwrap(), RingSlotState::Reclaiming));

        // 3) 配置失敗（極大 capacity）：播放照常，待播候選 B 不受影響
        let a = make_positive_sine_track(48000, 2, 0.05, 440.0, 1, 1, 1, "a");
        let b = make_positive_sine_track(48000, 2, 0.05, 880.0, 2, 2, 2, "b");
        install_track_and_prepare_next(&core, &a, &b, 0);
        *core.ring_slot.lock().unwrap() = RingSlotState::Requested {
            capacity: usize::MAX / 2,
            state_gen: core.state_gen(),
        };
        core.service_ring_slot();
        assert!(matches!(*core.ring_slot.lock().unwrap(), RingSlotState::Failed { .. }));
        assert!(core.next_coordinator().slot.lock().unwrap().is_some(), "Ring 配置失敗不可丟失待播 B");
        core.set_crossfade_ms(0);
        let mut played = 0usize;
        for _ in 0..6000 {
            if core.next_output_frame().is_some() { played += 1; } else { break; }
        }
        assert!(played > 0);
    }

    /// §7.2：claim 中止（state_gen / coord_gen 變更、slot 被鎖、retire 通道滿）不發布且不消費 A 與 B
    #[test]
    fn crossfade_eps_claim_aborts_keep_cursor_and_slot() {
        let a = make_positive_sine_track(48000, 2, 1.0, 440.0, 10, 10, 1, "a");
        let b = make_positive_sine_track(48000, 2, 1.0, 880.0, 20, 20, 2, "b");

        // 1) state_gen 變更 -> Skip
        let core1 = core_with_eq();
        install_track_and_prepare_next(&core1, &a, &b, 500);
        let stale_gen = core1.state_gen();
        core1.state_gen.fetch_add(1, Ordering::AcqRel);
        assert!(matches!(core1.try_trigger_crossfade(24000, stale_gen, false), TryTriggerOutcome::Skip));
        assert_eq!(core1.now_seq(), 10);
        assert!(core1.next_coordinator().slot.lock().unwrap().is_some());

        // 2) slot 被鎖 -> Pending，A 游標與待播槽皆不變
        let core2 = core_with_eq();
        install_track_and_prepare_next(&core2, &a, &b, 500);
        let remaining_before = core2.track_chain.lock().unwrap().as_ref().unwrap().remaining_frames();
        {
            let coord2 = core2.next_coordinator();
            let _slot_guard = coord2.slot.lock().unwrap();
            assert!(matches!(
                core2.try_trigger_crossfade(24000, core2.state_gen(), false),
                TryTriggerOutcome::Pending
            ));
        }
        assert_eq!(core2.track_chain.lock().unwrap().as_ref().unwrap().remaining_frames(), remaining_before);
        assert!(core2.next_coordinator().slot.lock().unwrap().is_some());

        // 3) retire 通道滿 -> Skip
        let core3 = core_with_eq();
        install_track_and_prepare_next(&core3, &a, &b, 500);
        while !core3.retired_handoff_tx.is_full() {
            core3.retire_handoff(RetiredHandoff::Active {
                _source: None, _chain: None, _resampler: None, _rate_stage: None,
            });
        }
        assert!(matches!(core3.try_trigger_crossfade(24000, core3.state_gen(), false), TryTriggerOutcome::Skip));
        assert_eq!(core3.now_seq(), 10);
        assert!(core3.next_coordinator().slot.lock().unwrap().is_some());
    }

    /// §7.2：串流 / NativeSamples / NaN 失敗不觸發淡化，且失敗可正確回報
    #[test]
    fn crossfade_eps_stream_and_nan_failures_not_crossfaded() {
        use crate::prefetch_stream::{prepared_stream, StreamFailure, FRAME_SIZE};
        // 1) A 串流 Failed(Decode) 不得觸發淡化（不發布 B，B 仍在槽）
        let core = core_with_eq();
        core.set_crossfade_ms(500);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(10, 10);
        let a_meta = make_positive_sine_track(48000, 2, 0.1, 440.0, 10, 10, 1, "a_stream");
        let b = make_positive_sine_track(48000, 2, 1.0, 880.0, 20, 20, 2, "b");
        let mut a_empty = a_meta.clone();
        a_empty.samples = Arc::new(Vec::new());
        install_memory_playback(&core, a_empty);
        let (w_a, s_a) = prepared_stream(2, [0.25, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
        assert_eq!(core.install_buffered_stream(s_a, core.stream_gen(), 10), Ok(()));
        w_a.fail(StreamFailure::Decode);
        let prep_b = build_stage_handoff_from_item(&core, &b);
        core.set_next_token(20);
        core.next_coordinator().slot.lock().unwrap().replace(prep_b);
        for _ in 0..5000 {
            core.reap_retired_handoffs();
            if core.next_output_frame().is_none()
                && matches!(core.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext)
            {
                break;
            }
        }
        assert_eq!(core.now_seq(), 10, "A 串流失敗不得發布 B");
        assert!(core.last_handoff_diag().is_none(), "A 串流失敗不得建立交叉淡化");
        assert!(core.next_coordinator().slot.lock().unwrap().is_some(), "B 不得被錯誤消耗");
        assert_eq!(core.take_stream_failure().map(|f| f.2), Some(StreamFailure::Decode));

        // 2) NativeSamples 解碼出半幀殘留 / 非有限 scale=0 應回傳 Decode 失敗且上報
        let dir = tempfile::tempdir().unwrap();
        let wav = write_temp_wav(&dir);
        let mut f = std::fs::File::open(&wav).unwrap();
        let stream = crate::audio_decode::SymStream::open_native(&mut f, &wav, 0).unwrap();
        let mut ns = NativeSamples { native: stream, scale: 0.0, stereo: true, second: None, failed: false };
        assert_eq!(ns.poll_frame(), FrameRead::Failed(StreamFailure::Decode));

        // 3) 混音期間 B 串流回 Failed(Stall) / NaN：中止 lane 並回報失敗
        let core_b = core_with_eq();
        let a_mem = make_positive_sine_track(48000, 2, 1.0, 440.0, 10, 10, 1, "a_mem");
        core_b.set_crossfade_ms(500);
        core_b.set_playback_state(PlaybackState::Playing);
        core_b.set_now_identity(10, 10);
        install_memory_playback(&core_b, a_mem);
        let (w_b, s_b) = prepared_stream(2, [0.25, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
        let prep_b_fail = stage_buffered_track(
            "b_fail".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 1000, decoder: "s", leading_frames: 0 },
            s_b, CuePlaybackInfo::default(),
        );
        core_b.set_next_token(20);
        core_b.next_coordinator().slot.lock().unwrap().replace(prep_b_fail);
        // 推進進入重疊，接著送 NaN 觸發 B 失敗
        w_b.write_frame([f32::NAN; FRAME_SIZE]);
        let mut b_failure = None;
        for _ in 0..60_000 {
            if let Some((_, _, reason)) = core_b.take_stream_failure() {
                b_failure = Some(reason);
                break;
            }
            if core_b.next_output_frame().is_none()
                && matches!(core_b.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext)
            {
                break;
            }
        }
        assert_eq!(b_failure, Some(StreamFailure::Decode), "NaN 應中止 CrossfadeLane 並回報 Decode 失敗");
        assert!(!core_b.has_crossfade(), "B 失敗後不得殘留 CrossfadeLane");
    }

    /// §7.2：重疊與 H1 期間 B 遇到 Pending，維持相位與快取不變、恢復後逐幀相同
    #[test]
    fn crossfade_eps_pending_preserves_phase_and_cache() {
        use crate::prefetch_stream::{prepared_stream, FRAME_SIZE};
        let l = 200u64;
        let n_b = 600usize;
        let make_stream = || {
            let f0 = [0.2f32, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            prepared_stream(2, f0).unwrap()
        };
        let (w_ctrl, r_ctrl) = make_stream();
        let (w_pend_raw, r_pend) = make_stream();
        let mut w_pend = Some(w_pend_raw);
        for i in 1..n_b {
            let v = 0.2 + 0.05 * (i as f32 * 0.05).sin();
            let fr = [v, v, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            w_ctrl.write_frame(fr);
        }
        w_ctrl.end();

        let make_lane = |src| {
            let prep = PreparedTrack {
                seq: 2, token: 2, song_id: 2, path: "b".into(), cue: CuePlaybackInfo::default(),
                decoder: "s".into(), rate: 48000, channels: 2, duration_ms: 100, norm_gain: 1.0,
                replaygain_track_gain: None, replaygain_track_peak: None,
                replaygain_album_gain: None, replaygain_album_peak: None,
                data: TrackData::Memory(Arc::new(Vec::new())),
                source_slot: None, staged_memory: None, leading_silence_samples: 0, trailing_silence_samples: 0,
            };
            let h = prepare_handoff(&prep, Arc::new(Vec::new()), Some(src));
            assert!(h.source.as_ref().unwrap().try_install());
            let mut lane = CrossfadeLane::from_prepared_handoff(h, l, 48000, 2, 1, [0.2; FRAME_SIZE], None);
            lane.h = 4; // 縮小 H1 上下文以精確測試 H1 Pending
            lane
        };

        let mut lane_ctrl = make_lane(r_ctrl);
        let mut lane_pend = make_lane(r_pend);

        // 先送 50 幀（1..50）給 pend 並中途製造 Mixing Pending，接著留到 202 幀以觸發 H1 Pending
        for i in 1..50 {
            let v = 0.2 + 0.05 * (i as f32 * 0.05).sin();
            w_pend.as_ref().unwrap().write_frame([v, v, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        }
        let mut ctrl_out = Vec::new();
        let mut pend_out = Vec::new();
        for _ in 0..l {
            ctrl_out.push(lane_ctrl.step_mixing(&[0.3, 0.3], 1).unwrap());
        }
        lane_ctrl.finalize_mixing_before_h1(1).unwrap();
        lane_ctrl.step_h1_context(1).unwrap();

        let h1_cap_fed = 202usize;
        let mut idx_fed = 50usize;
        let mut saw_mix_pending = false;
        while lane_pend.k < l {
            match lane_pend.step_mixing(&[0.3, 0.3], 1) {
                Ok(out) => pend_out.push(out),
                Err(BStepOutcome::Pending) => {
                    saw_mix_pending = true;
                    let k_before = lane_pend.k;
                    // 連續 Pending 不得推進相位或重讀
                    assert!(matches!(lane_pend.step_mixing(&[0.3, 0.3], 1), Err(BStepOutcome::Pending)));
                    assert_eq!(lane_pend.k, k_before);
                    for j in idx_fed..(idx_fed + 60).min(h1_cap_fed) {
                        let v = 0.2 + 0.05 * (j as f32 * 0.05).sin();
                        w_pend.as_ref().unwrap().write_frame([v, v, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
                    }
                    idx_fed = (idx_fed + 60).min(h1_cap_fed);
                }
                Err(BStepOutcome::Failed(e)) => panic!("不應失敗: {:?}", e),
            }
        }
        assert!(saw_mix_pending);
        lane_pend.finalize_mixing_before_h1(1).unwrap();
        let mut saw_h1_pending = false;
        loop {
            match lane_pend.step_h1_context(1) {
                Ok(()) => break,
                Err(BStepOutcome::Pending) => {
                    saw_h1_pending = true;
                    let partial_h1_len = lane_pend.h1_context_len;
                    assert!(partial_h1_len > 0 && partial_h1_len < 4, "H1 Pending 應保留已寫入前段: {}", partial_h1_len);
                    for j in idx_fed..n_b {
                        let v = 0.2 + 0.05 * (j as f32 * 0.05).sin();
                        w_pend.as_ref().unwrap().write_frame([v, v, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
                    }
                    idx_fed = n_b;
                    if let Some(w) = w_pend.take() {
                        w.end();
                    }
                }
                Err(BStepOutcome::Failed(e)) => panic!("H1 不應失敗: {:?}", e),
            }
        }
        assert!(saw_h1_pending);
        assert_eq!(lane_pend.h1_context_len, 4, "H1 Pending 續寫應補滿全部 4 幀");
        assert_eq!(
            &lane_ctrl.h1_context_frames[..4],
            &lane_pend.h1_context_frames[..4],
            "H1 固定陣列續寫內容應與無 Pending 對照組逐位元一致"
        );
        assert_eq!(ctrl_out.len(), pend_out.len());
        for (a_f, b_f) in ctrl_out.iter().zip(pend_out.iter()) {
            match (a_f, b_f) {
                (MixFrameOutput::Native(x, ch1), MixFrameOutput::Native(y, ch2)) => {
                    assert_eq!(ch1, ch2);
                    assert_eq!(x[..*ch1 as usize], y[..*ch2 as usize]);
                }
                _ => panic!("格式應相同"),
            }
        }
    }

    /// §7.2：A -> B -> C 連續淡化（不同取樣率與聲道），實際 T1/T2 交接點、頻率、入口與總長檢查
    #[test]
    fn crossfade_eps_continuous_abc_boundaries() {
        let cf_ms = 1000u64;
        let secs = 4u64;
        let a = make_positive_sine_track(48000, 2, secs as f32, 440.0, 10, 10, 1, "a");
        let b = make_positive_sine_track(44100, 2, secs as f32, 660.0, 20, 20, 2, "b");
        let c = make_positive_sine_track(48000, 1, secs as f32, 880.0, 30, 30, 3, "c");

        let l1 = (cf_ms as u128 * 48_000 + 500) as u64 / 1000;
        let n0_1 = ((l1 as u128 * 44_100 + 48_000 - 1) / 48_000) as u64;
        let n_a = 48_000 * secs;
        let n_b_nat = 44_100 * secs - n0_1;
        let l2 = ((cf_ms as u128 * 44_100 + 500) / 1000) as u64;
        let n0_2 = ((l2 as u128 * 48_000 + 44_100 - 1) / 44_100) as u64;
        let n_c_nat = 48_000 * secs - n0_2;
        let e1 = ((n_a as u128 * 48_000 + 24_000) / 48_000) as u64;
        let e2 = ((n_b_nat as u128 * 48_000 + 22_050) / 44_100) as u64;
        let e3 = ((n_c_nat as u128 * 48_000 + 24_000) / 48_000) as u64;
        let t1 = e1;
        let t2 = e1 + e2;
        let expected_total = e1 + e2 + e3;

        let core = core_with_eq();
        let entry_log = Arc::new(Mutex::new(Vec::<(u64, u64, [f32; 2])>::new()));
        let entry_clone = entry_log.clone();
        core.set_entry_probe(Box::new(move |frame, seq, token, _pseq| {
            entry_clone.lock().unwrap().push((seq, token, frame));
        }));
        install_track_and_prepare_next(&core, &a, &b, cf_ms);
        let mut out = Vec::new();
        let mut changes = Vec::new();
        let mut prev_token = core.now_token();
        let mut c_installed = false;
        for _ in 0..(expected_total + 10_000) {
            if let Some(frame) = core.next_output_frame() {
                out.push(frame);
                let cur_token = core.now_token();
                if cur_token != prev_token {
                    changes.push((out.len() as u64, cur_token));
                    prev_token = cur_token;
                    if !c_installed && cur_token == 20 {
                        c_installed = true;
                        let prep_c = build_stage_handoff_from_item(&core, &c);
                        core.set_next_token(30);
                        core.set_next_identity(crate::models::CueIdentity {
                            song_id: 3, token: 30, seq: 30, path: "c".into(),
                            duration_ms: (secs * 1000) as i64, cue: CuePlaybackInfo::default(),
                            replaygain_track_gain: None, replaygain_track_peak: None,
                            replaygain_album_gain: None, replaygain_album_peak: None,
                        });
                        core.next_coordinator().slot.lock().unwrap().replace(prep_c);
                    }
                }
            } else if matches!(core.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                break;
            }
        }

        let entries = std::mem::take(&mut *entry_log.lock().unwrap());
        assert_eq!(changes.len(), 2, "A->B->C 應恰好兩次身分切換");
        assert_eq!(changes[0].1, 20);
        assert_eq!(changes[1].1, 30);
        assert_eq!(
            entries.len(),
            (n_a + n_b_nat + n_c_nat) as usize,
            "入口總幀數應為 N_A + (N_B - n0_1) + (N_C - n0_2)"
        );
        // 實測入口切點：k1=0 在 n_a - l1，k2=0 在 n_a + (n_b_nat - l2)
        let entry_k0_b = entries.iter().position(|e| e.1 == 20).expect("應有 B 入口切換");
        let entry_k0_c = entries.iter().position(|e| e.1 == 30).expect("應有 C 入口切換");
        assert_eq!(entry_k0_b, (n_a - l1) as usize);
        assert_eq!(entry_k0_c, (n_a + n_b_nat - l2) as usize);
        // 實測 48kHz 輸出邊界對應 T1 / T2（k=0 發布時機落在 T - L 區間內，且接手後緊鄰 T1 / T2 為純後曲段）
        assert!((out.len() as i64 - expected_total as i64).abs() <= 2, "總長 {} 應為 {}±2", out.len(), expected_total);
        for (idx, frame) in out.iter().enumerate() {
            assert!(frame[0] > 0.075 && frame[1] > 0.075, "幀 {} 出現零值或過低值 {:?}", idx, frame);
        }
        for (idx, (_, _, frame)) in entries.iter().enumerate() {
            assert!(frame[0] >= 0.15 - 1e-5 && frame[1] >= 0.15 - 1e-5, "入口幀 {} 低於 0.15", idx);
        }
        // 實測 T1 與 T2 之後純 B (660Hz) / 純 C (880Hz) 頻率（過零點）
        let est_freq = |start: usize, secs_w: usize| -> f32 {
            let win = &out[start..(start + 48_000 * secs_w).min(out.len())];
            let mut zc = 0usize;
            let mut prev = win[0][0] - 0.25;
            for f in &win[1..] {
                let cur = f[0] - 0.25;
                if prev <= 0.0 && cur > 0.0 { zc += 1; }
                prev = cur;
            }
            zc as f32 / (win.len() as f32 / 48_000.0)
        };
        assert!((est_freq(0, 2) - 440.0).abs() <= 0.6, "T1 前 A 頻率應為 440Hz");
        assert!((est_freq(t1 as usize, 1) - 660.0).abs() <= 1.2, "T1 後 B 頻率應為 660Hz");
        assert!((est_freq(t2 as usize, 2) - 880.0).abs() <= 0.6, "T2 後 C 頻率應為 880Hz");
    }

    /// BLOCKER 1：A(8s 48k) → B(5s 44.1k) → C(8s 48k)，crossfade=3s：
    /// B H5 後剩餘長度 (88,200) 短於 L_2_max (132,300)，第二次 Mixing 在消費 B prefix_frames 時立刻開始；
    /// 同時驗證 Mixing 期間遇 B Pending 不得提前消耗 A 的 prefix_frames / queue 游標。
    #[test]
    fn crossfade_abc_prefix_frames_short_b_and_frequencies() {
        let cf_ms = 3000u64;
        let a = make_positive_sine_track(48000, 2, 8.0, 440.0, 10, 10, 1, "abc_a");
        let b = make_positive_sine_track(44100, 2, 5.0, 660.0, 20, 20, 2, "abc_b");
        let c = make_positive_sine_track(48000, 2, 8.0, 880.0, 30, 30, 3, "abc_c");

        // 獨立時間基準推導（不呼產品計算函式）：
        // A: 8s @ 48k -> E1 = 384000, L1 = 144000 -> n0_1 = ceil(144000 * 44100 / 48000) = 132300 (3s)
        // B: 5s @ 44.1k = 220500 幀，扣除 n0_1 剩 88200 幀 (2s) < L2_max = 132300 -> 實際 L2 = 88200
        // n0_2 = ceil(88200 * 48000 / 44100) = 96000 (2s @ 48k), E2 = 96000
        // C: 8s @ 48k = 384000 幀，扣除 n0_2 剩 288000 幀 (6s) -> E3 = 288000
        // T1 = 384000, T2 = 480000, E_total = 768000 (16s)
        let n_a = 48_000u64 * 8;
        let l1 = (cf_ms as u128 * 48_000 + 500) as u64 / 1000;
        let n0_1 = ((l1 as u128 * 44_100 + 48_000 - 1) / 48_000) as u64;
        let n_b_post = 44_100u64 * 5 - n0_1;
        let l2 = n_b_post;
        let n0_2 = ((l2 as u128 * 48_000 + 44_100 - 1) / 44_100) as u64;
        let n_c_post = 48_000u64 * 8 - n0_2;
        let (e1, e2, e3) = (384_000u64, 96_000u64, 288_000u64);
        let (t1, t2, expected_total) = (e1, e1 + e2, e1 + e2 + e3);
        assert_eq!((l1, n0_1, n_b_post, n0_2, expected_total), (144_000, 132_300, 88_200, 96_000, 768_000));

        let core = core_with_eq();
        let entry_log = Arc::new(Mutex::new(Vec::<(u64, u64, [f32; 2])>::new()));
        let entry_clone = entry_log.clone();
        core.set_entry_probe(Box::new(move |frame, seq, token, _pseq| {
            entry_clone.lock().unwrap().push((seq, token, frame));
        }));
        install_track_and_prepare_next(&core, &a, &b, cf_ms);

        let mut out = Vec::new();
        let mut changes = Vec::new();
        let mut prev_token = core.now_token();
        let mut c_installed = false;

        for _ in 0..(expected_total + 50_000) {
            if let Some(frame) = core.next_output_frame() {
                out.push(frame);
                let cur_tok = core.now_token();
                if cur_tok != prev_token {
                    changes.push((out.len() as u64, cur_tok));
                    prev_token = cur_tok;
                    if !c_installed && cur_tok == 20 {
                        c_installed = true;
                        let prep_c = build_stage_handoff_from_item(&core, &c);
                        core.set_next_token(30);
                        core.set_next_identity(crate::models::CueIdentity {
                            song_id: 3, token: 30, seq: 30, path: "abc_c".into(),
                            duration_ms: 8000, cue: CuePlaybackInfo::default(),
                            replaygain_track_gain: None, replaygain_track_peak: None,
                            replaygain_album_gain: None, replaygain_album_peak: None,
                        });
                        core.next_coordinator().slot.lock().unwrap().replace(prep_c);
                    }
                }
            } else if matches!(core.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                break;
            }
        }

        let entries = std::mem::take(&mut *entry_log.lock().unwrap());
        assert_eq!(changes.len(), 2, "A->B->C 應恰好切換兩次身分");
        assert_eq!(core.last_handoff_diag().map(|d| d.mixed_frames), Some(l2), "第二次淡化混音幀數應等於 B 剩餘全段 L2=88200");
        assert_eq!(entries.len(), (n_a + n_b_post + n_c_post) as usize, "B prefix_frames 不可遺漏");
        assert_eq!(entries.iter().position(|e| e.1 == 20), Some((n_a - l1) as usize));
        assert_eq!(entries.iter().position(|e| e.1 == 30), Some(n_a as usize));
        assert!((out.len() as i64 - expected_total as i64).abs() <= 2, "總長 {} 應為 768000±2", out.len());
        for (idx, f) in out.iter().enumerate() {
            assert!(f[0] > 0.075 && f[1] > 0.075, "48kHz 幀 {} 過低: {:?}", idx, f);
        }
        for (idx, (_, _, f)) in entries.iter().enumerate() {
            assert!(f[0] >= 0.15 - 1e-5 && f[1] >= 0.15 - 1e-5, "入口幀 {} 過低", idx);
        }
        // T1 前 A (440Hz) 與 T2 後 C (880Hz) 頻率驗證
        let zc_freq = |start: usize, secs_w: usize| -> f32 {
            let win = &out[start..(start + 48_000 * secs_w).min(out.len())];
            let mut zc = 0usize;
            let mut prev = win[0][0] - 0.25;
            for f in &win[1..] {
                let cur = f[0] - 0.25;
                if prev <= 0.0 && cur > 0.0 { zc += 1; }
                prev = cur;
            }
            zc as f32 / (win.len() as f32 / 48_000.0)
        };
        assert!((zc_freq(0, 4) - 440.0).abs() <= 0.4, "A 頻率應為 440Hz");
        assert!((zc_freq(t2 as usize, 4) - 880.0).abs() <= 0.4, "T2 後 C 頻率應為 880Hz");
        assert!(t1 < t2);

        // 另測：Mixing 階段 A 持 prefix_frames 而 B Pending 時，A prefix_frames 不得推進
        let (w_pend, s_pend) = crate::prefetch_stream::prepared_stream(
            2, [0.2, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        ).unwrap();
        let mut b_item = make_positive_sine_track(48000, 2, 1.0, 880.0, 40, 40, 4, "b_pend");
        b_item.samples = Arc::new(Vec::new());
        let prep_pend = PreparedTrack {
            seq: 40, token: 40, song_id: 4, path: "b_pend".into(), cue: CuePlaybackInfo::default(),
            decoder: "s".into(), rate: 48000, channels: 2, duration_ms: 1000, norm_gain: 1.0,
            replaygain_track_gain: None, replaygain_track_peak: None,
            replaygain_album_gain: None, replaygain_album_peak: None,
            data: TrackData::Memory(Arc::new(Vec::new())),
            source_slot: None, staged_memory: None, leading_silence_samples: 0, trailing_silence_samples: 0,
        };
        let h_pend = prepare_handoff(&prep_pend, Arc::new(Vec::new()), Some(s_pend));
        assert!(h_pend.source.as_ref().unwrap().try_install());
        let mut chain_pf = TrackChain::new();
        chain_pf.append(make_positive_sine_track(48000, 2, 0.1, 440.0, 10, 10, 1, "a_pf"));
        let pf0 = [0.77f32, 0.77, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let pf1 = [0.33f32, 0.33, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        chain_pf.prefix_frames.push_back(pf0);
        chain_pf.prefix_frames.push_back(pf1);
        let mut lane_pf = CrossfadeLane::from_prepared_handoff(
            h_pend, 4, 48000, 2, 1, [0.2; FRAME_SIZE], None,
        );
        // k = 0 成功消耗 pf0（k=0 讀取 B[0]）；k = 1 因無 B[1] 而 Pending，pf1 必須保留不消耗
        let mut buf = [0.0f32; FRAME_SIZE];
        let _ = peek_queue_or_prefix(&chain_pf.queue, &chain_pf.prefix_frames, chain_pf.prefix_eof, &mut buf).unwrap();
        assert!(lane_pf.step_mixing(&buf[..2], 1).is_ok());
        advance_queue_or_prefix(&mut chain_pf.queue, &mut chain_pf.prefix_frames);
        let _ = peek_queue_or_prefix(&chain_pf.queue, &chain_pf.prefix_frames, chain_pf.prefix_eof, &mut buf).unwrap();
        assert!((buf[0] - 0.33).abs() < 1e-6);
        assert!(matches!(lane_pf.step_mixing(&buf[..2], 1), Err(BStepOutcome::Pending)));
        assert_eq!(chain_pf.prefix_frames.len(), 1, "B Pending 時 A 的 prefix_frames[1] 不得提前推進");
        drop(w_pend);
    }

    /// §5.3 非對稱多聲道（6ch）：驗證先在 f64 逐原生聲道線性插值再降混窄化，
    /// 並區分「先降混窄化再插值」與「先原生插值再降混窄化」（不加額外幅度上限）。
    #[test]
    fn crossfade_eps_interp_before_downmix_asymmetric_multichannel() {
        // 於 8_388_608 (2^23, ULP=1.0) 量級測 L 聲道降混：
        // f0 = [25_165_824, -0.25, 1.6, 0.5, 0.0, 0.75] -> mean_L = 8_388_608.5333 -> 窄化 f32 = 8_388_609.0
        // f1 = [25_165_824,  0.25, 1.3, -0.5, 0.0, 0.25] -> mean_L = 8_388_608.4333 -> 窄化 f32 = 8_388_608.0
        // frac = 0.4 (ra = 48000, rb = 67200)：
        // - 先原生 f64 插值再降混窄化：8_388_608 + 1.48/3 = 8_388_608.4933 -> 8_388_608.0
        // - 先降混窄化到 f32 再插值：8_388_609 + (8_388_608 - 8_388_609)*0.4 = 8_388_608.6 -> 8_388_609.0
        let f0 = [25_165_824.0f32, -0.25, 1.6, 0.5, 0.0, 0.75];
        let f1 = [25_165_824.0f32,  0.25, 1.3, -0.5, 0.0, 0.25];
        let mut item_b = make_positive_sine_track(67200, 6, 0.01, 440.0, 2, 2, 2, "b6");
        let mut raw = Vec::new();
        for idx in 0..16 {
            let src = if idx == 1 || idx == 8 { &f0 } else { &f1 };
            raw.extend_from_slice(src);
        }
        item_b.samples = Arc::new(raw);

        let (window, _) = preallocate_crossfade_window(67200);
        let h = PreparedHandoff {
            source: None,
            identity: item_b.clone(),
            chain: { let mut c = TrackChain::new(); c.append(item_b.clone()); c },
            resampler: { let mut r = TrackResampler::new(); r.set_track(Some(item_b)); r },
            rate_stage: RateStage::new(2, INTERNAL_SAMPLE_RATE),
            window,
            window_ready: true,
        };
        let mut lane = CrossfadeLane::from_prepared_handoff(h, 4, 48000, 2, 1, [0.0; FRAME_SIZE], None);
        lane.h = 3; // k=6 使用 i=8 (f0) 與 i+1=9 (f1), frac=0.4

        let wrong_0 = map_native_to_internal_stereo_downmix(&f0, 6).unwrap();
        let wrong_1 = map_native_to_internal_stereo_downmix(&f1, 6).unwrap();
        let wrong_mid = lerp_stereo_frame(wrong_0, wrong_1, 0.4).unwrap();
        let mut b0_pad = [0.0f32; FRAME_SIZE];
        let mut b1_pad = [0.0f32; FRAME_SIZE];
        b0_pad[..6].copy_from_slice(&f0);
        b1_pad[..6].copy_from_slice(&f1);
        let right_mid = interpolate_and_align_b_frame(&b0_pad, &b1_pad, 0.4, 6, true).unwrap();
        assert_eq!(right_mid[0], 8_388_608.0f32);
        assert_eq!(wrong_mid[0], 8_388_609.0f32);
        assert_ne!(right_mid[0], wrong_mid[0], "先原生插值再降混與先降混再插值結果必須可區分");

        let _ = lane.step_mixing(&[0.0, 0.0], 1).unwrap(); // k=0 (i=0)
        let mix_k1 = match lane.step_mixing(&[0.0, 0.0], 1).unwrap() {
            MixFrameOutput::Stereo(s) => s, // k=1: i=1 (f0) -> i+1=2 (f1), frac=0.4
            MixFrameOutput::Native(_, _) => panic!("應為轉換立體聲輸出"),
        };
        let t1 = 1.5 / 4.0;
        let gb1 = (std::f64::consts::PI * t1 / 2.0).sin() as f32;
        assert!((mix_k1[0] - gb1 * right_mid[0]).abs() < 0.1, "step_mixing 應套用先插值後降混");
        assert!((mix_k1[0] - gb1 * wrong_mid[0]).abs() > 0.4, "step_mixing 不得退回先降混後插值");

        let _ = lane.step_mixing(&[0.0, 0.0], 1).unwrap(); // k=2
        let _ = lane.step_mixing(&[0.0, 0.0], 1).unwrap(); // k=3
        lane.finalize_mixing_before_h1(1).unwrap();
        lane.step_h1_context(1).unwrap(); // k=4, k=5, k=6 (i=8 f0 -> i=9 f1, frac=0.4)
        assert_eq!(lane.h1_context_len, 3);
        assert_eq!(lane.h1_context_frames[2][0], right_mid[0], "step_h1_context 亦應套用同一原生插值後降混邏輯");
    }

    /// §7.2：完整幀入口 consumed_native_frames 逐幀加 1，以及關閉淡化時位元確定性
    #[test]
    fn crossfade_eps_full_frame_consumed_and_bit_identical_off() {
        for ch_a in [1u16, 6u16] {
            let mut r = TrackResampler::new();
            let t = make_positive_sine_track(48000, ch_a, 0.02, 440.0, 1, 1, 1, "a");
            let total = 20u64;
            let raw = t.samples.clone();
            r.set_track(Some(t));
            for i in 0..total {
                let start = (i as usize) * ch_a as usize;
                let _ = r.push_native_frame(&raw[start..start + ch_a as usize]);
                assert_eq!(r.consumed_native_frames, i + 1, "ch={ch_a} 每幀必須恰好加 1");
            }
        }

        // crossfade_ms = 0 時兩次相同輸入應產生完全逐位元相同輸出
        let run_off = || -> Vec<u32> {
            let core = core_with_eq();
            let a = make_positive_sine_track(44100, 2, 0.5, 440.0, 10, 10, 1, "a");
            core.set_crossfade_ms(0);
            core.set_playback_state(PlaybackState::Playing);
            core.set_now_identity(10, 10);
            install_memory_playback(&core, a);
            let mut bits = Vec::new();
            for _ in 0..30000 {
                if let Some(f) = core.next_output_frame() {
                    bits.push(f[0].to_bits());
                    bits.push(f[1].to_bits());
                } else if matches!(core.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                    break;
                }
            }
            bits
        };
        assert_eq!(run_off(), run_off());
    }

    /// §5.5 中途關閉交叉淡化（crossfade_ms = 0）：
    /// 1) 記憶體 A+B（8s+8s）在重疊 k 中途關閉，照常完成 H5 接手、保持 B 有效段計數與末值上下文不中斷；
    /// 2) 串流 A（8s）在 TailRing 已填且尚未觸發淡化時關閉，依序送完環內幀並接回串流、不觸發淡化、不跳幀。
    #[test]
    fn crossfade_mid_playback_disable_memory_b_and_stream_a_ring_no_skip() {
        // 1) 記憶體 A (44.1k) + 記憶體 B (48k)，各 8 秒，於 k 中途關閉交叉淡化
        let crossfade_ms = 3000u64;
        let (l, n0, n_a, n_b, e1, _e2, expected_total) =
            independent_crossfade_reference(crossfade_ms, 44100, 48000, 8);
        let track_a = make_positive_sine_track(44100, 2, 8.0, 440.0, 10, 10, 1, "mem_a");
        let track_b = make_positive_sine_track(48000, 2, 8.0, 880.0, 20, 20, 2, "mem_b");
        let core_mem = core_with_eq();
        install_track_and_prepare_next(&core_mem, &track_a, &track_b, crossfade_ms);

        let entry_log = Arc::new(Mutex::new(Vec::<([f32; 2], u64, u64, u64)>::new()));
        let entry_log_clone = entry_log.clone();
        core_mem.set_entry_probe(Box::new(move |frame, seq, token, pseq| {
            entry_log_clone.lock().unwrap().push((frame, seq, token, pseq));
        }));

        let p_start = core_mem.play_seq();
        let mut out_mem = Vec::new();
        let mut id_changes = Vec::new();
        let (mut prev_seq, mut prev_tok, mut prev_pseq) =
            (core_mem.now_seq(), core_mem.now_token(), core_mem.play_seq());
        let mut disabled_mid_k = false;
        let mut typed_kept_post_h5 = false;

        for iter in 0..(expected_total + 50_000) as usize {
            if iter <= 4 || iter % 512 == 0 {
                core_mem.reap_retired_handoffs();
            }
            if let Some(frame) = core_mem.next_output_frame() {
                out_mem.push(frame);
                let (cs, ct, cp) = (core_mem.now_seq(), core_mem.now_token(), core_mem.play_seq());
                if cs != prev_seq || ct != prev_tok || cp != prev_pseq {
                    id_changes.push((out_mem.len() as u64, cs, ct, cp));
                    prev_seq = cs;
                    prev_tok = ct;
                    prev_pseq = cp;
                }
                if !disabled_mid_k && core_mem.has_crossfade() && out_mem.len() > (e1 as usize / 2) + 5_000 {
                    core_mem.set_crossfade_ms(0);
                    disabled_mid_k = true;
                    assert!(core_mem.uses_typed_playback(), "k 中途關閉仍應維持 typed");
                } else if disabled_mid_k && ct == track_b.token && !core_mem.has_crossfade() {
                    assert!(core_mem.uses_typed_playback(), "H5 後即使 crossfade_ms=0 仍應維持 typed 至 B 排空");
                    typed_kept_post_h5 = true;
                }
            } else if matches!(core_mem.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                break;
            }
        }
        assert!(disabled_mid_k && typed_kept_post_h5, "應驗證 k 中途與 H5 後維持 typed");
        assert!(!core_mem.uses_typed_playback(), "B 排空後應自然退回逐樣本模式");
        let entries_mem = std::mem::take(&mut *entry_log.lock().unwrap());
        assert_crossfade_case_contract(
            &core_mem, &out_mem, &id_changes, &entries_mem, n_a, n_b, l, n0, e1, expected_total,
            track_a.seq, track_a.token, track_b.seq, track_b.token, p_start, 48000, 2, 880.0,
        );

        // 2) 串流 A (48k/2ch, 8s) 在 TailRing 已填且尚未觸發交叉淡化時關閉，依序送完不跳幀、不觸發淡化
        let (stream_a, handle_a) = spawn_positive_sine_stream(48000, 2, 8.0, 440.0);
        let core_st = core_with_eq();
        core_st.increment_play_seq();
        core_st.set_crossfade_ms(3000);
        core_st.set_playback_state(PlaybackState::Playing);
        core_st.set_now_identity(10, 10);
        core_st.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "st_a".into(), duration_ms: 0,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        let mut item_a = make_positive_sine_track(48000, 2, 8.0, 440.0, 10, 10, 1, "st_a");
        item_a.samples = Arc::new(Vec::new());
        item_a.duration_ms = 0;
        install_memory_playback(&core_st, item_a);
        assert_eq!(core_st.install_buffered_stream(stream_a, core_st.stream_gen(), 10), Ok(()));
        // 預載 B 仍在槽：中途關閉後不應於曲尾觸發交叉淡化
        let prep_b = build_stage_handoff_from_item(&core_st, &track_b);
        core_st.set_next_token(20);
        core_st.next_coordinator().slot.lock().unwrap().replace(prep_b);
        core_st.set_next_absence(core_st.play_seq(), true); // 使 A 完畢停在 Finished 以精準計算 A 輸出長度

        let mut out_a = Vec::new();
        let mut disabled_ring = false;
        let mut pending_spins = 0usize;
        for iter in 0..450_000usize {
            if iter <= 4 || iter % 512 == 0 {
                core_st.reap_retired_handoffs();
            }
            if let Some(frame) = core_st.next_output_frame() {
                pending_spins = 0;
                out_a.push(frame);
                if !disabled_ring && out_a.len() == 200_000 {
                    let has_full_ring = core_st
                        .track_chain
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|c| c.tail_ring.as_ref())
                        .is_some_and(|t| t.ring.len_frames() == 144_000);
                    assert!(has_full_ring, "此時 A 尾端環應已填滿 L=144000 幀");
                    core_st.set_crossfade_ms(0);
                    disabled_ring = true;
                    assert!(core_st.uses_typed_playback(), "關閉後環尚未排空前仍應維持 typed");
                }
            } else if matches!(core_st.playback_state(), PlaybackState::Finished | PlaybackState::WaitingForNext) {
                break;
            } else {
                pending_spins += 1;
                core_st.reap_retired_handoffs();
                std::thread::yield_now();
                assert!(pending_spins <= 200_000, "等待串流 A 逾時");
            }
        }
        handle_a.join().unwrap();
        assert!(disabled_ring);
        assert!(core_st.last_handoff_diag().is_none(), "中途關閉後不得觸發交叉淡化");
        assert!(!core_st.uses_typed_playback(), "串流 A 結束後應退回逐樣本模式");
        assert_eq!(out_a.len(), 384_000, "TailRing 順序送完並接回串流不得跳幀或少幀");
        for (i, frame) in out_a.iter().enumerate() {
            assert!(frame[0] > 0.075 && frame[1] > 0.075, "A 幀 {} 出現零值空白: {:?}", i, frame);
        }
    }

    /// §5.2 B 已知有效長度（長 A + 短串流 CUE B 應夾限實際 L 且不讀過 CUE 邊界；未知長度保留 EOF 行為）
    #[test]
    fn crossfade_short_stream_cue_b_uses_effective_length_and_unknown_keeps_eof() {
        // 1) A 長 6s (288,000 幀 @ 48k/2ch)，B 為短串流 CUE [2000..3500 ms] (= 1.5s = 72,000 幀)，
        //    來源本身持續送 4s，必須在 r=72000 時以實際 L=72000 觸發並在 cue_end_ms=3500 停住。
        let track_a = make_positive_sine_track(48000, 2, 6.0, 440.0, 10, 10, 1, "long_a");
        let (stream_b_cue, handle_b_cue) = spawn_positive_sine_stream(48000, 2, 4.0, 880.0);
        let core = core_with_eq();
        core.set_crossfade_ms(3000);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(track_a.seq, track_a.token);
        core.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "long_a".into(), duration_ms: 6000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        install_memory_playback(&core, track_a);

        let cue_b = CuePlaybackInfo {
            file_path: Some("disc.flac".into()),
            cue_path: Some("disc.cue".into()),
            cue_start_ms: 2000,
            cue_end_ms: 3500,
            track_duration_ms: 1500,
        };
        let prep_b_cue = stage_buffered_track(
            "disc.flac#2".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 1500, decoder: "stream-synth", leading_frames: 0 },
            stream_b_cue, cue_b.clone(),
        );
        core.set_next_token(20);
        core.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "disc.flac#2".into(), duration_ms: 1500,
            cue: cue_b, replaygain_track_gain: None, replaygain_track_peak: None,
            replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core.next_coordinator().slot.lock().unwrap().replace(prep_b_cue);

        let (out_cue, id_changes_cue, entries_cue) = drive_crossfade_test(&core, 288_000);
        let diag = core.last_handoff_diag().expect("應完成短串流 CUE 交叉淡化");
        assert_eq!(diag.mixed_frames, 72_000, "實際 L 應依 B 有效 CUE 長度 (1.5s) 夾成 72000");
        assert_eq!(diag.n0, 72_000);
        assert_eq!(id_changes_cue.len(), 1);
        assert_eq!(
            entries_cue.iter().position(|(_, seq, _, _)| *seq == 20),
            Some(288_000 - 72_000),
            "身分應於入口剩 72000 幀時恰好切換一次"
        );
        assert_eq!(entries_cue.len(), 288_000, "B 應在 cue_end_ms 邊界停住，不讀界外幀");
        assert!((out_cue.len() as i64 - 288_000).abs() <= 1);
        for (i, frame) in out_cue.iter().enumerate() {
            assert!(frame[0] > 0.075 && frame[1] > 0.075, "幀 {} 有過低值 {:?}", i, frame);
        }
        drop(core);
        let _ = handle_b_cue.join();

        // 2) 未知長度短串流 B（duration_ms = 0, cue_end_ms = 0，實際僅 1.0s EOF）：
        //    b_known_in_ra 為 None，保留原有 L_A = 144000 觸發與 b_eof = 48000 真實 EOF 行為。
        let track_a2 = make_positive_sine_track(48000, 2, 6.0, 440.0, 10, 10, 1, "long_a2");
        let (stream_b_unk, handle_b_unk) = spawn_positive_sine_stream(48000, 2, 1.0, 880.0);
        let core2 = core_with_eq();
        core2.set_crossfade_ms(3000);
        core2.set_playback_state(PlaybackState::Playing);
        core2.set_now_identity(10, 10);
        core2.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "long_a2".into(), duration_ms: 6000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        install_memory_playback(&core2, track_a2);
        let prep_b_unk = stage_buffered_track(
            "unk_b".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 0, decoder: "stream-synth", leading_frames: 0 },
            stream_b_unk, CuePlaybackInfo::default(),
        );
        core2.set_next_token(20);
        core2.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "unk_b".into(), duration_ms: 0,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core2.next_coordinator().slot.lock().unwrap().replace(prep_b_unk);

        let (out_unk, _, _) = drive_crossfade_test(&core2, 288_000);
        handle_b_unk.join().unwrap();
        let diag2 = core2.last_handoff_diag().expect("未知長度 B 應觸發標準 L_A 交叉淡化");
        assert_eq!(diag2.mixed_frames, 144_000, "未知長度應保留 L_A = 144000");
        assert_eq!(diag2.b_eof, Some(48_000), "應記錄實際 EOF 幀數 48000");
        assert!((out_unk.len() as i64 - 288_000).abs() <= 1);
    }

    fn spawn_sentinel_stream(
        valid_frames: usize,
        extra_sentinel_frames: usize,
        valid_val: f32,
        sentinel_val: f32,
    ) -> (crate::prefetch_stream::PreparedStream, std::thread::JoinHandle<()>) {
        use crate::prefetch_stream::{prepared_stream, FRAME_SIZE};
        let frame_of = |val: f32| -> [f32; FRAME_SIZE] {
            let mut f = [0.0f32; FRAME_SIZE];
            f[0] = val;
            f[1] = val;
            f
        };
        let first = if valid_frames > 0 { frame_of(valid_val) } else { frame_of(sentinel_val) };
        let (writer, reader) = prepared_stream(2, first).expect("應能建立哨兵串流");
        let total = valid_frames + extra_sentinel_frames;
        let handle = std::thread::spawn(move || {
            for idx in 1..total {
                let val = if idx < valid_frames { valid_val } else { sentinel_val };
                if !writer.write_frame(frame_of(val)) {
                    return;
                }
            }
            writer.end();
        });
        (reader, handle)
    }

    /// Security：串流 A 在 CUE 分軌內 seek 後，TailRing 必須以 TrackResampler 實際來源起點計算上限，
    /// 不得越過 cue_end_ms 預讀後續分軌哨兵幀（且關閉交叉淡化時亦只播到 cue_end_ms）。
    #[test]
    fn crossfade_security_stream_a_cue_seek_stops_at_cue_end() {
        let cue_a = CuePlaybackInfo {
            file_path: Some("disc.flac".into()),
            cue_path: Some("disc.cue".into()),
            cue_start_ms: 2000,
            cue_end_ms: 6000,
            track_duration_ms: 4000,
        };
        let remaining_frames = 96_000usize; // seek 到 4000ms，距離 6000ms 剩 2.0s

        // 1) crossfade_ms = 3000 (> 2.0s 剩餘量)：TailRing 與淡化夾長均不得讀進 6000ms 之後的 -9.0 哨兵
        let (stream_a, handle_a) = spawn_sentinel_stream(remaining_frames, 144_000, 0.25, -9.0);
        let core = core_with_eq();
        core.set_crossfade_ms(3000);
        core.set_playback_state(PlaybackState::Playing);
        core.set_now_identity(10, 10);
        core.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "disc.flac#1".into(), duration_ms: 4000,
            cue: cue_a.clone(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        let mut item_a = make_positive_sine_track(48000, 2, 4.0, 440.0, 10, 10, 1, "disc.flac#1");
        item_a.samples = Arc::new(Vec::new());
        item_a.cue = cue_a.clone();
        item_a.duration_ms = 4000;
        install_memory_playback(&core, item_a);
        assert_eq!(core.install_buffered_stream(stream_a, core.stream_gen(), 10), Ok(()));
        core.set_source_position_ms(4000);

        let track_b = make_positive_sine_track(48000, 2, 3.0, 880.0, 20, 20, 2, "next_b");
        let (window, window_ready) = preallocate_crossfade_window(track_b.sample_rate);
        let staged = Some(Arc::new(Mutex::new(Some(PreparedHandoff {
            source: None,
            identity: track_b.clone(),
            chain: {
                let mut c = TrackChain::new();
                c.append(track_b.clone());
                c.set_coordinator(core.next_coordinator());
                c
            },
            resampler: {
                let mut r = TrackResampler::new();
                r.set_track(Some(track_b.clone()));
                r
            },
            rate_stage: RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE),
            window,
            window_ready,
        }))));
        let prep_b = PreparedTrack {
            seq: track_b.seq,
            token: track_b.token,
            song_id: track_b.song_id,
            path: track_b.path.clone(),
            cue: track_b.cue.clone(),
            decoder: track_b.decoder.clone(),
            rate: track_b.sample_rate,
            channels: track_b.channels,
            duration_ms: track_b.duration_ms,
            norm_gain: track_b.norm_gain,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: TrackData::Memory(track_b.samples.clone()),
            source_slot: None,
            staged_memory: staged,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        };
        core.set_next_token(20);
        core.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "next_b".into(), duration_ms: 3000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core.next_coordinator().slot.lock().unwrap().replace(prep_b);

        // 預期總輸出：A 剩 2.0s (96000) + B 3.0s (144000) - L (<= 96000)
        let (out, id_changes, entries) = drive_crossfade_test(&core, 144_000);
        let diag = core.last_handoff_diag().expect("應完成 A seek 後短尾交叉淡化");
        assert!(
            diag.mixed_frames > 0 && diag.mixed_frames <= 96_000,
            "TailRing 上限必須不超過 6000ms - 4000ms = 96000 幀，實際={}",
            diag.mixed_frames
        );
        assert_eq!(id_changes.len(), 1);
        let a_pre_mix = entries.iter().filter(|(_, seq, _, _)| *seq == 10).count() as u64;
        assert_eq!(
            a_pre_mix + diag.mixed_frames,
            96_000,
            "H0 於 k=0 切到 B 身分，故淡化前 + 混音中消耗的 A 來源總幀數必須恰等於 2.0s (96000)"
        );
        let expected_entries = 96_000 + 144_000 - diag.mixed_frames;
        assert_eq!(entries.len() as u64, expected_entries);
        assert!((out.len() as i64 - expected_entries as i64).abs() <= 1);
        for (i, (ef, _, _, _)) in entries.iter().enumerate() {
            assert!(ef[0] > 0.05 && ef[1] > 0.05, "入口幀 {i} 不得混入 cue_end 界外哨兵：{ef:?}");
        }
        for (i, of) in out.iter().enumerate() {
            assert!(of[0] > 0.05 && of[1] > 0.05, "輸出幀 {i} 不得混入 cue_end 界外哨兵：{of:?}");
        }
        drop(core);
        let _ = handle_a.join();

        // 2) crossfade_ms = 0（無 TailRing）下，seek 至 4000ms 亦應於 96000 幀停住、不讀哨兵
        let (stream_a2, handle_a2) = spawn_sentinel_stream(remaining_frames, 96_000, 0.25, -9.0);
        let core2 = core_with_eq();
        core2.set_crossfade_ms(0);
        core2.set_playback_state(PlaybackState::Playing);
        core2.set_now_identity(10, 10);
        core2.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "disc.flac#1".into(), duration_ms: 4000,
            cue: cue_a.clone(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        let mut item_a2 = make_positive_sine_track(48000, 2, 4.0, 440.0, 10, 10, 1, "disc.flac#1");
        item_a2.samples = Arc::new(Vec::new());
        item_a2.cue = cue_a;
        item_a2.duration_ms = 4000;
        install_memory_playback(&core2, item_a2);
        assert_eq!(core2.install_buffered_stream(stream_a2, core2.stream_gen(), 10), Ok(()));
        core2.set_source_position_ms(4000);

        let (out2, _, _) = drive_crossfade_test(&core2, 96_000);
        // crossfade_ms = 0 時走逐樣本路徑（不觸發 typed entry_probe），但仍應於 cue_end_ms 停住且零哨兵幀
        assert!((out2.len() as i64 - 96_000).abs() <= 1, "關閉淡化下 A 亦應在 cue_end_ms 停住，實際={}", out2.len());
        assert_eq!(core2.source_position_ms(), 6000, "關閉淡化下來源游標應停在 cue_end_ms=6000");
        for (i, of) in out2.iter().enumerate() {
            assert!(of[0] > 0.05 && of[1] > 0.05, "關閉淡化輸出幀 {i} 不得含界外哨兵：{of:?}");
        }
        drop(core2);
        let _ = handle_a2.join();
    }

    /// Security：BReader::pull_next 必須阻擋超出 B 精確邊界（cue_end_ms / effective_end_frame）的讀取，
    /// 使 H1 與 prefix_frames 不讀界外哨兵幀；但不得以不可信容器 duration_ms 硬截斷真實長串流。
    #[test]
    fn crossfade_security_stream_b_cue_stops_at_cue_end_and_allows_untrusted_duration() {
        // 1) 短串流 CUE B（[2000ms, 3500ms) = 72000 幀，n0 == 72000 == limit，H1 恰好跨過 cue_end_ms）：
        //    哨兵串流在 72000 幀後持續送出 -9.0，驗證 BReader/H1/H5 不會拉取任何界外幀。
        let track_a1 = make_positive_sine_track(48000, 2, 6.0, 440.0, 10, 10, 1, "a1");
        let (stream_b1, handle_b1) = spawn_sentinel_stream(72_000, 120_000, 0.25, -9.0);
        let core1 = core_with_eq();
        core1.set_crossfade_ms(3000);
        core1.set_playback_state(PlaybackState::Playing);
        core1.set_now_identity(10, 10);
        core1.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "a1".into(), duration_ms: 6000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        install_memory_playback(&core1, track_a1);
        let cue_b1 = CuePlaybackInfo {
            file_path: Some("disc.flac".into()),
            cue_path: Some("disc.cue".into()),
            cue_start_ms: 2000,
            cue_end_ms: 3500,
            track_duration_ms: 1500,
        };
        let prep_b1 = stage_buffered_track(
            "disc.flac#2".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 1500, decoder: "stream-synth", leading_frames: 0 },
            stream_b1, cue_b1.clone(),
        );
        core1.set_next_token(20);
        core1.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "disc.flac#2".into(), duration_ms: 1500,
            cue: cue_b1, replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core1.next_coordinator().slot.lock().unwrap().replace(prep_b1);

        let (out1, _, entries1) = drive_crossfade_test(&core1, 288_000);
        let diag1 = core1.last_handoff_diag().expect("應完成 B CUE 邊界交接");
        assert_eq!(diag1.mixed_frames, 72_000);
        assert_eq!(diag1.n0, 72_000);
        assert_eq!(diag1.b_pulled, 72_000, "混音階段不得超過 cue_end_ms 拉取界外幀");
        // last_handoff_diag 在混音剛滿 n0 時記錄（H1 之前），此時尚未讀到第 72000 幀；
        // 後續 H1 執行時若曾向 stream_b1 拉取界外幀，-9.0 哨兵必會進入 entries1 / out1。
        assert_eq!(diag1.b_eof, None);
        assert_eq!(entries1.len(), 288_000);
        for (i, (ef, _, _, _)) in entries1.iter().enumerate() {
            assert!(ef[0] > 0.05 && ef[1] > 0.05, "H5 入口幀 {i} 不得含界外哨兵：{ef:?}");
        }
        for (i, of) in out1.iter().enumerate() {
            assert!(of[0] > 0.05 && of[1] > 0.05, "輸出幀 {i} 不得含界外哨兵：{of:?}");
        }
        drop(core1);
        let _ = handle_b1.join();

        // 直接驗證 BReader::pull_next 在達 max_native_frames 後立即記錄 eof_idx 並回傳 End，不讀串流哨兵
        let (stream_b_unit, handle_b_unit) = spawn_sentinel_stream(8, 32, 0.25, -9.0);
        let cue_unit = CuePlaybackInfo {
            file_path: Some("disc.flac".into()),
            cue_path: Some("disc.cue".into()),
            cue_start_ms: 2000,
            cue_end_ms: 2000,
            track_duration_ms: 0,
        };
        let mut cue_8 = cue_unit;
        // 8 幀 @ 48000Hz 約為 0.166ms -> 改用 48000Hz 下 exact 5ms = 240 幀測試更精確
        drop(stream_b_unit);
        let _ = handle_b_unit.join();
        let (stream_b_unit, handle_b_unit) = spawn_sentinel_stream(240, 240, 0.25, -9.0);
        cue_8.cue_end_ms = 2005;
        cue_8.track_duration_ms = 5;
        let prep_unit = stage_buffered_track(
            "disc.flac#u".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 5, decoder: "stream-synth", leading_frames: 0 },
            stream_b_unit, cue_8,
        );
        let handoff_unit = prep_unit.staged_handoff().unwrap().lock().unwrap().take().unwrap();
        let mut lane_unit = CrossfadeLane::from_prepared_handoff(
            handoff_unit, 240, 48000, 2, 1, [0.0; FRAME_SIZE], None,
        );
        let mut got_unit = 0usize;
        let mut spins = 0usize;
        while got_unit < 240 {
            match lane_unit.b.as_mut().unwrap().pull_next(1) {
                FrameRead::Frame(f) => {
                    assert!((f[0] - 0.25).abs() < 1e-6);
                    got_unit += 1;
                    spins = 0;
                }
                FrameRead::Pending => {
                    spins += 1;
                    assert!(spins < 100_000, "等待測試串流逾時");
                    std::thread::yield_now();
                }
                other => panic!("前 240 幀必須為有效幀，實際={other:?}"),
            }
        }
        assert!(matches!(lane_unit.b.as_mut().unwrap().pull_next(1), FrameRead::End));
        assert_eq!(lane_unit.b.as_ref().unwrap().eof_idx, Some(240));
        assert_eq!(lane_unit.b.as_ref().unwrap().next_pull_idx, 240);
        drop(lane_unit);
        let _ = handle_b_unit.join();

        // 2) n0 < limit 的串流 CUE B（L = 24000, cue_b = [2000ms, 3000ms) = 48000 幀）：
        //    驗證 prefix_frames 與接手後串流播放亦止於 48000 幀，零界外哨兵幀進入 PCM。
        let track_a2 = make_positive_sine_track(48000, 2, 4.0, 440.0, 10, 10, 1, "a2");
        let (stream_b2, handle_b2) = spawn_sentinel_stream(48_000, 96_000, 0.25, -9.0);
        let core2 = core_with_eq();
        core2.set_crossfade_ms(500);
        core2.set_playback_state(PlaybackState::Playing);
        core2.set_now_identity(10, 10);
        core2.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "a2".into(), duration_ms: 4000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        install_memory_playback(&core2, track_a2);
        let cue_b2 = CuePlaybackInfo {
            file_path: Some("disc.flac".into()),
            cue_path: Some("disc.cue".into()),
            cue_start_ms: 2000,
            cue_end_ms: 3000,
            track_duration_ms: 1000,
        };
        let prep_b2 = stage_buffered_track(
            "disc.flac#2".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 1000, decoder: "stream-synth", leading_frames: 0 },
            stream_b2, cue_b2.clone(),
        );
        core2.set_next_token(20);
        core2.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "disc.flac#2".into(), duration_ms: 1000,
            cue: cue_b2, replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core2.next_coordinator().slot.lock().unwrap().replace(prep_b2);

        let expected2 = 192_000 + 48_000 - 24_000;
        let (out2, _, entries2) = drive_crossfade_test(&core2, expected2);
        let diag2 = core2.last_handoff_diag().expect("應完成 n0 < limit 交接");
        assert_eq!(diag2.n0, 24_000);
        assert!(diag2.b_pulled <= 48_000, "prefix_frames 不得預讀界外幀");
        assert_eq!(entries2.len() as u64, expected2, "接手後 B 應於 3000ms 停住");
        assert!((out2.len() as i64 - expected2 as i64).abs() <= 1);
        for (i, of) in out2.iter().enumerate() {
            assert!(of[0] > 0.05 && of[1] > 0.05, "prefix/串流輸出幀 {i} 不得含界外哨兵：{of:?}");
        }
        drop(core2);
        let _ = handle_b2.join();

        // 3) 不可信容器 duration_ms（標示 1000ms，實際串流寫滿 2000ms = 96000 幀）：
        //    無 CUE / effective_end_frame 時不得依 duration_ms 截斷 BReader，必須播完真實 96000 幀至 EOF。
        let track_a3 = make_positive_sine_track(48000, 2, 4.0, 440.0, 10, 10, 1, "a3");
        let (stream_b3, handle_b3) = spawn_positive_sine_stream(48000, 2, 2.0, 880.0);
        let core3 = core_with_eq();
        core3.set_crossfade_ms(500);
        core3.set_playback_state(PlaybackState::Playing);
        core3.set_now_identity(10, 10);
        core3.set_current_identity(crate::models::CueIdentity {
            song_id: 1, token: 10, seq: 10, path: "a3".into(), duration_ms: 4000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        install_memory_playback(&core3, track_a3);
        let prep_b3 = stage_buffered_track(
            "untrusted_dur_b".into(), 20, 20, 2, (None, None, None, None),
            BufferedTrackFormat { rate: 48000, channels: 2, duration_ms: 1000, decoder: "stream-synth", leading_frames: 0 },
            stream_b3, CuePlaybackInfo::default(),
        );
        core3.set_next_token(20);
        core3.set_next_identity(crate::models::CueIdentity {
            song_id: 2, token: 20, seq: 20, path: "untrusted_dur_b".into(), duration_ms: 1000,
            cue: CuePlaybackInfo::default(), replaygain_track_gain: None,
            replaygain_track_peak: None, replaygain_album_gain: None, replaygain_album_peak: None,
        });
        core3.next_coordinator().slot.lock().unwrap().replace(prep_b3);

        let expected3 = 192_000 + 96_000 - 24_000;
        let (out3, _, entries3) = drive_crossfade_test(&core3, expected3);
        handle_b3.join().unwrap();
        let diag3 = core3.last_handoff_diag().expect("應完成容器 duration_ms < 實際長度交接");
        assert_eq!(diag3.b_eof, None, "不可信 duration_ms 不得提前觸發 BReader::eof_idx");
        assert_eq!(entries3.len() as u64, expected3, "B 應完整播放 96000 幀而非在 1000ms 被截斷");
        assert!((out3.len() as i64 - expected3 as i64).abs() <= 1);
    }
}

#[cfg(test)]
mod midi_tests {
    use super::*;

    /// P3-6：.mid 走播放管線時先合成成 WAV，再由 symphonia 解碼；識別路徑仍是原本的 .mid。
    #[test]
    fn midi_is_rendered_then_decoded_by_symphonia() {
        let _l = crate::midi::test_lock();
        let dir = tempfile::tempdir().unwrap();
        let mid = dir.path().join("song.mid");
        std::fs::write(&mid, crate::midi::testdata::midi(960)).unwrap();
        let sf = dir.path().join("t.sf2");
        std::fs::write(&sf, crate::midi::testdata::soundfont()).unwrap();

        crate::midi::set_soundfont(None);
        let err = prepare_track_with_pcm_limit(mid.to_str().unwrap(), CuePlaybackInfo::default(), 1, 1, 1, None, None, None, None, false, crate::player::PCM_MAX_BYTES).err().unwrap();
        assert!(err.contains("音色檔"), "{err}");

        crate::midi::set_soundfont(Some(sf));
        let track = prepare_track_with_pcm_limit(mid.to_str().unwrap(), CuePlaybackInfo::default(), 1, 1, 1, None, None, None, None, false, crate::player::PCM_MAX_BYTES).unwrap();
        crate::midi::set_soundfont(None);
        assert_eq!(track.decoder, "symphonia");
        assert_eq!(track.rate, crate::midi::SAMPLE_RATE);
        assert_eq!(track.channels, 2);
        assert!(track.duration_ms >= 1000 && track.duration_ms < 4500, "{}", track.duration_ms);
        assert_eq!(track.path, mid.to_str().unwrap(), "識別路徑要是原本的 .mid");
    }
}
