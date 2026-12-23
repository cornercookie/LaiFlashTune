//! 頻譜視覺化（P3-5）。
//!
//! - 取樣點：送進輸出裝置前的最後一個立體聲幀（等化器、音效、限幅、交叉淡化之後，音量之前），
//!   本機檔案與電台都經過這裡。規劃寫的是 `DspSource`，但本機檔案的主要播放路徑不經過它，所以改在這裡取。
//! - 只在開啟時寫入；寫入是無鎖的：固定大小的環形緩衝（每格一個 AtomicU32 存 f32），音訊執行緒不配置記憶體、不上鎖。
//!   讀的人可能讀到寫到一半的那幾格，視覺化不在意。
//! - FFT：自己寫的 2048 點基 2 FFT（不加新套件），Hann 窗，合併成 32 或 64 個對數頻帶（30 Hz 到 16 kHz 或奈奎斯特頻率）。
//! - 沒有新樣本（暫停、停止）時回傳全零，前端看到全零就停止重畫。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

pub const N: usize = 2048;
const RING: usize = 4096;

struct Ring {
    data: Vec<AtomicU32>,
    written: AtomicUsize,
    rate: AtomicU32,
}

fn ring() -> &'static Ring {
    static R: OnceLock<Ring> = OnceLock::new();
    R.get_or_init(|| Ring { data: (0..RING).map(|_| AtomicU32::new(0)).collect(), written: AtomicUsize::new(0), rate: AtomicU32::new(44100) })
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_READ: AtomicUsize = AtomicUsize::new(usize::MAX);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
    let _ = ring();
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 音訊執行緒每一幀呼叫。關閉時只讀一個原子變數就回來。
#[inline]
pub fn push(frame: [f32; 2], rate: u32) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let r = ring();
    let w = r.written.load(Ordering::Relaxed);
    let mono = 0.5 * (frame[0] + frame[1]);
    r.data[w % RING].store(if mono.is_finite() { mono } else { 0.0 }.to_bits(), Ordering::Relaxed);
    r.written.store(w.wrapping_add(1), Ordering::Release);
    if r.rate.load(Ordering::Relaxed) != rate {
        r.rate.store(rate, Ordering::Relaxed);
    }
}

/// 最近的 N 個樣本與取樣率；從上一次讀到現在沒有新樣本就回 None。
fn latest() -> Option<(Vec<f32>, u32)> {
    let r = ring();
    let w = r.written.load(Ordering::Acquire);
    let last = LAST_READ.swap(w, Ordering::AcqRel);
    if w == last || w < N {
        return None;
    }
    let start = w - N;
    Some(((start..w).map(|i| f32::from_bits(r.data[i % RING].load(Ordering::Relaxed))).collect(), r.rate.load(Ordering::Relaxed)))
}

/// 基 2、原地、迭代的 FFT。`re`、`im` 長度要是 2 的次方。
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 { j ^= bit; bit >>= 1; }
        j |= bit;
        if i < j { re.swap(i, j); im.swap(i, j); }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr; im[b] = im[a] - ti;
                re[a] += tr; im[a] += ti;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
        }
        len <<= 1;
    }
}

/// 頻帶的邊界（Hz），對數平均分配。
pub fn band_edges(bands: usize, rate: u32) -> Vec<f64> {
    let lo = 30.0f64;
    let hi = (rate as f64 / 2.0).min(16_000.0).max(lo * 2.0);
    (0..=bands).map(|i| lo * (hi / lo).powf(i as f64 / bands as f64)).collect()
}

/// 算出每個頻帶的大小，0（≤ −80 dBFS）到 1（0 dBFS）。正弦波滿刻度約是 1。
pub fn analyze(samples: &[f32], rate: u32, bands: usize) -> Vec<f32> {
    let n = samples.len();
    let mut re: Vec<f64> = samples.iter().enumerate()
        .map(|(i, s)| *s as f64 * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos()))
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    // Hann 窗的同調增益 0.5；單邊頻譜乘 2 → 滿刻度正弦波的大小約 1
    let mag: Vec<f64> = (0..n / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt() * 2.0 / (n as f64 * 0.5)).collect();
    let edges = band_edges(bands, rate);
    let bin_hz = rate as f64 / n as f64;
    (0..bands).map(|b| {
        let (lo, hi) = (edges[b], edges[b + 1]);
        // 每個 FFT 格只算進中心頻率所在的那一個頻帶；低頻的窄頻帶裡沒有格，就用最近的那一格
        let k0 = ((lo / bin_hz).ceil() as usize).clamp(1, n / 2 - 1);
        let k1 = ((hi / bin_hz).ceil() as usize).clamp(1, n / 2);
        let peak = if k1 > k0 {
            mag[k0..k1].iter().cloned().fold(0.0, f64::max)
        } else {
            mag[(((lo * hi).sqrt() / bin_hz).round() as usize).clamp(1, n / 2 - 1)]
        };
        let db = 20.0 * peak.max(1e-9).log10();
        ((db + 80.0) / 80.0).clamp(0.0, 1.0) as f32
    }).collect()
}

/// 給前端：開啟中而且有新樣本才計算，否則全零。
pub fn snapshot(bands: usize) -> Vec<f32> {
    let bands = if bands >= 64 { 64 } else { 32 };
    if !enabled() {
        return vec![0.0; bands];
    }
    match latest() {
        Some((s, rate)) => analyze(&s, rate.max(8000), bands),
        None => vec![0.0; bands],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(f: f64, rate: u32, amp: f32) -> Vec<f32> {
        (0..N).map(|i| amp * (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin() as f32).collect()
    }

    #[test]
    fn fft_matches_dft_on_small_input() {
        let x = [1.0, 2.0, 0.5, -1.0, 0.0, 3.0, -2.0, 1.5];
        let (mut re, mut im) = (x.to_vec(), vec![0.0; 8]);
        fft(&mut re, &mut im);
        for k in 0..8 {
            let (mut r, mut i) = (0.0, 0.0);
            for (t, v) in x.iter().enumerate() {
                let a = -2.0 * std::f64::consts::PI * (k * t) as f64 / 8.0;
                r += v * a.cos(); i += v * a.sin();
            }
            assert!((re[k] - r).abs() < 1e-9 && (im[k] - i).abs() < 1e-9, "k={k}");
        }
    }

    #[test]
    fn one_khz_peaks_in_the_band_that_contains_1k() {
        for (rate, bands) in [(44100u32, 32usize), (48000, 64)] {
            let levels = analyze(&sine(1000.0, rate, 0.5), rate, bands);
            let edges = band_edges(bands, rate);
            let want = (0..bands).find(|b| edges[*b] <= 1000.0 && 1000.0 < edges[b + 1]).unwrap();
            let got = levels.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap().0;
            assert_eq!(got, want, "{rate} Hz／{bands} 帶：{levels:?}");
            // −6 dBFS 的正弦波：大小約 (80−6)/80
            assert!((levels[want] - 74.0 / 80.0).abs() < 0.03, "{}", levels[want]);
            // 離 1k 很遠的頻帶要低很多
            assert!(levels[0] < levels[want] - 0.3 && levels[bands - 1] < levels[want] - 0.3, "{levels:?}");
        }
    }

    #[test]
    fn ring_zero_when_disabled_or_no_new_samples() {
        set_enabled(false);
        push([1.0, 1.0], 44100);
        assert!(snapshot(32).iter().all(|v| *v == 0.0));
        set_enabled(true);
        for s in sine(1000.0, 44100, 0.5) { push([s, s], 44100); }
        let a = snapshot(32);
        assert!(a.iter().any(|v| *v > 0.5), "有聲音");
        assert!(snapshot(32).iter().all(|v| *v == 0.0), "沒有新樣本（暫停）就歸零");
        assert_eq!(snapshot(64).len(), 64);
        set_enabled(false);
    }
}
