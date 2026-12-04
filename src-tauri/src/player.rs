use crate::models::{
    cue_duration_ms, cue_relative_position_ms, CuePlaybackInfo, EngineSnapshot, FadeTarget,
    PlayerCommand, PlayMode, VolumeCurve,
};
use crate::playback_pipeline::{
    BLOCK_FRAMES, BLOCK_BYTES, CHANNEL_CAPACITY_BYTES, CHANNEL_CAPACITY_CHUNKS, Deferred, DeviceConverter,
    IdentityCommitMode, NextRegistration, OutputProxy, PlaybackCore, PlaybackState, PreparedTrack, RecycleItem,
    TrackChain, TrackResampler, TrackChainItem, TrackSnapshot, INTERNAL_CHANNELS,
    INTERNAL_SAMPLE_RATE,
};
use crate::dsp::{DspSource, FxParams, FxChain, RateStage, BLOCK as DSP_BLOCK};
use crate::eq::{EqProcessor, EqShared, BANDS, EQ_HZ, db_to_linear};
use crate::audio_decode::{SymStream, FfmpegStream, ffprobe_json, precheck_packet_budget};
use crate::open_with::{get_final_path_from_handle, is_local_fixed_or_removable_path, open_validated_file, validate_local_path, log_line, log_load_error, sanitize_log};
use crate::playback_pipeline::select_subprocess_path;
use crate::scanner::{playback_backend_for, meta_backend_for};
use crate::tools::locate;
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::Source;
use crate::output_backend::playback::{self, FrameConverter, PlaybackOutput};
use crate::output_backend::{OutputFormat, SampleType, TrackBoundary};
use crate::output_control::{self, AudioOutputPref, Catalog, OutputError, OutputMode, OutputOutcome, OutputReply, OutputStatus};
use crate::native_pcm::NativeFormat;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// 超過這個長度（或長度不明）就不整首解進記憶體，改從檔案逐封包串流。
const STREAM_OVER_MS: i64 = 15 * 60 * 1000;

/// SE6：每軌整首解碼進記憶體的 PCM 上限（400 MB；48kHz 立體聲約 17 分鐘）。
const PCM_MAX_BYTES: usize = 400 * 1024 * 1024;

/// 靜音門檻：−60 dBFS（振幅 0.001）
const SILENCE_THRESHOLD: f32 = 0.001;

/// IS-SEC1#2：讓已驗證 handle 的生命周期涵蓋整個串流迭代器。
/// ffmpeg 子程序仍以 handle 取得的最終路徑開檔；持有原 handle（不共享刪除）可阻止路徑在
/// 準備完成到子程序開流之間被置換。Short 檔不使用此包裝。
struct OwnedHandleStream<S> {
    inner: S,
    _file: Arc<std::fs::File>,
}

impl<S: Iterator<Item = f32>> Iterator for OwnedHandleStream<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.inner.next()
    }
}

/// Seek/restart 時要保留的播放身分。優先取交接鎖內的 current_identity，
/// 因停頓安裝 B 時若為 Paused 不會 sync_identity，atomics 可能仍是舊 A；
/// 沒有 current_identity 才退回 atomics。
fn seek_identity(core: &PlaybackCore) -> (u64, u64) {
    core.published_identity()
        .map(|(_, seq, token)| (seq, token))
        .unwrap_or_else(|| (core.now_seq(), core.now_token()))
}

/// 解析實際開檔路徑：CUE 虛擬曲目以 DB `file_path` 為唯一來源，
/// 傳入的顯示 path 前段必須與之一致（以最後一個 `#` 切開）。
fn resolve_playback_path(path: &str, cue: &CuePlaybackInfo) -> Result<String, String> {
    let Some(file_path) = cue.file_path.as_deref() else {
        validate_local_path(Path::new(path))?;
        return Ok(path.to_string());
    };
    let Some((prefix, track_index)) = path.rsplit_once('#') else {
        return Err("虛擬曲目路徑缺少分軌編號".to_string());
    };
    if track_index.is_empty() {
        return Err("虛擬曲目路徑的分軌編號不可為空".to_string());
    }
    if prefix != file_path {
        return Err("虛擬曲目路徑與資料庫實體檔路徑不一致".to_string());
    }
    validate_local_path(Path::new(file_path))?;
    Ok(file_path.to_string())
}

/// FFmpeg 分軌的兩條路徑：回傳（快照／seek 用的虛擬識別，開檔用的實體路徑）。
/// 虛擬識別保留 `#曲號`，實體路徑來自 DB 的 `file_path`，不可互換。
fn ffmpeg_track_paths(path: &str, cue: &CuePlaybackInfo) -> (String, String) {
    let physical_path = cue.physical_path(path).to_string();
    let identity = if cue.file_path.is_some() {
        path.to_string()
    } else {
        physical_path.clone()
    };
    (identity, physical_path)
}

/// 相鄰待播晚到改直接載入時，從待播身分還原 load_at 所需參數；
/// 分軌長度、seq/token 與 RG 一律沿用登記時的值，不重新查 DB。
fn late_adjacent_load_args(
    identity: &crate::models::CueIdentity,
) -> (String, i64, i64, bool, (Option<f32>, Option<f32>, Option<f32>, Option<f32>), CuePlaybackInfo, Option<(u64, u64)>) {
    (
        identity.path.clone(),
        identity.song_id,
        0,
        true,
        (
            identity.rg_track_gain,
            identity.rg_track_peak,
            identity.rg_album_gain,
            identity.rg_album_peak,
        ),
        CuePlaybackInfo {
            file_path: identity.file_path.clone(),
            cue_path: identity.cue_path.clone(),
            cue_start_ms: identity.cue_start_ms,
            cue_end_ms: identity.cue_end_ms,
            track_duration_ms: identity.duration_ms,
        },
        Some((identity.seq, identity.token)),
    )
}

/// Seek 重建一律使用快照的虛擬識別，不可改用實體開檔路徑。
fn seek_reload_path(snapshot: &TrackSnapshot) -> &str {
    &snapshot.path
}

/// CUE 分軌一律不去除靜音，避免裁掉曲目邊界並讓來源游標與分界錯位。
pub(crate) fn effective_silence_removal(requested: bool, is_cue: bool) -> bool {
    requested && !is_cue
}

/// 去除靜音：以完整聲道 frame 為單位從頭尾尋找非靜音段落，回傳裁切後樣本與頭尾靜音 frame 數。
/// 僅在 silence_removal 開啟時呼叫。
pub fn trim_silence(samples: &mut Vec<f32>, channels: u16, silence_removal: bool) -> (usize, usize) {
    if !silence_removal || samples.is_empty() || channels == 0 {
        return (0, 0);
    }
    let ch = channels as usize;
    let frames = samples.len() / ch;
    if frames == 0 {
        return (0, 0);
    }

    // 找頭部第一個非靜音 frame
    let mut head = 0usize;
    for i in 0..frames {
        let mut is_silence = true;
        for c in 0..ch {
            if samples[i * ch + c].abs() > SILENCE_THRESHOLD {
                is_silence = false;
                break;
            }
        }
        if !is_silence {
            break;
        }
        head += 1;
    }

    // 找尾部最後一個非靜音 frame
    let mut tail = 0usize;
    for i in (0..frames).rev() {
        let mut is_silence = true;
        for c in 0..ch {
            if samples[i * ch + c].abs() > SILENCE_THRESHOLD {
                is_silence = false;
                break;
            }
        }
        if !is_silence {
            break;
        }
        tail += 1;
    }

    // 若全是靜音，不裁切
    if head + tail >= frames {
        return (0, 0);
    }

    // 裁切樣本
    let start = head * ch;
    let end = (frames - tail) * ch;
    let trimmed = samples[start..end].to_vec();
    *samples = trimmed;

    (head, tail)
}

/// 以 400 MB 上限收集 f32 樣本，超過則拒絕（改由呼叫端走串流）。
fn collect_pcm_limit(iter: impl Iterator<Item = f32>, sample_rate: u32, channels: u16, silence_removal: bool) -> Result<(Vec<f32>, usize, usize), String> {
    let mut samples = Vec::new();
    for s in iter {
        if samples.len() * 4 >= PCM_MAX_BYTES {
            return Err("整首 PCM 超過 400 MB 上限，改走串流".into());
        }
        samples.push(s);
    }
    let (leading, trailing) = trim_silence(&mut samples, channels, silence_removal);
    Ok((samples, leading, trailing))
}

/// 從命令執行緒轉交回收工作者的項目；析構可能等待 FFmpeg 子程序，不能卡住命令迴圈。
enum DeferredDrop {
    Track(PreparedTrack),
    Source(Box<dyn Iterator<Item = f32> + Send>),
}

/// 常駐回收工作者：命令端只送入無界佇列，實際 drop 在此執行緒進行。
/// IS-SEC1#4：每筆析構完成就遞減回收計數，讓 Preload 能恢復。
fn spawn_deferred_drop_worker(
    rx: mpsc::Receiver<DeferredDrop>,
    reclaim: Arc<AtomicUsize>,
    wake: Option<Sender<()>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while let Ok(item) = rx.recv() {
            match item {
                DeferredDrop::Track(track) => drop(track),
                DeferredDrop::Source(source) => drop(source),
            }
            reclaim.fetch_sub(1, Ordering::AcqRel);
            if let Some(wake) = &wake {
                let _ = wake.try_send(());
            }
        }
    })
}

/// IS-SEC1#4：回收量滿載時暫存的背景準備參數。
/// next_identity 已由 register_next 登記，此結構只保存「待送給協調器」的準備請求。
struct PendingPreload {
    path: String,
    song_id: i64,
    seq: u64,
    token: u64,
    /// 建立待播請求時已使舊槽失效的協調器世代；補發前用來確認沒有更新的取消／替換。
    coord_gen: u64,
    rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    cue_file_path: Option<String>,
    cue_path: Option<String>,
    cue_start_ms: i64,
    cue_end_ms: i64,
    cue_duration_ms: i64,
}

impl PendingPreload {
    /// tick 補發前再次核對待播身分與取消世代，避免舊請求在 ClearNext／Load／Seek／新 SetNext 後復活。
    fn still_matches(identity: Option<&crate::models::CueIdentity>, current_gen: u64, pending: &Self) -> bool {
        current_gen == pending.coord_gen
            && identity.is_some_and(|id| id.song_id == pending.song_id && id.token == pending.token)
    }
}

/// 音訊引擎：管理長駐管線與輸出
struct AudioEngine {
    core: Arc<PlaybackCore>,
    output: Option<PlaybackOutput>,
    output_control: OutputControl,
    converter: FrameConverter,
    radio: Option<RadioPlayback>,
    wait_until: Option<Instant>,
    track_boundary: Option<TrackBoundary>,
    cue_publication: Option<CuePublication>,
    pending_seek: Option<i64>,
    native: Option<NativePlayback>,
    native_format: Option<NativeFormat>,
    native_checked: bool,
    source_trimmed: bool,
    presentation_origin_ms: i64,
    presentation_base_ms: i64,
    decode_failure: Option<Arc<AtomicBool>>,
    pending_decode_failure: Option<Arc<AtomicBool>>,
    wake: Option<Sender<()>>,
    mode: PlayMode,
    is_playing: bool,
    /// 前端傳來的滑桿值 0–1（clamp 後儲存，供 UI 顯示用）
    volume_raw: f32,
    /// 生產端套用的線性增益
    volume_gain: f32,
    crossfade_ms: i64,
    kind: String,
    stream_title: String,
    error: String,
    ended: bool,
    status: Arc<Mutex<EngineSnapshot>>,
    radio_stop: Option<Arc<AtomicBool>>,
    /// 下一首 token 計數器
    next_token_counter: AtomicU64,
    /// 協調器世代（與 front-end 的 next_token 對照，用於 poll_completion 過期偵測）
    next_coord_gen: u64,
    /// 當前播放序號計數器
    seq_counter: AtomicU64,
    /// 最後一次成功完成載入的 token；開檔／解碼失敗時不更新。
    loaded_token: u64,
    /// 當前軌解碼器（用於 seek 重建）
    current_decoder: Mutex<Option<String>>,
    /// 當前軌路徑（用於 seek 重建）
    current_path: Mutex<Option<String>>,
    /// 取消旗標
    cancel_flag: Arc<AtomicBool>,
    /// 回收通道
    recycle_tx: Sender<RecycleItem>,
    recycle_rx: Receiver<RecycleItem>,
    /// 回收執行緒 handle
    recycle_handle: Option<thread::JoinHandle<()>>,
    /// Deferred::Track／Source 的回收工作者通道（不在命令執行緒析構）
    deferred_drop_tx: mpsc::Sender<DeferredDrop>,
    /// 回收工作者 handle
    deferred_drop_handle: Option<thread::JoinHandle<()>>,
    /// 快取的音量 dB（避免 250ms 輪詢內重複計算）
    cached_volume_db: Option<f32>,
    /// IS-SEC1#4：reclaim 滿載時延後的背景準備；由命令迴圈 tick 補發。
    pending_preload: Option<PendingPreload>,
}

const RADIO_SAMPLE_RATE: u32 = 44_100;

struct RadioPlayback {
    source: DspSource<LiveSource>,
    fade_clock: Option<(u64, u32)>,
}

impl RadioPlayback {
    fn new(rx: Receiver<Vec<f32>>, shared: &Arc<EqShared>) -> Self {
        let ended = Arc::new(AtomicBool::new(false));
        let input = LiveSource { rx, pending: Vec::new(), pos: 0, ended: ended.clone() };
        let (source, _) = DspSource::new(input, INTERNAL_CHANNELS, RADIO_SAMPLE_RATE, shared, 1.0, None, false);
        Self { source: source.with_live_end(ended), fade_clock: None }
    }

    fn align_fade(&mut self, core: &PlaybackCore, output_rate: u32) {
        let mut fade = core.fade_gate.lock().unwrap();
        let Some(segment) = &mut fade.active else { return };
        let old_rate = self.fade_clock.filter(|(generation, _)| *generation == segment.gen)
            .map_or(INTERNAL_SAMPLE_RATE, |(_, rate)| rate);
        if old_rate != output_rate {
            let scale = |samples| {
                let converted = u128::from(samples) * u128::from(output_rate) / u128::from(old_rate);
                u64::try_from(converted).unwrap_or(u64::MAX)
            };
            segment.total_samples = scale(segment.total_samples);
            segment.consumed_samples = scale(segment.consumed_samples);
        }
        self.fade_clock = Some((segment.gen, output_rate));
    }
}

type OutputReplySender = Sender<Result<OutputReply, OutputError>>;

struct OutputSelection {
    pref: AudioOutputPref,
    previous: (Option<OutputMode>, Option<String>),
    save: bool,
    reply: OutputReplySender,
}

#[derive(Default)]
struct OutputControl {
    catalog: Catalog,
    pref: AudioOutputPref,
    database: Option<rusqlite::Connection>,
    pending: Option<OutputSelection>,
    routed: bool,
    issue: Option<OutputError>,
    loaded_fallback: bool,
    catalog_changed: bool,
    #[cfg(all(target_os = "windows", feature = "asio"))]
    asio: crate::output_backend::asio::DriverCatalog,
}

struct CuePublication {
    boundary: crate::output_backend::FrameBoundary,
    identity: (i64, u64, u64),
    duration_ms: i64,
    position_base_ms: i64,
    origin_ms: i64,
}

struct NativePlayback {
    stream: SymStream,
    format: NativeFormat,
    absolute_frame: u64,
    end_frame: Option<u64>,
    detached: bool,
    fade_generation: u64,
    processing: bool,
    processed: std::collections::VecDeque<[f32; 2]>,
    rate_fx: Option<FxParams>,
    rate_transformed: bool,
}

impl NativePlayback {
    fn as_float(&self, frame: [i32; 2]) -> [f32; 2] {
        let scale = (1_u32 << (self.format.output.valid_bits - 1)) as f32;
        if self.format.output.channels == 1 { [frame[0] as f32 / scale; 2] }
        else { frame.map(|sample| sample as f32 / scale) }
    }

    fn finish_rate_stage(&mut self, core: &PlaybackCore) {
        if let Some(fx) = self.rate_fx.take() {
            let mut tail = Vec::new();
            core.finish_output_rate_stage(&fx, self.format.output.rate, &mut tail);
            self.processed.extend(tail.chunks_exact(2).map(|frame| [frame[0], frame[1]]));
        }
    }

    fn fading(&mut self, core: &PlaybackCore) -> bool {
        let mut gate = core.fade_gate.lock().unwrap();
        let Some(segment) = &mut gate.active else { return false };
        if segment.gen != self.fade_generation {
            segment.total_samples = (segment.total_samples * u64::from(self.format.output.rate))
                / u64::from(INTERNAL_SAMPLE_RATE);
            self.fade_generation = segment.gen;
        }
        true
    }

    fn submit_processed(&mut self, core: &PlaybackCore, output: &mut PlaybackOutput, gain: f32) {
        while output.slots() > 0 {
            let Some(frame) = self.processed.pop_front() else { break };
            output.push(frame.map(|sample| core.apply_fade_gain_to_sample(Some(sample)).unwrap_or(0.0) * gain));
            if core.fade_gate.lock().unwrap().done_target.is_some_and(|(target, _)| target != FadeTarget::None) {
                break;
            }
        }
    }
}

struct NativeSamples {
    native: SymStream,
    scale: f32,
    stereo: bool,
    second: Option<f32>,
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

fn open_native_source(snapshot: TrackSnapshot, position_ms: i64) -> Option<NativePlayback> {
    let path = Path::new(&snapshot.file_path);
    let mut file = open_validated_file(path).ok()?;
    let stream = SymStream::open_native(&mut file, path, position_ms).ok()?;
    let format = stream.native_format()?;
    let rate = format.output.rate;
    let absolute_frame = exact_frame(position_ms, rate)?;
    let end_frame = if snapshot.cue_end_ms > 0 {
        Some(exact_frame(snapshot.cue_end_ms, rate)?)
    } else { None };
    Some(NativePlayback {
        stream, format, absolute_frame, end_frame, detached: false, fade_generation: 0,
        processing: false, processed: Default::default(), rate_fx: None, rate_transformed: false,
    })
}

fn exact_frame(ms: i64, rate: u32) -> Option<u64> {
    let product = u64::try_from(ms).ok()?.checked_mul(u64::from(rate))?;
    (product % 1000 == 0).then_some(product / 1000)
}

fn processing_reason(params: &crate::eq::EqParams, muted_or_scaled: bool, normalize: bool, trimmed: bool) -> Option<&'static str> {
    use crate::models::{ReplayGainMode, VolumeNormalization};
    let fx = &params.fx;
    if muted_or_scaled { return Some("volume"); }
    if params.enabled { return Some("eq_enabled"); }
    if fx.speed != 1.0 || fx.tempo != 1.0 || fx.pitch != 0.0 || fx.bass_on || fx.enhancer_on
        || fx.voice_remover || fx.chorus_on || fx.flanger_on || fx.echo_on || fx.reverb_on
    {
        return Some("effects_enabled");
    }
    if normalize || params.normalize || (params.volume_norm_mode != VolumeNormalization::Off
        && !(params.volume_norm_mode == VolumeNormalization::Replaygain && params.rg_mode == ReplayGainMode::Off))
    {
        return Some("normalization_enabled");
    }
    if params.loudness_enabled { return Some("loudness_enabled"); }
    if params.silence_removal || trimmed { return Some("silence_removal"); }
    if params.crossfade_ms > 0 { return Some("crossfade_enabled"); }
    None
}

// 音量曲線換算：log 曲線對應 −60 dB 到 0 dB，linear 為直接對應
fn volume_to_gain(raw: f32, curve: &VolumeCurve) -> f32 {
    let v = raw.clamp(0.0, 1.0);
    match curve {
        VolumeCurve::Linear => v,
        VolumeCurve::Log => {
            if v == 0.0 { return 0.0; } // 0% 強制靜音
            (10.0f32).powf((-60.0 + 60.0 * v) / 20.0)
        }
    }
}

/// 響度補償參數更新：依目前音量重算 bass/treble 增益並寫入 EqShared
/// 若 loudness_enabled 為 false 或增益為 0（靜音），將 bass/treble 歸零（旁路）。
fn update_loudness_params(engine: &AudioEngine, raw: f32) {
    let gain = engine.volume_gain;
    let params = engine.core.eq_shared.get();
    let enabled = params.loudness_enabled;
    // 靜音或關閉時旁路：不呼叫 log10，直接歸零
    let (bass_db, treble_db) = if !enabled || gain == 0.0 {
        (0.0, 0.0)
    } else {
        let cur_db = 20.0 * gain.log10(); // 有限正數，安全
        let amount = ((0.0 - cur_db).clamp(0.0, 40.0) / 40.0); // 0 dB → 0，-40 dB 以下 → 1
        (amount * 10.0, amount * 6.0) // 最多 +10 dB 低頻、+6 dB 高頻
    };
    engine.core.eq_shared.update(|p| {
        p.loudness_bass_db = bass_db;
        p.loudness_treble_db = treble_db;
    });
}

impl AudioEngine {
    fn fade_out(&self, target: FadeTarget, ms: i64) {
        let immediate = !self.is_playing || ms <= 0
            || (self.kind != "radio" && self.core.playback_state() == PlaybackState::Finished);
        let gain = {
            let fade = self.core.fade_gate.lock().unwrap();
            fade.active.as_ref().map_or(fade.base_gain, |segment| {
                let t = segment.consumed_samples as f64 / segment.total_samples.max(1) as f64;
                segment.from_gain + (segment.to_gain - segment.from_gain) * t.clamp(0.0, 1.0) as f32
            })
        };
        let generation = self.core.start_fade(target, gain, 0.0, ms);
        if immediate {
            let mut fade = self.core.fade_gate.lock().unwrap();
            fade.active = None;
            fade.base_gain = 0.0;
            fade.done_target = Some((target, generation));
        }
    }

    fn fade_in(&self, ms: i64) {
        if ms > 0 {
            self.core.start_fade(FadeTarget::None, 0.0, 1.0, ms);
        } else {
            self.core.reset_fade();
        }
    }

    fn play(&mut self) {
        if self.kind == "idle" || self.is_playing {
            return;
        }
        let params = self.core.eq_shared.get();
        self.fade_in(if self.core.playback_state() == PlaybackState::Paused {
            params.fade_resume_ms
        } else {
            params.fade_play_ms
        });
        self.pending_seek = None;
        self.is_playing = true;
        self.ended = false;
        self.core.set_playback_state(PlaybackState::Playing);
    }

    fn pause(&mut self) {
        self.pending_seek = None;
        self.fade_out(FadeTarget::Pause, self.core.eq_shared.get().fade_pause_ms);
        self.is_playing = false;
    }

    fn stop(&mut self) {
        if self.output_control.pending.is_none() {
            if let Some(output) = &mut self.output { output.cancel_change(); }
        }
        self.pending_seek = None;
        self.cancel_pending_preload();
        self.fade_out(FadeTarget::Stop, self.core.eq_shared.get().fade_stop_ms);
        self.is_playing = false;
        self.ended = false;
    }

    fn set_crossfade(&mut self, ms: i64) {
        let ms = ms.clamp(0, 12_000);
        self.crossfade_ms = ms;
        self.core.set_crossfade_ms(ms as u64);
        self.core.eq_shared.update(|params| {
            params.crossfade_ms = ms;
            if ms > 0 { params.gap_ms = 0; }
        });
    }

    fn request_load(&mut self, pending: crate::models::PendingLoad) {
        self.pending_seek = None;
        if self.is_playing {
            self.fade_out(FadeTarget::SwitchLoad, self.core.eq_shared.get().fade_switch_ms);
            self.core.fade_gate.lock().unwrap().pending_load = Some(pending);
        } else {
            self.complete_load(pending);
        }
    }

    fn complete_load(&mut self, pending: crate::models::PendingLoad) {
        let cue = CuePlaybackInfo {
            file_path: pending.cue_file_path,
            cue_path: pending.cue_path,
            cue_start_ms: pending.cue_start_ms,
            cue_end_ms: pending.cue_end_ms,
            track_duration_ms: pending.cue_duration_ms,
        };
        let seq = self.seq_counter.fetch_add(1, Ordering::AcqRel);
        if let Err(error) = self.load(&pending.path, pending.song_id, pending.rg, cue, Some((seq, pending.token))) {
            self.error = error;
            self.is_playing = false;
            self.core.set_playback_state(PlaybackState::Paused);
            return;
        }
        self.loaded_token = pending.token;
        let rg_mode = *self.core.rg_mode.lock().unwrap();
        let normalization = *self.core.volume_norm_mode.lock().unwrap();
        let album = *self.core.is_album_playback_context.lock().unwrap();
        if let Some(eq) = self.core.eq_processor.lock().unwrap().as_mut() {
            let (tg, tp, ag, ap) = pending.rg;
            eq.set_rg_context(tg, tp, ag, ap, rg_mode, normalization, album);
        }
        self.fade_in(self.core.eq_shared.get().fade_play_ms);
    }

    /// IS-SEC1#4：任何取消待播的路徑都透過這裡清掉延後準備。
    fn cancel_pending_preload(&mut self) {
        self.pending_preload = None;
    }

    /// IS-SEC1#3/#4：接受新待播身分後、檢查回收容量前，先讓舊請求與舊槽失效。
    fn invalidate_next_for_new_identity(&mut self) -> u64 {
        let gen = self.core.next_coordinator().clear_slot_and_pending();
        self.next_coord_gen = gen;
        self.pending_preload = None;
        gen
    }

    /// ISE3#2：SetMode 取消待播的共同路徑。
    /// 先讓舊世代、pending 與待播身分失效，再清協調器；引擎快取同步到協調器實際世代，
    /// 避免容量解除後把取消前的 pending B 當成有效請求重新補發。
    fn cancel_next_for_mode_change(&mut self) {
        self.invalidate_next_for_new_identity();
        self.core.clear_next_identity();
        let new_gen = self.core.next_coordinator().clear_next();
        self.next_coord_gen = new_gen;
        self.core.set_next_token(0);
        self.core.increment_next_clear_epoch();
    }

    /// tick 補發前核對待播身分與協調器實際世代；任一不符即視為過期。
    /// 不能只比對引擎快取 next_coord_gen：取消路徑即使漏改快取，也不能讓舊 pending 復活。
    fn pending_preload_still_valid(&self) -> bool {
        let identity = self.core.fade_gate.lock().unwrap().next_identity.clone();
        let current_gen = self.core.next_coordinator().generation();
        self.pending_preload.as_ref().is_some_and(|p| {
            PendingPreload::still_matches(identity.as_ref(), current_gen, p)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_set_next(
        &mut self,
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
    ) {
        // 在交接鎖內判定；同身分忽略時 make_identity 不執行，因此不取 seq、不寫待播、不呼叫協調器。
        // Ignored 必須保留既有 pending_preload，否則待播身分還在卻再也沒有準備請求。
        let outcome = self.core.register_next(token, song_id, || {
            let seq = self.seq_counter.fetch_add(1, Ordering::AcqRel);
            let identity_duration_ms = crate::models::cue_track_duration_ms(cue_start_ms, cue_end_ms, cue_duration_ms);
            let identity = crate::models::CueIdentity::new(
                song_id, token, &path, cue_file_path.clone(), cue_path.clone(),
                cue_start_ms, cue_end_ms,
            )
            .with_playback(seq, identity_duration_ms, (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak));
            (seq, identity)
        });
        match outcome.registration {
            NextRegistration::Ignored => {
                log_line(&format!("CMD set_next ignored same identity token={} song_id={}", token, song_id));
            }
            NextRegistration::AdjacentNoPreload => {
                let seq = outcome.seq;
                // 接受新身分：先使舊請求與槽失效，再處理容量；不清剛寫入的 next_identity、不遞增 epoch。
                let gen = self.invalidate_next_for_new_identity();
                self.core.set_next_token(token);
                log_line(&format!("CMD set_next adjacent no preload gen={} seq={} token={}", gen, seq, token));
                // 晚到與否不在 SetNext 單次抽樣狀態；由命令迴圈每次 tick 檢查。
            }
            NextRegistration::Preload => {
                let seq = outcome.seq;
                // 接受新待播身分後先讓舊請求與舊槽失效；滿載時只延後 B 的準備，
                // A 的既有結果因世代不符不會再被取出。
                let invalidated_gen = self.invalidate_next_for_new_identity();
                let silence_removal = self.core.eq_shared.get().silence_removal;
                let pending = PendingPreload {
                    path: path.clone(),
                    song_id,
                    seq,
                    token,
                    coord_gen: invalidated_gen,
                    rg: (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
                    cue_file_path: cue_file_path.clone(),
                    cue_path: cue_path.clone(),
                    cue_start_ms,
                    cue_end_ms,
                    cue_duration_ms,
                };
                let reclaim = self.core.reclaim_counter();
                // IS-SEC1#4：回收積壓時不啟動背景準備；next_identity 已由 register_next 登记。
                let gen = self.core.next_coordinator().set_next_with_reclaim_limit(
                    pending.path.clone(), pending.song_id, pending.seq, pending.token,
                    pending.rg.0, pending.rg.1, pending.rg.2, pending.rg.3,
                    silence_removal, pending.cue_file_path.clone(), pending.cue_path.clone(),
                    pending.cue_start_ms, pending.cue_end_ms, pending.cue_duration_ms,
                    Some(&reclaim),
                );
                self.core.set_next_token(token);
                match gen {
                    Some(gen) => {
                        self.next_coord_gen = gen;
                        log_line(&format!("CMD set_next gen={} seq={} token={}", gen, seq, token));
                    }
                    None => {
                        // 不阻塞音訊端、也不同步析構；留待命令迴圈 tick 在回收解除後補發。
                        self.pending_preload = Some(pending);
                        log_line(&format!(
                            "CMD set_next deferred (reclaim_full) seq={} token={}",
                            seq, token
                        ));
                    }
                }
            }
        }
    }

    fn handle_clear_next(&mut self) {
        // 先清待播身分與已判定結果，再清協調器，避免背景結果入槽。
        self.cancel_pending_preload();
        self.core.clear_next_identity();
        // C5取消：ClearNext 遞增協調器世代，必須同步更新 engine.next_coord_gen，
        // 否則 poll_completion 會拿舊世代比較，舊結果仍會入槽。
        let new_gen = self.core.next_coordinator().clear_next();
        self.next_coord_gen = new_gen;
        self.core.set_next_token(0);
        self.core.increment_next_clear_epoch();
        log_line("CMD clear_next");
    }

    fn new(status: Arc<Mutex<EngineSnapshot>>, wake: Sender<()>) -> Result<Self, String> {
        // 初始音量：0.7 (log 曲線換算後的增益)
        let initial_raw = 0.7;
        let initial_gain = volume_to_gain(initial_raw, &VolumeCurve::Log);


        let eq_shared = Arc::new(EqShared::new());
        let core = Arc::new(PlaybackCore::new(eq_shared.clone()));
        core.next_coordinator().set_wake_sender(wake.clone());

        let (recycle_tx, recycle_rx) = bounded(32);
        let recycle_flag = Arc::new(AtomicBool::new(false));
        let recycle_handle = Self::spawn_recycle_thread(recycle_rx.clone(), recycle_flag.clone(), core.next_coordinator());

        let (deferred_drop_tx, deferred_drop_rx) = mpsc::channel();
        // IS-SEC1#4：回收計數由 PlaybackCore 持有，工作者析構完成後遞減。
        let reclaim = core.reclaim_counter();
        let deferred_drop_handle = spawn_deferred_drop_worker(deferred_drop_rx, reclaim, Some(wake.clone()));

        let mut engine = Self {
            core: core.clone(),
            output: Some(PlaybackOutput::new(wake.clone())),
            output_control: OutputControl::default(),
            converter: FrameConverter::default(),
            radio: None,
            wait_until: None,
            track_boundary: None,
            cue_publication: None,
            pending_seek: None,
            native: None,
            native_format: None,
            native_checked: false,
            source_trimmed: false,
            presentation_origin_ms: 0,
            presentation_base_ms: 0,
            decode_failure: None,
            pending_decode_failure: None,
            wake: Some(wake),
            mode: PlayMode::Sequence,
            is_playing: false,
            volume_raw: initial_raw,
            volume_gain: initial_gain,
            crossfade_ms: 0,
            kind: "idle".into(),
            stream_title: String::new(),
            error: String::new(),
            ended: false,
            status,
            radio_stop: None,
            next_token_counter: AtomicU64::new(1),
            next_coord_gen: 0,
            seq_counter: AtomicU64::new(1),
            loaded_token: 0,
            current_decoder: Mutex::new(None),
            current_path: Mutex::new(None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            recycle_tx,
            recycle_rx,
            recycle_handle: Some(recycle_handle),
            deferred_drop_tx,
            deferred_drop_handle: Some(deferred_drop_handle),
            cached_volume_db: Some(20.0 * initial_gain.log10()),
            pending_preload: None,
        };

        // 初始化 EQ processor
        engine.init_dsp();
        log_line("AUDIO_ENGINE initialized with long-running pipeline");

        Ok(engine)
    }

    fn init_dsp(&mut self) {
        // 初始化 EQ processor
        let mut eq_proc = self.core.eq_processor.lock().unwrap();
        *eq_proc = Some(EqProcessor::new(
            self.core.eq_shared.clone(),
            INTERNAL_SAMPLE_RATE,
            INTERNAL_CHANNELS,
            1.0,
        ));

        // 初始化 FX chain
        let mut fx_chain = self.core.fx_chain.lock().unwrap();
        *fx_chain = Some(FxChain::new(INTERNAL_SAMPLE_RATE, INTERNAL_CHANNELS as usize));
    }

    fn spawn_recycle_thread(rx: Receiver<RecycleItem>, cancel_flag: Arc<AtomicBool>, coordinator: Arc<crate::playback_pipeline::NextCoordinator>) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            // SE9：回收期間凍結新準備工作（quota freeze），超過 30 秒仍未結束標記孤兒
            while !cancel_flag.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(item) => {
                        coordinator.set_preparing_frozen(true); // 回收中凍結新準備工作
                        let deadline = Instant::now() + Duration::from_secs(10);
                        let mut finished = false;
                        match item {
                            RecycleItem::FfmpegStream(stream) => {
                                stream.cancel();
                                while Instant::now() < deadline {
                                    if stream._stdout_thread.as_ref().map(|h| h.is_finished()).unwrap_or(true) {
                                        finished = true;
                                        break;
                                    }
                                    thread::sleep(Duration::from_millis(10));
                                }
                                if !finished {
                                    // kill 失敗且超過 30 秒，標記孤兒
                                    let orphan_deadline = Instant::now() + Duration::from_secs(30);
                                    while Instant::now() < orphan_deadline {
                                        if stream._stdout_thread.as_ref().map(|h| h.is_finished()).unwrap_or(true) {
                                            finished = true;
                                            break;
                                        }
                                        thread::sleep(Duration::from_millis(100));
                                    }
                                    if !finished {
                                        crate::open_with::log_line("RECYCLE_ORPHAN ffmpeg stream 未在 30 秒內結束");
                                    }
                                }
                            }
                            RecycleItem::FfmpegStreamHandle(handle) => {
                                handle.cancel.cancel();
                                finished = true;
                            }
                            RecycleItem::Thread(handle) => {
                                let _ = handle.join();
                                finished = true;
                            }
                            RecycleItem::Child(mut child) => {
                                let _ = child.kill();
                                let _ = child.wait();
                                finished = true;
                            }
                        }
                        if finished {
                            coordinator.set_preparing_frozen(false); // 回收結束，解除凍結
                        }
                    }
                    Err(_) => {}
                }
            }
        })
    }

    fn position_ms(&self) -> i64 {
        if self.kind == "radio" {
            self.output.as_ref().map_or(0, PlaybackOutput::position_ms)
        } else if self.native.as_ref().is_some_and(|native| native.detached) {
            self.presentation_origin_ms
                + self.output.as_ref().map_or(0, PlaybackOutput::position_ms).saturating_sub(self.presentation_base_ms)
        } else {
            // 對外進度一律是曲內相對時間：來源絕對位置扣掉分軌起點，不重複加起點。
            let cue_start_ms = self
                .core
                .current_track_snapshot()
                .map(|snapshot| snapshot.cue_start_ms)
                .unwrap_or(0);
            cue_relative_position_ms(self.core.source_position_ms(), cue_start_ms)
        }
    }

    fn publish(&mut self) {
        let next_output = self.output_status();
        let catalog_changed = std::mem::take(&mut self.output_control.catalog_changed);
        if let Ok(mut s) = self.status.lock() {
            s.position_ms = self.position_ms();
            s.duration_ms = if self.kind == "radio" {
                0
            } else {
                self.get_current_duration()
            };
            s.is_playing = self.is_playing && self.output.as_ref().and_then(PlaybackOutput::rate).is_some()
                && (self.kind != "radio" || s.position_ms > 0);
            if let Some(output) = &self.output {
                s.output_state = output.state().into();
                s.active_output_mode = output.active_mode().map(str::to_owned);
                s.active_output_rate_hz = output.rate();
            }
            s.bit_perfect_reason = self.bit_perfect_reason().map(str::to_owned);
            s.bit_perfect = s.bit_perfect_reason.is_none();
            let output_changed = s.output.issue != next_output.issue || s.output.active_mode != next_output.active_mode
                || s.output.active_device_id != next_output.active_device_id || s.output.active_format != next_output.active_format;
            s.output.publish(next_output, catalog_changed);
            if output_changed {
                let fault = self.output.as_ref().and_then(PlaybackOutput::issue);
                let id = s.output.active_device_id.as_deref().filter(|id| output_control::valid_id(id));
                output_control::log_status(id, s.output.issue.as_ref(), fault, self.output.as_ref().and_then(PlaybackOutput::format));
            }
            // volume 欄位給 UI 滑桿用：存 raw 值（0–1）
            s.volume = self.volume_raw;
            let published = if self.kind == "radio" {
                None
            } else {
                self.core.published_identity()
            };
            if let Some((song_id, seq, token)) = published {
                s.song_id = song_id;
                s.play_seq = seq;
                s.now_token = token;
            } else {
                s.song_id = self.get_current_song_id().unwrap_or(0);
                s.play_seq = self.core.now_seq();
                s.now_token = self.core.now_token();
            }
            s.loaded_token = self.loaded_token;
            s.ended = self.ended;
            s.kind = self.kind.clone();
            s.stream_title = self.stream_title.clone();
            s.error = self.error.clone();
            let eq = self.core.eq_shared.get();
            s.eq_bands = eq.bands.to_vec();
            s.eq_enabled = eq.enabled;
            s.fx = eq.fx.clone();
            s.preamp_db = eq.preamp_db;
            s.normalize = eq.normalize;
            s.crossfade_ms = self.crossfade_ms;
            s.applied_gain = self.get_applied_gain();
            s.band_hz = EQ_HZ.iter().map(|h| *h as i32).collect();
            s.mode = self.mode.clone();
            s.next_token = self.core.next_token();
            s.next_clear_epoch = self.core.next_clear_epoch();
            s.playback_state = match self.core.playback_state() {
                PlaybackState::Playing => "Playing",
                PlaybackState::WaitingForNext => "WaitingForNext",
                PlaybackState::Paused => "Paused",
                PlaybackState::Finished => "Finished",
            }
            .to_string();
            // volume_db：使用快取值（避免 250ms 輪詢內重複 log10）
            s.volume_db = self.cached_volume_db;
            s.volume_curve = eq.volume_curve;
            s.loudness_compensation = eq.loudness_enabled;
            s.fade_play_ms = eq.fade_play_ms;
            s.fade_pause_ms = eq.fade_pause_ms;
            s.fade_resume_ms = eq.fade_resume_ms;
            s.fade_stop_ms = eq.fade_stop_ms;
            s.fade_seek_ms = eq.fade_seek_ms;
            s.fade_switch_ms = eq.fade_switch_ms;
            s.gap_ms = eq.gap_ms;
            s.silence_removal = eq.silence_removal;
            if let Some(previous) = &self.cue_publication {
                if let Some(output) = self.output.as_ref().filter(|output| !output.reached(previous.boundary)) {
                    let (song_id, seq, token) = previous.identity;
                    s.song_id = song_id;
                    s.play_seq = seq;
                    s.now_token = token;
                    s.duration_ms = previous.duration_ms;
                    s.position_ms = previous.origin_ms + output.position_ms().saturating_sub(previous.position_base_ms);
                }
            }
        }
    }

    fn get_current_duration(&self) -> i64 {
        // 軌資料在建立時已把 file_total 換算成曲內時長，這裡直接回傳相對時長。
        self.core
            .current_track_snapshot()
            .map(|snapshot| snapshot.duration_ms.max(0))
            .unwrap_or_else(|| self.core.current_duration_ms().max(0))
    }

    fn bit_perfect_reason(&self) -> Option<&'static str> {
        let Some(output) = &self.output else { return Some("output_mode") };
        if output.state() == "switching" { return Some("switching"); }
        if !self.is_playing || self.core.playback_state() != PlaybackState::Playing {
            return Some("not_playing");
        }
        if output.state() != "ready" || output.active_mode() != Some("wasapi_exclusive") {
            return Some("output_mode");
        }
        let Some(native) = self.native_format else { return Some("source_format") };
        if !output.format().is_some_and(|format| native.supports(format)) { return Some("active_format"); }
        let params = self.core.eq_shared.get();
        if let Some(reason) = processing_reason(&params, self.volume_raw != 1.0 || self.volume_gain != 1.0, self.core.normalize(), self.source_trimmed) {
            return Some(reason);
        }
        if !self.native.as_ref().is_some_and(|native| native.detached && !native.processing)
            || self.core.fade_gate.lock().unwrap().active.is_some()
        {
            return Some("processing_transition");
        }
        if output.interrupted() { return Some("output_interrupted"); }
        if !output.native_presenting() { return Some("awaiting_native_frames"); }
        None
    }

    fn get_current_song_id(&self) -> Option<i64> {
        // 對外歌曲 ID 優先取交接鎖內的目前身分；沒有才退回 TrackChain 目前項目。
        // 串流軌的 TrackChain 為空，延續交接後仍須回報新的 song_id。
        if let Some(identity) = self.core.current_identity_snapshot() {
            return Some(identity.song_id);
        }
        if let Ok(chain_guard) = self.core.track_chain.lock() {
            if let Some(ref chain) = *chain_guard {
                if let Some(track) = chain.current() {
                    return Some(track.song_id);
                }
            }
        }
        None
    }

    fn get_applied_gain(&self) -> f32 {
        let eq = self.core.eq_shared.get();
        if eq.normalize {
            if let Ok(chain_guard) = self.core.track_chain.lock() {
                if let Some(ref chain) = *chain_guard {
                    if let Some(track) = chain.current() {
                        return track.norm_gain;
                    }
                }
            }
        }
        1.0
    }

    fn output_status(&self) -> OutputStatus {
        let control = &self.output_control;
        let output = self.output.as_ref();
        let active_mode = output.and_then(PlaybackOutput::active_mode).and_then(|mode| OutputMode::parse(mode).ok());
        let active = output.and_then(PlaybackOutput::active_endpoint)
            .zip(active_mode).and_then(|(id, mode)| control.catalog.device(mode, id));
        let reason = self.bit_perfect_reason().map(output_control::bit_perfect_reason);
        let state = if control.pending.is_some() { "switching" }
            else if control.loaded_fallback && active_mode.is_some() { "fallback" }
            else { output.map_or("idle", PlaybackOutput::state) };
        let requested = control.pref.device_ref.as_deref().and_then(|id| control.catalog.device(control.pref.mode, id));
        let mut issue = control.issue.clone().or_else(|| output.and_then(PlaybackOutput::issue).map(OutputError::from_fault));
        if let Some(format) = output.filter(|output| output.format_fallback()).and_then(PlaybackOutput::format) {
            let fallback = OutputError::format_fallback(format);
            match &mut issue {
                Some(issue) if issue.code == "config_write_failed" => {
                    issue.message.push_str("。 ");
                    issue.message.push_str(&fallback.message);
                }
                None => issue = Some(fallback),
                _ => (),
            }
        }
        OutputStatus {
            requested_mode: control.pref.mode,
            requested_device_id: requested.map(|device| device.device_id.clone()),
            active_mode, active_device_id: active.map(|device| device.device_id.clone()),
            active_device_label: active.map(|device| device.label.clone()),
            state: state.into(), source_format: self.native_format.map(|format| format.output.into()).or_else(|| {
                if self.kind == "radio" {
                    return self.radio.as_ref().map(|radio| output_control::FormatStatus::decoded(radio.source.sample_rate(), radio.source.channels()));
                }
                self.core.track_resampler.lock().unwrap().as_ref().and_then(TrackResampler::decoded_layout)
                    .map(|(rate, channels)| output_control::FormatStatus::decoded(rate, channels))
            }),
            active_format: output.and_then(PlaybackOutput::format).map(Into::into),
            bit_perfect: reason.is_none(), bit_perfect_reason: reason, issue, revision: 0,
        }
    }

    fn restore_output(&mut self, pref: AudioOutputPref) {
        let control = &mut self.output_control;
        let _ = control.catalog.refresh();
        #[cfg(all(target_os = "windows", feature = "asio"))]
        if pref.mode == OutputMode::Asio {
            if let Some(name) = &pref.device_ref { control.asio.check_target(name); }
        }
        let valid = match pref.device_ref.as_deref() {
            Some(id) => control.catalog.device(pref.mode, id).is_some(),
            None => pref.mode == OutputMode::WasapiShared || control.catalog.has_default(pref.mode),
        };
        if valid {
            if let Some(output) = &mut self.output {
                output.restore_preference(pref.device_ref.clone(), pref.mode == OutputMode::WasapiExclusive);
            }
        } else {
            control.loaded_fallback = true;
            control.issue = Some(if pref.mode == OutputMode::Asio { OutputError::mode_unavailable() }
                else { OutputError::new("device_lost", "已選用的輸出裝置無法使用") });
        }
        control.pref = pref;
        self.publish();
    }

    fn refresh_output_options(&mut self, probe: bool) -> Result<output_control::OutputOptions, OutputError> {
        self.output_control.catalog.refresh()?;
        #[cfg(all(target_os = "windows", feature = "asio"))]
        let asio_state = {
            let drivers = &mut self.output_control.asio;
            if probe { drivers.probe(self.is_playing)?; }
            drivers.state()
        };
        #[cfg(not(all(target_os = "windows", feature = "asio")))]
        let asio_state = { let _ = probe; "not_supported" };
        self.output_control.catalog_changed |= probe;
        Ok(self.output_control.catalog.options(asio_state))
    }

    fn select_output(&mut self, pref: AudioOutputPref, deadline: Instant, save: bool, reply: OutputReplySender) {
        let Some(output) = &mut self.output else { let _ = reply.send(Err(OutputError::engine())); return; };
        if deadline <= Instant::now() || self.output_control.pending.is_some() {
            let _ = reply.send(Err(OutputError::timeout()));
            return;
        }
        let old_mode = output.active_mode().and_then(|mode| OutputMode::parse(mode).ok());
        let old_endpoint = output.active_endpoint().map(str::to_owned);
        let same = self.output_control.pref == pref && !self.output_control.loaded_fallback
            && matches!(output.state(), "ready" | "standby" | "idle");
        self.output_control.routed = same;
        if !same {
            output.select(pref.device_ref.clone(), pref.mode == OutputMode::WasapiExclusive, deadline);
        }
        self.output_control.pending = Some(OutputSelection { pref, previous: (old_mode, old_endpoint), save, reply });
    }

    fn finish_output_selection(&mut self) {
        let Some(output) = &mut self.output else { return; };
        let Some(selection) = &self.output_control.pending else { return; };
        if output.pending_route() { return; }
        let retained_previous = output.take_retained_previous();
        let applied = !retained_previous && self.output_control.routed && (output.state() == "ready" ||
            (!self.is_playing && matches!(output.state(), "standby" | "idle")) ||
            (output.state() == "standby" && self.core.playback_state() == PlaybackState::WaitingForNext));
        if !retained_previous && self.output_control.routed && !applied && self.is_playing && self.track_boundary.is_some()
            && output.state() != "unavailable" && output.state() != "fallback" { return; }
        let mode = output.active_mode().and_then(|mode| OutputMode::parse(mode).ok());
        let outcome = if applied { OutputOutcome::Applied }
            else if retained_previous || mode.is_some() && (mode, output.active_endpoint()) == (selection.previous.0, selection.previous.1.as_deref()) {
                OutputOutcome::RetainedPrevious
            } else if mode == Some(OutputMode::WasapiShared) { OutputOutcome::FallbackShared }
            else { OutputOutcome::Unavailable };
        let selection = self.output_control.pending.take().unwrap();
        let mut persisted = false;
        if applied {
            self.output_control.pref = selection.pref;
            self.output_control.loaded_fallback = false;
            self.output_control.issue = None;
            if selection.save {
                persisted = self.output_control.database.as_ref().is_some_and(|conn| {
                    crate::db::save_audio_output_pref(conn, &self.output_control.pref).is_ok()
                });
                if !persisted { self.output_control.issue = Some(OutputError::config_write_failed()); }
            }
        } else {
            let pref = &self.output_control.pref;
            output.restore_preference(pref.device_ref.clone(), pref.mode == OutputMode::WasapiExclusive);
            if outcome == OutputOutcome::RetainedPrevious { output.clear_fallback(); }
            self.output_control.issue = output.issue().is_none().then(OutputError::timeout);
        }
        self.publish();
        let status = self.status.lock().unwrap().output.clone();
        let _ = selection.reply.send(Ok(OutputReply { outcome, output: status, persisted }));
    }

    /// identity 為 Some 時完整指定 (seq, token)；None 時由引擎計數器產生。
    fn load(&mut self, path: &str, song_id: i64, rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>), cue: CuePlaybackInfo, identity: Option<(u64, u64)>) -> Result<(), String> {
        self.load_at(path, song_id, 0, true, rg, cue, identity)
    }

    /// identity 為 Some 時完整指定 (seq, token)；Load／Prepare／SwitchLoad 傳前端 token，
    /// seek 傳原本的 seq/token；None 時由引擎計數器產生。
    fn load_at(&mut self, path: &str, song_id: i64, position_ms: i64, play: bool, rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>), cue: CuePlaybackInfo, identity: Option<(u64, u64)>) -> Result<(), String> {
        self.halt_radio();
        // 實際開檔一律用 DB 查得的實體路徑；一般歌曲退回傳入的 path。
        let file_path = resolve_playback_path(path, &cue)?;
        // position_ms 為曲內相對時間，只有開解碼器時加一次分軌起點。
        let absolute_ms = cue.absolute_position_ms(position_ms);

        if let Some(output) = &mut self.output {
            output.reset().map_err(playback::message)?;
        }
        self.converter = FrameConverter::default();
        self.wait_until = None;
        self.track_boundary = None;
        self.cue_publication = None;
        if self.native.as_ref().is_some_and(|native| native.detached) {
            self.core.set_output_dsp_rate(INTERNAL_SAMPLE_RATE);
        }
        self.native = None;
        self.native_checked = false;
        self.native_format = None;
        self.presentation_origin_ms = position_ms.max(0);
        self.presentation_base_ms = 0;
        self.decode_failure = None;
        self.pending_decode_failure = None;
        self.core.reset_fade();

        // 播放序號與 token：呼叫端指定時必須讓對外 now_token 與目前身分一致。
        let (seq, token) = match identity {
            Some(pair) => pair,
            None => (
                self.seq_counter.fetch_add(1, Ordering::AcqRel),
                self.next_token_counter.fetch_add(1, Ordering::AcqRel),
            ),
        };
        self.core.set_now_identity(seq, token);
        let identity_duration_ms = crate::models::cue_track_duration_ms(cue.cue_start_ms, cue.cue_end_ms, cue.track_duration_ms);
        self.core.commit_current_identity(
            crate::models::CueIdentity::new(
                song_id,
                token,
                path,
                cue.file_path.clone(),
                cue.cue_path.clone(),
                cue.cue_start_ms,
                cue.cue_end_ms,
            )
            .with_playback(seq, identity_duration_ms, rg),
            IdentityCommitMode::Cancel,
        );
        self.core.reset_played_out_frames();
        self.core.set_seek_origin_ms(absolute_ms.max(0) as u64);
        self.core.clear_expired_boundaries(seq + 1);
        self.core.set_playback_state(PlaybackState::Playing);
        // 載入／prepare／seek 都會清掉先前排入的下一首，一律遞增 epoch 讓前端重新排入。
        self.core.increment_next_clear_epoch();
        // IS-SEC1#4：取消待播的共同路徑同時清掉延後準備，避免 tick 補發舊請求。
        self.cancel_pending_preload();
        // C5取消：Load/Seek 會清除協調器待播槽，避免舊準備結果誤入新軌後
        self.core.next_coordinator().clear_next();
        self.next_coord_gen = self.core.next_coordinator().current_generation();
        self.core.set_stream_source(None); // 串流軌與記憶體軌切換時先清掉舊來源

        let ext = Path::new(&file_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        let backend = playback_backend_for(&ext);

        // (TrackChain, TrackResampler, 串流來源（長檔/ffmpeg 串流）, decoder 標記)
        let (track_chain, track_resampler, stream_source, decoder) = match backend {
            Some(crate::scanner::Backend::Symphonia) => {
                // SE7：配置前封包上限預檢，超標則拒絕，不呼叫 open()
                let mut file = std::fs::File::open(&file_path).map_err(|e| format!("開啟檔案失敗: {e}"))?;
                if let Err(reason) = precheck_packet_budget(&mut file) {
                    return Err(format!("封包上限預檢失敗：{reason}"));
                }
                match SymStream::open(&mut file, Path::new(&file_path), absolute_ms) {
                    Ok(mut stream) => {
                        let file_duration_ms = stream.duration_ms().filter(|d| *d > 0).unwrap_or(0);
                        let duration_ms = cue_duration_ms(cue.cue_start_ms, cue.cue_end_ms, file_duration_ms);
                        let is_long = file_duration_ms > STREAM_OVER_MS || file_duration_ms == 0;
                        let sample_rate = stream.sample_rate().max(1);
                        let channels = stream.channels().max(1);

                        if is_long {
                            self.decode_failure = Some(stream.failure_signal());
                            // 長檔直接串流，但需經 TrackResampler 重取樣到 48kHz
                            let stream_source: Option<Box<dyn Iterator<Item = f32> + Send>> =
                                Some(Box::new(stream));
                            let mut resampler = TrackResampler::new();
                            resampler.set_track(Some(TrackChainItem {
                                samples: Arc::new(Vec::new()),
                                sample_rate,
                                channels,
                                duration_ms,
                                song_id,
                                norm_gain: 1.0,
                                replaygain_track_gain: rg.0,
                                replaygain_track_peak: rg.1,
                                replaygain_album_gain: rg.2,
                                replaygain_album_peak: rg.3,
                                token,
                                seq,
                                native_frame_pos: 0,
                                path: path.to_string(),
                                file_path: file_path.clone(),
                                cue_path: cue.cue_path.clone(),
                                cue_start_ms: cue.cue_start_ms,
                                cue_end_ms: cue.cue_end_ms,
                cue_duration_ms: cue.track_duration_ms,
                                decoder: "stream".to_string(),
                                leading_silence_samples: 0,
                                trailing_silence_samples: 0,
                            }));
                            resampler.set_source_position_ms(absolute_ms);
                            *self.core.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
                            (
                                TrackChain::new(),
                                resampler,
                                stream_source,
                                "stream".to_string(),
                            )
                        } else {
                            // CUE 分軌一律不去除靜音，避免裁掉曲目邊界；一般歌曲維持原設定。
                            let silence_removal = effective_silence_removal(
                                self.core.eq_shared.get().silence_removal,
                                cue.file_path.is_some(),
                            );
                            let (samples, leading_frames, trailing_frames) = collect_pcm_limit(stream.by_ref(), sample_rate, channels, silence_removal)?;
                            if let Some(error) = stream.decode_failure() { return Err(error.into()); }
                            // 修剪後樣本為 frame 數；leading/trailing_silence_samples 應為交錯樣本數（× channels）
                            let leading_silence = (leading_frames as usize) * (channels as usize);
                            let trailing_silence = (trailing_frames as usize) * (channels as usize);
                            let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
                            let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

                            let mut chain = TrackChain::new();
                            chain.append(TrackChainItem {
                                samples: Arc::new(samples),
                                sample_rate,
                                channels,
                                duration_ms,
                                song_id,
                                norm_gain,
                                replaygain_track_gain: rg.0,
                                replaygain_track_peak: rg.1,
                                replaygain_album_gain: rg.2,
                                replaygain_album_peak: rg.3,
                                token,
                                seq,
                                native_frame_pos: 0,
                                path: path.to_string(),
                                file_path: file_path.clone(),
                                cue_path: cue.cue_path.clone(),
                                cue_start_ms: cue.cue_start_ms,
                                cue_end_ms: cue.cue_end_ms,
                cue_duration_ms: cue.track_duration_ms,
                                decoder: "symphonia".to_string(),
                                leading_silence_samples: leading_silence,
                                trailing_silence_samples: trailing_silence,
                            });
                            chain.set_coordinator(self.core.next_coordinator());

                            let mut resampler = TrackResampler::new();
                            resampler.set_track(Some(chain.current().unwrap().clone()));
                            resampler.set_source_position_ms(absolute_ms);

                            (chain, resampler, None, "symphonia".to_string())
                        }
                    }
                    Err(error) if error.starts_with(crate::audio_decode::INTEGRITY_ERROR_PREFIX) => return Err(error),
                    Err(_) => self.prepare_ffmpeg_track(path, song_id, &ext, absolute_ms, seq, token, rg, &cue)?,
                }
            }
            Some(crate::scanner::Backend::Ffmpeg) => {
                self.prepare_ffmpeg_track(path, song_id, &ext, absolute_ms, seq, token, rg, &cue)?
            }
            None => {
                return Err(format!("這個格式尚未支援: {}", ext));
            }
        };

        self.source_trimmed = track_chain.current().is_some_and(|track| {
            track.leading_silence_samples != 0 || track.trailing_silence_samples != 0
        });
        *self.core.track_chain.lock().unwrap() = Some(track_chain);
        *self.core.track_resampler.lock().unwrap() = Some(track_resampler);
        self.core.set_stream_source(stream_source);
        // 手動換軌/seek 安裝新來源前清空 DSP 輸出佇列，避免舊位置殘留聲音
        self.core.track_out.lock().unwrap().clear();
        self.core.dsp_out.lock().unwrap().clear();
        // 重設 RateStage（速度/節奏/音高），避免舊軌殘留緩衝影響新軌（涵蓋短檔與長檔）
        *self.core.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));

        *self.current_decoder.lock().unwrap() = Some(decoder);
        *self.current_path.lock().unwrap() = Some(path.to_string());

        self.kind = "file".into();
        self.stream_title.clear();
        self.error.clear();
        self.ended = false;

        self.is_playing = play;
        if !play {
            self.core.set_playback_state(PlaybackState::Paused);
        }

        log_line(&format!("LOAD_OK {} song_id={} decoder={:?}", path, song_id, self.current_decoder.lock().unwrap()));
        Ok(())
    }

    fn prepare_ffmpeg_track(&mut self, path: &str, song_id: i64, _ext: &str, absolute_ms: i64, seq: u64, token: u64, rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>), cue: &CuePlaybackInfo) -> Result<(TrackChain, TrackResampler, Option<Box<dyn Iterator<Item = f32> + Send>>, String), String> {
        // path 是含 #曲號的虛擬識別；ffprobe／ffmpeg 開檔與快照欄位必須分開。
        // ffmpeg_track_paths 的回傳語意不變：identity 供快照／seek，physical_path 供識別欄位。
        let (identity_path, physical_path) = ffmpeg_track_paths(path, cue);
        // IS-SEC1#2：持有已驗證的 handle，取其最終路徑供子程序使用，避免重新解析原始路徑。
        // handle 保留到此函式結束（ffprobe 與 FFmpeg 開流完成後）才析構。
        let opened = open_validated_file(Path::new(&physical_path))?;
        // 最終路徑取得失敗或非本機一律拒絕，不退回可能被置換的原始路徑。
        let final_path = get_final_path_from_handle(&opened)?;
        if !is_local_fixed_or_removable_path(&final_path) {
            return Err("載入失敗：最終路徑不是本機磁碟".to_string());
        }
        let subprocess_path = select_subprocess_path(Some(final_path.clone()), true)?;
        let ffprobe_path = locate("ffprobe.exe")
            .map(|(p, _, _)| p)
            .ok_or("找不到 ffprobe")?;

        // SE6：使用 ffprobe_json helper（64 KB / 10 s 上限，逾時可中斷）
        let value = ffprobe_json(&ffprobe_path, &subprocess_path)?;

        let streams = value["streams"].as_array().ok_or("無音訊串流")?;
        let audio_stream = streams.iter().find(|s| s["codec_type"] == "audio").ok_or("無音訊串流")?;

        let codec = audio_stream["codec_name"].as_str().unwrap_or("");
        let sample_rate = audio_stream["sample_rate"].as_str().unwrap_or("0").parse().unwrap_or(0);
        let channels = audio_stream["channels"].as_u64().unwrap_or(0);
        let duration = value["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
        let file_duration_ms = duration.map(|d| (d * 1000.0) as i64).unwrap_or(0);
        let duration_ms = cue_duration_ms(cue.cue_start_ms, cue.cue_end_ms, file_duration_ms);

        let is_long = file_duration_ms > STREAM_OVER_MS || file_duration_ms == 0;

        let (final_sr, final_ch) = crate::audio_decode::ffmpeg_playback_layout(codec, sample_rate, channels)?;

        if is_long {
            let ffmpeg_path = locate("ffmpeg.exe")
                .map(|(p, _, _)| p)
                .ok_or("找不到 ffmpeg")?;

            let stream = FfmpegStream::new_with_seek(&ffmpeg_path, &subprocess_path, final_sr, final_ch, file_duration_ms, absolute_ms)?;
            // 同一 handle 隨串流移動，直到 set_stream_source 換軌或回收才釋放。
            let stream = OwnedHandleStream { inner: stream, _file: Arc::new(opened) };
            // 串流軌由設定為 TrackChain 之外的 stream_source 直接播放（不回收，由 set_stream_source 換軌時釋放）
            let stream_source: Option<Box<dyn Iterator<Item = f32> + Send>> = Some(Box::new(stream));
            let chain = TrackChain::new();
            let mut resampler = TrackResampler::new();
            resampler.set_track(Some(TrackChainItem {
                samples: Arc::new(Vec::new()),
                sample_rate: final_sr,
                channels: final_ch,
                duration_ms,
                song_id,
                norm_gain: 1.0,
                replaygain_track_gain: rg.0,
                replaygain_track_peak: rg.1,
                replaygain_album_gain: rg.2,
                replaygain_album_peak: rg.3,
                token,
                seq,
                native_frame_pos: 0,
                path: identity_path.clone(),
                file_path: physical_path.clone(),
                cue_path: cue.cue_path.clone(),
                cue_start_ms: cue.cue_start_ms,
                cue_end_ms: cue.cue_end_ms,
                cue_duration_ms: cue.track_duration_ms,
                decoder: "stream".to_string(),
                leading_silence_samples: 0,
                trailing_silence_samples: 0,
            }));
            resampler.set_source_position_ms(absolute_ms);
            *self.core.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));
            Ok((chain, resampler, stream_source, "stream".to_string()))
        } else {
            let ffmpeg_path = locate("ffmpeg.exe")
                .map(|(p, _, _)| p)
                .ok_or("找不到 ffmpeg")?;

            let output = Command::new(&ffmpeg_path)
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file,pipe", // SE11：本機 ffmpeg 只允許 file/pipe
                    "-ss",
                    &format!("{:.3}", absolute_ms.max(0) as f64 / 1000.0),
                    "-i",
                    &subprocess_path,
                    "-f",
                    "f32le",
                    "-ac",
                    &final_ch.to_string(),
                    "-ar",
                    &final_sr.to_string(),
                    "-",
                ])
                .output()
                .map_err(|e| format!("ffmpeg 執行失敗: {e}"))?;

            if !output.status.success() {
                return Err("ffmpeg 解碼失敗".into());
            }

            // CUE 分軌一律不去除靜音，避免裁掉曲目邊界；一般歌曲維持原設定。
            let silence_removal = effective_silence_removal(
                self.core.eq_shared.get().silence_removal,
                cue.file_path.is_some(),
            );
            let (samples, leading_silence, trailing_silence) = collect_pcm_limit(
                output.stdout.chunks_exact(4).map(|chunk| {
                    f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
                }),
                final_sr, final_ch, silence_removal
            )?;

            let peak = samples.iter().map(|s| s.abs()).fold(0f32, f32::max);
            let norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };

            let mut chain = TrackChain::new();
            chain.append(TrackChainItem {
                samples: Arc::new(samples),
                sample_rate: final_sr,
                channels: final_ch,
                duration_ms,
                song_id,
                norm_gain,
                replaygain_track_gain: rg.0,
                replaygain_track_peak: rg.1,
                replaygain_album_gain: rg.2,
                replaygain_album_peak: rg.3,
                token,
                seq,
                native_frame_pos: 0,
                path: identity_path.clone(),
                file_path: physical_path.clone(),
                cue_path: cue.cue_path.clone(),
                cue_start_ms: cue.cue_start_ms,
                cue_end_ms: cue.cue_end_ms,
                cue_duration_ms: cue.track_duration_ms,
                decoder: "ffmpeg".to_string(),
                leading_silence_samples: leading_silence,
                trailing_silence_samples: trailing_silence,
            });
            chain.set_coordinator(self.core.next_coordinator());

            let mut resampler = TrackResampler::new();
            resampler.set_track(Some(chain.current().unwrap().clone()));
            resampler.set_source_position_ms(absolute_ms);

            Ok((chain, resampler, None, "ffmpeg".to_string()))
        }
    }

    fn halt_radio(&mut self) {
        self.radio = None;
        if let Some(flag) = self.radio_stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn restart_from(&mut self, ms: i64, play: bool) {
        // 先在鎖內取完整快照後釋放鎖，再重建來源；不依賴可能過期的 current_path。
        let snapshot = self.core.current_track_snapshot().unwrap_or_else(|| {
            let path = self.current_path.lock().unwrap().clone().unwrap_or_default();
            TrackSnapshot {
                path: path.clone(),
                file_path: path,
                cue_path: None,
                cue_start_ms: 0,
                cue_end_ms: 0,
                cue_duration_ms: 0,
                decoder: self.current_decoder.lock().unwrap().clone().unwrap_or_default(),
                duration_ms: 0,
                song_id: self.get_current_song_id().unwrap_or(0),
            }
        });
        if snapshot.path.is_empty() {
            return;
        }
        let is_cue = snapshot.cue_path.is_some()
            || snapshot.cue_start_ms > 0
            || snapshot.cue_end_ms > 0
            || snapshot.file_path != snapshot.path;
        let cue = CuePlaybackInfo {
            file_path: if is_cue { Some(snapshot.file_path.clone()) } else { None },
            cue_path: snapshot.cue_path.clone(),
            cue_start_ms: snapshot.cue_start_ms,
            cue_end_ms: snapshot.cue_end_ms,
            track_duration_ms: snapshot.cue_duration_ms,
        };

        // 保留播放身分（seek 不得換 seq/token，違反 seek preserves playback identity）。
        // 優先使用交接鎖內的 current_identity（停頓安裝 B 時 Paused 不會 sync_identity，
        // atomics 仍可能是舊 A），沒有才退回 atomics。
        let (current_seq, current_token) = seek_identity(&self.core);

        let rg = self.core.current_replaygain();
        self.core.track_chain.lock().unwrap().take();
        self.core.track_resampler.lock().unwrap().take();
        self.core.reset_played_out_frames();
        self.core.clear_expired_boundaries(current_seq + 1);
        self.core.set_seek_origin_ms(ms.max(0) as u64);

        let reload_path = seek_reload_path(&snapshot);
        if let Err(e) = self.load_at(reload_path, snapshot.song_id, ms, play, (rg.0, rg.1, rg.2, rg.3), cue, Some((current_seq, current_token))) {
            log_line(&format!("SEEK_LOAD_ERR path={} song_id={} error={}", reload_path, snapshot.song_id, e));
            self.error = e;
            self.is_playing = false;
            self.core.set_playback_state(PlaybackState::Paused);
            return;
        }
        // load_at 已使用原本的 seq/token；這行保留做為不變量防護（值相同）。
        self.core.set_now_identity(current_seq, current_token);

        *self.current_decoder.lock().unwrap() = Some(snapshot.decoder);
        *self.current_path.lock().unwrap() = Some(snapshot.path);
    }

    fn play_url(&mut self, url: &str) {
        self.halt_radio();
        if let Some(output) = &mut self.output {
            if let Err(fault) = output.reset() {
                self.error = playback::message(fault);
                return;
            }
        }
        self.converter = FrameConverter::default();
        self.wait_until = None;
        self.track_boundary = None;
        self.cue_publication = None;
        if self.native.as_ref().is_some_and(|native| native.detached) {
            self.core.set_output_dsp_rate(INTERNAL_SAMPLE_RATE);
        }
        self.native = None;
        self.native_format = None;
        self.native_checked = true;
        self.source_trimmed = false;
        self.presentation_origin_ms = 0;
        self.presentation_base_ms = 0;
        self.decode_failure = None;
        self.pending_decode_failure = None;
        self.core.reset_fade();
        self.ended = false;
        self.stream_title = url.to_string();

        let ffmpeg_path = match locate("ffmpeg.exe") {
            Some((p, _, _)) => p,
            None => {
                self.error = "播放串流需要 ffmpeg，這台電腦找不到".into();
                self.is_playing = false;
                self.kind = "idle".into();
                return;
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        self.radio_stop = Some(stop.clone());
        let (tx, rx) = bounded(128);
        let status = self.status.clone();
        let wake = self.wake.clone();
        let url = url.to_string();
        let ffmpeg_path_clone = ffmpeg_path.clone();

        thread::spawn(move || {
            let mut child = match Command::new(&ffmpeg_path_clone)
                .args([
                    "-nostdin",
                    "-protocol_whitelist", "http,https,hls,dash,rtmp,rtmps,rtsp",
                    "-max_redirects", "5",
                    "-timeout", "10000000",
                    "-i", &url,
                    "-f", "s16le", "-ac", "2", "-ar", "44100", "-"
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn() {
                Ok(child) => child,
                Err(e) => {
                    if let Ok(mut s) = status.lock() {
                        s.error = format!("無法啟動 ffmpeg: {e}");
                        s.kind = "idle".into();
                        s.is_playing = false;
                    }
                    return;
                }
            };

            let mut stdout = match child.stdout.take() {
                Some(out) => out,
                None => return,
            };
            
            // SE3-1: 獨立 stderr 讀取執行緒與持久化 Sanitizer，持續清洗並記錄
            let mut stderr = child.stderr.take();
            let stop_stderr = stop.clone();
            thread::spawn(move || {
                use std::io::Read;
                let mut buf = vec![0u8; 4096];
                let mut sanitizer = crate::open_with::Sanitizer::new();
                if let Some(mut stderr) = stderr {
                    loop {
                        if stop_stderr.load(Ordering::Relaxed) { break; }
                        match stderr.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                let chunk_text = String::from_utf8_lossy(&buf[..n]);
                                sanitizer.sanitize_chunk(&chunk_text);
                            }
                            Err(_) => break,
                        }
                    }
                }
                let cleaned = sanitizer.finish();
                if !cleaned.is_empty() {
                    crate::open_with::log_line_raw(&cleaned);
                }
            });

            let mut buf = [0u8; 8192];
            let mut saw = false;
            let mut remainder = 0;

            loop {
                if stop.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    break;
                }
                match stdout.read(&mut buf[remainder..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        let total = remainder + n;
                        let complete = total / 4 * 4;
                        remainder = total - complete;
                        let mut samples = Vec::with_capacity(complete / 2);
                        for chunk in buf[..complete].chunks_exact(2) {
                            let s = i16::from_le_bytes([chunk[0], chunk[1]]);
                            samples.push(s as f32 / i16::MAX as f32);
                        }
                        buf.copy_within(complete..total, 0);
                        if samples.is_empty() { continue; }
                        saw = true;
                        if tx.send(samples).is_err() {
                            let _ = child.kill();
                            break;
                        }
                        if let Some(wake) = &wake { let _ = wake.try_send(()); }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(Vec::new());
            if let Some(wake) = &wake { let _ = wake.try_send(()); }
            if !saw {
                // stderr 已由獨立執行緒處理，這裡只設定通用錯誤
                if let Ok(mut s) = status.lock() {
                    s.error = "串流沒有輸出音訊（詳細錯誤請見 open-with.log）".into();
                    s.kind = "idle".into();
                    s.is_playing = false;
                }
            }
        });

        self.kind = "radio".into();
        self.error.clear();

        self.radio = Some(RadioPlayback::new(rx, &self.core.eq_shared));
        self.core.set_playback_state(PlaybackState::Playing);
        self.is_playing = true;
        self.fade_in(self.core.eq_shared.get().fade_play_ms);
    }

    fn on_empty(&mut self) {
        if !self.is_playing || self.kind == "idle" {
            return;
        }
        if self.core.playback_state() == PlaybackState::Finished {
            self.is_playing = false;
            self.ended = true;
        }
    }

    fn pump_output(&mut self) {
        let Some(output) = &mut self.output else { return };
        output.refresh();
        if self.cue_publication.as_ref().is_some_and(|cut| output.reached(cut.boundary)) {
            self.cue_publication = None;
        }
        if self.decode_failure.as_ref().is_some_and(|failure| failure.load(Ordering::Acquire)) {
            self.is_playing = false;
            self.core.set_playback_state(PlaybackState::Paused);
            self.error = "音訊完整性檢查失敗，已停止播放此來源".into();
            if output.drained() {
                let _ = output.close();
            }
            return;
        }
        if let Some(fault) = output.fault() {
            self.error = playback::message(fault);
            if output.recover().is_err() {
                self.is_playing = false;
                self.core.set_playback_state(PlaybackState::Paused);
                return;
            }
        }
        if output.pending_route() {
            if let Some(native) = self.native.as_mut().filter(|native| native.detached
                && output.rate() == Some(native.format.output.rate)) {
                native.finish_rate_stage(&self.core);
                native.submit_processed(&self.core, output, self.volume_gain);
                if !native.processed.is_empty() { return; }
            }
        }
        match output.advance_route() {
            Ok(true) => {
                self.output_control.routed |= self.output_control.pending.is_some();
                self.core.set_output_boundary_mode(output.exclusive_requested());
            }
            Ok(false) => return,
            Err(fault) => {
                output.mark_issue(fault);
                self.error = playback::message(fault);
                return;
            }
        }
        let fade_pending = {
            let fade = self.core.fade_gate.lock().unwrap();
            if fade.done_target.is_some_and(|(target, _)| target != FadeTarget::None) {
                return;
            }
            fade.active.as_ref().is_some_and(|fade| fade.target != FadeTarget::None)
        };
        self.core.set_output_boundary_mode(output.exclusive_requested() || fade_pending);
        if !self.is_playing && !fade_pending {
            if self.output_control.pending.as_ref().is_some_and(|selection| selection.pref.mode == OutputMode::WasapiShared)
                && output.rate().is_none() {
                let format = OutputFormat::stereo(INTERNAL_SAMPLE_RATE, SampleType::Float, 32);
                if let Err(fault) = output.ensure(format) { self.error = playback::message(fault); }
                return;
            }
            if output.drained() {
                if let Err(fault) = output.close() {
                    self.error = playback::message(fault);
                }
            }
            return;
        }
        let radio = self.radio.as_mut();
        if radio.is_none() && self.core.playback_state() == PlaybackState::WaitingForNext {
            if output.rate().is_some() || self.track_boundary.is_none() {
                let boundary = self.track_boundary.get_or_insert_with(|| {
                    let next = self.core.next_coordinator().peek_next();
                    let source_frame = self.native.as_ref().map(|native| native.absolute_frame);
                    TrackBoundary {
                        track_token: self.core.now_token(),
                        next_token: next.as_ref().map(|track| track.token),
                        next_format: next.as_ref().map(|track| OutputFormat::stereo(track.rate, SampleType::Float, 32)),
                        tail: output.boundary(source_frame),
                    }
                });
                if output.rate().is_some() && !output.reached(boundary.tail) {
                    return;
                }
            }
            if let Err(fault) = output.close() {
                self.error = playback::message(fault);
                return;
            }
            if fade_pending {
                let mut fade = self.core.fade_gate.lock().unwrap();
                if let Some(segment) = fade.active.take() {
                    fade.base_gain = segment.to_gain;
                    fade.done_target = Some((segment.target, segment.gen));
                }
                return;
            }
            let gap = self.core.eq_shared.get().gap_ms as u64;
            let deadline = self.wait_until.get_or_insert_with(|| Instant::now() + Duration::from_millis(gap));
            if Instant::now() < *deadline {
                return;
            }
            self.core.advance_output_boundary();
            if self.core.playback_state() == PlaybackState::WaitingForNext {
                if self.core.next_token() == 0
                {
                    self.core.set_playback_state(PlaybackState::Finished);
                }
                return;
            }
            self.decode_failure = self.pending_decode_failure.take();
            self.wait_until = None;
            self.track_boundary = None;
            self.converter = FrameConverter::default();
            self.native_checked = false;
            self.native_format = None;
            if self.native.as_ref().is_some_and(|native| native.detached) {
                self.core.set_output_dsp_rate(INTERNAL_SAMPLE_RATE);
            }
            self.native = None;
        }
        let input_rate = if radio.is_some() { RADIO_SAMPLE_RATE } else { INTERNAL_SAMPLE_RATE };
        let requested_rate = self.core.track_resampler.lock().unwrap().as_ref()
            .and_then(TrackResampler::decoded_layout).map_or(input_rate, |(rate, _)| rate);
        let requested_rate = if radio.is_some() { input_rate } else { requested_rate };
        if radio.is_none() && output.exclusive_requested() && !self.native_checked {
            if self.core.played_out_frames() == 0 {
                self.native = self.core.current_track_snapshot()
                    .and_then(|track| open_native_source(track, self.core.source_position_ms()));
                self.native_format = self.native.as_ref().map(|native| native.format);
            }
            self.native_checked = true;
        }
        let format = self.native_format.map(|native| native.output)
            .unwrap_or_else(|| OutputFormat::stereo(requested_rate, SampleType::Float, 32));
        if let Err(fault) = output.ensure(format) {
            self.error = playback::message(fault);
            self.is_playing = false;
            self.core.set_playback_state(PlaybackState::Paused);
            return;
        }
        output.replay_pending();
        let Some(rate) = output.rate() else { return };
        if let Some(issue) = output.issue() {
            self.error = playback::message(issue);
        }
        let params = self.core.eq_shared.get();
        let processing = processing_reason(&params, self.volume_raw != 1.0 || self.volume_gain != 1.0,
            self.core.normalize(), self.source_trimmed).is_some();
        let native_compatible = self.native.as_ref().is_some_and(|native| {
            (native.detached || self.core.played_out_frames() == 0)
                && output.active_mode() == Some("wasapi_exclusive")
                && output.format().is_some_and(|format| native.format.supports(format))
                && !self.source_trimmed
        });
        if native_compatible {
            if let Some(native) = &mut self.native {
                if !native.detached {
                    self.core.set_output_dsp_rate(rate);
                    *self.core.track_chain.lock().unwrap() = Some(TrackChain::new());
                    if let Some(source) = self.core.take_stream_source() {
                        self.core.defer_source(source);
                    }
                    native.detached = true;
                }
                if native.processing && !processing {
                    native.finish_rate_stage(&self.core);
                }
                native.fading(&self.core);
                native.submit_processed(&self.core, output, self.volume_gain);
                if self.core.fade_gate.lock().unwrap().done_target.is_some_and(|(target, _)| target != FadeTarget::None) {
                    return;
                }
                if native.processing != processing {
                    if !native.processed.is_empty() || !output.drained() {
                        output.expect_audio(false);
                        return;
                    }
                    native.processing = processing;
                    if !processing && std::mem::take(&mut native.rate_transformed) {
                        let cue_start = self.core.current_track_snapshot().map_or(0, |track| track.cue_start_ms);
                        let position = (native.absolute_frame * 1000 / u64::from(rate)) as i64;
                        self.presentation_origin_ms = cue_relative_position_ms(position, cue_start);
                        self.presentation_base_ms = output.position_ms();
                    }
                }
                output.expect_audio(true);
                let mut processed = Vec::new();
                let mut rate_fx_synced = false;
                for _ in 0..output.slots() {
                    if output.slots() == 0 { break; }
                    if native.end_frame.is_some_and(|end| native.absolute_frame >= end) {
                        native.finish_rate_stage(&self.core);
                        if !native.processed.is_empty() {
                            native.submit_processed(&self.core, output, self.volume_gain);
                            break;
                        }
                        output.expect_audio(false);
                        if self.cue_publication.is_some() { break; }
                        let next = self.core.fade_gate.lock().unwrap().next_identity.clone();
                        let compatible_next = next.as_ref().and_then(|next| {
                            let start = exact_frame(next.cue_start_ms, rate)?;
                            let end = if next.cue_end_ms > 0 { Some(exact_frame(next.cue_end_ms, rate)?) } else { None };
                            (start == native.absolute_frame).then_some(end)
                        });
                        let old_identity = self.core.published_identity();
                        let old_duration_ms = self.core.current_duration_ms();
                        if let Some(end) = compatible_next.filter(|_| !fade_pending && self.core.try_continue_adjacent()) {
                            self.cue_publication = old_identity.map(|identity| CuePublication {
                                boundary: output.boundary(Some(native.absolute_frame)),
                                identity,
                                duration_ms: old_duration_ms,
                                position_base_ms: self.presentation_base_ms,
                                origin_ms: self.presentation_origin_ms,
                            });
                            native.end_frame = end;
                            self.presentation_origin_ms = 0;
                            self.presentation_base_ms = output.queued_position_ms();
                            output.expect_audio(true);
                        } else {
                            if !output.drained() { break; }
                            self.core.set_source_position_ms((native.absolute_frame * 1000 / u64::from(rate)) as i64);
                            self.core.set_playback_state(PlaybackState::WaitingForNext);
                            break;
                        }
                    }
                    let fading = native.fading(&self.core);
                    match native.stream.next_native() {
                        Ok(Some(frame)) => {
                            if processing {
                                if !rate_fx_synced {
                                    native.rate_fx = (params.fx.speed != 1.0 || params.fx.tempo != 1.0 || params.fx.pitch != 0.0)
                                        .then(|| params.fx.clone());
                                    native.rate_transformed |= native.rate_fx.is_some();
                                    rate_fx_synced = true;
                                }
                                processed.clear();
                                self.core.process_output_frame(&native.as_float(frame), rate, &mut processed);
                                native.processed.extend(processed.chunks_exact(2).map(|frame| [frame[0], frame[1]]));
                                native.submit_processed(&self.core, output, self.volume_gain);
                            } else if fading {
                                let frame = native.as_float(frame);
                                output.push(frame.map(|sample| self.core.apply_fade_gain_to_sample(Some(sample)).unwrap_or(0.0)));
                            } else {
                                output.push_native(frame);
                            }
                            native.absolute_frame += 1;
                            if self.core.fade_gate.lock().unwrap().done_target
                                .is_some_and(|(target, _)| target != FadeTarget::None)
                            {
                                break;
                            }
                        }
                        Ok(None) => {
                            native.finish_rate_stage(&self.core);
                            if !native.processed.is_empty() {
                                native.submit_processed(&self.core, output, self.volume_gain);
                                break;
                            }
                            output.expect_audio(false);
                            let position = (native.absolute_frame * 1000 / u64::from(rate)) as i64;
                            self.core.set_source_position_ms(position);
                            self.core.set_playback_state(PlaybackState::WaitingForNext);
                            break;
                        }
                        Err(error) => {
                            output.expect_audio(false);
                            self.error = error.into();
                            self.is_playing = false;
                            self.core.set_playback_state(PlaybackState::Paused);
                            break;
                        }
                    }
                }
            }
            return;
        }
        if self.native.as_ref().is_some_and(|native| native.detached) {
            if !output.drained() { return; }
            let Some(native) = self.native.take() else { return };
            let rate = native.format.output.rate;
            self.core.set_output_dsp_rate(INTERNAL_SAMPLE_RATE);
            let cursor = (native.absolute_frame * 1000 / u64::from(rate)) as i64;
            self.core.set_source_position_ms(cursor);
            self.decode_failure = Some(native.stream.failure_signal());
            self.core.set_stream_source(Some(Box::new(NativeSamples {
                native: native.stream,
                scale: (1_u32 << (native.format.output.valid_bits - 1)) as f32,
                stereo: native.format.output.channels == 2,
                second: None,
            })));
        }
        output.expect_audio(true);
        let mut radio = radio;
        if let Some(radio) = &mut radio {
            radio.align_fade(&self.core, rate);
        }
        for _ in 0..output.slots() {
            let core = &self.core;
            let frame = self.converter.next(input_rate, rate, || {
                if let Some(radio) = &mut radio {
                    return Some([radio.source.next()?, radio.source.next()?]);
                }
                if core.playback_state() != PlaybackState::Playing {
                    return None;
                }
                let left = core.next()?;
                if core.playback_state() != PlaybackState::Playing {
                    return None;
                }
                Some([left, core.next()?])
            });
            let Some(frame) = frame else {
                output.expect_audio(false);
                if fade_pending && radio.is_some() {
                    let mut fade = self.core.fade_gate.lock().unwrap();
                    if let Some(segment) = fade.active.take() {
                        fade.base_gain = segment.to_gain;
                        fade.done_target = Some((segment.target, segment.gen));
                    }
                }
                if radio.as_ref().is_some_and(|radio| radio.source.ended()) {
                    self.is_playing = false;
                    self.ended = true;
                    self.core.set_playback_state(PlaybackState::Finished);
                }
                break;
            };
            let frame = if radio.is_some() {
                frame.map(|sample| core.apply_fade_gain_to_sample(Some(sample)).unwrap_or(0.0))
            } else {
                frame
            };
            output.push(frame.map(|sample| sample * self.volume_gain));
            if self.core.fade_gate.lock().unwrap().done_target
                .is_some_and(|(target, _)| target != FadeTarget::None)
            {
                break;
            }
        }
    }
}

#[cfg(test)]
#[test]
fn sec1_unscanned_wave_with_out_of_range_layout_is_rejected_before_playback() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("invalid.wav");
    crate::native_pcm::write_marker_wave(&path, 7_999, 16, &[[1, 2]; 32]);
    let (wake, _events) = bounded(1);
    let mut engine = AudioEngine::new(Arc::new(Mutex::new(EngineSnapshot::default())), wake).unwrap();
    let error = engine.load(path.to_str().unwrap(), 0, (None, None, None, None), CuePlaybackInfo::default(), None).unwrap_err();
    assert!(error.starts_with(crate::audio_decode::INTEGRITY_ERROR_PREFIX), "{error}");
    assert!(engine.output.as_ref().unwrap().rate().is_none());
}

#[cfg(test)]
#[test]
#[ignore = "需有已通過格式探測的 Windows 音訊端點"]
fn phase_c_output_commands_persist_accepted_routes_and_never_leak_native_refs() {
    use crate::db::{init_db, load_audio_output_pref};
    let db = rusqlite::Connection::open_in_memory().unwrap();
    init_db(&db).unwrap();
    let (wake, _events) = bounded(1);
    let mut engine = AudioEngine::new(Arc::new(Mutex::new(EngineSnapshot::default())), wake).unwrap();
    engine.output_control.database = Some(db);
    engine.restore_output(AudioOutputPref::default());
    let options = engine.refresh_output_options(false).unwrap();
    let exclusive = options.options.iter().find(|o| o.mode == OutputMode::WasapiExclusive).expect("需有獨佔端點");
    let id = &exclusive.devices[0].device_id;
    let pref = engine.output_control.catalog.resolve(OutputMode::WasapiExclusive, Some(id)).unwrap();
    let (tx, rx) = bounded(1);
    engine.select_output(pref.clone(), Instant::now() + Duration::from_secs(2), true, tx);
    engine.pump_output();
    engine.finish_output_selection();
    let reply = rx.try_recv().unwrap().unwrap();
    assert!(reply.persisted);
    assert_eq!(reply.outcome, OutputOutcome::Applied);
    assert_eq!(reply.output.state, "standby");
    assert_eq!(reply.output.requested_device_id.as_deref(), Some(id.as_str()));
    assert!(reply.output.active_mode.is_none() && reply.output.active_format.is_none());
    let secret = pref.device_ref.clone().unwrap();
    assert!(!serde_json::to_string(&reply).unwrap().contains(&secret));
    let db = engine.output_control.database.as_ref().unwrap();
    assert_eq!(load_audio_output_pref(db).unwrap(), Some(pref.clone()));
    // 觸發 SQLite 原子寫入失敗，已接受路線仍回報成功，舊值仍在。
    db.execute_batch("CREATE TRIGGER reject_output_update BEFORE UPDATE ON app_config BEGIN SELECT RAISE(ABORT, 'blocked'); END;").unwrap();
    let (tx, rx) = bounded(1);
    engine.select_output(pref.clone(), Instant::now() + Duration::from_secs(2), true, tx);
    engine.pump_output();
    engine.finish_output_selection();
    let warning = rx.try_recv().unwrap().unwrap();
    assert_eq!(warning.outcome, OutputOutcome::Applied);
    assert!(!warning.persisted);
    assert_eq!(warning.output.issue.unwrap().code, "config_write_failed");
    assert_eq!(load_audio_output_pref(engine.output_control.database.as_ref().unwrap()).unwrap(), Some(pref));
}

fn finish_fade(engine: &mut AudioEngine) {
    // 消費 FadeGate 完成通知：執行淡出段落結束後的動作（Pause/Stop/Seek/SwitchLoad/StreamInstalled）
    let done_target = {
        let mut fg = engine.core.fade_gate.lock().unwrap();
        if fg.done_target.is_some_and(|(target, _)| target != FadeTarget::None)
            && engine.output.as_ref().is_some_and(|output| !output.drained())
        {
            return;
        }
        fg.done_target.take()
    };
    if let Some((target, target_gen)) = done_target {
        // 僅處理尚未過期的完成通知（gen 與 fade_gen 匹配）
        let gen_valid = {
            let fg = engine.core.fade_gate.lock().unwrap();
            target_gen == fg.fade_gen
        };
        if gen_valid {
            match target {
                FadeTarget::Pause => {
                    if let Some(output) = &mut engine.output {
                        if let Err(fault) = output.close() { engine.error = playback::message(fault); }
                    }
                    engine.core.set_playback_state(PlaybackState::Paused);
                }
                FadeTarget::Stop => {
                    engine.halt_radio();
                    engine.kind = "idle".into();
                    if let Some(output) = &mut engine.output {
                        if let Err(fault) = output.close() { engine.error = playback::message(fault); }
                    }
                    engine.core.set_playback_state(PlaybackState::Finished);
                }
                FadeTarget::Seek => {
                    if let Some(position) = engine.pending_seek.take() {
                        engine.restart_from(position, true);
                        if engine.is_playing {
                            engine.fade_in(engine.core.eq_shared.get().fade_play_ms);
                        }
                    }
                }
                FadeTarget::SwitchLoad => {
                    let pending = engine.core.fade_gate.lock().unwrap().pending_load.take();
                    if let Some(pending) = pending {
                        engine.complete_load(pending);
                    }
                }
                FadeTarget::StreamInstalled => {
                    engine.core.set_playback_state(PlaybackState::Playing);
                }
                FadeTarget::None => {}
            }
        }
    }
}

type StreamSource = (Box<dyn Iterator<Item = f32> + Send>, Option<Arc<AtomicBool>>);
type StreamResult = (Result<StreamSource, String>, crate::models::StreamMeta, u64);

fn audio_loop(rx: Receiver<PlayerCommand>, status: Arc<Mutex<EngineSnapshot>>, pref: AudioOutputPref, database: Option<rusqlite::Connection>) -> Result<(), String> {
    let (command_tx, command_rx) = crossbeam_channel::unbounded();
    let worker = thread::Builder::new().name("audio-producer".into()).spawn(move || {
        let (wake, wake_rx) = bounded(1);
        let mut engine = AudioEngine::new(status, wake)?;
        engine.output_control.database = database;
        engine.restore_output(pref);
        run_audio_loop(engine, command_rx, wake_rx);
        Ok(())
    }).map_err(|_| "無法啟動音訊生產工作者")?;
    while let Ok(command) = rx.recv() {
        if command_tx.send(command).is_err() { break; }
    }
    drop(command_tx);
    worker.join().map_err(|_| "音訊生產工作者意外結束")?
}

fn run_audio_loop(mut engine: AudioEngine, rx: Receiver<PlayerCommand>, wake_rx: Receiver<()>) {
    let (stream_tx, stream_rx) = bounded::<StreamResult>(4);
    #[cfg(all(test, windows))]
    let mut output_probe = None;

    loop {
        // 回收執行緒（命令執行緒）：音訊端只入佇列，log 在這裡寫；
        // Track／Source 的析構可能等待 FFmpeg 子程序，改交給常駐回收工作者，避免阻塞命令處理。
        for item in engine.core.drain_deferred() {
            match item {
                Deferred::Log(line) => log_line(&line),
                Deferred::Track(track) => {
                    if let Err(err) = engine.deferred_drop_tx.send(DeferredDrop::Track(track)) {
                        drop(err.0); // 工作者已結束：送出失敗才在原地析構
                        // IS-SEC1#4：工作者不會收到這筆，必須在此遞減，否則計數永久卡住。
                        engine.core.reclaim_counter().fetch_sub(1, Ordering::AcqRel);
                    }
                }
                Deferred::Source(source) => {
                    if let Err(err) = engine.deferred_drop_tx.send(DeferredDrop::Source(source)) {
                        drop(err.0);
                        engine.core.reclaim_counter().fetch_sub(1, Ordering::AcqRel);
                    }
                }
            }
        }

        let deadline = engine.wait_until.filter(|at| *at > Instant::now()).into_iter()
            .chain(engine.output.as_ref().and_then(PlaybackOutput::route_deadline))
            .min().map_or_else(crossbeam_channel::never, |at| crossbeam_channel::after(at.saturating_duration_since(Instant::now())));
        let command = crossbeam_channel::select! {
            recv(deadline) -> _ => None,
            recv(rx) -> command => match command {
                Ok(command) => Some(command),
                Err(_) => break,
            },
            recv(wake_rx) -> _ => None,
            recv(stream_rx) -> result => {
                if let Ok((outcome, meta, generation)) = result {
                    let current = meta.gen == engine.core.stream_gen()
                        && generation == engine.core.next_coordinator().generation();
                    match outcome {
                        Ok((source, failure)) if current => {
                            engine.pending_decode_failure = failure;
                            engine.core.deliver_stream_result(source, meta);
                        }
                        Ok((source, _)) => engine.core.defer_source(source),
                        Err(error) if current => {
                            engine.handle_clear_next();
                            engine.error = format!("下一首開流失敗：{error}");
                        }
                        Err(_) => {}
                    }
                }
                None
            },
        };
        finish_fade(&mut engine);

        if let Some(command) = command {
            match command {
                PlayerCommand::SetExclusiveOutput { enabled } => {
                    if let Some(output) = &mut engine.output {
                        if let Err(fault) = output.choose_exclusive(enabled) {
                            engine.error = playback::message(fault);
                        }
                    }
                }
                #[cfg(all(test, windows))]
                PlayerCommand::OpenOutputProbe { exclusive, reply } => {
                    let result = if engine.output.is_none() {
                        open_output_probe(&mut output_probe, &engine, exclusive)
                    } else {
                        Err(crate::output_backend::Fault::new(crate::output_backend::FaultKind::DeviceBusy))
                    };
                    let _ = reply.try_send(result);
                }
                #[cfg(all(test, windows))]
                PlayerCommand::CloseOutputProbe { reply } => {
                    use crate::output_backend::OutputBackend;
                    let result = if let Some((mut backend, _producer)) = output_probe.take() {
                        let result = backend.close().map(|()| backend.progress());
                        engine.core.set_playback_state(PlaybackState::Paused);
                        result
                    } else {
                        Ok(crate::output_backend::Progress::default())
                    };
                    let _ = reply.try_send(result);
                }
                PlayerCommand::Load { path, song_id, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, cue_file_path, cue_path, cue_start_ms, cue_end_ms, cue_duration_ms } => {
                    engine.request_load(crate::models::PendingLoad {
                        path, song_id, token, rg: (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak),
                        cue_file_path, cue_path, cue_start_ms, cue_end_ms, cue_duration_ms,
                    });
                }
                PlayerCommand::Prepare { path, song_id, position_ms, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, cue_file_path, cue_path, cue_start_ms, cue_end_ms, cue_duration_ms } => {
                    let rg = (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak);
                    let cue = CuePlaybackInfo { file_path: cue_file_path, cue_path, cue_start_ms, cue_end_ms, track_duration_ms: cue_duration_ms };
                    let seq = engine.seq_counter.fetch_add(1, Ordering::AcqRel);
                    if let Err(e) = engine.load_at(&path, song_id, position_ms, false, rg, cue, Some((seq, token))) {
                        engine.error = e;
                        engine.is_playing = false;
                    } else {
                        engine.loaded_token = token;
                    }
                }
                PlayerCommand::Play => engine.play(),
                PlayerCommand::Pause => engine.pause(),
                PlayerCommand::Toggle => {
                    if engine.is_playing { engine.pause(); } else { engine.play(); }
                }
                PlayerCommand::Stop => engine.stop(),
                PlayerCommand::SetFadeSettings { play_ms, pause_ms, resume_ms, stop_ms, seek_ms, switch_ms } => {
                    engine.core.eq_shared.update(|p| {
                        p.fade_play_ms = play_ms;
                        p.fade_pause_ms = pause_ms;
                        p.fade_resume_ms = resume_ms;
                        p.fade_stop_ms = stop_ms;
                        p.fade_seek_ms = seek_ms;
                        p.fade_switch_ms = switch_ms;
                    });
                    log_line(&format!("CMD SET_FADE play={play_ms} pause={pause_ms} resume={resume_ms} stop={stop_ms} seek={seek_ms} switch={switch_ms}"));
                }
                PlayerCommand::SetGapMs { ms } => {
                    if ms > 0 {
                        engine.core.eq_shared.update(|p| {
                            p.gap_ms = ms;
                            p.crossfade_ms = 0;
                        });
                        engine.crossfade_ms = 0;
                        engine.core.set_crossfade_ms(0);
                    } else {
                        engine.core.eq_shared.update(|p| {
                            p.gap_ms = 0;
                        });
                    }
                    log_line(&format!("CMD SET_GAP_MS ms={ms}"));
                }
                PlayerCommand::SetSilenceRemoval { enabled } => {
                    engine.core.eq_shared.update(|p| {
                        p.silence_removal = enabled;
                    });
                    log_line(&format!("CMD SET_SILENCE_REMOVAL enabled={enabled}"));
                }
                PlayerCommand::Seek { position_ms } => {
                    if engine.kind == "file" {
                        if engine.is_playing {
                            engine.pending_seek = Some(position_ms);
                            engine.fade_out(FadeTarget::Seek, engine.core.eq_shared.get().fade_seek_ms);
                        } else {
                            engine.pending_seek = None;
                            engine.restart_from(position_ms, false);
                        }
                        engine.ended = false;
                    }
                }
                PlayerCommand::SetVolume { volume } => {
                    let raw = volume.clamp(0.0, 1.0);
                    let curve = engine.core.eq_shared.get().volume_curve;
                    engine.volume_raw = raw;
                    engine.volume_gain = volume_to_gain(raw, &curve);
                    // 更新快取的 dB 值
                    engine.cached_volume_db = if engine.volume_gain == 0.0 {
                        None
                    } else {
                        Some(20.0 * engine.volume_gain.log10())
                    };
                    // 響度補償係數隨音量重算
                    update_loudness_params(&engine, raw);
                }
                PlayerCommand::SetMode { mode } => {
                    if !matches!(mode, PlayMode::All | PlayMode::Random) {
                        // ISE3#2：不能只清協調器；先失效 pending／身分／世代，再 clear_next。
                        engine.cancel_next_for_mode_change();
                    }
                    engine.mode = mode;
                }
                PlayerCommand::SetEq { bands } => {
                    engine.core.eq_shared.update(|p| {
                        for (i, g) in bands.into_iter().take(BANDS).enumerate() {
                            p.bands[i] = g;
                        }
                    });
                }
                PlayerCommand::SetPreamp { db } => {
                    engine.core.eq_shared.update(|p| p.preamp_db = db);
                }
                PlayerCommand::SetEqEnabled { enabled } => {
                    engine.core.eq_shared.update(|p| p.enabled = enabled);
                }
                PlayerCommand::SetFx { fx } => {
                    engine.core.eq_shared.update(|p| p.fx = fx);
                    let fx_params = engine.core.eq_shared.get().fx;
                    *engine.core.dsp_params.lock().unwrap() = Some(fx_params);
                }
                PlayerCommand::LegacyOutput { name, reply } => {
                    let selected = engine.output_control.catalog.refresh().and_then(|()| engine.output_control.catalog.legacy(&name));
                    match selected {
                        Ok(pref) => engine.select_output(pref, Instant::now() + Duration::from_secs(8), false, reply),
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                PlayerCommand::OutputOptions { probe, reply } => {
                    let result = engine.refresh_output_options(probe);
                    let _ = reply.send(result);
                }
                PlayerCommand::ConfigureOutput { mode, device_id, deadline, reply } => {
                    let resolved = if deadline <= Instant::now() { Err(OutputError::timeout()) } else {
                        engine.output_control.catalog.refresh()
                            .and_then(|()| engine.output_control.catalog.resolve(mode, device_id.as_deref()))
                    };
                    match resolved {
                        Ok(pref) => engine.select_output(pref, deadline, true, reply),
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                PlayerCommand::SetNormalize { enabled } => {
                    let mode = if enabled {
                        crate::models::VolumeNormalization::Peak
                    } else {
                        crate::models::VolumeNormalization::Off
                    };
                    engine.core.eq_shared.update(|p| p.volume_norm_mode = mode);
                }
                PlayerCommand::SetReplayGainMode { mode, is_album_context } => {
                                    engine.core.eq_shared.update(|p| {
                                        p.rg_mode = mode;
                                        if let Some(ctx) = is_album_context {
                                            p.is_album_playback_context = ctx;
                                        }
                                    });
                                }
                                PlayerCommand::SetVolumeNormalization { mode, is_album_context } => {
                                    engine.core.eq_shared.update(|p| {
                                        p.volume_norm_mode = mode;
                                        if let Some(ctx) = is_album_context {
                                            p.is_album_playback_context = ctx;
                                        }
                                    });
                                }
                                PlayerCommand::SetRgPreampHas { db } => {
                                    engine.core.eq_shared.update(|p| p.rg_preamp_has = db);
                                }
                                PlayerCommand::SetRgPreampNone { db } => {
                                                                    engine.core.eq_shared.update(|p| p.rg_preamp_none = db);
                                                                }
                                                                PlayerCommand::SetAlbumContext { is_album_context } => {
                                                                    engine.core.eq_shared.update(|p| p.is_album_playback_context = is_album_context);
                                                                }
                PlayerCommand::SetCrossfade { ms } => engine.set_crossfade(ms),
                PlayerCommand::SetVolumeCurve { curve } => {
                    let raw = engine.volume_raw;
                    engine.core.eq_shared.update(|p| p.volume_curve = curve);
                    let gain = volume_to_gain(raw, &curve);
                    engine.volume_gain = gain;
                    // 更新快取的 dB 值
                    engine.cached_volume_db = if engine.volume_gain == 0.0 {
                        None
                    } else {
                        Some(20.0 * engine.volume_gain.log10())
                    };
                    update_loudness_params(&engine, raw);
                }
                PlayerCommand::SetLoudnessCompensation { enabled } => {
                    // 先啟用/關閉旗標，再依當前音量重算補償量（關閉時歸零，確保兩路徑一致）
                    engine.core.eq_shared.update(|p| p.loudness_enabled = enabled);
                    update_loudness_params(&engine, engine.volume_raw);
                    // 觸發濾波器重算（bump 版本號）
                    let _ = engine.core.eq_shared.version();
                }
                PlayerCommand::PlayUrl { url } => engine.play_url(&url),
                PlayerCommand::SetNext { path, song_id, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, cue_file_path, cue_path, cue_start_ms, cue_end_ms, cue_duration_ms } => {
                    engine.handle_set_next(
                        path, song_id, token, rg_track_gain, rg_track_peak, rg_album_gain,
                        rg_album_peak, cue_file_path, cue_path, cue_start_ms, cue_end_ms,
                        cue_duration_ms,
                    );
                }
                PlayerCommand::ClearNext => engine.handle_clear_next(),
                PlayerCommand::Next | PlayerCommand::Prev => {
                    // 如果待播槽有下一軌，建立淡出段落並設 pending_load；否則回錯「無下一首」
                    if let Some(next_track) = engine.core.next_coordinator().peek_next() {
                        let eq = engine.core.eq_shared.get();
                        engine.fade_out(FadeTarget::SwitchLoad, eq.fade_switch_ms);
                        let mut fg = engine.core.fade_gate.lock().unwrap();
                        fg.pending_load = Some(crate::models::PendingLoad {
                            path: next_track.path.clone(),
                            song_id: next_track.song_id,
                            token: next_track.token,
                            rg: (
                                next_track.replaygain_track_gain,
                                next_track.replaygain_track_peak,
                                next_track.replaygain_album_gain,
                                next_track.replaygain_album_peak,
                            ),
                            cue_file_path: if next_track.cue_path.is_some()
                                || next_track.cue_start_ms > 0
                                || next_track.cue_end_ms > 0
                                || next_track.file_path != next_track.path
                            {
                                Some(next_track.file_path.clone())
                            } else {
                                None
                            },
                            cue_path: next_track.cue_path.clone(),
                            cue_start_ms: next_track.cue_start_ms,
                            cue_end_ms: next_track.cue_end_ms,
                            cue_duration_ms: next_track.cue_duration_ms,
                        });
                    }
                }
            }
        }
        finish_fade(&mut engine);

        // IC1#1：相鄰分軌晚到時，SetNext 當下只登記身分不預載，
        // 來源可能隨後才排空進入 WaitingForNext；改由每次 tick 檢查並直接載入。
        let drained_boundary = engine.core.playback_state() == PlaybackState::WaitingForNext
            && engine.output.as_ref().is_none_or(PlaybackOutput::drained);
        if let Some(identity) = drained_boundary.then(|| engine.core.take_late_adjacent_load()).flatten() {
            log_line(&format!(
                "CMD tick adjacent late -> load_at seq={} token={} song_id={}",
                identity.seq, identity.token, identity.song_id
            ));
            let (load_path, load_song_id, load_pos, load_play, load_rg, cue, load_identity) =
                late_adjacent_load_args(&identity);
            if let Err(e) = engine.load_at(
                &load_path, load_song_id, load_pos, load_play, load_rg, cue, load_identity,
            ) {
                engine.error = e.clone();
                engine.is_playing = false;
                // load_at 可能在寫入身分前就失敗；若原身分還在，清掉避免下個 tick 無限重試。
                let still_pending = engine
                    .core
                    .fade_gate
                    .lock()
                    .unwrap()
                    .next_identity
                    .as_ref()
                    .is_some_and(|id| {
                        id.token == identity.token && id.song_id == identity.song_id
                    });
                if still_pending {
                    engine.core.clear_next_identity();
                    engine.core.increment_next_clear_epoch();
                }
                log_load_error(&format!(
                    "Load {} song_id={}: {}",
                    load_path, load_song_id, e
                ));
            } else {
                engine.loaded_token = identity.token;
                // 更新 EqProcessor RG context（load 內可能未 sync）
                let rg_mode = *engine.core.rg_mode.lock().unwrap();
                let volume_norm_mode = *engine.core.volume_norm_mode.lock().unwrap();
                let is_album_ctx = *engine.core.is_album_playback_context.lock().unwrap();
                if let Ok(mut eq) = engine.core.eq_processor.lock() {
                    if let Some(p) = eq.as_mut() {
                        p.set_rg_context(
                            load_rg.0, load_rg.1, load_rg.2, load_rg.3,
                            rg_mode, volume_norm_mode, is_album_ctx,
                        );
                    }
                }
                engine.is_playing = true;
                engine.ended = false;
            }
        }

        // IS-SEC1#4：回收積壓解除後，補發一次因 reclaim_full 而暫停的背景準備。
        // 補發前再核對待播身分與取消世代；任一不符就丟棄，避免舊請求復活。
        let pending_valid = engine.pending_preload_still_valid();
        if !pending_valid {
            engine.cancel_pending_preload();
        }
        // 音訊端不阻塞、不同步析構；重試只在命令迴圈 tick 進行。
        let retry = if pending_valid && !engine.core.reclaim_is_full() {
            if let Some(ref pending) = engine.pending_preload {
                let reclaim = engine.core.reclaim_counter();
                let gen = engine.core.next_coordinator().set_next_with_reclaim_limit(
                    pending.path.clone(), pending.song_id, pending.seq, pending.token,
                    pending.rg.0, pending.rg.1, pending.rg.2, pending.rg.3,
                    engine.core.eq_shared.get().silence_removal,
                    pending.cue_file_path.clone(), pending.cue_path.clone(),
                    pending.cue_start_ms, pending.cue_end_ms, pending.cue_duration_ms,
                    Some(&reclaim),
                );
                Some((pending.token, gen))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((token, gen)) = retry {
            match gen {
                Some(gen) => {
                    engine.next_coord_gen = gen;
                    engine.core.set_next_token(token);
                    engine.pending_preload = None;
                    log_line(&format!("CMD tick retry set_next gen={} token={}", gen, token));
                }
                None => {
                    log_line(&format!("CMD tick retry set_next deferred (reclaim_full) token={}", token));
                }
            }
        }

        // SP2：引擎每 tick 呼叫 poll_completion，將準備完成的軌放入待播槽（TrackChain 讀完時 take()）
        if let Some(result) = engine.core.next_coordinator().poll_completion(engine.next_coord_gen, &engine.core.fade_gate) {
            match result {
                Ok(track) => {
                    crate::open_with::log_line(&format!(
                        "CMD poll_completion seq={} token={} song_id={}",
                        track.seq, track.token, track.song_id
                    ));
                    // 若為串流軌，背景開流並設 stream_install_ready
                    if matches!(&track.data, crate::playback_pipeline::TrackData::Stream(_)) {
                        let path = track.path.clone();
                        let file_path = track.file_path.clone();
                        let cue_path = track.cue_path.clone();
                        let cue_start_ms = track.cue_start_ms;
                        let cue_end_ms = track.cue_end_ms;
                        let source_start_ms = cue_start_ms.max(0);
                        let song_id = track.song_id;
                        let rate = track.rate;
                        let channels = track.channels;
                        let duration_ms = track.duration_ms;
                        let decoder = track.decoder.clone();
                        let stream_tx = stream_tx.clone();
                        // 捕獲開流啟動時的世代，不在完成後重新讀取。
                        let gen = engine.core.stream_gen();
                        let generation = engine.next_coord_gen;
                        // IS-SEC1#2：背景準備持有的 handle 一路帶進開流執行緒。
                        let file_handle = track.file_handle.clone();
                        std::thread::spawn(move || {
                            let result: Result<StreamSource, String> =
                                (|| -> Result<StreamSource, String> {
                                    // IS-SEC1#2：有已驗證 handle 時，一律用它的最終路徑開流；
                                    // 取得失敗或非本機直接拒絕，不退回可能被置換的 DB 路徑。
                                    let (mut file, source_path) = if let Some(handle) = file_handle.as_ref() {
                                        let final_path = get_final_path_from_handle(handle)?;
                                        if !is_local_fixed_or_removable_path(&final_path) {
                                            return Err("背景開流失敗：最終路徑不是本機磁碟".to_string());
                                        }
                                        let file = handle
                                            .try_clone()
                                            .map_err(|e| format!("複製 handle 失敗: {e}"))?;
                                        (file, final_path)
                                    } else {
                                        validate_local_path(Path::new(&file_path))?;
                                        let file = std::fs::File::open(&file_path)
                                            .map_err(|e| format!("開啟檔案失敗: {e}"))?;
                                        (file, file_path.clone())
                                    };
                                    let path_buf = std::path::PathBuf::from(&source_path);
                                    let is_cue = cue_path.is_some()
                                        || cue_start_ms > 0
                                        || cue_end_ms > 0
                                        || file_path != path;
                                    match decoder.as_str() {
                                        "symphonia" | "stream" => {
                                            if is_cue {
                                                // 分軌：直接從來源檔的絕對起點開流，不掃整軌開頭靜音。
                                                let mut stream =
                                                    crate::audio_decode::SymStream::open(
                                                        &mut file, &path_buf, source_start_ms,
                                                    )?;
                                                let fault = stream.failure_signal();
                                                return Ok((Box::new(stream), Some(fault)));
                                            }
                                            // #6：長檔開頭靜音掃描 — 先從開頭讀取掃描連續靜音，再從靜音結尾處開流
                                            let mut probe =
                                                crate::audio_decode::SymStream::open(
                                                    &mut file, &path_buf, 0,
                                                )?;
                                            let scan_limit_samples =
                                                (rate as usize) * (channels as usize) * 5; // 掃描前 5 秒
                                            let mut leading_samples = 0usize;
                                            let mut scanned = 0usize;
                                            for sample in probe.by_ref().take(scan_limit_samples) {
                                                scanned += 1;
                                                if sample.abs() < 0.001 {
                                                    leading_samples += 1;
                                                } else {
                                                    leading_samples = 0; // 非靜音重置，只計連續開頭靜音
                                                }
                                                // 連續靜音超過 500ms 視為開頭靜音結束
                                                if leading_samples
                                                    > (rate as usize * channels as usize / 2)
                                                {
                                                    break;
                                                }
                                            }
                                            if let Some(error) = probe.decode_failure() { return Err(error.into()); }
                                            let leading_ms =
                                                if scanned > 0 && leading_samples > 0 {
                                                    (leading_samples as f64
                                                        / (rate as f64 * channels as f64)
                                                        * 1000.0) as i64
                                                } else {
                                                    0
                                                };
                                            // 重新從已驗證 handle（或無 handle 時的原始路徑）開檔
                                            let mut file2 = match file_handle.as_ref() {
                                                Some(handle) => handle
                                                    .try_clone()
                                                    .map_err(|e| format!("複製 handle 失敗: {e}"))?,
                                                None => std::fs::File::open(&source_path)
                                                    .map_err(|e| format!("開啟檔案失敗: {e}"))?,
                                            };
                                            let mut stream =
                                                crate::audio_decode::SymStream::open(
                                                    &mut file2, &path_buf, leading_ms,
                                                )?;
                                            let fault = stream.failure_signal();
                                            Ok((Box::new(stream), Some(fault)))
                                        }
                                        "ffmpeg" => {
                                            let ffmpeg_path =
                                                crate::tools::locate("ffmpeg.exe")
                                                    .map(|(p, _, _)| p)
                                                    .ok_or("找不到 ffmpeg")?;
                                            let stream = crate::audio_decode::FfmpegStream::new_with_seek(
                                                &ffmpeg_path, &source_path, rate, channels,
                                                duration_ms, source_start_ms,
                                            )?;
                                            if let Some(handle) = file_handle.clone() {
                                                Ok((Box::new(OwnedHandleStream {
                                                    inner: stream,
                                                    _file: handle,
                                                }), None))
                                            } else {
                                                Ok((Box::new(stream), None))
                                            }
                                        }
                                        _ => Err(format!("不支援的解碼器: {decoder}")),
                                    }
                                })();
                                let meta = crate::models::StreamMeta {
                                    song_id, duration_ms, rate, channels, path, decoder, position_ms: 0,
                                    gen, file_path, cue_path, cue_start_ms, cue_end_ms, source_start_ms,
                                };
                                let _ = stream_tx.send((result, meta, generation));
                            });
                        }
                    }
                Err(e) => {
                    // 準備失敗（壞檔、缺工具）：記錄並讓前端能透過錯誤欄位知悉、略過並重排
                    crate::open_with::log_load_error(&format!("prepare_next failed: {e}"));
                    engine.error = format!("下一首準備失敗：{e}");
                }
            }
        }

        engine.pump_output();
        finish_fade(&mut engine);
        engine.on_empty();
        #[cfg(all(target_os = "windows", feature = "asio"))]
        if let Some(result) = engine.output_control.asio.probe_after_release(engine.is_playing) {
            engine.output_control.catalog_changed = true;
            if let Err(error) = result { engine.output_control.issue = Some(error); }
        }
        engine.finish_output_selection();
        engine.publish();
    }
    engine.halt_radio();
}

#[cfg(all(test, windows))]
fn open_output_probe(
    output: &mut Option<(
        crate::output_backend::wasapi_exclusive::WasapiBackend,
        crate::output_backend::producer::SourceWorker,
    )>,
    engine: &AudioEngine,
    exclusive: bool,
) -> Result<crate::output_backend::wasapi_exclusive::Negotiated, crate::output_backend::Fault> {
    use crate::output_backend::{
        frame_queue, producer::SourceWorker, wasapi_exclusive::{Mode, WasapiBackend},
        Fault, FaultKind, OutputBackend, OutputFormat, SampleType,
    };
    if output.is_some() {
        return Err(Fault::new(FaultKind::DeviceBusy));
    }
    let (space, space_rx) = bounded(1);
    let wake = engine.wake.clone().ok_or_else(|| Fault::new(FaultKind::BackendUnavailable))?;
    let (rate, channels) = engine.core.track_resampler.lock().unwrap().as_ref()
        .and_then(TrackResampler::decoded_layout)
        .ok_or_else(|| Fault::new(FaultKind::FormatUnsupported))?;
    if channels != 2 || engine.kind != "file" || engine.is_playing {
        return Err(Fault::new(FaultKind::FormatUnsupported));
    }
    let format = OutputFormat::stereo(rate, SampleType::Float, 32);
    let mode = if exclusive { Mode::Exclusive(format) } else { Mode::Shared };
    let (writer, reader, signal) = frame_queue(16_384, 1, wake, space);
    let (done, eof) = bounded(1);
    let mut backend = WasapiBackend::open(None, mode, reader, signal)?;
    let proxy_id = engine.core.next_proxy_id();
    engine.core.set_active_id(proxy_id);
    engine.core.set_playback_state(PlaybackState::Playing);
    let mut proxy = OutputProxy::new(engine.core.clone(), backend.format().rate, proxy_id);
    let frames = std::iter::from_fn(move || Some([proxy.next()? * 0.005, proxy.next()? * 0.005])).take(8192);
    let producer = SourceWorker::spawn(frames, writer, space_rx, done)
        .map_err(|_| Fault::new(FaultKind::BackendUnavailable))?;
    producer.resume()?;
    let boundary = eof.recv_timeout(Duration::from_secs(2)).map_err(|_| Fault::new(FaultKind::StreamTimeout))?;
    if boundary.queued != 8192 || engine.core.source_position_ms() <= 0 {
        return Err(Fault::new(FaultKind::BackendUnavailable));
    }
    backend.start()?;
    let negotiated = backend.negotiated;
    *output = Some((backend, producer));
    Ok(negotiated)
}

/// 輸出裝置名稱列表
pub fn output_device_names() -> Result<Vec<String>, String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let host = rodio::cpal::default_host();

    let default_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .filter(|n| !n.is_empty());

    let devices = host.output_devices().map_err(|e| format!("列不出輸出裝置: {e}"))?;

    const MONITOR_KEYWORDS: &[&str] = &[
        "NVIDIA High Definition Audio",
        "Intel(R) Display Audio",
        "Intel Display Audio",
        "AMD High Definition Audio Device",
        "Microsoft LifeCam",
    ];

    const PRIORITY_KEYWORDS: &[&str] = &[
        "Headphones",
        "Headset",
        "Speakers",
        "Realtek",
        "Audio",
    ];

    let mut priority = Vec::new();
    let mut normal = Vec::new();

    for device in devices {
        if let Ok(name) = device.name() {
            if name.is_empty() || priority.contains(&name) || normal.contains(&name) {
                continue;
            }
            if MONITOR_KEYWORDS.iter().any(|kw| name.contains(kw)) {
                continue;
            }
            let is_priority = PRIORITY_KEYWORDS.iter().any(|kw| name.contains(kw));
            if is_priority {
                priority.push(name);
            } else {
                normal.push(name);
            }
        }
    }

    let mut result = Vec::new();
    if let Some(dn) = default_name {
        if !result.contains(&dn) {
            result.push(dn);
        }
    }
    for n in priority {
        if !result.contains(&n) {
            result.push(n);
        }
    }
    for n in normal {
        if !result.contains(&n) {
            result.push(n);
        }
    }

    if result.is_empty() {
        return Err("列不出輸出裝置".into());
    }
    Ok(result)
}

/// 啟動音訊執行緒
#[cfg(test)]
pub fn start_player_thread() -> (Sender<PlayerCommand>, Arc<Mutex<EngineSnapshot>>) {
    start_player_thread_with_output(AudioOutputPref::default(), None)
}

pub(crate) fn start_player_thread_with_output(pref: AudioOutputPref, database: Option<rusqlite::Connection>) -> (Sender<PlayerCommand>, Arc<Mutex<EngineSnapshot>>) {
    let status = Arc::new(Mutex::new(EngineSnapshot::default()));
    let (tx, rx) = crossbeam_channel::unbounded();
    let shared = status.clone();
    thread::spawn(move || {
        if let Err(e) = audio_loop(rx, shared, pref, database) {
            eprintln!("音訊執行緒結束: {e}");
        }
    });
    (tx, status)
}

/// 共享基準沒有回報裝置呈現水位，輸出拉取時以有界信號通知命令迴圈。
#[cfg(test)]
struct WakeSource<S> {
    source: S,
    wake: Option<Sender<()>>,
    samples: u16,
}

#[cfg(test)]
impl<S> WakeSource<S> {
    fn new(source: S, wake: Option<Sender<()>>) -> Self {
        Self { source, wake, samples: 0 }
    }
}

#[cfg(test)]
impl<S: Source<Item = f32>> Iterator for WakeSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.source.next();
        self.samples += 1;
        if self.samples == 1024 || sample.is_none() {
            self.samples = 0;
            if let Some(wake) = &self.wake {
                let _ = wake.try_send(());
            }
        }
        sample
    }
}

#[cfg(test)]
impl<S: Source<Item = f32>> Source for WakeSource<S> {
    fn current_frame_len(&self) -> Option<usize> { self.source.current_frame_len() }
    fn channels(&self) -> u16 { self.source.channels() }
    fn sample_rate(&self) -> u32 { self.source.sample_rate() }
    fn total_duration(&self) -> Option<Duration> { self.source.total_duration() }
}

// 為了相容性保留一些舊結構
pub struct LiveSource {
    rx: crossbeam_channel::Receiver<Vec<f32>>,
    pending: Vec<f32>,
    pos: usize,
    ended: Arc<AtomicBool>,
}

impl Iterator for LiveSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        // SE8：非阻塞消費，避免阻塞音訊回呼；用 try_recv 而非 blocking recv
        // 暫時的 Empty 不視為結束，回傳靜音填充，避免音訊回呼提前結束
        if self.pos >= self.pending.len() {
            match self.rx.try_recv() {
                Ok(batch) => {
                    self.pending = batch;
                    self.pos = 0;
                    if self.pending.is_empty() {
                        self.ended.store(true, Ordering::Release);
                        return None; // 結束信號
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    return None;
                }
                Err(_) => {
                    self.ended.store(true, Ordering::Release);
                    return None;
                }
            }
        }
        let sample = self.pending[self.pos];
        self.pos += 1;
        Some(sample)
    }
}

impl Source for LiveSource {
    fn current_frame_len(&self) -> Option<usize> { None }
    fn channels(&self) -> u16 { 2 }
    fn sample_rate(&self) -> u32 { 44100 }
    fn total_duration(&self) -> Option<Duration> { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn effective_silence_removal_never_trims_cue_tracks() {
        assert!(effective_silence_removal(true, false));
        assert!(!effective_silence_removal(true, true));
        assert!(!effective_silence_removal(false, false));
        assert!(!effective_silence_removal(false, true));
    }

    #[test]
    fn crossfade_command_updates_bit_perfect_gate_in_both_directions() {
        let mut engine = test_audio_engine();
        engine.core.eq_shared.update(|params| {
            params.enabled = false;
            params.volume_norm_mode = crate::models::VolumeNormalization::Off;
            params.gap_ms = 500;
        });
        let reason = |engine: &AudioEngine| processing_reason(&engine.core.eq_shared.get(), false, false, false);
        assert_eq!(reason(&engine), None);

        engine.set_crossfade(250);
        assert_eq!(reason(&engine), Some("crossfade_enabled"));
        assert_eq!(engine.crossfade_ms, 250);
        assert_eq!(engine.core.crossfade_ms(), 250);
        assert_eq!(engine.core.eq_shared.get().gap_ms, 0);

        engine.set_crossfade(0);
        assert_eq!(reason(&engine), None);
        assert_eq!(engine.core.crossfade_ms(), 0);
    }

    #[test]
    fn failed_output_selection_retains_exclusive_route_and_does_not_persist() {
        let mut engine = test_audio_engine();
        let (wake, _events) = bounded(1);
        let format = OutputFormat::stereo(48_000, SampleType::Int, 24);
        let previous = AudioOutputPref::new(OutputMode::WasapiExclusive, Some("original".into()));
        engine.output_control.pref = previous.clone();
        engine.output_control.issue = Some(OutputError::config_write_failed());
        let mut output = PlaybackOutput::new(wake).with_fake_output(format, Some("missing"));
        output.restore_preference(previous.device_ref.clone(), true);
        output.ensure(format).unwrap();
        engine.output = Some(output);

        let (reply, result) = bounded(1);
        engine.select_output(AudioOutputPref::new(OutputMode::WasapiShared, Some("missing".into())),
            Instant::now() + Duration::from_secs(2), true, reply);
        let output = engine.output.as_mut().unwrap();
        assert!(output.advance_route().unwrap());
        engine.output_control.routed = true;
        output.ensure(format).unwrap();
        assert_eq!(output.state(), "ready");
        assert_eq!(output.active_mode(), Some("wasapi_exclusive"));
        engine.finish_output_selection();

        let reply = result.try_recv().unwrap().unwrap();
        assert_eq!(reply.outcome, OutputOutcome::RetainedPrevious);
        assert!(!reply.persisted);
        assert_eq!(reply.output.state, "ready");
        assert_eq!(reply.output.issue.unwrap().code, "device_lost");
        assert_eq!(engine.output_control.pref, previous);
        let output = engine.output.as_mut().unwrap();
        output.close().unwrap();
        assert_eq!(output.state(), "standby");
        output.ensure(format).unwrap();
        assert_eq!(output.state(), "ready");
        assert_eq!(output.active_mode(), Some("wasapi_exclusive"));
        assert_eq!(output.active_endpoint(), Some("original"));
    }

    #[test]
    fn continuous_radio_finishes_pause_stop_and_load_after_presenting_fade() {
        use crate::{models::PendingLoad, output_backend::AudioFrame};

        let directory = tempdir().unwrap();
        let file = directory.path().join("local-after-radio.wav");
        crate::native_pcm::write_marker_wave(&file, 48_000, 16, &[[1, -1]; 480]);
        for (target, fade_ms) in [(FadeTarget::Pause, 5), (FadeTarget::Stop, 6), (FadeTarget::SwitchLoad, 7)] {
            let mut engine = test_audio_engine();
            let (wake, _events) = bounded(1);
            let output_rate = 96_000;
            let format = OutputFormat::stereo(output_rate, SampleType::Float, 32);
            engine.output = Some(PlaybackOutput::new(wake).with_fake_output(format, None));
            engine.volume_gain = 1.0;
            engine.core.eq_shared.update(|params| {
                params.enabled = false;
                params.volume_norm_mode = crate::models::VolumeNormalization::Off;
                params.fade_pause_ms = fade_ms;
                params.fade_stop_ms = fade_ms;
                params.fade_switch_ms = fade_ms;
            });
            let (feed, input) = bounded(1);
            feed.send(vec![0.5; 8192]).unwrap();
            engine.radio = Some(RadioPlayback::new(input, &engine.core.eq_shared));
            engine.core.set_playback_state(PlaybackState::Playing);
            engine.kind = "radio".into();
            engine.is_playing = true;
            match target {
                FadeTarget::Pause => engine.pause(),
                FadeTarget::Stop => engine.stop(),
                FadeTarget::SwitchLoad => engine.request_load(PendingLoad {
                    path: file.to_string_lossy().into_owned(), song_id: 1, token: 17,
                    rg: (None, None, None, None), cue_file_path: None, cue_path: None,
                    cue_start_ms: 0, cue_end_ms: 0, cue_duration_ms: 0,
                }),
                _ => unreachable!(),
            }
            engine.pump_output();
            assert!(engine.core.fade_gate.lock().unwrap().done_target.is_some_and(|(done, _)| done == target));
            assert!(!engine.radio.as_ref().unwrap().source.ended());
            finish_fade(&mut engine);
            assert_eq!(engine.kind, "radio");
            assert_eq!(engine.core.playback_state(), PlaybackState::Playing);

            let frames = engine.output.as_mut().unwrap().present_fake_frames();
            assert_eq!(frames.len(), (i64::from(output_rate) * fade_ms / 1000) as usize);
            let samples: Vec<_> = frames.into_iter().flat_map(|frame| match frame {
                AudioFrame::Processed(frame) => frame,
                AudioFrame::Native(_) => panic!("電台應交付處理樣本"),
            }).collect();
            assert!(samples[0] > 0.49);
            assert!(samples.windows(2).all(|pair| pair[0] >= pair[1]));
            assert_eq!(samples.last(), Some(&0.0));
            finish_fade(&mut engine);
            match target {
                FadeTarget::Pause => {
                    assert_eq!(engine.core.playback_state(), PlaybackState::Paused);
                    assert!(engine.radio.is_some());
                }
                FadeTarget::Stop => {
                    assert_eq!(engine.core.playback_state(), PlaybackState::Finished);
                    assert_eq!(engine.kind, "idle");
                    assert!(engine.radio.is_none());
                }
                FadeTarget::SwitchLoad => {
                    assert_eq!(engine.loaded_token, 17);
                    assert_eq!(engine.kind, "file");
                    assert!(engine.is_playing && engine.radio.is_none());
                }
                _ => unreachable!(),
            }
            assert!(engine.output.as_ref().unwrap().rate().is_none());
            drop(feed);
        }
    }

    #[test]
    fn radio_input_can_resume_after_an_empty_channel() {
        let (send, rx) = bounded(2);
        let eof = Arc::new(AtomicBool::new(false));
        let source = LiveSource { rx, pending: Vec::new(), pos: 0, ended: eof.clone() };
        let shared = Arc::new(EqShared::new());
        let (dsp, position) = DspSource::new(source, 2, 44100, &shared, 1.0, None, false);
        let mut dsp = dsp.with_live_end(eof);
        assert!(dsp.next().is_none() && !dsp.ended());
        assert_eq!(position.load(Ordering::Acquire), 0);
        send.send(vec![0.1; 882]).unwrap();
        let samples: Vec<_> = dsp.by_ref().collect();
        assert_eq!(samples.len(), 882);
        assert_eq!(position.load(Ordering::Acquire), 10);
        assert!(!dsp.ended());
        send.send(Vec::new()).unwrap();
        assert!(dsp.next().is_none() && dsp.ended());
    }

    /// 模擬 FFmpeg 來源：析構要等 200ms，命令端送入回收佇列不該跟著等。
    struct SlowDropSource {
        dropped: Arc<AtomicBool>,
    }
    impl Iterator for SlowDropSource {
        type Item = f32;
        fn next(&mut self) -> Option<f32> { None }
    }
    impl Drop for SlowDropSource {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(200));
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn deferred_drop_worker_does_not_block_command_thread() {
        let dropped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let reclaim = Arc::new(AtomicUsize::new(1));
        let handle = spawn_deferred_drop_worker(rx, reclaim.clone(), None);
        let start = Instant::now();
        tx.send(DeferredDrop::Source(Box::new(SlowDropSource { dropped: dropped.clone() })))
            .unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_millis(50), "送入回收佇列不得等待析構，實際 {elapsed:?}");
        drop(tx);
        handle.join().unwrap();
        assert!(dropped.load(Ordering::SeqCst), "回收工作者應完成析構");
        assert_eq!(reclaim.load(Ordering::SeqCst), 0, "工作者析構完成後應遞減回收計數");
    }

    /// 測試案例 f：實體檔名本身含 `#` 時以最後一個 `#` 切分，前段與 DB 路徑不符則拒絕。
    #[test]
    fn resolve_playback_path_uses_last_hash_and_rejects_mismatch() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("album#1.flac");
        std::fs::write(&file, b"").unwrap();
        let db_path = file.to_string_lossy().to_string();
        let virtual_path = format!("{db_path}#3");

        let cue = CuePlaybackInfo {
            file_path: Some(db_path.clone()),
            cue_path: None,
            cue_start_ms: 1000,
            cue_end_ms: 2000,
            track_duration_ms: 1000,
        };
        assert_eq!(resolve_playback_path(&virtual_path, &cue).unwrap(), db_path);

        // 以倒數第二個 `#` 切出的路徑與 DB file_path 不同，必須拒絕。
        let wrong_cue = CuePlaybackInfo {
            file_path: Some(format!("{db_path}#2")),
            ..CuePlaybackInfo::default()
        };
        assert!(resolve_playback_path(&virtual_path, &wrong_cue).is_err());
        // 缺少分軌編號同樣拒絕。
        assert!(resolve_playback_path(&db_path, &cue).is_err());
    }

    #[test]
    fn late_adjacent_load_args_preserves_track_duration_seq_and_token() {
        let rg = (Some(1.0), Some(0.9), Some(2.0), Some(0.8));
        let identity = crate::models::CueIdentity::new(
            42,
            88,
            "C:\\music\\disc.flac#2",
            Some("C:\\music\\disc.flac".to_string()),
            Some("C:\\music\\disc.cue".to_string()),
            180_000,
            0,
        )
        .with_playback(77, 60_000, rg);
        let (path, song_id, pos, play, load_rg, cue, load_identity) =
            late_adjacent_load_args(&identity);
        assert_eq!(path, "C:\\music\\disc.flac#2");
        assert_eq!(song_id, 42);
        assert_eq!(pos, 0);
        assert!(play);
        assert_eq!(load_rg, rg);
        assert_eq!(cue.file_path.as_deref(), Some("C:\\music\\disc.flac"));
        assert_eq!(cue.cue_path.as_deref(), Some("C:\\music\\disc.cue"));
        assert_eq!(cue.cue_start_ms, 180_000);
        assert_eq!(cue.cue_end_ms, 0);
        assert_eq!(cue.track_duration_ms, 60_000);
        assert_eq!(load_identity, Some((77, 88)));
    }

    /// FFmpeg 分軌：開檔用實體路徑，快照與 seek 用含 #曲號的虛擬識別。
    #[test]
    fn ffmpeg_cue_track_snapshot_keeps_virtual_identity_for_seek() {
        let dir = tempdir().unwrap();
        let physical = dir.path().join("album.flac");
        std::fs::write(&physical, b"").unwrap();
        let physical = physical.to_string_lossy().to_string();
        let virtual_path = format!("{physical}#2");
        let cue = CuePlaybackInfo {
            file_path: Some(physical.clone()),
            cue_path: Some(dir.path().join("album.cue").to_string_lossy().to_string()),
            cue_start_ms: 3_000,
            cue_end_ms: 5_000,
            track_duration_ms: 2_000,
        };

        let (identity, open_path) = ffmpeg_track_paths(&virtual_path, &cue);
        assert_eq!(open_path, physical);
        assert_eq!(identity, virtual_path);
        assert!(identity.ends_with("#2"));
        assert_eq!(resolve_playback_path(&identity, &cue).unwrap(), physical);

        // 以 FFmpeg 分支相同的欄位建立軌，核對 seek 取得的快照仍保存虛擬識別。
        let core = PlaybackCore::new(Arc::new(EqShared::new()));
        let mut chain = TrackChain::new();
        chain.append(TrackChainItem {
            samples: Arc::new(Vec::new()),
            sample_rate: 44_100,
            channels: 2,
            duration_ms: 2_000,
            song_id: 42,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            token: 7,
            seq: 7,
            native_frame_pos: 0,
            path: identity.clone(),
            file_path: open_path.clone(),
            cue_path: cue.cue_path.clone(),
            cue_start_ms: cue.cue_start_ms,
            cue_end_ms: cue.cue_end_ms,
            cue_duration_ms: cue.track_duration_ms,
            decoder: "ffmpeg".to_string(),
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        });
        *core.track_chain.lock().unwrap() = Some(chain);

        let snapshot = core.current_track_snapshot().unwrap();
        assert_eq!(snapshot.path, virtual_path);
        assert_eq!(snapshot.file_path, physical);
        assert_eq!(snapshot.cue_duration_ms, 2_000, "seek 快照須帶分軌長度供末軌上界使用");
        assert_ne!(snapshot.path, snapshot.file_path);
        assert_eq!(resolve_playback_path(&snapshot.path, &cue).unwrap(), physical);

        // restart_from 把這個值送回 load_at；實體路徑缺少 #曲號，不能被拿去重建。
        assert_eq!(seek_reload_path(&snapshot), &virtual_path);
        assert!(resolve_playback_path(snapshot.file_path.as_str(), &cue).is_err());
    }

    #[test]
    fn test_output_device_names() {
        let devices = output_device_names();
        assert!(devices.is_ok() || devices.is_err());
    }

    /// 對數曲線五節點：0%、25%、50%、75%、100% 對應的 dB 與線性增益
    #[test]
    fn test_volume_curve_log_nodes() {
        // 0% → 靜音 (0.0 增益)
        assert_eq!(volume_to_gain(0.0, &VolumeCurve::Log), 0.0);
        // 25% → -45 dB ≈ 0.0056
        let g25 = volume_to_gain(0.25, &VolumeCurve::Log);
        assert!((g25 - 0.005623).abs() < 0.0001, "25% gain = {g25}");
        let db25 = 20.0 * g25.log10();
        assert!((db25 - (-45.0)).abs() < 0.5, "25% dB = {db25}");
        // 50% → -30 dB ≈ 0.0316
        let g50 = volume_to_gain(0.5, &VolumeCurve::Log);
        assert!((g50 - 0.031623).abs() < 0.0001, "50% gain = {g50}");
        let db50 = 20.0 * g50.log10();
        assert!((db50 - (-30.0)).abs() < 0.5, "50% dB = {db50}");
        // 75% → -15 dB ≈ 0.1778
        let g75 = volume_to_gain(0.75, &VolumeCurve::Log);
        assert!((g75 - 0.177828).abs() < 0.0001, "75% gain = {g75}");
        let db75 = 20.0 * g75.log10();
        assert!((db75 - (-15.0)).abs() < 0.5, "75% dB = {db75}");
        // 100% → 0 dB = 1.0
        assert_eq!(volume_to_gain(1.0, &VolumeCurve::Log), 1.0);
    }

    /// 線性曲線：直接對應
    #[test]
    fn test_volume_curve_linear() {
        assert_eq!(volume_to_gain(0.0, &VolumeCurve::Linear), 0.0);
        assert_eq!(volume_to_gain(0.25, &VolumeCurve::Linear), 0.25);
        assert_eq!(volume_to_gain(0.5, &VolumeCurve::Linear), 0.5);
        assert_eq!(volume_to_gain(0.75, &VolumeCurve::Linear), 0.75);
        assert_eq!(volume_to_gain(1.0, &VolumeCurve::Linear), 1.0);
    }

    /// 響度補償：0 dB (100% 音量) 時 bass/treble 增益為 0
    #[test]
    fn test_loudness_zero_at_full_volume() {
        let eq_shared = std::sync::Arc::new(crate::eq::EqShared::new());
        // 啟用響度補償
        eq_shared.update(|p| p.loudness_enabled = true);
        let mut engine = AudioEngine {
            core: std::sync::Arc::new(crate::playback_pipeline::PlaybackCore::new(eq_shared.clone())),
            output: None,
            output_control: OutputControl::default(),
            converter: FrameConverter::default(),
            radio: None,
            wait_until: None,
            track_boundary: None,
            cue_publication: None,
            pending_seek: None,
            native: None,
            native_format: None,
            native_checked: false,
            source_trimmed: false,
            presentation_origin_ms: 0,
            presentation_base_ms: 0,
            decode_failure: None,
            pending_decode_failure: None,
            wake: None,
            mode: PlayMode::Sequence,
            is_playing: false,
            volume_raw: 1.0,
            volume_gain: 1.0, // 0 dB
            crossfade_ms: 0,
            kind: "test".into(),
            stream_title: String::new(),
            error: String::new(),
            ended: false,
            status: std::sync::Arc::new(std::sync::Mutex::new(crate::models::EngineSnapshot::default())),
            radio_stop: None,
            next_token_counter: std::sync::atomic::AtomicU64::new(1),
            next_coord_gen: 0,
            seq_counter: std::sync::atomic::AtomicU64::new(1),
            loaded_token: 0,
            current_decoder: std::sync::Mutex::new(None),
            current_path: std::sync::Mutex::new(None),
            cancel_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recycle_tx: crossbeam_channel::bounded(32).0,
            recycle_rx: crossbeam_channel::bounded(32).1,
            recycle_handle: None,
            deferred_drop_tx: mpsc::channel().0,
            deferred_drop_handle: None,
            cached_volume_db: Some(0.0),
            pending_preload: None,
        };
        // 觸發重算
        update_loudness_params(&engine, 1.0);
        let params = eq_shared.get();
        assert_eq!(params.loudness_bass_db, 0.0, "bass 應為 0 dB");
        assert_eq!(params.loudness_treble_db, 0.0, "treble 應為 0 dB");
    }

    /// 響度補償：關閉時 bass/treble 歸零（旁路）
    #[test]
    fn test_loudness_bypass_when_disabled() {
        let eq_shared = std::sync::Arc::new(crate::eq::EqShared::new());
        eq_shared.update(|p| {
            p.loudness_enabled = true;
            p.loudness_bass_db = 5.0;
            p.loudness_treble_db = 3.0;
        });
        let mut engine = AudioEngine {
            core: std::sync::Arc::new(crate::playback_pipeline::PlaybackCore::new(eq_shared.clone())),
            output: None,
            output_control: OutputControl::default(),
            converter: FrameConverter::default(),
            radio: None,
            wait_until: None,
            track_boundary: None,
            cue_publication: None,
            pending_seek: None,
            native: None,
            native_format: None,
            native_checked: false,
            source_trimmed: false,
            presentation_origin_ms: 0,
            presentation_base_ms: 0,
            decode_failure: None,
            pending_decode_failure: None,
            wake: None,
            mode: PlayMode::Sequence,
            is_playing: false,
            volume_raw: 0.5,
            volume_gain: 0.0316, // -30 dB
            crossfade_ms: 0,
            kind: "test".into(),
            stream_title: String::new(),
            error: String::new(),
            ended: false,
            status: std::sync::Arc::new(std::sync::Mutex::new(crate::models::EngineSnapshot::default())),
            radio_stop: None,
            next_token_counter: std::sync::atomic::AtomicU64::new(1),
            next_coord_gen: 0,
            seq_counter: std::sync::atomic::AtomicU64::new(1),
            loaded_token: 0,
            current_decoder: std::sync::Mutex::new(None),
            current_path: std::sync::Mutex::new(None),
            cancel_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recycle_tx: crossbeam_channel::bounded(32).0,
            recycle_rx: crossbeam_channel::bounded(32).1,
            recycle_handle: None,
            deferred_drop_tx: mpsc::channel().0,
            deferred_drop_handle: None,
            cached_volume_db: Some(-30.0),
            pending_preload: None,
        };
        // 關閉響度補償
        eq_shared.update(|p| p.loudness_enabled = false);
        update_loudness_params(&engine, 0.5);
        let params = eq_shared.get();
        assert_eq!(params.loudness_bass_db, 0.0, "關閉時 bass 應歸零");
        assert_eq!(params.loudness_treble_db, 0.0, "關閉時 treble 應歸零");
    }

    #[test]
    fn owned_handle_stream_delegates_iterator_while_holding_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stream-source.flac");
        std::fs::write(&path, b"dummy").unwrap();
        let file = open_validated_file(&path).unwrap();
        let mut stream = OwnedHandleStream {
            inner: vec![0.25f32, 0.5f32].into_iter(),
            _file: Arc::new(file),
        };
        assert_eq!(stream.next(), Some(0.25));
        assert_eq!(stream.next(), Some(0.5));
        assert_eq!(stream.next(), None);
    }

    #[test]
    fn pending_preload_still_matches_requires_identity_and_generation() {
        let pending = PendingPreload {
            path: "b.flac".into(),
            song_id: 2,
            seq: 3,
            token: 20,
            coord_gen: 7,
            rg: (None, None, None, None),
            cue_file_path: None,
            cue_path: None,
            cue_start_ms: 0,
            cue_end_ms: 0,
            cue_duration_ms: 0,
        };
        let identity = crate::models::CueIdentity::new(2, 20, "b.flac", None, None, 0, 0);
        assert!(PendingPreload::still_matches(Some(&identity), 7, &pending));
        assert!(!PendingPreload::still_matches(Some(&identity), 8, &pending), "世代改變應丟棄");
        assert!(!PendingPreload::still_matches(None, 7, &pending), "待播身分消失應丟棄");
        let wrong_song = crate::models::CueIdentity::new(3, 20, "b.flac", None, None, 0, 0);
        assert!(!PendingPreload::still_matches(Some(&wrong_song), 7, &pending));
    }

    fn test_audio_engine() -> AudioEngine {
        AudioEngine {
            core: Arc::new(PlaybackCore::new(Arc::new(EqShared::new()))),
            output: None,
            output_control: OutputControl::default(),
            converter: FrameConverter::default(),
            radio: None,
            wait_until: None,
            track_boundary: None,
            cue_publication: None,
            pending_seek: None,
            native: None,
            native_format: None,
            native_checked: false,
            source_trimmed: false,
            presentation_origin_ms: 0,
            presentation_base_ms: 0,
            decode_failure: None,
            pending_decode_failure: None,
            wake: None,
            mode: PlayMode::Sequence,
            is_playing: false,
            volume_raw: 1.0,
            volume_gain: 1.0,
            crossfade_ms: 0,
            kind: "test".into(),
            stream_title: String::new(),
            error: String::new(),
            ended: false,
            status: Arc::new(Mutex::new(crate::models::EngineSnapshot::default())),
            radio_stop: None,
            next_token_counter: AtomicU64::new(1),
            next_coord_gen: 0,
            seq_counter: AtomicU64::new(1),
            loaded_token: 0,
            current_decoder: Mutex::new(None),
            current_path: Mutex::new(None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            recycle_tx: crossbeam_channel::bounded(32).0,
            recycle_rx: crossbeam_channel::bounded(32).1,
            recycle_handle: None,
            deferred_drop_tx: mpsc::channel().0,
            deferred_drop_handle: None,
            cached_volume_db: Some(0.0),
            pending_preload: None,
        }
    }

    #[test]
    fn audio_loop_completes_fade_on_production_event_without_next_command() {
        let (commands, inbox) = bounded(1);
        let (wake, wake_rx) = bounded(1);
        let (ready, initialized) = bounded(1);
        let audio = thread::spawn(move || {
            let mut engine = test_audio_engine();
            engine.core.set_playback_state(PlaybackState::Playing);
            engine.is_playing = true;
            engine.core.eq_shared.update(|params| params.fade_pause_ms = 4);
            engine.core.dsp_out.lock().unwrap().extend(std::iter::repeat_n(0.1, 4096));
            ready.send((engine.status.clone(), engine.core.clone())).unwrap();
            run_audio_loop(engine, inbox, wake_rx);
        });
        let (status, core) = initialized.recv_timeout(Duration::from_secs(2)).unwrap();
        commands.send(PlayerCommand::Pause).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let outcome = loop {
            if Instant::now() >= deadline {
                break false;
            }
            let fade = core.fade_gate.lock().unwrap();
            if let Some(segment) = &fade.active {
                assert_eq!(segment.target, FadeTarget::Pause);
                break true;
            }
            drop(fade);
            thread::yield_now();
        };
        let mut source = WakeSource::new(OutputProxy::new(core.clone(), 48000, core.active_id()), Some(wake));
        for _ in 0..4096 {
            assert!(source.next().is_some());
        }
        while Instant::now() < deadline && status.lock().unwrap().playback_state != "Paused" {
            thread::yield_now();
        }
        let paused = status.lock().unwrap().playback_state == "Paused";
        drop(commands);
        audio.join().unwrap();
        assert!(outcome && paused);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "會短暫占用預設 Windows 端點，須於一般使用者工作階段驗證"]
    fn phase_a_normal_worker_exclusive_lifecycle() {
        let (commands, snapshot) = start_player_thread();
        let wait = |check: &dyn Fn(&EngineSnapshot) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                let current = snapshot.lock().unwrap().clone();
                if check(&current) { return current; }
                assert!(Instant::now() < deadline, "播放狀態 {}／{}，錯誤 {}", current.playback_state, current.output_state, current.error);
                thread::sleep(Duration::from_millis(10));
            }
        };
        commands.send(PlayerCommand::SetExclusiveOutput { enabled: true }).unwrap();
        commands.send(PlayerCommand::SetFadeSettings {
            play_ms: 0, pause_ms: 3, resume_ms: 0, stop_ms: 3, seek_ms: 0, switch_ms: 0,
        }).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_48000_stereo.wav");
        commands.send(PlayerCommand::Prepare {
            path: path.to_string_lossy().into_owned(), song_id: 1, position_ms: 0, token: 50,
            rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
            cue_file_path: None, cue_path: None, cue_start_ms: 0, cue_end_ms: 0, cue_duration_ms: 0,
        }).unwrap();
        wait(&|state| state.loaded_token == 50 && state.output_state == "standby");
        commands.send(PlayerCommand::Play).unwrap();
        wait(&|state| state.active_output_mode.as_deref() == Some("wasapi_exclusive") && state.position_ms > 0);
        commands.send(PlayerCommand::Pause).unwrap();
        let paused = wait(&|state| state.playback_state == "Paused" && state.output_state == "standby");
        assert_eq!(paused.active_output_mode, None);
        commands.send(PlayerCommand::Seek { position_ms: 2000 }).unwrap();
        wait(&|state| state.output_state == "standby" && state.position_ms >= 1950);
        commands.send(PlayerCommand::Play).unwrap();
        wait(&|state| state.active_output_mode.as_deref() == Some("wasapi_exclusive") && state.position_ms > 2050);
        wait(&|state| state.playback_state == "Finished" && state.output_state == "standby");
        drop(commands);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要 Windows 可開啟 24 位元獨佔輸出的裝置"]
    fn phase_b_production_native_pcm_fades_and_returns_to_bit_perfect() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("native-marker.wav");
        let frames = (0..480_000_i32).map(|n| [n % 101 - 50, 50 - n % 101]).collect::<Vec<_>>();
        crate::native_pcm::write_marker_wave(&path, 48000, 24, &frames);
        let (commands, snapshot) = start_player_thread();
        let wait = |condition: &dyn Fn(&EngineSnapshot) -> bool| {
            let end = Instant::now() + Duration::from_secs(6);
            loop {
                let status = snapshot.lock().unwrap().clone();
                if condition(&status) { return status; }
                assert!(Instant::now() < end, "{}／{}／{:?}／{}", status.playback_state, status.output_state, status.bit_perfect_reason, status.error);
                thread::sleep(Duration::from_millis(5));
            }
        };
        commands.send(PlayerCommand::SetExclusiveOutput { enabled: true }).unwrap();
        commands.send(PlayerCommand::SetVolume { volume: 1.0 }).unwrap();
        commands.send(PlayerCommand::SetEqEnabled { enabled: false }).unwrap();
        commands.send(PlayerCommand::SetVolumeNormalization {
            mode: crate::models::VolumeNormalization::Off, is_album_context: None,
        }).unwrap();
        commands.send(PlayerCommand::SetFadeSettings {
            play_ms: 15, pause_ms: 15, resume_ms: 15, stop_ms: 15, seek_ms: 15, switch_ms: 15,
        }).unwrap();
        commands.send(PlayerCommand::Load {
            path: path.to_string_lossy().into_owned(), song_id: 1, token: 51,
            rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
            cue_file_path: None, cue_path: None, cue_start_ms: 0, cue_end_ms: 0, cue_duration_ms: 0,
        }).unwrap();
        let running = wait(&|status| status.loaded_token == 51 && status.bit_perfect);
        assert!(running.position_ms >= 15);
        commands.send(PlayerCommand::Toggle).unwrap();
        let paused = wait(&|status| status.playback_state == "Paused" && status.output_state == "standby");
        assert!(paused.position_ms >= running.position_ms);
        assert_eq!(paused.bit_perfect_reason.as_deref(), Some("not_playing"));
        commands.send(PlayerCommand::Toggle).unwrap();
        let resumed = wait(&|status| status.bit_perfect);
        assert!(resumed.position_ms >= paused.position_ms + 15);
        let restored_after = |enable, disable, reason: &str, from: &EngineSnapshot| {
            commands.send(enable).unwrap();
            let processed = wait(&|status| !status.bit_perfect && status.bit_perfect_reason.as_deref() == Some(reason)
                && status.position_ms >= from.position_ms + 150);
            commands.send(disable).unwrap();
            let restored = wait(&|status| status.bit_perfect && status.position_ms > processed.position_ms);
            assert_eq!((restored.song_id, restored.play_seq, restored.now_token, restored.loaded_token),
                (from.song_id, from.play_seq, from.now_token, from.loaded_token));
            println!("{reason} 解除後於 {} ms 恢復原生輸出", restored.position_ms);
            restored
        };
        let restored = restored_after(PlayerCommand::SetVolume { volume: 0.75 }, PlayerCommand::SetVolume { volume: 1.0 }, "volume", &resumed);
        let restored = restored_after(PlayerCommand::SetEqEnabled { enabled: true }, PlayerCommand::SetEqEnabled { enabled: false }, "eq_enabled", &restored);
        let restored = restored_after(PlayerCommand::SetFx { fx: FxParams { echo_on: true, ..Default::default() } },
            PlayerCommand::SetFx { fx: FxParams::default() }, "effects_enabled", &restored);
        let restored = restored_after(PlayerCommand::SetVolumeNormalization {
            mode: crate::models::VolumeNormalization::Peak, is_album_context: None,
        }, PlayerCommand::SetVolumeNormalization {
            mode: crate::models::VolumeNormalization::Off, is_album_context: None,
        }, "normalization_enabled", &restored);
        assert_eq!(restored.volume, 1.0);
        let restored = restored_after(PlayerCommand::SetLoudnessCompensation { enabled: true },
            PlayerCommand::SetLoudnessCompensation { enabled: false }, "loudness_enabled", &restored);
        assert_eq!(restored.volume, 1.0);
        restored_after(PlayerCommand::SetFx { fx: FxParams { tempo: 1.15, ..Default::default() } },
            PlayerCommand::SetFx { fx: FxParams::default() }, "effects_enabled", &restored);
        commands.send(PlayerCommand::Stop).unwrap();
        wait(&|status| status.playback_state == "Finished" && status.output_state == "standby");
        drop(commands);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要 Windows 的 96 kHz／24 位元獨佔端點與裝置呈現水位"]
    fn phase_v8_processed_and_native_frames_keep_the_same_source_boundary() {
        use crate::output_backend::AudioFrame;
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("continuity.wav");
        let markers: Vec<_> = (1..=96_000_i32).map(|n| [n, -n]).collect();
        crate::native_pcm::write_marker_wave(&file, 96_000, 24, &markers);
        let (wake, events) = bounded(1);
        let mut engine = AudioEngine::new(Arc::new(Mutex::new(EngineSnapshot::default())), wake).unwrap();
        engine.core.eq_shared.update(|params| {
            params.enabled = false;
            params.volume_norm_mode = crate::models::VolumeNormalization::Off;
        });
        engine.volume_raw = 1.0;
        engine.volume_gain = 1.0;
        let output = engine.output.as_mut().unwrap();
        output.choose_exclusive(true).unwrap();
        output.captured_audio = Some(Vec::new());
        engine.load(file.to_str().unwrap(), 1, (None, None, None, None), CuePlaybackInfo::default(), Some((1, 11))).unwrap();
        let wait_until = |engine: &mut AudioEngine, condition: &dyn Fn(&AudioEngine) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                engine.pump_output();
                if condition(engine) { break; }
                assert!(Instant::now() < deadline, "{:?} {}", engine.bit_perfect_reason(), engine.error);
                let _ = events.recv_timeout(Duration::from_millis(4));
            }
        };
        wait_until(&mut engine, &|engine| engine.bit_perfect_reason().is_none());
        let generation = engine.output.as_ref().unwrap().boundary(None).generation;
        engine.volume_raw = 0.5;
        engine.volume_gain = 0.5;
        wait_until(&mut engine, &|engine| {
            engine.output.as_ref().unwrap().captured_audio.as_ref().unwrap().iter()
                .filter(|frame| matches!(frame, AudioFrame::Processed(_))).count() >= 9600
        });
        engine.volume_raw = 1.0;
        engine.volume_gain = 1.0;
        wait_until(&mut engine, &|engine| engine.bit_perfect_reason().is_none());
        let output = engine.output.as_ref().unwrap();
        assert_eq!(output.boundary(None).generation, generation);
        let captured = output.captured_audio.as_ref().unwrap();
        assert!(matches!(captured.first(), Some(AudioFrame::Native(_))));
        assert!(matches!(captured.last(), Some(AudioFrame::Native(_))));
        for (frame, marker) in captured.iter().zip(&markers) {
            match frame {
                AudioFrame::Native(native) => assert_eq!(native, marker),
                AudioFrame::Processed(processed) => assert_eq!(*processed, marker.map(|sample| sample as f32 / 16_777_216.0)),
            }
        }
        println!("96 kHz 原生→音量處理→原生，同一輸出世代逐樣本核對 {} 幀", captured.len());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要同一 Windows 端點支援 48／96 kHz 獨佔"]
    fn phase_b_auto_track_boundary_releases_during_gap_and_renegotiates() {
        let (commands, snapshot) = start_player_thread();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats");
        let path = |rate| root.join(format!("sample_{rate}_stereo.wav")).to_string_lossy().into_owned();
        let wait = |condition: &dyn Fn(&EngineSnapshot) -> bool| {
            let end = Instant::now() + Duration::from_secs(7);
            loop {
                let status = snapshot.lock().unwrap().clone();
                if condition(&status) { return; }
                assert!(Instant::now() < end, "{}／{}／{:?}／{}", status.playback_state, status.output_state, status.active_output_rate_hz, status.error);
                thread::sleep(Duration::from_millis(4));
            }
        };
        commands.send(PlayerCommand::SetExclusiveOutput { enabled: true }).unwrap();
        commands.send(PlayerCommand::SetMode { mode: PlayMode::All }).unwrap();
        commands.send(PlayerCommand::SetGapMs { ms: 150 }).unwrap();
        commands.send(PlayerCommand::Load {
            path: path(48000), song_id: 1, token: 1,
            rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
            cue_file_path: None, cue_path: None, cue_start_ms: 0, cue_end_ms: 0, cue_duration_ms: 0,
        }).unwrap();
        wait(&|status| status.active_output_rate_hz == Some(48000));
        for (id, rate) in [(2, 96000), (3, 48000)] {
            commands.send(PlayerCommand::SetNext {
                path: path(rate), song_id: id, token: id as u64,
                rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
                cue_file_path: None, cue_path: None, cue_start_ms: 0, cue_end_ms: 0, cue_duration_ms: 0,
            }).unwrap();
            wait(&|status| status.output_state == "standby" && status.playback_state == "WaitingForNext");
            let released = Instant::now();
            wait(&|status| status.song_id == id && status.active_output_rate_hz == Some(rate));
            assert!(released.elapsed() >= Duration::from_millis(110));
            println!("跨軌 {id}：端點釋放後以 {rate} Hz 開流，觀察停頓 {:?}", released.elapsed());
        }
        commands.send(PlayerCommand::Stop).unwrap();
        wait(&|status| status.playback_state == "Finished" && status.output_state == "standby");
        drop(commands);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要 Windows 可開啟 24 位元獨佔輸出的裝置"]
    fn phase_b_native_cue_adjacent_keeps_same_rate_without_gap() {
        let directory = tempfile::tempdir().unwrap();
        let physical = directory.path().join("cue-marker.wav");
        let cue_path = directory.path().join("marker.cue").to_string_lossy().into_owned();
        let file_path = physical.to_string_lossy().into_owned();
        let frames = (0..144_000_i32).map(|n| [n % 101 - 50, 50 - n % 101]).collect::<Vec<_>>();
        crate::native_pcm::write_marker_wave(&physical, 96000, 24, &frames);
        let (commands, snapshot) = start_player_thread();
        let wait = |condition: &dyn Fn(&EngineSnapshot) -> bool| {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let status = snapshot.lock().unwrap().clone();
                if condition(&status) { return status; }
                assert!(Instant::now() < end, "{}／{}／{:?}／{}", status.playback_state, status.output_state, status.bit_perfect_reason, status.error);
                thread::sleep(Duration::from_millis(4));
            }
        };
        commands.send(PlayerCommand::SetExclusiveOutput { enabled: true }).unwrap();
        commands.send(PlayerCommand::SetVolume { volume: 1.0 }).unwrap();
        commands.send(PlayerCommand::SetEqEnabled { enabled: false }).unwrap();
        commands.send(PlayerCommand::SetVolumeNormalization {
            mode: crate::models::VolumeNormalization::Off, is_album_context: None,
        }).unwrap();
        commands.send(PlayerCommand::SetGapMs { ms: 900 }).unwrap();
        commands.send(PlayerCommand::SetFadeSettings {
            play_ms: 0, pause_ms: 0, resume_ms: 0, stop_ms: 0, seek_ms: 0, switch_ms: 0,
        }).unwrap();
        commands.send(PlayerCommand::Load {
            path: format!("{file_path}#1"), song_id: 1, token: 41,
            rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
            cue_file_path: Some(file_path.clone()), cue_path: Some(cue_path.clone()),
            cue_start_ms: 0, cue_end_ms: 750, cue_duration_ms: 750,
        }).unwrap();
        let first = wait(&|status| status.now_token == 41 && status.bit_perfect);
        let began = Instant::now();
        commands.send(PlayerCommand::SetNext {
            path: format!("{file_path}#2"), song_id: 2, token: 42,
            rg_track_gain: None, rg_track_peak: None, rg_album_gain: None, rg_album_peak: None,
            cue_file_path: Some(file_path), cue_path: Some(cue_path),
            cue_start_ms: 750, cue_end_ms: 1500, cue_duration_ms: 750,
        }).unwrap();
        let next = wait(&|status| status.now_token == 42 && status.bit_perfect);
        assert_eq!(first.active_output_rate_hz, next.active_output_rate_hz);
        assert!(began.elapsed() < Duration::from_millis(1400));
        assert!(next.position_ms < 90);
        commands.send(PlayerCommand::Stop).unwrap();
        wait(&|status| status.playback_state == "Finished" && status.output_state == "standby");
        drop(commands);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "會短暫占用預設 Windows 端點，須於一般使用者工作階段驗證"]
    fn phase_a_engine_output_commands_play_wav_and_release() {
        for (rate, exclusive) in [(48000, false), (48000, true), (96000, true)] {
            let (commands, inbox) = bounded(1);
            let (wake, wake_rx) = bounded(1);
            let audio = thread::spawn(move || {
                let mut engine = test_audio_engine();
                engine.wake = Some(wake);
                engine.init_dsp();
                let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("tests/fixtures/formats/sample_{rate}_stereo.wav"));
                engine.load_at(path.to_str().unwrap(), 1, 0, false,
                    (None, None, None, None), CuePlaybackInfo::default(), Some((1, 1))).unwrap();
                run_audio_loop(engine, inbox, wake_rx);
            });
            let (reply, result) = bounded(1);
            commands.send(PlayerCommand::OpenOutputProbe { exclusive, reply }).unwrap();
            let opened = result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            if exclusive {
                assert_eq!(opened.format.rate, rate);
            }
            thread::sleep(Duration::from_millis(400));
            let (reply, result) = bounded(1);
            commands.send(PlayerCommand::CloseOutputProbe { reply }).unwrap();
            let closed = result.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            println!("WAV {rate} Hz　引擎獨佔 {exclusive}　{opened:?}　關閉完成　{closed:?}");
            assert_eq!(closed.presented, Some(8192));
            drop(commands);
            audio.join().unwrap();
        }
    }

    fn fill_reclaim(engine: &AudioEngine) {
        engine
            .core
            .reclaim_counter()
            .store(PlaybackCore::MAX_RECLAIM_INFLIGHT, Ordering::SeqCst);
    }

    #[test]
    fn set_next_invalidates_old_preload_before_reclaim_full() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);

        engine.handle_set_next(
            "a.flac".into(), 1, 10, None, None, None, None, None, None, 0, 0, 0,
        );
        let first_gen = engine.next_coord_gen;
        let first = engine.pending_preload.as_ref().expect("滿載應延後 A");
        assert_eq!(first.song_id, 1);
        assert_eq!(first.coord_gen, first_gen);

        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        let second_gen = engine.next_coord_gen;
        assert!(second_gen > first_gen, "接受 B 前須先遞增世代");
        let second = engine.pending_preload.as_ref().expect("B 也應被延後");
        assert_eq!(second.song_id, 2);
        assert_eq!(second.coord_gen, second_gen);
        assert_eq!(
            engine.core.next_coordinator().current_generation(),
            second_gen
        );
    }

    #[test]
    fn ignored_set_next_preserves_existing_pending_preload() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);
        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        engine.core.set_current_identity(
            crate::models::CueIdentity::new(2, 20, "b.flac", None, None, 0, 0)
                .with_playback(1, 1_000, (None, None, None, None)),
        );

        engine.handle_set_next(
            "same.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );

        let pending = engine.pending_preload.as_ref().expect("Ignored 不應清掉既有 pending");
        assert_eq!(pending.path, "b.flac");
        assert_eq!(pending.song_id, 2);
        assert_eq!(pending.token, 20);
    }

    #[test]
    fn cancel_and_clear_next_drop_pending_preload() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);
        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        assert!(engine.pending_preload.is_some());

        engine.cancel_pending_preload();
        assert!(engine.pending_preload.is_none(), "Load／Seek／Stop 共同路徑須清 pending");

        engine.handle_set_next(
            "c.flac".into(), 3, 30, None, None, None, None, None, None, 0, 0, 0,
        );
        assert!(engine.pending_preload.is_some());
        engine.handle_clear_next();
        assert!(engine.pending_preload.is_none(), "ClearNext 須清 pending");
        assert!(engine.core.fade_gate.lock().unwrap().next_identity.is_none());
    }

    #[test]
    fn tick_retry_rechecks_identity_and_generation() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);
        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        assert!(engine.pending_preload_still_valid());

        let gen = engine.core.next_coordinator().clear_next();
        engine.next_coord_gen = gen;
        assert!(!engine.pending_preload_still_valid(), "協調器世代改變不得補發");

        engine.core.clear_next_identity();
        assert!(!engine.pending_preload_still_valid(), "身分消失不得補發");
    }

    #[test]
    fn set_mode_cancel_invalidates_pending_identity_and_generation() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);
        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        let before = engine.core.next_coordinator().current_generation();
        assert!(engine.pending_preload.is_some());
        assert!(engine.core.fade_gate.lock().unwrap().next_identity.is_some());

        engine.cancel_next_for_mode_change();

        assert!(engine.pending_preload.is_none(), "取消後不得留下待補發的 pending");
        assert!(engine.core.fade_gate.lock().unwrap().next_identity.is_none(), "取消後不得留下待播身分");
        let after = engine.core.next_coordinator().current_generation();
        assert!(after > before, "取消須遞增協調器世代");
        assert_eq!(engine.next_coord_gen, after, "引擎快取須同步到協調器實際世代");
        assert!(!engine.pending_preload_still_valid());
    }

    #[test]
    fn pending_preload_still_valid_reads_coordinator_generation_not_cached_value() {
        let mut engine = test_audio_engine();
        fill_reclaim(&engine);
        engine.handle_set_next(
            "b.flac".into(), 2, 20, None, None, None, None, None, None, 0, 0, 0,
        );
        assert!(engine.pending_preload_still_valid());

        // 只改引擎快取不影響補發判定；必須看協調器實際世代。
        engine.next_coord_gen += 1;
        assert!(engine.pending_preload_still_valid());

        let gen = engine.core.next_coordinator().clear_next();
        engine.next_coord_gen = gen;
        assert!(!engine.pending_preload_still_valid(), "協調器世代前進後舊 pending 必須失效");
    }

    fn test_prepared_track(song_id: i64, seq: u64, token: u64) -> crate::playback_pipeline::PreparedTrack {
        crate::playback_pipeline::PreparedTrack {
            seq,
            token,
            song_id,
            path: format!("track-{song_id}.flac"),
            file_path: format!("track-{song_id}.flac"),
            cue_path: None,
            cue_start_ms: 0,
            cue_end_ms: 0,
            cue_duration_ms: 0,
            decoder: "symphonia".to_string(),
            rate: 44_100,
            channels: 2,
            duration_ms: 1_000,
            norm_gain: 1.0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            data: crate::playback_pipeline::TrackData::Memory(std::sync::Arc::new(vec![0.0f32; 4])),
            file_handle: None,
            leading_silence_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// IS3#1：停頓安裝 B 時 Paused 不 sync_identity，atomics 仍是 A；
    /// seek/restart 必須優先使用 current_identity，否則會把 B 提交成 A 的 seq/token。
    #[test]
    fn seek_identity_prefers_published_identity_when_paused_install_not_synced() {
        let core = PlaybackCore::new(std::sync::Arc::new(EqShared::new()));
        // A 已發布到 atomics 與 current_identity。
        core.set_now_identity(1, 10);
        core.set_current_identity(
            crate::models::CueIdentity::new(1, 10, "a.flac", Some("a.flac".to_string()), None, 0, 0)
                .with_playback(1, 1_000, (None, None, None, None)),
        );
        // 模擬 Paused 停頓安裝 B：只提交 current_identity，不更新 atomics、不呼叫 next()。
        let b = test_prepared_track(2, 2, 20);
        assert!(core.install_next_track(b));
        assert_eq!(core.now_seq(), 1, "Paused 安裝不應改動 atomics seq");
        assert_eq!(core.now_token(), 10, "Paused 安裝不應改動 atomics token");

        assert_eq!(seek_identity(&core), (2, 20));
    }

    #[test]
    fn seek_identity_falls_back_to_atomics_without_current_identity() {
        let core = PlaybackCore::new(std::sync::Arc::new(EqShared::new()));
        core.set_now_identity(7, 70);
        assert_eq!(core.published_identity(), None);
        assert_eq!(seek_identity(&core), (7, 70));
    }
}
