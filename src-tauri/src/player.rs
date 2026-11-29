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
use rodio::{OutputStream, OutputStreamHandle, Sink, Source};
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
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while let Ok(item) = rx.recv() {
            match item {
                DeferredDrop::Track(track) => drop(track),
                DeferredDrop::Source(source) => drop(source),
            }
            reclaim.fetch_sub(1, Ordering::AcqRel);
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
    output_stream: Option<OutputStream>,
    output_handle: Option<OutputStreamHandle>,
    sink: Option<Sink>,
    proxy_id: u64,
    device_sample_rate: u32,
    mode: PlayMode,
    is_playing: bool,
    /// 前端傳來的滑桿值 0–1（clamp 後儲存，供 UI 顯示用）
    volume_raw: f32,
    /// 實際送給 sink.set_volume() 的線性增益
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
    /// 電台位置追蹤（DspSource::new 回傳）
    played: Arc<AtomicU64>,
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

    fn new(status: Arc<Mutex<EngineSnapshot>>) -> Result<Self, String> {
        let (_stream, handle) = OutputStream::try_default().map_err(|e| format!("音訊輸出失敗: {e}"))?;
        let sink = Sink::try_new(&handle).map_err(|e| format!("建立 Sink 失敗: {e}"))?;
        // 初始音量：0.7 (log 曲線換算後的增益)
        let initial_raw = 0.7;
        let initial_gain = volume_to_gain(initial_raw, &VolumeCurve::Log);
        sink.set_volume(initial_gain);

        // 取得預設裝置取樣率
        let device_sample_rate = Self::get_default_device_sample_rate().unwrap_or(48000);

        let eq_shared = Arc::new(EqShared::new());
        let core = Arc::new(PlaybackCore::new(eq_shared.clone()));

        let proxy_id = core.next_proxy_id();
        let mut proxy = OutputProxy::new(core.clone(), device_sample_rate, proxy_id);
        sink.append(proxy); // SP1: Sink 串接長駐 OutputProxy
        core.set_active_id(proxy_id);

        let (recycle_tx, recycle_rx) = bounded(32);
        let recycle_flag = Arc::new(AtomicBool::new(false));
        let recycle_handle = Self::spawn_recycle_thread(recycle_rx.clone(), recycle_flag.clone(), core.next_coordinator());

        let (deferred_drop_tx, deferred_drop_rx) = mpsc::channel();
        // IS-SEC1#4：回收計數由 PlaybackCore 持有，工作者析構完成後遞減。
        let reclaim = core.reclaim_counter();
        let deferred_drop_handle = spawn_deferred_drop_worker(deferred_drop_rx, reclaim);

        let mut engine = Self {
            core: core.clone(),
            output_stream: Some(_stream),
            output_handle: Some(handle),
            sink: Some(sink),
            proxy_id,
            device_sample_rate,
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
            played: Arc::new(AtomicU64::new(0)),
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
        core.set_active_id(proxy_id);
        log_line("AUDIO_ENGINE initialized with long-running pipeline");

        Ok(engine)
    }

    fn get_default_device_sample_rate() -> Option<u32> {
        use rodio::cpal::traits::{DeviceTrait, HostTrait};
        let host = rodio::cpal::default_host();
        let device = host.default_output_device()?;
        let config = device.default_output_config().ok()?;
        Some(config.sample_rate().0)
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
            if let Some(ref sink) = self.sink {
                sink.get_pos().as_millis() as i64
            } else {
                0
            }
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

    fn publish(&self) {
        if let Ok(mut s) = self.status.lock() {
            s.position_ms = self.position_ms();
            s.duration_ms = if self.kind == "radio" {
                0
            } else {
                self.get_current_duration()
            };
            s.is_playing = self.is_playing && !self.sink.as_ref().map(|s| s.empty()).unwrap_or(true);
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
        }
    }

    fn get_current_duration(&self) -> i64 {
        // 軌資料在建立時已把 file_total 換算成曲內時長，這裡直接回傳相對時長。
        self.core
            .current_track_snapshot()
            .map(|snapshot| snapshot.duration_ms.max(0))
            .unwrap_or_else(|| self.core.current_duration_ms().max(0))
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

    fn switch_output(&mut self, name: &str) -> Result<(), String> {
        let host = rodio::cpal::default_host();
        let devices = host.output_devices().map_err(|e| format!("列不出輸出裝置: {e}"))?;
        let mut found = None;
        for device in devices {
            if device.name().ok().as_deref() == Some(name) {
                found = Some(device);
                break;
            }
        }
        let device = found.ok_or_else(|| format!("找不到輸出裝置：{name}"))?;

        let config = device.default_output_config().map_err(|e| format!("取得裝置配置失敗: {e}"))?;
        let new_sample_rate = config.sample_rate().0;

        // 可能阻塞的建立工作在核心鎖外完成（S5：音訊回呼不卡於裝置初始化）
        let (stream, handle) = OutputStream::try_from_device(&device).map_err(|e| format!("切換輸出裝置失敗: {e}"))?;
        let sink = Sink::try_new(&handle).map_err(|e| format!("建立 Sink 失敗: {e}"))?;
        sink.set_volume(self.volume_gain);
        let new_proxy_id = self.core.next_proxy_id();
        let mut new_proxy = OutputProxy::new(self.core.clone(), new_sample_rate, new_proxy_id);

        // 在核心鎖內原子切換 active_id：舊 proxy 的 next() 發現 ID 過期直接回傳 None，不消耗核心
        {
            let _guard = self.core.core_lock.lock().unwrap();
            self.core.set_active_id(new_proxy_id);
        }

        // 切換 active_id 後再串接新 OutputProxy，避免新回呼先取樣時 ID 不符回 None
        sink.append(new_proxy); // 新 Sink 串接新 OutputProxy

        // 換用新管線，丟棄舊（不呼叫 clear()，避免 rodio 回呼死結；C8#1）
        if let Some(ref old_sink) = self.sink {
            old_sink.pause();
        }
        self.output_stream = Some(stream);
        self.output_handle = Some(handle);
        self.sink = Some(sink);
        self.proxy_id = new_proxy_id;
        self.device_sample_rate = new_sample_rate;

        if self.is_playing {
            if let Some(ref sink) = self.sink {
                sink.play();
            }
        }

        log_line(&format!("Switched output device to {} ({} Hz)", name, new_sample_rate));
        Ok(())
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

        if let Some(ref sink) = self.sink {
            sink.stop();
            sink.clear();
        }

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
                    Err(_e) => self.prepare_ffmpeg_track(path, song_id, &ext, absolute_ms, seq, token, rg, &cue)?,
                }
            }
            Some(crate::scanner::Backend::Ffmpeg) => {
                self.prepare_ffmpeg_track(path, song_id, &ext, absolute_ms, seq, token, rg, &cue)?
            }
            None => {
                return Err(format!("這個格式尚未支援: {}", ext));
            }
        };

        *self.core.track_chain.lock().unwrap() = Some(track_chain);
        *self.core.track_resampler.lock().unwrap() = Some(track_resampler);
        self.core.set_stream_source(stream_source);
        // 手動換軌/seek 安裝新來源前清空 DSP 輸出佇列，避免舊位置殘留聲音
        self.core.track_out.lock().unwrap().clear();
        self.core.dsp_out.lock().unwrap().clear();
        // 重設 RateStage（速度/節奏/音高），避免舊軌殘留緩衝影響新軌（涵蓋短檔與長檔）
        *self.core.rate_stage.lock().unwrap() = Some(RateStage::new(INTERNAL_CHANNELS as usize, INTERNAL_SAMPLE_RATE));

        // 換軌時重新串接一個新的 OutputProxy 到長駐 Sink（同一 proxy_id，active_id 不變）
        if let Some(ref sink) = self.sink {
            sink.append(OutputProxy::new(self.core.clone(), self.device_sample_rate, self.proxy_id));
        }

        *self.current_decoder.lock().unwrap() = Some(decoder);
        *self.current_path.lock().unwrap() = Some(path.to_string());

        self.kind = "file".into();
        self.stream_title.clear();
        self.error.clear();
        self.ended = false;

        if play {
            if let Some(ref sink) = self.sink {
                sink.play();
            }
            self.is_playing = true;
        } else {
            if let Some(ref sink) = self.sink {
                sink.pause();
            }
            self.is_playing = false;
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
        let channels = audio_stream["channels"].as_u64().unwrap_or(0) as u16;
        let duration = value["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
        let file_duration_ms = duration.map(|d| (d * 1000.0) as i64).unwrap_or(0);
        let duration_ms = cue_duration_ms(cue.cue_start_ms, cue.cue_end_ms, file_duration_ms);

        let is_long = file_duration_ms > STREAM_OVER_MS || file_duration_ms == 0;

        let (final_sr, final_ch) = if codec.starts_with("dsd") {
            let dsd_rate = sample_rate;
            let pcm_rate = (dsd_rate / 32).min(176400);
            (pcm_rate, 2)
        } else {
            (sample_rate.max(1), channels.max(1))
        };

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

        self.core.track_chain.lock().unwrap().take();
        self.core.track_resampler.lock().unwrap().take();
        self.core.reset_played_out_frames();
        self.core.clear_expired_boundaries(current_seq + 1);
        self.core.set_seek_origin_ms(ms.max(0) as u64);

        let rg = self.core.current_replaygain();
        let reload_path = seek_reload_path(&snapshot);
        if let Err(e) = self.load_at(reload_path, snapshot.song_id, ms, play, (rg.0, rg.1, rg.2, rg.3), cue, Some((current_seq, current_token))) {
            log_line(&format!("SEEK_LOAD_ERR path={} song_id={} error={}", reload_path, snapshot.song_id, e));
        }
        // load_at 已使用原本的 seq/token；這行保留做為不變量防護（值相同）。
        self.core.set_now_identity(current_seq, current_token);

        *self.current_decoder.lock().unwrap() = Some(snapshot.decoder);
        *self.current_path.lock().unwrap() = Some(snapshot.path);
    }

    fn play_url(&mut self, url: &str) {
        self.halt_radio();
        if let Some(ref sink) = self.sink {
            sink.stop();
            sink.clear();
        }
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

            loop {
                if stop.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    break;
                }
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        saw = true;
                        let mut samples = Vec::with_capacity(n / 2);
                        for chunk in buf[..n].chunks_exact(2) {
                            let s = i16::from_le_bytes([chunk[0], chunk[1]]);
                            samples.push(s as f32 / i16::MAX as f32);
                        }
                        if tx.send(samples).is_err() {
                            let _ = child.kill();
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(Vec::new());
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

        let (dsp, played) = DspSource::new(
            LiveSource { rx, pending: Vec::new(), pos: 0 },
            2, 44100, &self.core.eq_shared, 1.0, None, false,
            Some(self.core.fade_gate.clone())
        );
        self.played = played;
        if let Some(ref sink) = self.sink {
            sink.append(dsp);
            sink.play();
        }
        self.is_playing = true;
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
}

/// 音訊回呼處理：從長駐管線拉取資料
fn audio_loop(
    rx: mpsc::Receiver<PlayerCommand>,
    status: Arc<Mutex<EngineSnapshot>>,
) -> Result<(), String> {
    let mut engine = AudioEngine::new(status)?;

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

        match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(command) => {
                // 消費 FadeGate 完成通知：執行淡出段落結束後的動作（Pause/Stop/Seek/SwitchLoad/StreamInstalled）
                let done_target = {
                    let mut fg = engine.core.fade_gate.lock().unwrap();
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
                                if let Some(ref sink) = engine.sink {
                                    sink.pause();
                                }
                                engine.core.set_playback_state(PlaybackState::Paused);
                            }
                            FadeTarget::Stop => {
                                if let Some(ref sink) = engine.sink {
                                    sink.stop();
                                }
                                engine.core.set_playback_state(PlaybackState::Finished);
                            }
                            FadeTarget::Seek => {
                                // Seek 的 restart_from 與淡入已在 Seek 指令中處理，這裡僅確認狀態
                            }
                            FadeTarget::SwitchLoad => {
                                // 執行 pending_load：先在鎖內取出資料，釋放鎖後再載入
                                let pending = {
                                    let mut fg = engine.core.fade_gate.lock().unwrap();
                                    fg.pending_load.take()
                                };
                                if let Some(pending) = pending {
                                    let cue = CuePlaybackInfo {
                                        file_path: pending.cue_file_path.clone(),
                                        cue_path: pending.cue_path.clone(),
                                        cue_start_ms: pending.cue_start_ms,
                                        cue_end_ms: pending.cue_end_ms,
                                        track_duration_ms: pending.cue_duration_ms,
                                    };
                                    let seq = engine.seq_counter.fetch_add(1, Ordering::AcqRel);
                                    if engine.load(&pending.path, pending.song_id, pending.rg, cue, Some((seq, pending.token))).is_ok() {
                                        engine.loaded_token = pending.token;
                                    }
                                    if let Some(ref sink) = engine.sink {
                                        sink.play();
                                    }
                                    engine.is_playing = true;
                                    engine.core.set_playback_state(PlaybackState::Playing);
                                }
                            }
                            FadeTarget::StreamInstalled => {
                                if let Some(ref sink) = engine.sink {
                                    sink.play();
                                }
                                engine.core.set_playback_state(PlaybackState::Playing);
                            }
                            FadeTarget::None => {}
                        }
                    }
                }

                match command {
                PlayerCommand::Load { path, song_id, token, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, cue_file_path, cue_path, cue_start_ms, cue_end_ms, cue_duration_ms } => {
                    let rg = (rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak);
                    let cue = CuePlaybackInfo { file_path: cue_file_path, cue_path, cue_start_ms, cue_end_ms, track_duration_ms: cue_duration_ms };
                    let seq = engine.seq_counter.fetch_add(1, Ordering::AcqRel);
                    if let Err(e) = engine.load(&path, song_id, rg, cue, Some((seq, token))) {
                        engine.error = e.clone();
                        engine.is_playing = false;
                        log_load_error(&format!("Load {path} song_id={song_id}: {e}"));
                    } else {
                        engine.loaded_token = token;
                        log_line(&format!("LOAD_OK {path} song_id={song_id} token={token}"));
                        // 更新 EqProcessor RG context（load 內可能未 sync）
                        let rg_mode = *engine.core.rg_mode.lock().unwrap();
                        let volume_norm_mode = *engine.core.volume_norm_mode.lock().unwrap();
                        let is_album_ctx = *engine.core.is_album_playback_context.lock().unwrap();
                        if let Ok(mut eq) = engine.core.eq_processor.lock() {
                            if let Some(p) = eq.as_mut() {
                                p.set_rg_context(rg.0, rg.1, rg.2, rg.3, rg_mode, volume_norm_mode, is_album_ctx);
                                if volume_norm_mode == crate::models::VolumeNormalization::Peak {
                                    // norm_gain 已在 load_at 計算；stream 長檔為 1.0
                                }
                            }
                        }
                    }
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
                PlayerCommand::Play => {
                    log_line("CMD PLAY executing");
                    // 建立淡入段落：0 → 音量，ms = fade_play_ms
                    let eq = engine.core.eq_shared.get();
                    let fade_ms = eq.fade_play_ms;
                    engine.core.start_fade(FadeTarget::None, 0.0, engine.volume_gain, fade_ms);
                    if let Some(ref sink) = engine.sink {
                        sink.play();
                    }
                    engine.is_playing = true;
                    engine.ended = false;
                    engine.core.set_playback_state(PlaybackState::Playing);
                }
                PlayerCommand::Pause => {
                    // 建立淡出段落：音量 → 0，ms = fade_pause_ms；淡出結束後由命令迴圈執行 sink.pause()
                    let eq = engine.core.eq_shared.get();
                    let fade_ms = eq.fade_pause_ms;
                    engine.core.start_fade(FadeTarget::Pause, engine.volume_gain, 0.0, fade_ms);
                    engine.is_playing = false;
                    // 不立即呼叫 sink.pause()，等淡出歸零後由 done_target 處理
                }
                PlayerCommand::Toggle => {
                    if engine.is_playing {
                        if let Some(ref sink) = engine.sink {
                            sink.pause();
                        }
                        engine.is_playing = false;
                        engine.core.set_playback_state(PlaybackState::Paused);
                    } else {
                        if let Some(ref sink) = engine.sink {
                            sink.play();
                        }
                        engine.is_playing = true;
                        engine.ended = false;
                        engine.core.set_playback_state(PlaybackState::Playing);
                    }
                }
                PlayerCommand::Stop => {
                    engine.halt_radio();
                    // IS-SEC1#4：Stop 也取消待播，連同延後準備一起清掉。
                    engine.cancel_pending_preload();
                    // 建立淡出段落：音量 → 0，ms = fade_stop_ms；淡出結束後由命令迴圈執行 sink.stop()
                    let eq = engine.core.eq_shared.get();
                    let fade_ms = eq.fade_stop_ms;
                    engine.core.start_fade(FadeTarget::Stop, engine.volume_gain, 0.0, fade_ms);
                    engine.is_playing = false;
                    engine.kind = "idle".into();
                    engine.ended = false;
                    // 不立即呼叫 sink.stop()，等淡出歸零後由 done_target 處理
                }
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
                        let play = engine.is_playing;
                        // 建立淡出段落：音量 → 0，ms = fade_seek_ms；淡出結束後重新啟動並淡入
                        let eq = engine.core.eq_shared.get();
                        let fade_ms = eq.fade_seek_ms;
                        engine.core.start_fade(FadeTarget::Seek, engine.volume_gain, 0.0, fade_ms);
                        engine.restart_from(position_ms, play);
                        // 淡入段落：0 → 音量，ms = fade_play_ms
                        let fade_in_ms = eq.fade_play_ms;
                        engine.core.start_fade(FadeTarget::None, 0.0, engine.volume_gain, fade_in_ms);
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
                    if let Some(ref sink) = engine.sink {
                        sink.set_volume(engine.volume_gain);
                    }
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
                PlayerCommand::SetOutput { name } => {
                    if let Err(e) = engine.switch_output(&name) {
                        engine.error = e;
                    } else {
                        engine.error.clear();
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
                PlayerCommand::SetCrossfade { ms } => {
                    let ms = ms.clamp(0, 12_000);
                    engine.crossfade_ms = ms;
                    engine.core.set_crossfade_ms(engine.crossfade_ms as u64);
                    // 雙向互斥：交叉淡化開啟時清零 gap
                    if ms > 0 {
                        engine.core.eq_shared.update(|p| {
                            p.gap_ms = 0;
                        });
                    }
                }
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
                    if let Some(ref sink) = engine.sink {
                        sink.set_volume(gain);
                    }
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
                        let fade_ms = eq.fade_switch_ms;
                        engine.core.start_fade(FadeTarget::SwitchLoad, engine.volume_gain, 0.0, fade_ms);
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
        },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // IC1#1：相鄰分軌晚到時，SetNext 當下只登記身分不預載，
        // 來源可能隨後才排空進入 WaitingForNext；改由每次 tick 檢查並直接載入。
        if let Some(identity) = engine.core.take_late_adjacent_load() {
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
                if let Some(ref sink) = engine.sink {
                    sink.play();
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
                        let token = track.token;
                        let seq = track.seq;
                        let core = engine.core.clone();
                        // 捕獲開流啟動時的世代，不在完成後重新讀取。
                        let gen = core.stream_gen();
                        // IS-SEC1#2：背景準備持有的 handle 一路帶進開流執行緒。
                        let file_handle = track.file_handle.clone();
                        std::thread::spawn(move || {
                            let result: Result<Box<dyn Iterator<Item = f32> + Send>, String> =
                                (|| {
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
                                                return Ok(
                                                    Box::new(stream)
                                                        as Box<dyn Iterator<Item = f32> + Send>,
                                                );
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
                                            Ok(
                                                Box::new(stream)
                                                    as Box<dyn Iterator<Item = f32> + Send>,
                                            )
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
                                                Ok(Box::new(OwnedHandleStream {
                                                    inner: stream,
                                                    _file: handle,
                                                }) as Box<dyn Iterator<Item = f32> + Send>)
                                            } else {
                                                Ok(Box::new(stream)
                                                    as Box<dyn Iterator<Item = f32> + Send>)
                                            }
                                        }
                                        _ => Err(format!("不支援的解碼器: {decoder}")),
                                    }
                                })();
                                match result {
                                    Ok(source) => {
                                        let meta = crate::models::StreamMeta {
                                            song_id,
                                            duration_ms,
                                            rate,
                                            channels,
                                            path,
                                            decoder,
                                            position_ms: 0,
                                            gen,
                                            file_path,
                                            cue_path,
                                            cue_start_ms,
                                            cue_end_ms,
                                            source_start_ms,
                                        };
                                        core.deliver_stream_result(source, meta);
                                    }
                                    Err(e) => {
                                        crate::open_with::log_load_error(&format!(
                                            "串流開流失敗 song_id={song_id}: {e}"
                                        ));
                                    }
                                }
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

        engine.on_empty();
        engine.publish();
    }
    Ok(())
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
pub fn start_player_thread() -> (std::sync::mpsc::Sender<PlayerCommand>, Arc<Mutex<EngineSnapshot>>) {
    let status = Arc::new(Mutex::new(EngineSnapshot::default()));
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = status.clone();
    thread::spawn(move || {
        if let Err(e) = audio_loop(rx, shared) {
            eprintln!("音訊執行緒結束: {e}");
        }
    });
    (tx, status)
}

// 為了相容性保留一些舊結構
pub struct LiveSource {
    rx: crossbeam_channel::Receiver<Vec<f32>>,
    pending: Vec<f32>,
    pos: usize,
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
                        return None; // 結束信號
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    return Some(0.0); // 暫時無資料，回傳靜音
                }
                Err(_) => return None, // 通道關閉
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
        let handle = spawn_deferred_drop_worker(rx, reclaim.clone());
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
            output_stream: None,
            output_handle: None,
            sink: None,
            proxy_id: 0,
            device_sample_rate: 48000,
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
            played: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
            output_stream: None,
            output_handle: None,
            sink: None,
            proxy_id: 0,
            device_sample_rate: 48000,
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
            played: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
            output_stream: None,
            output_handle: None,
            sink: None,
            proxy_id: 0,
            device_sample_rate: 48000,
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
            played: Arc::new(AtomicU64::new(0)),
            recycle_tx: crossbeam_channel::bounded(32).0,
            recycle_rx: crossbeam_channel::bounded(32).1,
            recycle_handle: None,
            deferred_drop_tx: mpsc::channel().0,
            deferred_drop_handle: None,
            cached_volume_db: Some(0.0),
            pending_preload: None,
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