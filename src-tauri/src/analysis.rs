//! 音訊分析（P3-1 C）：把一首歌解成單聲道樣本，給 BPM 偵測（之後的 ReplayGain 計算也用這裡的解碼）。
//!
//! 解碼走跟播放一樣的順序：先 symphonia（含 SE7 的封包上限預檢），不行再用本機 ffmpeg。
//! 只讀前 `max_ms`，避免長檔把記憶體吃滿。

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::io::Read;
use std::path::Path;

use rodio::Source;

/// 單聲道樣本與取樣率。
pub struct Mono {
    pub samples: Vec<f32>,
    pub rate: u32,
}

/// 解碼 `[start_ms, start_ms + max_ms)`，混成單聲道。
pub fn decode_mono(path: &str, start_ms: i64, max_ms: i64) -> Result<Mono, String> {
    match decode_symphonia(path, start_ms, max_ms) {
        Ok(m) if !m.samples.is_empty() => Ok(m),
        sym => decode_ffmpeg(path, start_ms, max_ms).map_err(|ff| {
            let s = sym.err().unwrap_or_else(|| "沒有解出樣本".into());
            format!("解碼失敗（symphonia：{s}；ffmpeg：{ff}）")
        }),
    }
}

fn decode_symphonia(path: &str, start_ms: i64, max_ms: i64) -> Result<Mono, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("開檔失敗：{e}"))?;
    crate::audio_decode::precheck_packet_budget(&mut file)?;
    let mut stream = crate::audio_decode::SymStream::open(&mut file, Path::new(path), start_ms.max(0))?;
    let rate = stream.sample_rate();
    let ch = stream.channels().max(1) as usize;
    if rate == 0 {
        return Err("取樣率是 0".into());
    }
    let limit = (rate as i64 * max_ms / 1000).max(0) as usize;
    let mut samples = Vec::with_capacity(limit.min(rate as usize * 600));
    let mut acc = 0.0f32;
    let mut n = 0usize;
    for s in stream.by_ref() {
        acc += s;
        n += 1;
        if n == ch {
            samples.push(acc / ch as f32);
            acc = 0.0;
            n = 0;
            if samples.len() >= limit {
                break;
            }
        }
    }
    Ok(Mono { samples, rate })
}

/// ffmpeg 直接輸出 22050 Hz 單聲道 f32。只允許 file／pipe 協議（SE11）。
fn decode_ffmpeg(path: &str, start_ms: i64, max_ms: i64) -> Result<Mono, String> {
    const RATE: u32 = 22050;
    let ffmpeg = crate::tools::locate("ffmpeg.exe").map(|(p, _, _)| p).ok_or("找不到 ffmpeg")?;
    let mut cmd = std::process::Command::new(&ffmpeg);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file,pipe"]);
    if start_ms > 0 {
        cmd.arg("-ss").arg(format!("{:.3}", start_ms as f64 / 1000.0));
    }
    cmd.arg("-i").arg(path);
    cmd.arg("-t").arg(format!("{:.3}", max_ms as f64 / 1000.0));
    cmd.args(["-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "f32le", "pipe:1"]);
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).stdin(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("ffmpeg 開不起來：{e}"))?;
    let mut bytes = Vec::new();
    let cap = (RATE as u64 * 4 * (max_ms.max(0) as u64 / 1000 + 1)) as u64;
    child.stdout.take().ok_or("沒有輸出")?.take(cap).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let _ = child.kill();
    let _ = child.wait();
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if samples.is_empty() {
        return Err("ffmpeg 沒有輸出樣本".into());
    }
    Ok(Mono { samples, rate: RATE })
}

pub const BPM_MIN: f64 = 60.0;
pub const BPM_MAX: f64 = 200.0;
/// 包絡的取樣率（每秒幾格）。200 格＝每格 5 ms。
const ENV_RATE: f64 = 200.0;

/// 起音強度包絡：先做一階差分（強調瞬變），約每 5 ms 一格算對數能量，取正的增量，再做三點平滑。
/// 回傳包絡與它實際的格率（取樣率除以整數的格長，不一定剛好 200）。
pub fn onset_envelope(m: &Mono) -> (Vec<f32>, f64) {
    let hop = ((m.rate as f64) / ENV_RATE).round().max(1.0) as usize;
    let mut env = Vec::with_capacity(m.samples.len() / hop + 1);
    let mut prev_sample = 0.0f32;
    let mut prev_energy = 0.0f32;
    for chunk in m.samples.chunks(hop) {
        let mut e = 0.0f32;
        for &s in chunk {
            let d = s - prev_sample;
            prev_sample = s;
            e += d * d;
        }
        let le = (1e-10 + e / chunk.len() as f32).ln();
        let flux = (le - prev_energy).max(0.0);
        prev_energy = le;
        env.push(flux);
    }
    if let Some(first) = env.first_mut() {
        *first = 0.0;
    }
    // 三點平滑，讓高峰不會因為拍點落在格子中間而變窄
    let smooth: Vec<f32> = (0..env.len())
        .map(|i| {
            let a = if i > 0 { env[i - 1] } else { env[i] };
            let c = if i + 1 < env.len() { env[i + 1] } else { env[i] };
            0.25 * a + 0.5 * env[i] + 0.25 * c
        })
        .collect();
    let mut env = smooth;
    // 去掉平均值，讓自相關只看起伏
    let mean = env.iter().sum::<f32>() / env.len().max(1) as f32;
    for v in &mut env {
        *v -= mean;
    }
    (env, m.rate as f64 / hop as f64)
}

fn autocorr_at(env: &[f32], lag: f64) -> f64 {
    // 小數延遲用線性內插
    let i = lag.floor() as usize;
    let frac = lag - i as f64;
    if i + 1 >= env.len() {
        return 0.0;
    }
    let n = env.len() - i - 1;
    let mut sum = 0.0f64;
    for t in 0..n {
        let delayed = env[t + i] as f64 * (1.0 - frac) + env[t + i + 1] as f64 * frac;
        sum += env[t] as f64 * delayed;
    }
    sum / n as f64
}

/// 偵測 BPM（60–200）。用 0.1 BPM 的格子算包絡的正規化自相關 r(拍長)，找出所有局部高峰；
/// 跟最高峰差不到 25% 的高峰裡取最快的那個（120 跟 60 的拍長都對得上時取 120，174 跟 87 取 174）。
/// 最高峰的 r 不到 0.3 就當作沒有節奏，回 None。太短（不到 8 秒）也回 None。
pub fn detect_bpm(m: &Mono) -> Option<f64> {
    if m.rate == 0 || m.samples.len() < m.rate as usize * 8 {
        return None;
    }
    let (env, env_rate) = onset_envelope(m);
    let r0 = autocorr_at(&env, 0.0);
    // 起音強度的起伏太小（例如持續的長音）就不算有節奏
    if r0.sqrt() < 0.05 {
        return None;
    }
    let steps = ((BPM_MAX - BPM_MIN) * 10.0) as usize;
    let bpms: Vec<f64> = (0..=steps).map(|k| BPM_MIN + k as f64 / 10.0).collect();
    let r: Vec<f64> = bpms.iter().map(|bpm| autocorr_at(&env, 60.0 * env_rate / bpm) / r0).collect();
    let max = r.iter().cloned().fold(f64::MIN, f64::max);
    if max < 0.3 {
        return None;
    }
    let mut pick: Option<f64> = None;
    for i in 0..r.len() {
        let left = if i == 0 { f64::MIN } else { r[i - 1] };
        let right = if i + 1 == r.len() { f64::MIN } else { r[i + 1] };
        if r[i] >= left && r[i] >= right && r[i] >= 0.75 * max {
            pick = Some(bpms[i]); // bpms 由慢到快，最後留下的是最快的
        }
    }
    pick
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 產生節拍音軌：每拍一個 30 ms 的衰減噪音脈衝，加上一點背景噪音與正弦波。
    fn click_track(bpm: f64, secs: f64, rate: u32, seed: u64) -> Mono {
        let n = (secs * rate as f64) as usize;
        let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut noise = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x as f64 / u64::MAX as f64) as f32 * 2.0 - 1.0 };
        let mut samples = vec![0.0f32; n];
        let period = 60.0 / bpm * rate as f64;
        let click_len = (0.03 * rate as f64) as usize;
        let mut beat = 0.0;
        while (beat as usize) < n {
            let start = beat as usize;
            for i in 0..click_len.min(n - start) {
                let decay = (-(i as f32) / (click_len as f32 / 5.0)).exp();
                samples[start + i] += 0.8 * decay * noise();
            }
            beat += period;
        }
        for (i, s) in samples.iter_mut().enumerate() {
            *s += 0.02 * noise() + 0.1 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / rate as f32).sin();
        }
        Mono { samples, rate }
    }

    #[test]
    fn bpm_within_one_on_generated_click_tracks() {
        // 準確度測試的樣本與誤差：60–200 之間 8 個速度、兩種取樣率，誤差都要在 ±1 BPM 內。
        let mut report = Vec::new();
        for (i, bpm) in [62.0, 75.0, 90.0, 100.0, 120.0, 128.0, 150.0, 174.0].iter().enumerate() {
            for rate in [22050u32, 44100] {
                let got = detect_bpm(&click_track(*bpm, 30.0, rate, i as u64 + 1)).unwrap_or(0.0);
                report.push(format!("{bpm}@{rate}→{got:.1}"));
                assert!((got - bpm).abs() <= 1.0, "{bpm} BPM @ {rate} Hz 偵測成 {got}；全部：{report:?}");
            }
        }
    }

    #[test]
    fn bpm_none_for_steady_tone_and_short_audio() {
        let rate = 22050;
        let tone: Vec<f32> = (0..rate * 20).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        assert_eq!(detect_bpm(&Mono { samples: tone, rate: rate as u32 }), None);
        assert_eq!(detect_bpm(&click_track(120.0, 4.0, 22050, 9)), None, "太短");
    }

    #[test]
    fn decode_mono_reads_fixture() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_44100_stereo.flac");
        let m = decode_mono(&p.to_string_lossy(), 0, 60_000).unwrap();
        assert_eq!(m.rate, 44100);
        assert!(!m.samples.is_empty());
        assert!(m.samples.iter().all(|s| s.is_finite()));
    }
}
