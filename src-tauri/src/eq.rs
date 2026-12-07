//! 20 段等化器（對標 參考播放器 的 20 個標稱中心頻率、±15 dB、前級、開關）。
//!
//! 參數放在共享的 `EqShared`，播放中的音源每個 frame 檢查版本號，
//! 拖推桿只換係數、不重開音源，所以不會斷音。
//! 各段之間有重疊，直接把推桿 dB 丟給 peaking 濾波器會疊出比推桿大得多的增益
//!（舊版 18 段全 +12 實測中心點會到 +25 dB）。`design_gains` 解互相干擾矩陣，
//! 讓每段中心頻率的實際響應等於推桿值；畫面上的曲線也用同一套算出來。
//! 中心頻率不低於 `USABLE_RATIO × 取樣率` 的段在該取樣率下停用（`band_usable`）。

use std::f64::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const BANDS: usize = 20;
pub const EQ_HZ: [f32; BANDS] = [
    31.0, 43.0, 63.0, 87.0, 125.0, 175.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0, 2000.0, 2800.0, 4000.0,
    5600.0, 8000.0, 11200.0, 16000.0, 22000.0,
];
/// 段可用條件：中心頻率必須嚴格小於 `USABLE_RATIO × 實際 EQ 取樣率`。
pub const USABLE_RATIO: f64 = 0.48;
/// 預覽曲線的頻率軸上限（Hz）；實際曲線上限為 `min(PREVIEW_MAX_HZ, USABLE_RATIO × 取樣率)`。
pub const PREVIEW_MAX_HZ: f64 = 24000.0;
/// 預覽命令接受的取樣率範圍（與引擎接受的取樣率一致）。
pub const PREVIEW_MIN_RATE_HZ: u32 = 8000;
pub const PREVIEW_MAX_RATE_HZ: u32 = 384000;
pub const GAIN_LIMIT_DB: f32 = 15.0;
/// 半八度間距用 Q=2.0：比 2.87 平滑，互相干擾交給 design_gains 補償。
const Q: f64 = 2.0;
/// 補償後內部增益的上限。極端鋸齒曲線會要求很大的內部增益，夾住避免濾波器發散。
const INTERNAL_LIMIT_DB: f64 = 30.0;

#[derive(Clone, Debug, PartialEq)]
pub struct EqParams {
    pub enabled: bool,
    pub bands: [f32; BANDS],
    pub preamp_db: f32,
    pub normalize: bool,
    pub rg_preamp_has: f32,
    pub rg_preamp_none: f32,
    pub rg_mode: crate::models::ReplayGainMode,
    pub volume_norm_mode: crate::models::VolumeNormalization,
    pub is_album_playback_context: bool,
    pub rg_peak: Option<f32>,
    /// 等化器以外的音效（速度、殘響…）。跟等化器共用版本號，一起即時生效。
    pub fx: crate::dsp::FxParams,
    /// 音量曲線：Log / Linear
    pub volume_curve: crate::models::VolumeCurve,
    /// 響度補償：是否啟用
    pub loudness_enabled: bool,
    /// 響度補償：低頻擱架頻率 (Hz)
    pub loudness_bass_hz: f32,
    /// 響度補償：低頻擱架增益
    pub loudness_bass_db: f32,
    /// 響度補償：高頻擱架頻率 (Hz)
    pub loudness_treble_hz: f32,
    /// 響度補償：高頻擱架增益
    pub loudness_treble_db: f32,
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

impl Default for EqParams {
    fn default() -> Self {
        Self {
            enabled: true,
            bands: [0.0; BANDS],
            preamp_db: 0.0,
            normalize: false,
            rg_preamp_has: 0.0,
            rg_preamp_none: -6.0,
            rg_mode: crate::models::ReplayGainMode::default(),
            volume_norm_mode: crate::models::VolumeNormalization::default(),
            is_album_playback_context: false,
            rg_peak: None,
            fx: crate::dsp::FxParams::default(),
            volume_curve: crate::models::VolumeCurve::default(),
            loudness_enabled: false,
            loudness_bass_hz: 150.0,
            loudness_bass_db: 0.0,
            loudness_treble_hz: 6000.0,
            loudness_treble_db: 0.0,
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

pub struct EqShared {
    params: Mutex<EqParams>,
    version: AtomicU64,
}

impl EqShared {
    pub fn new() -> Self {
        Self { params: Mutex::new(EqParams::default()), version: AtomicU64::new(1) }
    }

    pub fn get(&self) -> EqParams {
        self.params.lock().map(|p| p.clone()).unwrap_or_default()
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn update(&self, f: impl FnOnce(&mut EqParams)) {
        if let Ok(mut p) = self.params.lock() {
            f(&mut p);
            for b in p.bands.iter_mut() {
                *b = if b.is_finite() { b.clamp(-GAIN_LIMIT_DB, GAIN_LIMIT_DB) } else { 0.0 };
            }
            p.preamp_db = if p.preamp_db.is_finite() { p.preamp_db.clamp(-GAIN_LIMIT_DB, GAIN_LIMIT_DB) } else { 0.0 };
            p.fx = p.fx.clone().sanitized();
        }
        self.version.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub(crate) b0: f32,
    pub(crate) b1: f32,
    pub(crate) b2: f32,
    pub(crate) a1: f32,
    pub(crate) a2: f32,
    pub(crate) z1: f32,
    pub(crate) z2: f32,
}

#[derive(Clone, Copy)]
struct Coef {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

/// 該中心頻率在此 EQ 取樣率下是否可用（`hz < USABLE_RATIO × sample_rate`，嚴格小於）。
/// 濾波器設計、補償矩陣遮罩與預覽上限共用這一條規則。
pub fn band_usable(hz: f64, sample_rate: f64) -> bool {
    hz < sample_rate * USABLE_RATIO
}

fn peaking(sample_rate: f64, freq: f64, gain_db: f64) -> Option<Coef> {
    if gain_db.abs() < 0.01 || sample_rate <= 0.0 || !band_usable(freq, sample_rate) {
        return None;
    }
    let a = 10f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * freq / sample_rate;
    let alpha = w0.sin() / (2.0 * Q);
    let cosw = w0.cos();
    let a0 = 1.0 + alpha / a;
    Some(Coef {
        b0: (1.0 + alpha * a) / a0,
        b1: (-2.0 * cosw) / a0,
        b2: (1.0 - alpha * a) / a0,
        a1: (-2.0 * cosw) / a0,
        a2: (1.0 - alpha / a) / a0,
    })
}

fn coef_db(c: &Coef, sample_rate: f64, freq: f64) -> f64 {
    let w = 2.0 * PI * freq / sample_rate;
    let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
    let nr = c.b0 + c.b1 * c1 + c.b2 * c2;
    let ni = -(c.b1 * s1 + c.b2 * s2);
    let dr = 1.0 + c.a1 * c1 + c.a2 * c2;
    let di = -(c.a1 * s1 + c.a2 * s2);
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
}

fn chain_db(internal: &[f64; BANDS], sample_rate: f64, freq: f64) -> f64 {
    EQ_HZ
        .iter()
        .zip(internal.iter())
        .filter_map(|(hz, g)| peaking(sample_rate, *hz as f64, *g))
        .map(|c| coef_db(&c, sample_rate, freq))
        .sum()
}

fn solve(mut m: [[f64; BANDS]; BANDS], mut y: [f64; BANDS]) -> Option<[f64; BANDS]> {
    for c in 0..BANDS {
        let p = (c..BANDS).max_by(|a, b| m[*a][c].abs().total_cmp(&m[*b][c].abs()))?;
        if m[p][c].abs() < 1e-9 {
            return None;
        }
        m.swap(c, p);
        y.swap(c, p);
        for r in 0..BANDS {
            if r != c {
                let k = m[r][c] / m[c][c];
                for j in c..BANDS {
                    m[r][j] -= k * m[c][j];
                }
                y[r] -= k * y[c];
            }
        }
    }
    let mut out = [0.0; BANDS];
    for i in 0..BANDS {
        out[i] = y[i] / m[i][i];
    }
    Some(out)
}

/// 推桿值 → 實際丟給濾波器的增益，使中心頻率的響應等於推桿值。
pub fn design_gains(bands: &[f32; BANDS], sample_rate: f64) -> [f64; BANDS] {
    let target: [f64; BANDS] = std::array::from_fn(|i| bands[i] as f64);
    if target.iter().all(|g| g.abs() < 0.01) {
        return [0.0; BANDS];
    }
    // 超出取樣率能表達的頻段（例如 44.1k 的 22k、22.05k 取樣的 11.2k/16k）不參與求解，補償增益為 0。
    let usable: [bool; BANDS] = std::array::from_fn(|i| band_usable(EQ_HZ[i] as f64, sample_rate));
    let mut g = target;
    for _ in 0..3 {
        let mut m = [[0.0; BANDS]; BANDS];
        for j in 0..BANDS {
            if !usable[j] {
                m[j][j] = 1.0;
                continue;
            }
            let probe = if g[j].abs() > 0.5 { g[j] } else { 1.0 };
            let c = peaking(sample_rate, EQ_HZ[j] as f64, probe);
            for i in 0..BANDS {
                if usable[i] {
                    m[i][j] = c.as_ref().map(|c| coef_db(c, sample_rate, EQ_HZ[i] as f64)).unwrap_or(0.0) / probe;
                }
            }
        }
        let mut y = target;
        for i in 0..BANDS {
            if !usable[i] {
                y[i] = 0.0;
            }
        }
        match solve(m, y) {
            Some(next) => g = next.map(|x| x.clamp(-INTERNAL_LIMIT_DB, INTERNAL_LIMIT_DB)),
            None => return target,
        }
    }
    g
}

pub fn make_chain(bands: &[f32; BANDS], sample_rate: u32) -> Vec<Biquad> {
    let fs = sample_rate as f64;
    design_gains(bands, fs)
        .iter()
        .zip(EQ_HZ.iter())
        .filter_map(|(g, hz)| peaking(fs, *hz as f64, *g))
        .map(|c| Biquad { b0: c.b0 as f32, b1: c.b1 as f32, b2: c.b2 as f32, a1: c.a1 as f32, a2: c.a2 as f32, z1: 0.0, z2: 0.0 })
        .collect()
}

impl Biquad {
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    /// 換係數但保留延遲狀態，拖推桿時不會從零重啟濾波器。
    fn retune(&mut self, next: &Biquad) {
        self.b0 = next.b0;
        self.b1 = next.b1;
        self.b2 = next.b2;
        self.a1 = next.a1;
        self.a2 = next.a2;
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// 回傳增益決策的結構體，包含增益目標與 RG 診斷資訊。
/// 此函數從 EqProcessor 邏輯抽出，供 EQ 既有路徑與交叉淡化共用。
/// 保留原有 Replaygain 模式、標籤、peak 邏輯和診斷字串，勿用猜測的預設實作。
#[derive(Clone, Debug)]
pub struct GainDecision {
    /// 經過正規化後的增益目標（線性值），有限則回傳，否則 1.0
    pub gain_target: f32,
    /// 是否有效 ReplayGain（有標籤時 true，無標籤/Off 時 false）
    pub has_rg: bool,
    /// ReplayGain 前級增益（dB），永遠有限
    pub rg_preamp_db: f32,
    /// 實際應用的有效增益（dB），含峰值夾擊後的結果；無 RG 時 None
    pub effective_gain_db: Option<f32>,
    /// RG 來源標籤："RG_Track"、"RG_Album"、"RG_None"、"Peak" 等
    pub rg_source: String,
}

/// 計算增益目標的純函式：從 EqProcessor 的邏輯抽出，供 EQ 既有路徑與交叉淡化共用。
/// 參數對應 EqParams 的相關欄位與當前軌的 RG/正規化資訊。
/// 回傳包含增益目標與 RG 診斷資訊的結構體；輸入非有限時 gain_target 回傳 1.0。
/// 保留原有 Replaygain 模式、標籤、peak 邏輯和診斷字串，勿用猜測的預設實作。
pub fn compute_gain_decision(
    volume_norm_mode: crate::models::VolumeNormalization,
    rg_mode: crate::models::ReplayGainMode,
    rg_preamp_has: f32,
    rg_preamp_none: f32,
    preamp_db: f32,
    enabled: bool,
    norm_gain: f32,
    rg_track_gain_db: Option<f32>,
    rg_track_peak: Option<f32>,
    rg_album_gain_db: Option<f32>,
    rg_album_peak: Option<f32>,
    has_rg_track: bool,
    has_rg_album: bool,
    is_album_playback_context: bool,
) -> GainDecision {
    // 先驗證所有輸入有限
    let preamp_lin = if enabled && preamp_db.is_finite() {
        db_to_linear(preamp_db.clamp(-GAIN_LIMIT_DB, GAIN_LIMIT_DB))
    } else {
        1.0
    };
    let rg_preamp_has = if rg_preamp_has.is_finite() { rg_preamp_has } else { 0.0 };
    let rg_preamp_none = if rg_preamp_none.is_finite() { rg_preamp_none } else { -6.0 };
    let norm_gain = if norm_gain.is_finite() && norm_gain > 0.0 { norm_gain } else { 1.0 };

    // 逐一計算各模式的結果，避免變數跨臨界使用
    let (gain_target, has_rg, rg_preamp_db_out, effective_gain_db, rg_source) = match volume_norm_mode {
        crate::models::VolumeNormalization::Peak => {
            (norm_gain * preamp_lin, false, 0.0, None, "Peak".to_string())
        }
        crate::models::VolumeNormalization::Off => {
            (1.0 * preamp_lin, false, 0.0, None, "Off".to_string())
        }
        crate::models::VolumeNormalization::Replaygain => {
            if matches!(rg_mode, crate::models::ReplayGainMode::Off) {
                (1.0 * preamp_lin, false, 0.0, None, "RG_Off".to_string())
            } else {
                // 決定 RG 來源與參數
                let (rg_gain_db, rg_peak, has_rg_flag, rg_src) = match rg_mode {
                    crate::models::ReplayGainMode::Track => {
                        if has_rg_track {
                            (rg_track_gain_db, rg_track_peak, true, "RG_Track".to_string())
                        } else {
                            (None, None, false, "RG_None".to_string())
                        }
                    }
                    crate::models::ReplayGainMode::Album => {
                        if has_rg_album {
                            (rg_album_gain_db, rg_album_peak, true, "RG_Album".to_string())
                        } else if has_rg_track {
                            (rg_track_gain_db, rg_track_peak, true, "RG_Track_Fallback".to_string())
                        } else {
                            (None, None, false, "RG_None".to_string())
                        }
                    }
                    crate::models::ReplayGainMode::Auto => {
                        let is_album_ctx = is_album_playback_context;
                        if is_album_ctx && has_rg_album {
                            (rg_album_gain_db, rg_album_peak, true, "RG_Album".to_string())
                        } else if has_rg_track {
                            (rg_track_gain_db, rg_track_peak, true, if is_album_ctx { "RG_Track_Fallback".to_string() } else { "RG_Track".to_string() })
                        } else {
                            (None, None, false, "RG_None".to_string())
                        }
                    }
                    _ => (None, None, false, "RG_Off".to_string()),
                };

                if has_rg_flag {
                    let gain_with_preamp = rg_gain_db.unwrap_or(0.0) + rg_preamp_has;
                    let requested = db_to_linear(gain_with_preamp);
                    let norm_gain_final = if let Some(peak) = rg_peak {
                        let max_gain = 1.0 / peak.max(0.0001);
                        requested.min(max_gain)
                    } else {
                        requested
                    };
                    let effective_db = 20.0 * (norm_gain_final as f64).log10() as f32;
                    (norm_gain_final * preamp_lin, true, rg_preamp_has, Some(effective_db), rg_src)
                } else {
                    // RG_None：無標籤，只套用 rg_preamp_none
                    let norm_gain_final = db_to_linear(rg_preamp_none);
                    let effective_db = rg_preamp_none;
                    (norm_gain_final * preamp_lin, false, rg_preamp_none, Some(effective_db), "RG_None".to_string())
                }
            }
        }
    };

    GainDecision {
        gain_target,
        has_rg,
        rg_preamp_db: rg_preamp_db_out,
        effective_gain_db,
        rg_source,
    }
}

/// 計算交叉淡化增益比率 cB = gainB / gainA，用於重疊期間 B 的貢獻縮放。
/// 兩個增益皆由 compute_gain_target 得出；非有限或除零時回傳 1.0。
pub fn crossfade_gain_ratio(gain_a: f32, gain_b: f32) -> f32 {
    if gain_a.is_finite() && gain_b.is_finite() && gain_a != 0.0 {
        let ratio = gain_b / gain_a;
        if ratio.is_finite() && ratio <= f32::MAX { ratio } else { 1.0 }
    } else {
        1.0
    }
}

/// 等功率交叉淡化曲線：gA = cos(πt/2)，gB = sin(πt/2)，t = (k + 0.5) / L
/// k 為已混幀數（0-based），L 為總重疊幀數（A 時基）。
/// 回傳 (gA, gB)，兩者皆 > 0。
pub fn crossfade_curve(k: u64, l: u64) -> (f32, f32) {
    if l == 0 {
        return (0.0, 1.0);
    }
    let t = ((k as f64 + 0.5) / l as f64).clamp(0.0, 1.0);
    let g_a = (std::f64::consts::PI * t / 2.0).cos() as f32;
    let g_b = (std::f64::consts::PI * t / 2.0).sin() as f32;
    (g_a.max(0.0), g_b.max(0.0))
}

/// 每個聲道一條濾波鏈，跟著 EqShared 的版本即時換係數。
pub struct EqProcessor {
    shared: std::sync::Arc<EqShared>,
    seen: u64,
    sample_rate: u32,
    channels: usize,
    pub(crate) chains: Vec<Vec<Biquad>>,
    enabled: bool,
    norm_gain: f32,
    gain_target: f32,
    gain_now: f32,
    idx: usize,
    rg_preamp_has: f32,
    rg_preamp_none: f32,
    rg_mode: crate::models::ReplayGainMode,
    volume_norm_mode: crate::models::VolumeNormalization,
    rg_track_gain_db: Option<f32>,
    rg_track_peak: Option<f32>,
    rg_album_gain_db: Option<f32>,
    rg_album_peak: Option<f32>,
    has_rg_track: bool,
    has_rg_album: bool,
    has_rg: bool,
    is_album_playback_context: bool,
    current_rg_preamp_db: f32,
    current_rg_effective_gain_db: Option<f32>,
    current_rg_source: String,
}

impl EqProcessor {
    /// 重置濾波器歷史狀態（z1, z2 歸零），參數保留。用於交叉淡化接手時切換到 B 的增益情境。
    pub fn reset_history(&mut self) {
        for ch in &mut self.chains {
            for f in ch {
                f.z1 = 0.0;
                f.z2 = 0.0;
            }
        }
    }

    /// 令 gain_now = gain_target，不經平滑。用於交叉淡化接手時拿掉 cB。
    pub fn retarget_now(&mut self) {
        self.gain_now = self.gain_target;
    }
}

impl EqProcessor {
    pub fn new(shared: std::sync::Arc<EqShared>, sample_rate: u32, channels: u16, norm_gain: f32) -> Self {
        let params = shared.get();
                let mut p = Self {
                    shared,
                    seen: 0,
                    sample_rate: sample_rate.max(1),
                    channels: channels.max(1) as usize,
                    chains: Vec::new(),
                    enabled: true,
                    norm_gain,
                    gain_target: 1.0,
                    gain_now: 1.0,
                    idx: 0,
                    rg_preamp_has: params.rg_preamp_has,
                    rg_preamp_none: params.rg_preamp_none,
                    rg_mode: params.rg_mode,
                    volume_norm_mode: params.volume_norm_mode,
                    rg_track_gain_db: None,
                    rg_track_peak: None,
                    rg_album_gain_db: None,
                    rg_album_peak: None,
                    has_rg_track: false,
                    has_rg_album: false,
                    has_rg: false,
                    is_album_playback_context: params.is_album_playback_context,
                    current_rg_preamp_db: 0.0,
                    current_rg_effective_gain_db: None,
                    current_rg_source: "Unknown".to_string(),
                };
        p.refresh();
        p.gain_now = p.gain_target;
        p
    }

    /// 此處理器實際執行等化器的取樣率（快照發布 `eq_sample_rate_hz` 用）。
    pub(crate) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(crate) fn set_sample_rate(&mut self, rate: u32) {
        if self.sample_rate != rate {
            self.sample_rate = rate;
            self.seen = 0;
            self.chains.clear();
            self.idx = 0;
            self.refresh();
        }
    }

    fn refresh(&mut self) {
            let v = self.shared.version();
            if v == self.seen {
                return;
            }
            self.seen = v;
            let params = self.shared.get();

            // 同步前級設定（來自 EqParams）
            self.rg_preamp_has = params.rg_preamp_has;
            self.rg_preamp_none = params.rg_preamp_none;
            if params.rg_mode != self.rg_mode {
                // 若 shared 帶入新模式，更新（主要由 set_rg_context 設定）
                self.rg_mode = params.rg_mode;
            }
            // 同步音量正規化模式與專輯播放上下文
            self.volume_norm_mode = params.volume_norm_mode;
            self.is_album_playback_context = params.is_album_playback_context;

            // 使用共用純函式計算 gain_target 與 RG 診斷資訊
            let decision = compute_gain_decision(
                self.volume_norm_mode,
                self.rg_mode,
                self.rg_preamp_has,
                self.rg_preamp_none,
                params.preamp_db,
                params.enabled,
                self.norm_gain,
                self.rg_track_gain_db,
                self.rg_track_peak,
                self.rg_album_gain_db,
                self.rg_album_peak,
                self.has_rg_track,
                self.has_rg_album,
                self.is_album_playback_context,
            );

            // 更新發布欄位
            self.gain_target = decision.gain_target;
            self.has_rg = decision.has_rg;
            self.current_rg_preamp_db = decision.rg_preamp_db;
            self.current_rg_effective_gain_db = decision.effective_gain_db;
            self.current_rg_source = decision.rg_source;
        let chain = if params.enabled { make_chain(&params.bands, self.sample_rate) } else { Vec::new() };
        let reuse = self.enabled == params.enabled && self.chains.first().map(|c| c.len()) == Some(chain.len());
        if reuse {
            for ch in self.chains.iter_mut() {
                for (f, n) in ch.iter_mut().zip(chain.iter()) {
                    f.retune(n);
                }
            }
        } else {
            self.chains = (0..self.channels).map(|_| chain.clone()).collect();
        }
        self.enabled = params.enabled;
    }

    /// 公開供 crate 內部呼叫：強制重新整理已發布狀態（即使暫停不處理音訊，RG 發布狀態仍需更新）。
    /// 不增益平滑（gain_now 不動），只更新 has_rg / current_rg_* 等發布欄位。
    pub(crate) fn refresh_published(&mut self) {
        self.refresh();
    }

    pub fn set_rg_context(&mut self, track_gain: Option<f32>, track_peak: Option<f32>,
                          album_gain: Option<f32>, album_peak: Option<f32>,
                          rg_mode: crate::models::ReplayGainMode, volume_norm_mode: crate::models::VolumeNormalization,
                          is_album_playback: bool) {
        self.rg_mode = rg_mode;
        self.volume_norm_mode = volume_norm_mode;
        self.rg_track_gain_db = track_gain;
        self.rg_track_peak = track_peak;
        self.rg_album_gain_db = album_gain;
        self.rg_album_peak = album_peak;
        self.has_rg_track = track_gain.is_some();
        self.has_rg_album = album_gain.is_some();
        self.is_album_playback_context = is_album_playback;
        self.seen = 0;
    }

    pub fn set_norm_gain(&mut self, norm_gain: f32) {
        self.norm_gain = norm_gain;
        self.seen = 0;
    }

    /// 取得當前軌的峰值正規化增益（供測試/檢查用）。
    pub fn current_norm_gain(&self) -> f32 { self.norm_gain }

    /// 取得 ReplayGain context 中儲存的 norm_gain（與 current_norm_gain 相同，語意上用於 RG 上下文檢查）。
    pub fn current_rg_context_norm_gain(&self) -> f32 { self.norm_gain }

    pub fn gain_target(&self) -> f32 { self.gain_target }
    pub fn has_rg(&self) -> bool { self.has_rg }
    pub fn current_rg_preamp_db(&self) -> f32 { self.current_rg_preamp_db }
    pub fn current_rg_effective_gain_db(&self) -> Option<f32> { self.current_rg_effective_gain_db }
    pub fn current_rg_source(&self) -> String { self.current_rg_source.clone() }
    pub fn rg_mode(&self) -> crate::models::ReplayGainMode { self.rg_mode }
    pub fn volume_norm_mode(&self) -> crate::models::VolumeNormalization { self.volume_norm_mode }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let ch = self.idx % self.channels;
        self.idx = self.idx.wrapping_add(1);
        if ch == 0 {
            self.refresh();
            // 前級／正規化變更用約 10ms 的平滑，避免拖桿時爆音。
            self.gain_now += (self.gain_target - self.gain_now) * 0.004;
        }
        let mut s = x * self.gain_now;
        if let Some(chain) = self.chains.get_mut(ch) {
            for f in chain.iter_mut() {
                s = f.process(s);
            }
        }
        // 不在這裡限幅：後面的音效還要處理，最後由 DspSource 統一限幅。
        if s.is_finite() { s } else { 0.0 }
    }
}

/// 畫面曲線：用與音訊執行緒相同的設計算 20 Hz 到 min(24 kHz, 0.48 × 取樣率) 的響應（含前級）。
pub fn response_curve(params: &EqParams, sample_rate: u32, points: usize) -> Vec<[f32; 2]> {
    let fs = sample_rate.max(1) as f64;
    let internal = if params.enabled { design_gains(&params.bands, fs) } else { [0.0; BANDS] };
    let pre = if params.enabled { params.preamp_db as f64 } else { 0.0 };
    let n = points.clamp(16, 512);
    let top = PREVIEW_MAX_HZ.min(fs * USABLE_RATIO);
    (0..n)
        .map(|k| {
            let f = 20.0 * (top / 20.0).powf(k as f64 / (n - 1) as f64);
            [f as f32, (chain_db(&internal, fs, f) + pre) as f32]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(bands: &[f32; BANDS], fs: u32, f: f64) -> f64 {
        chain_db(&design_gains(bands, fs as f64), fs as f64, f)
    }

    /// 以頻率查索引，避免頻率表變動後固定索引錯位。
    fn idx(hz: f32) -> usize {
        EQ_HZ.iter().position(|h| *h == hz).expect("頻率表應含此中心頻率")
    }

    /// 四種現行 pattern。前兩種與第三種沿用索引式寫法：20 段表下第三種前五段的頻率
    /// 由 31/63/87/125/175 變為 31/43/63/87/125；第四種以頻率定位 1 kHz（舊索引 9 現為 700 Hz）。
    fn patterns() -> [[f32; BANDS]; 4] {
        let k1 = idx(1000.0);
        [
            [12.0; BANDS],
            std::array::from_fn(|i| if i % 3 == 0 { 9.0 } else { -4.0 }),
            std::array::from_fn(|i| if i < 5 { 15.0 - i as f32 * 3.0 } else { 0.0 }),
            std::array::from_fn(|i| if i == k1 { 15.0 } else { 0.0 }),
        ]
    }

    /// 有效段的後端中心響應對推桿目標誤差 < 0.6 dB（前級 0）；停用段不斷言。
    #[test]
    fn center_response_matches_sliders() {
        for fs in [44100u32, 48000, 96000] {
            for p in patterns().iter() {
                for i in 0..BANDS {
                    if !band_usable(EQ_HZ[i] as f64, fs as f64) {
                        continue;
                    }
                    let got = at(p, fs, EQ_HZ[i] as f64);
                    assert!((got - p[i] as f64).abs() < 0.6, "fs={fs} band {i} ({} Hz): want {} got {got:.2}", EQ_HZ[i], p[i]);
                }
            }
        }
    }

    /// 44.1k／48k／96k 的有效段數為 19／20／20；44.1k 只有 22 kHz（索引 19）停用。
    #[test]
    fn usable_band_counts_per_rate() {
        let count = |fs: f64| EQ_HZ.iter().filter(|h| band_usable(**h as f64, fs)).count();
        assert_eq!(count(44100.0), 19);
        assert_eq!(count(48000.0), 20);
        assert_eq!(count(96000.0), 20);
        assert_eq!(idx(22000.0), BANDS - 1);
        for (i, h) in EQ_HZ.iter().enumerate() {
            assert_eq!(band_usable(*h as f64, 44100.0), i != BANDS - 1, "44.1k band {i}");
        }
    }

    /// 嚴格小於的邊界：22 kHz 在 45833 停用、45834 有效；16 kHz 在 33333 停用、33334 有效。
    #[test]
    fn band_usable_boundaries() {
        assert!(!band_usable(22000.0, 45833.0));
        assert!(band_usable(22000.0, 45834.0));
        assert!(!band_usable(16000.0, 33333.0));
        assert!(band_usable(16000.0, 33334.0));
        assert!(!band_usable(22000.0, 0.0));
    }

    /// 頻率表為 D1 定案的 20 點，舊 18 點皆在其中。
    #[test]
    fn frequency_table_is_d1() {
        assert_eq!(BANDS, 20);
        assert_eq!(
            EQ_HZ,
            [
                31.0, 43.0, 63.0, 87.0, 125.0, 175.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0, 2000.0, 2800.0,
                4000.0, 5600.0, 8000.0, 11200.0, 16000.0, 22000.0,
            ]
        );
        assert!(EQ_HZ.windows(2).all(|w| w[0] < w[1]));
    }

    /// 44.1k 的 22 kHz 真停用：單獨推 22 kHz 不產生濾波器；混合 pattern 下改 22 kHz 不影響其他段，補償增益為 0。
    /// 48k 同樣設定則產生濾波器且中心誤差 < 0.6 dB。
    #[test]
    fn band_22k_disabled_at_44k_and_active_at_48k() {
        let top = idx(22000.0);
        for g in [12.0f32, -12.0] {
            let mut only = [0.0f32; BANDS];
            only[top] = g;
            assert!(make_chain(&only, 44100).is_empty(), "44.1k 單推 22 kHz {g} dB 不得產生濾波器");
            assert!(!make_chain(&only, 48000).is_empty(), "48k 單推 22 kHz {g} dB 應產生濾波器");
            let got = at(&only, 48000, 22000.0);
            assert!((got - g as f64).abs() < 0.6, "48k 22 kHz: want {g} got {got:.2}");
        }

        let base = patterns()[1];
        let reference = {
            let mut b = base;
            b[top] = 0.0;
            design_gains(&b, 44100.0)
        };
        assert_eq!(reference[top], 0.0);
        for g in [-15.0f32, -6.0, 6.0, 15.0] {
            let mut b = base;
            b[top] = g;
            let got = design_gains(&b, 44100.0);
            assert_eq!(got[top], 0.0, "44.1k 停用段補償增益應為 0");
            assert_eq!(got, reference, "44.1k 改 22 kHz 值不得影響其他段");
            let chain = make_chain(&b, 44100);
            let chain_ref = make_chain(&{ let mut r = base; r[top] = 0.0; r }, 44100);
            assert_eq!(chain.len(), chain_ref.len());
            for (x, y) in chain.iter().zip(chain_ref.iter()) {
                assert_eq!((x.b0, x.b1, x.b2, x.a1, x.a2), (y.b0, y.b1, y.b2, y.a1, y.a2));
            }
        }
    }

    /// 預覽曲線末點＝min(24000, 0.48·fs)，輸出全為有限值。
    #[test]
    fn response_curve_top_follows_rate() {
        let mut params = EqParams::default();
        params.bands = patterns()[1];
        params.preamp_db = -3.0;
        for (fs, want) in [(44100u32, 21168.0f32), (48000, 23040.0), (96000, 24000.0), (8000, 3840.0)] {
            let curve = response_curve(&params, fs, 160);
            assert_eq!(curve.len(), 160);
            let first = curve.first().unwrap();
            let last = curve.last().unwrap();
            assert!((first[0] - 20.0).abs() < 0.01);
            assert!((last[0] - want).abs() < 0.5, "fs={fs}: top want {want} got {}", last[0]);
            assert!(curve.windows(2).all(|w| w[0][0] < w[1][0]), "fs={fs}: 頻率須遞增");
            assert!(curve.iter().all(|p| p[0].is_finite() && p[1].is_finite()), "fs={fs}: 輸出須為有限值");
        }
    }

    #[test]
    fn flat_is_bypass() {
        assert!(make_chain(&[0.0; BANDS], 44100).is_empty());
    }

    #[test]
    fn processor_reports_its_sample_rate() {
        let shared = std::sync::Arc::new(EqShared::new());
        let mut p = EqProcessor::new(shared, 48000, 2, 1.0);
        assert_eq!(p.sample_rate(), 48000);
        p.set_sample_rate(44100);
        assert_eq!(p.sample_rate(), 44100);
        p.set_sample_rate(96000);
        assert_eq!(p.sample_rate(), 96000);
    }

    #[test]
    fn live_update_changes_output_without_new_processor() {
        let shared = std::sync::Arc::new(EqShared::new());
        let mut p = EqProcessor::new(shared.clone(), 44100, 1, 1.0);
        let tone = |n: usize| (2.0 * std::f32::consts::PI * 63.0 * n as f32 / 44100.0).sin() * 0.05;
        let rms = |p: &mut EqProcessor, start: usize| {
            let mut acc = 0.0f32;
            for n in start..start + 44100 {
                let y = p.process(tone(n));
                if n >= start + 22050 {
                    acc += y * y;
                }
            }
            (acc / 22050.0).sqrt()
        };
        let flat = rms(&mut p, 0);
        let i63 = idx(63.0);
        shared.update(|e| e.bands[i63] = 12.0);
        let boosted = rms(&mut p, 44100);
        let db = 20.0 * (boosted / flat).log10();
        assert!((db - 12.0).abs() < 1.0, "63Hz +12 dB should be audible live, got {db:.2} dB");
        shared.update(|e| e.enabled = false);
        let off = rms(&mut p, 88200);
        assert!((20.0 * (off / flat).log10()).abs() < 0.3, "disabled EQ is bypass");
    }

    #[test]
    fn preamp_applies() {
        let shared = std::sync::Arc::new(EqShared::new());
        shared.update(|e| e.preamp_db = -6.0);
        let mut p = EqProcessor::new(shared, 44100, 2, 1.0);
        let y = p.process(0.5);
        assert!((y - 0.5 * db_to_linear(-6.0)).abs() < 1e-3);
    }

    /// RG 峰值夾擊：實際增益（norm_gain_final）應被 peak 限制，而非未削減的 requested。
    #[test]
    fn rg_peak_clamps_actual_vs_display() {
        let shared = std::sync::Arc::new(EqShared::new());
        shared.update(|e| {
            e.rg_preamp_has = 0.0;
            e.rg_mode = crate::models::ReplayGainMode::Track;
            e.volume_norm_mode = crate::models::VolumeNormalization::Replaygain;
        });
        let mut p = EqProcessor::new(shared.clone(), 44100, 2, 1.0);
        // +6 dB 增益（≈1.995 linear），peak 0.7 → max_gain ≈ 1.428，應被夾擊
        p.set_rg_context(Some(6.0), Some(0.7), None, None,
            crate::models::ReplayGainMode::Track,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Track");
        let eff = p.current_rg_effective_gain_db().unwrap();
        // 夾擊後：20*log10(1.428) ≈ 3.1 dB，遠小於未削減的 +6 dB
        assert!((eff - 3.1).abs() < 0.5, "峰值夾擊後實際增益應約 3.1 dB，實際 {eff:.2} dB");
    }

    /// 專輯 vs 曲目 vs 無標籤 vs 關閉：ReplayGain 模式選擇與來源標籤。
    #[test]
    fn rg_album_vs_track_vs_no_tag_vs_off() {
        let shared = std::sync::Arc::new(EqShared::new());

        // Track 模式、有曲目標籤
        shared.update(|e| {
            e.rg_mode = crate::models::ReplayGainMode::Track;
            e.volume_norm_mode = crate::models::VolumeNormalization::Replaygain;
        });
        let mut p = EqProcessor::new(shared.clone(), 44100, 2, 1.0);
        p.set_rg_context(Some(-3.0), Some(0.8), None, None,
            crate::models::ReplayGainMode::Track,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Track");

        // Album 模式、有專輯標籤（無曲目標籤）
        shared.update(|e| e.rg_mode = crate::models::ReplayGainMode::Album);
        p.set_rg_context(None, None, Some(-5.0), Some(0.6),
            crate::models::ReplayGainMode::Album,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Album");

        // Album 模式、無專輯標籤但有曲目標籤 → Track fallback
        p.set_rg_context(Some(-2.0), Some(0.9), None, None,
            crate::models::ReplayGainMode::Album,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Track_Fallback");

        // 無標籤 → RG_None
        p.set_rg_context(None, None, None, None,
            crate::models::ReplayGainMode::Track,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(!p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_None");

        // RG Off 模式
        shared.update(|e| e.rg_mode = crate::models::ReplayGainMode::Off);
        p.set_rg_context(Some(-3.0), Some(0.8), None, None,
            crate::models::ReplayGainMode::Off,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(!p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Off");
    }

    /// 啟用中的 EQ 前級必須改變 gain_target，但不得污染 RG 發布欄位
    /// （current_rg_effective_gain_db 只反映 RG 本身的 dB，不含 EQ 前級）。
    #[test]
    fn eq_preamp_changes_target_but_not_rg_effective_gain() {
        let shared = std::sync::Arc::new(EqShared::new());
        shared.update(|e| {
            e.enabled = true;
            e.rg_preamp_has = 0.0;
            e.rg_mode = crate::models::ReplayGainMode::Track;
            e.volume_norm_mode = crate::models::VolumeNormalization::Replaygain;
        });
        let mut p = EqProcessor::new(shared.clone(), 44100, 2, 1.0);
        p.set_rg_context(Some(-3.0), Some(0.8), None, None,
            crate::models::ReplayGainMode::Track,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        let target_before = p.gain_target();
        let eff_before = p.current_rg_effective_gain_db();
        assert!(p.has_rg());
        assert_eq!(eff_before, Some(-3.0));

        // 非零 EQ 前級（EQ 維持啟用）
        shared.update(|e| e.preamp_db = -6.0);
        p.refresh_published();

        let pre = db_to_linear(-6.0);
        assert!(
            (p.gain_target() - target_before * pre).abs() < 1e-6,
            "gain_target 應乘上 EQ 前級，before={target_before} after={}",
            p.gain_target()
        );
        // RG 發布欄位不受 EQ 前級影響
        assert_eq!(p.current_rg_effective_gain_db(), eff_before);
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Track");
    }

    /// 暫停式（不 process 任何樣本）refresh_published：在 Replaygain 模式下 set_norm_gain
    /// （對應 apply_eq_rg_gain 改為一律呼叫），shared 切到 Peak 後應使用該軌儲存的
    /// norm_gain，並清除 RG 發布欄位。
    #[test]
    fn refresh_published_after_peak_switch_uses_stored_norm_gain() {
        let shared = std::sync::Arc::new(EqShared::new());
        shared.update(|e| {
            e.rg_mode = crate::models::ReplayGainMode::Track;
            e.volume_norm_mode = crate::models::VolumeNormalization::Replaygain;
        });
        let mut p = EqProcessor::new(shared.clone(), 44100, 2, 1.0);
        p.set_rg_context(Some(-3.0), Some(0.8), None, None,
            crate::models::ReplayGainMode::Track,
            crate::models::VolumeNormalization::Replaygain,
            false);
        p.refresh_published();
        assert!(p.has_rg());
        assert_eq!(p.current_rg_source(), "RG_Track");

        // 模擬新的 apply_eq_rg_gain：Replaygain 模式下也一律更新當前軌 norm_gain
        let stored_norm_gain = 0.85f32;
        p.set_norm_gain(stored_norm_gain);

        // 暫停中：不 process 樣本，只改 shared 模式並強制刷新發布狀態
        shared.update(|e| e.volume_norm_mode = crate::models::VolumeNormalization::Peak);
        p.refresh_published();

        // Peak 分支：gain_target = norm_gain × EQ 前級（前級 0 dB → 等於 norm_gain），
        // 且必須使用剛儲存的當前軌值，而非建構時的 1.0
        assert!(
            (p.gain_target() - stored_norm_gain).abs() < 1e-6,
            "gain_target 應使用儲存的 norm_gain {stored_norm_gain}，實際 {}",
            p.gain_target()
        );
        assert!(!p.has_rg());
        assert_eq!(p.current_rg_source(), "Peak");
        assert_eq!(p.current_rg_effective_gain_db(), None);
        assert_eq!(p.current_rg_preamp_db(), 0.0);
        assert_eq!(p.volume_norm_mode(), crate::models::VolumeNormalization::Peak);
    }

    /// compute_gain_decision：重playgain Track 模式，有標籤
    #[test]
    fn compute_gain_decision_track_with_tag() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Track,
            6.0,           // rg_preamp_has
            -6.0,          // rg_preamp_none
            -3.0,          // preamp_db
            true,          // enabled
            1.0,           // norm_gain
            Some(-3.0),    // rg_track_gain_db
            Some(0.8),     // rg_track_peak
            None,          // rg_album_gain_db
            None,          // rg_album_peak
            true,          // has_rg_track
            false,         // has_rg_album
            false,         // is_album_playback_context
        );
        assert!(decision.gain_target.is_finite());
        assert!(decision.has_rg);
        assert_eq!(decision.rg_source, "RG_Track");
    }

    /// compute_gain_decision：重playgain Album 模式，有專輯標籤
    #[test]
    fn compute_gain_decision_album_with_tag() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Album,
            0.0,           // rg_preamp_has
            -6.0,          // rg_preamp_none
            -5.0,          // preamp_db
            true,          // enabled
            1.0,           // norm_gain
            None,          // rg_track_gain_db
            None,          // rg_track_peak
            Some(-5.0),    // rg_album_gain_db
            Some(0.6),     // rg_album_peak
            false,         // has_rg_track
            true,          // has_rg_album
            false,         // is_album_playback_context
        );
        assert!(decision.gain_target.is_finite());
        assert!(decision.has_rg);
        assert_eq!(decision.rg_source, "RG_Album");
    }

    /// compute_gain_decision：重playgain Auto 模式，專輯上下文
    #[test]
    fn compute_gain_decision_auto_album_context() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Auto,
            0.0,           // rg_preamp_has
            -6.0,          // rg_preamp_none
            -3.0,          // preamp_db
            true,          // enabled
            1.0,           // norm_gain
            None,          // rg_track_gain_db
            None,          // rg_track_peak
            Some(-5.0),    // rg_album_gain_db
            Some(0.6),     // rg_album_peak
            false,         // has_rg_track
            true,          // has_rg_album
            true,          // is_album_playback_context
        );
        assert!(decision.gain_target.is_finite());
        assert!(decision.has_rg);
        assert_eq!(decision.rg_source, "RG_Album");
    }

    /// compute_gain_decision：重playgain Auto 模式，曲目上下文
    #[test]
    fn compute_gain_decision_auto_track_context() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Auto,
            0.0,           // rg_preamp_has
            -6.0,          // rg_preamp_none
            -3.0,          // preamp_db
            true,          // enabled
            1.0,           // norm_gain
            None,          // rg_track_gain_db
            None,          // rg_track_peak
            Some(-5.0),    // rg_album_gain_db
            Some(0.6),     // rg_album_peak
            true,          // has_rg_track
            true,          // has_rg_album
            false,         // is_album_playback_context
        );
        assert!(decision.gain_target.is_finite());
        assert!(decision.has_rg);
        assert_eq!(decision.rg_source, "RG_Track");
    }

    /// compute_gain_decision：Peak 正規化模式
    #[test]
    fn compute_gain_decision_peak_mode() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Peak,
            crate::models::ReplayGainMode::Off,
            0.0,
            -6.0,
            0.0,
            true,
            1.0,
            None,
            None,
            None,
            None,
            false,
            false,
            false,
        );
        assert!(decision.gain_target.is_finite());
        assert!(!decision.has_rg);
        assert_eq!(decision.rg_source, "Peak");
    }

    /// compute_gain_decision：Off 正規化模式
    #[test]
    fn compute_gain_decision_off_mode() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Off,
            crate::models::ReplayGainMode::Off,
            0.0,
            -6.0,
            0.0,
            true,
            1.0,
            None,
            None,
            None,
            None,
            false,
            false,
            false,
        );
        assert!(decision.gain_target.is_finite());
        assert!(!decision.has_rg);
        assert_eq!(decision.rg_source, "Off");
    }

    /// compute_gain_decision：無 ReplayGain（RG Off）
    #[test]
    fn compute_gain_decision_rg_off() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Off,
            0.0,
            -6.0,
            0.0,
            true,
            1.0,
            None,
            None,
            None,
            None,
            false,
            false,
            false,
        );
        assert!(decision.gain_target.is_finite());
        assert!(!decision.has_rg);
        assert_eq!(decision.rg_source, "RG_Off");
    }

    /// compute_gain_decision：RG_None（無標籤，只套用 rg_preamp_none）
    #[test]
    fn compute_gain_decision_rg_none() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Track,
            0.0,
            -6.0,          // rg_preamp_none = -6.0 dB
            0.0,           // preamp_db
            true,          // enabled
            1.0,           // norm_gain
            None,          // rg_track_gain_db
            None,          // rg_track_peak
            None,          // rg_album_gain_db
            None,          // rg_album_peak
            false,         // has_rg_track
            false,         // has_rg_album
            false,         // is_album_playback_context
        );
        assert!(decision.gain_target.is_finite());
        assert!(!decision.has_rg);
        assert_eq!(decision.rg_source, "RG_None");
        // 應該只套用 rg_preamp_none (-6 dB)，沒有 RG 來源
        let expected_gain = db_to_linear(-6.0);
        assert!((decision.gain_target - expected_gain).abs() < 1e-4, "RG_None gain 應約等於 -6 dB linear，實際 {}", decision.gain_target);
    }

    /// compute_gain_decision：極端輸入 f32::MAX 應仍回傳有限值
    #[test]
    fn compute_gain_decision_extreme_input_max() {
        let decision = compute_gain_decision(
            crate::models::VolumeNormalization::Replaygain,
            crate::models::ReplayGainMode::Track,
            0.0,
            -6.0,
            0.0,           // preamp_db = 0 dB
            true,          // enabled
            f32::MAX,      // norm_gain = f32::MAX
            None,
            None,
            None,
            None,
            false,
            false,
            false,
        );
        // f32::MAX 應該被濾波處理後產生有限值（雖然可能不等於 1.0）
        assert!(decision.gain_target.is_finite(), "極端輸入 f32::MAX 應產生有限 gain_target");
        // gain_target 應該大於 0
        assert!(decision.gain_target > 0.0, "gain_target 應大於 0");
    }

    /// compute_gain_decision：驗證各模式 gain_target 皆為有限值
    #[test]
    fn compute_gain_decision_all_modes_finite() {
        // Peak
        let d = compute_gain_decision(crate::models::VolumeNormalization::Peak, crate::models::ReplayGainMode::Off, 0.0, -6.0, 0.0, true, 1.0, None, None, None, None, false, false, false);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);

        // Off
        let d = compute_gain_decision(crate::models::VolumeNormalization::Off, crate::models::ReplayGainMode::Off, 0.0, -6.0, 0.0, true, 1.0, None, None, None, None, false, false, false);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);

        // Replaygain Track
        let d = compute_gain_decision(crate::models::VolumeNormalization::Replaygain, crate::models::ReplayGainMode::Track, 0.0, -6.0, -3.0, true, 1.0, Some(-3.0), Some(0.8), None, None, true, false, false);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);

        // Replaygain Album
        let d = compute_gain_decision(crate::models::VolumeNormalization::Replaygain, crate::models::ReplayGainMode::Album, 0.0, -6.0, -5.0, true, 1.0, None, None, Some(-5.0), Some(0.6), false, true, false);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);

        // Replaygain Auto (album context)
        let d = compute_gain_decision(crate::models::VolumeNormalization::Replaygain, crate::models::ReplayGainMode::Auto, 0.0, -6.0, -3.0, true, 1.0, None, None, Some(-5.0), Some(0.6), false, true, true);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);

        // Replaygain Auto (track context)
        let d = compute_gain_decision(crate::models::VolumeNormalization::Replaygain, crate::models::ReplayGainMode::Auto, 0.0, -6.0, -3.0, true, 1.0, None, None, Some(-5.0), Some(0.6), true, true, false);
        assert!(d.gain_target.is_finite() && d.gain_target > 0.0);
    }
}
