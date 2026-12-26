//! P3-6 MIDI 播放：用 rustysynth（MIT）把 .mid 依使用者選的 SoundFont（.sf2）合成成 WAV，
//! 再交給既有的 symphonia 播放路徑。
//!
//! 為什麼先合成成檔案：播放管線（預載、交叉淡化、seek、ReplayGain、頻譜）都以「開一個音訊檔」為單位，
//! 預先合成能讓 MIDI 沿用同一條路，不用再多一個解碼後端。代價是第一次播放要等合成（通常幾秒），
//! 合成結果放在 data/midi-cache/，之後再播就直接用。
//!
//! 音色檔不隨程式附帶：GM 音色檔多半很大，授權也各不相同，由使用者自行選擇。

use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rustysynth::{MidiFile, MidiFileSequencer, SoundFont, Synthesizer, SynthesizerSettings};

/// 設定鍵：使用者選的音色檔完整路徑。
pub const SOUNDFONT_KEY: &str = "midi_soundfont";
/// 合成取樣率。
pub const SAMPLE_RATE: u32 = 44_100;
/// MIDI 檔上限（正常的 MIDI 檔都在幾百 KB 內）。
pub const MAX_MIDI_BYTES: u64 = 8 * 1024 * 1024;
/// 音色檔上限：整個會讀進記憶體。
pub const MAX_SOUNDFONT_BYTES: u64 = 1024 * 1024 * 1024;
/// 單首最長 30 分鐘，避免異常檔案合成出巨大的 WAV。
pub const MAX_SECONDS: f64 = 30.0 * 60.0;
/// 音符放開後的殘響，最多再多算 3 秒，之後把尾端靜音裁掉。
const TAIL_SECONDS: f64 = 3.0;
/// 快取最多留幾首，超過就刪最舊的。
const CACHE_KEEP: usize = 64;

pub fn is_midi_ext(ext: &str) -> bool {
    matches!(ext, "mid" | "midi")
}

fn is_midi_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).is_some_and(|e| is_midi_ext(&e))
}

fn read_limited(path: &Path, max: u64, what: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("讀不到{what}：{e}"))?;
    if meta.len() > max {
        return Err(format!("{what}太大（上限 {} MB）", max / 1024 / 1024));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)
        .map_err(|e| format!("開不了{what}：{e}"))?
        .take(max + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("讀不了{what}：{e}"))?;
    if buf.len() as u64 > max {
        return Err(format!("{what}太大（上限 {} MB）", max / 1024 / 1024));
    }
    Ok(buf)
}

/// 解析 MIDI，回傳長度（毫秒）。掃描入庫用，不需要音色檔。
pub fn probe_duration_ms(path: &Path) -> Result<i64, String> {
    let bytes = read_limited(path, MAX_MIDI_BYTES, " MIDI 檔")?;
    let (_midi, len) = parse_midi(&bytes)?;
    if !len.is_finite() || len <= 0.0 {
        return Err("MIDI 檔沒有內容".into());
    }
    if len > MAX_SECONDS {
        return Err("MIDI 檔超過 30 分鐘，不支援".into());
    }
    Ok((len * 1000.0).round() as i64)
}


// ---------- 解析前的結構檢查 ----------
//
// rustysynth 1.3.8 遇到某些壞檔會 panic（0 個音軌時 get_length 對空陣列 unwrap；MTrk 長度是負數時配置巨大的陣列），
// 也會照檔頭宣告的長度先配置記憶體。交給它之前先自己走一遍區塊：每個宣告的長度都要在檔案剩下的範圍內。
// 另外用 catch_unwind 包住，萬一還有沒想到的情況也只回錯誤。

fn be32(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
fn le32(b: &[u8]) -> u32 { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) }

pub fn check_midi_structure(b: &[u8]) -> Result<(), String> {
    let bad = |why: &str| Err(format!("MIDI 檔格式錯誤：{why}"));
    if b.len() < 14 || &b[0..4] != b"MThd" { return bad("不是 MIDI 檔"); }
    let hlen = be32(&b[4..8]) as usize;
    if hlen < 6 || 8 + hlen > b.len() { return bad("檔頭長度不對"); }
    let ntracks = u16::from_be_bytes([b[10], b[11]]);
    if ntracks == 0 { return bad("沒有音軌"); }
    let mut pos = 8 + hlen;
    let mut found = 0u32;
    while pos + 8 <= b.len() {
        let len = be32(&b[pos + 4..pos + 8]) as usize;
        if len > b.len() - pos - 8 { return bad("區塊長度超出檔案"); }
        if &b[pos..pos + 4] == b"MTrk" { found += 1; }
        pos += 8 + len;
    }
    if found == 0 { return bad("沒有音軌"); }
    if found < ntracks as u32 { return bad("音軌數跟檔頭不符"); }
    Ok(())
}

pub fn check_sf2_structure(b: &[u8]) -> Result<(), String> {
    let bad = |why: &str| Err(format!("音色檔格式錯誤：{why}"));
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"sfbk" { return bad("不是 SoundFont 2 檔"); }
    let riff = le32(&b[4..8]) as usize;
    if riff < 4 || riff > b.len() - 8 { return bad("檔案長度不對"); }
    let end = 8 + riff;
    // 走 sfbk 底下的 LIST，以及每個 LIST 裡的子區塊
    let mut pos = 12;
    while pos + 8 <= end {
        let len = le32(&b[pos + 4..pos + 8]) as usize;
        if len > end - pos - 8 { return bad("區塊長度超出檔案"); }
        if &b[pos..pos + 4] == b"LIST" {
            if len < 4 { return bad("區塊長度不對"); }
            let (mut q, lend) = (pos + 12, pos + 8 + len);
            while q + 8 <= lend {
                let l = le32(&b[q + 4..q + 8]) as usize;
                if l > lend - q - 8 { return bad("區塊長度超出檔案"); }
                q += 8 + l + (l & 1);
            }
        }
        pos += 8 + len + (len & 1);
    }
    Ok(())
}

fn guarded<T>(what: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(format!("{what}格式錯誤（解析時出錯）")))
}

fn parse_midi(b: &[u8]) -> Result<(Arc<MidiFile>, f64), String> {
    check_midi_structure(b)?;
    guarded("MIDI 檔", || {
        let m = MidiFile::new(&mut &b[..]).map_err(|e| format!("MIDI 檔格式錯誤：{e}"))?;
        let len = m.get_length();
        Ok((Arc::new(m), len))
    })
}

fn parse_sf2(b: &[u8]) -> Result<SoundFont, String> {
    check_sf2_structure(b)?;
    guarded("音色檔", || SoundFont::new(&mut &b[..]).map_err(|e| format!("音色檔格式錯誤：{e}")))
}

// ---------- 音色檔 ----------

struct LoadedFont {
    path: PathBuf,
    stamp: (u64, i64),
    font: Arc<SoundFont>,
}

fn configured() -> &'static Mutex<Option<PathBuf>> {
    static CELL: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

fn loaded() -> &'static Mutex<Option<LoadedFont>> {
    static CELL: OnceLock<Mutex<Option<LoadedFont>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

fn file_stamp(path: &Path) -> Result<(u64, i64), String> {
    let m = std::fs::metadata(path).map_err(|e| format!("讀不到音色檔：{e}"))?;
    let mtime = m.modified().ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Ok((m.len(), mtime))
}

/// 檢查音色檔：要是本機磁碟上的 .sf2，而且 rustysynth 讀得懂。
pub fn check_soundfont(path: &Path) -> Result<Arc<SoundFont>, String> {
    if !path.is_absolute() {
        return Err("音色檔要用完整路徑".into());
    }
    let ext_ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("sf2"));
    if !ext_ok {
        return Err("音色檔要是 .sf2".into());
    }
    crate::open_with::validate_local_path(path)?;
    let bytes = read_limited(path, MAX_SOUNDFONT_BYTES, "音色檔")?;
    let font = parse_sf2(&bytes)?;
    if font.get_presets().is_empty() {
        return Err("音色檔裡沒有任何音色".into());
    }
    Ok(Arc::new(font))
}

/// 設定（或清除）使用中的音色檔。只記路徑，第一次播 MIDI 時才讀檔。
pub fn set_soundfont(path: Option<PathBuf>) {
    *configured().lock().unwrap_or_else(|e| e.into_inner()) = path;
    *loaded().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 設定頁選好音色檔時用：已經讀過、檢查過的音色檔直接留著，第一次播放不用再讀一次。
pub fn set_checked_soundfont(path: PathBuf, font: Arc<SoundFont>) {
    let stamp = file_stamp(&path).ok();
    *configured().lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
    *loaded().lock().unwrap_or_else(|e| e.into_inner()) = stamp.map(|stamp| LoadedFont { path, stamp, font });
}

pub fn soundfont_path() -> Option<PathBuf> {
    configured().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn current_font() -> Result<(PathBuf, (u64, i64), Arc<SoundFont>), String> {
    let Some(path) = soundfont_path() else {
        return Err("播 MIDI 要先在「設定」選一個音色檔（.sf2）".into());
    };
    let stamp = file_stamp(&path)?;
    let mut guard = loaded().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = guard.as_ref() {
        if l.path == path && l.stamp == stamp {
            return Ok((path, stamp, l.font.clone()));
        }
    }
    let font = check_soundfont(&path)?;
    *guard = Some(LoadedFont { path: path.clone(), stamp, font: font.clone() });
    Ok((path, stamp, font))
}

// ---------- 合成 ----------

/// 把 MIDI 合成成交錯的雙聲道 f32（測試用的對照；正式路徑用 render_to_wav 邊算邊寫）。
#[cfg(test)]
pub fn render(midi_bytes: &[u8], font: &Arc<SoundFont>, sample_rate: u32) -> Result<Vec<f32>, String> {
    let (midi, len) = parse_midi(midi_bytes)?;
    if !len.is_finite() || len <= 0.0 {
        return Err("MIDI 檔沒有內容".into());
    }
    if len > MAX_SECONDS {
        return Err("MIDI 檔超過 30 分鐘，不支援".into());
    }
    let settings = SynthesizerSettings::new(sample_rate as i32);
    let synth = Synthesizer::new(font, &settings).map_err(|e| format!("合成器建立失敗：{e}"))?;
    let mut seq = MidiFileSequencer::new(synth);
    seq.play(&midi, false);

    let body = (len * sample_rate as f64).ceil() as usize;
    let total = body + (TAIL_SECONDS * sample_rate as f64) as usize;
    let block = 4096usize;
    let mut out = Vec::with_capacity(total * 2);
    let mut left = vec![0f32; block];
    let mut right = vec![0f32; block];
    let mut done = 0usize;
    while done < total {
        let n = block.min(total - done);
        seq.render(&mut left[..n], &mut right[..n]);
        for i in 0..n {
            out.push(left[i]);
            out.push(right[i]);
        }
        done += n;
    }
    // 樂曲本體之後的殘響，從尾端往回裁到聽不到為止（-80 dBFS 左右）。
    let mut end = out.len() / 2;
    while end > body && out[(end - 1) * 2].abs() < 1e-4 && out[(end - 1) * 2 + 1].abs() < 1e-4 {
        end -= 1;
    }
    out.truncate(end * 2);
    Ok(out)
}

pub fn cache_dir() -> PathBuf {
    let dir = crate::db::db_path().parent().map(|p| p.join("midi-cache")).unwrap_or_else(|| PathBuf::from("midi-cache"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 快取檔名：MIDI 路徑、大小、修改時間，加上音色檔的路徑、大小、修改時間，任何一個變了就重新合成。
fn cache_name(midi: &Path, midi_stamp: (u64, i64), font: &Path, font_stamp: (u64, i64)) -> String {
    // FNV-1a 64-bit：只用來當檔名，不需要抗碰撞。
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| for x in b { h ^= *x as u64; h = h.wrapping_mul(0x100_0000_01b3); };
    eat(midi.to_string_lossy().to_lowercase().as_bytes());
    eat(&midi_stamp.0.to_le_bytes());
    eat(&midi_stamp.1.to_le_bytes());
    eat(font.to_string_lossy().to_lowercase().as_bytes());
    eat(&font_stamp.0.to_le_bytes());
    eat(&font_stamp.1.to_le_bytes());
    format!("{h:016x}.wav")
}

/// 快取總大小上限（data/ 在可攜版常在隨身碟上，不要無限長大）。
const CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 只動自己產生的檔名（16 個十六進位字元，見 cache_name），資料夾裡別的檔案不碰。
fn is_cache_file(p: &Path, ext: &str) -> bool {
    p.extension().and_then(|e| e.to_str()) == Some(ext)
        && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn prune_cache(dir: &Path, keep: usize) {
    // 程式中途結束留下的 .tmp（超過一小時沒動）一併清掉
    if let Ok(rd) = std::fs::read_dir(dir) {
        for p in rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_cache_file(p, "tmp")) {
            let old = std::fs::metadata(&p).and_then(|m| m.modified()).ok()
                .and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 3600);
            if old { let _ = std::fs::remove_file(&p); }
        }
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_cache_file(p, "wav"))
        .filter_map(|p| std::fs::metadata(&p).ok().and_then(|m| m.modified().ok().map(|t| (t, m.len(), p))))
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let mut count = files.len();
    // 最久沒用的先刪，直到數量與總大小都在上限內（最新的一首一定留著）
    for (_, size, p) in files.iter() {
        if count <= 1 || (count <= keep && total <= CACHE_MAX_BYTES) { break; }
        if std::fs::remove_file(p).is_ok() {
            total = total.saturating_sub(*size);
            count -= 1;
        }
    }
}

/// 同一首同時只合成一次（預載與正式播放可能同時要）；不同首各自合成，不互相等。
fn render_lock(key: &str) -> Arc<Mutex<()>> {
    static CELL: OnceLock<Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut map = CELL.get_or_init(|| Mutex::new(Default::default())).lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 256 {
        map.retain(|_, v| Arc::strong_count(v) > 1);
    }
    map.entry(key.to_string()).or_default().clone()
}

/// 命中快取時把修改時間改成現在，清理時才是「最久沒用的先刪」。
fn touch(path: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(path) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// 邊合成邊寫 WAV：記憶體只留一個區塊（30 分鐘的歌全部留著會要 600 MB 以上）。
/// 樂曲本體之後的殘響最多 3 秒，遇到聽不到（約 -80 dBFS）的區塊就停。
pub fn render_to_wav(midi_bytes: &[u8], font: &Arc<SoundFont>, sample_rate: u32, out: &Path) -> Result<u64, String> {
    let (midi, len) = parse_midi(midi_bytes)?;
    if !len.is_finite() || len <= 0.0 {
        return Err("MIDI 檔沒有內容".into());
    }
    if len > MAX_SECONDS {
        return Err("MIDI 檔超過 30 分鐘，不支援".into());
    }
    let settings = SynthesizerSettings::new(sample_rate as i32);
    let synth = Synthesizer::new(font, &settings).map_err(|e| format!("合成器建立失敗：{e}"))?;
    let mut seq = MidiFileSequencer::new(synth);
    seq.play(&midi, false);
    let body = (len * sample_rate as f64).ceil() as u64;
    let total = body + (TAIL_SECONDS * sample_rate as f64) as u64;

    let io = |e: std::io::Error| format!("寫不了暫存檔：{e}");
    let mut w = BufWriter::new(std::fs::File::create(out).map_err(io)?);
    w.write_all(&wav_header(0, sample_rate)).map_err(io)?;
    let block = 4096usize;
    let mut left = vec![0f32; block];
    let mut right = vec![0f32; block];
    let mut frames: u64 = 0;
    let mut buf = Vec::with_capacity(block * 4);
    while frames < total {
        let n = block.min((total - frames) as usize);
        seq.render(&mut left[..n], &mut right[..n]);
        // 殘響段：整塊都聽不到就停（樂曲本體一定全部寫出去）
        if frames >= body && left[..n].iter().chain(&right[..n]).all(|v| v.abs() < 1e-4) {
            break;
        }
        buf.clear();
        for i in 0..n {
            for v in [left[i], right[i]] {
                buf.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
            }
        }
        w.write_all(&buf).map_err(io)?;
        frames += n as u64;
    }
    let mut f = w.into_inner().map_err(|e| format!("寫不了暫存檔：{e}"))?;
    use std::io::{Seek, SeekFrom};
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    f.write_all(&wav_header((frames * 4) as u32, sample_rate)).map_err(io)?;
    f.sync_all().map_err(io)?;
    Ok(frames)
}

fn wav_header(data_len: u32, sample_rate: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data_len).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes());
    h.extend_from_slice(&2u16.to_le_bytes());
    h.extend_from_slice(&sample_rate.to_le_bytes());
    h.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    h.extend_from_slice(&4u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_len.to_le_bytes());
    h
}

/// 取得 MIDI 合成好的 WAV 路徑；沒有快取就先合成。
pub fn rendered_in(dir: &Path, midi_path: &Path) -> Result<PathBuf, String> {
    crate::open_with::validate_local_path(midi_path)?;
    let (font_path, font_stamp, font) = current_font()?;
    let midi_stamp = file_stamp(midi_path).map_err(|_| "讀不到 MIDI 檔".to_string())?;
    let target = dir.join(cache_name(midi_path, midi_stamp, &font_path, font_stamp));
    let key = target.to_string_lossy().into_owned();
    let lock = render_lock(&key);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if target.is_file() {
        touch(&target);
        return Ok(target);
    }
    let bytes = read_limited(midi_path, MAX_MIDI_BYTES, " MIDI 檔")?;
    let tmp = target.with_extension("tmp");
    if let Err(e) = render_to_wav(&bytes, &font, SAMPLE_RATE, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("寫不了暫存檔：{e}")
    })?;
    prune_cache(dir, CACHE_KEEP);
    Ok(target)
}

/// 準備播放前先合成（MIDI 才有事），讓合成時間不算進播放準備的 10 秒逾時。合成好就在快取裡，之後開檔直接用。
pub fn prerender(path: &str) -> Result<(), String> {
    playable_source(path).map(|_| ())
}

/// 播放管線開檔前呼叫：MIDI 換成合成好的 WAV，其他檔案原樣回傳。
pub fn playable_source(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    if !is_midi_path(p) {
        return Ok(path.to_string());
    }
    rendered_in(&cache_dir(), p).map(|t| t.to_string_lossy().into_owned())
}

/// 音色檔設定是全域的，動到它的測試要排隊。
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) mod testdata {
    //! 測試用的最小 SoundFont 與 MIDI，直接在程式裡產生，不放二進位檔。

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.extend((body.len() as u32).to_le_bytes());
        v.extend(body);
        if body.len() % 2 == 1 {
            v.push(0);
        }
        v
    }

    fn list(kind: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        let mut body = kind.to_vec();
        for p in parts {
            body.extend(p);
        }
        chunk(b"LIST", &body)
    }

    fn name20(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.resize(20, 0);
        v
    }

    /// 一個音色（bank 0 / program 0），裡面是一段 441 Hz 的循環正弦波，原始音高設成 A4（69）。
    pub fn soundfont() -> Vec<u8> {
        let period = 100usize; // 44100 / 441
        let n = period * 44;
        let mut smpl = Vec::new();
        for i in 0..n {
            let v = ((i as f64 / period as f64) * std::f64::consts::TAU).sin() * 16000.0;
            smpl.extend((v as i16).to_le_bytes());
        }
        smpl.extend(vec![0u8; 46 * 2]);

        let mut phdr = Vec::new();
        for (name, preset, bag) in [("Sine", 0u16, 0u16), ("EOP", 0, 1)] {
            phdr.extend(name20(name));
            phdr.extend(preset.to_le_bytes());
            phdr.extend(0u16.to_le_bytes());
            phdr.extend(bag.to_le_bytes());
            phdr.extend([0u8; 12]);
        }
        let pbag = [0u16, 0, 1, 0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let pmod = vec![0u8; 10];
        let pgen = [41u16, 0, 0, 0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut inst = Vec::new();
        for (name, bag) in [("Sine", 0u16), ("EOI", 1)] {
            inst.extend(name20(name));
            inst.extend(bag.to_le_bytes());
        }
        let ibag = [0u16, 0, 2, 0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let imod = vec![0u8; 10];
        let igen = [54u16, 1, 53, 0, 0, 0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut shdr = Vec::new();
        for (name, end, sr, ty) in [("Sine", n as u32, 44_100u32, 1u16), ("EOS", 0, 0, 0)] {
            shdr.extend(name20(name));
            shdr.extend(0u32.to_le_bytes()); // start
            shdr.extend(end.to_le_bytes()); // end
            shdr.extend(0u32.to_le_bytes()); // loop start
            shdr.extend(end.to_le_bytes()); // loop end
            shdr.extend(sr.to_le_bytes());
            shdr.push(if ty == 0 { 0 } else { 69 });
            shdr.push(0);
            shdr.extend(0u16.to_le_bytes());
            shdr.extend(ty.to_le_bytes());
        }

        let info = list(b"INFO", &[
            chunk(b"ifil", &[2, 0, 1, 0]),
            chunk(b"isng", b"EMU8000\0"),
            chunk(b"INAM", b"Test\0\0"),
        ]);
        let sdta = list(b"sdta", &[chunk(b"smpl", &smpl)]);
        let pdta = list(b"pdta", &[
            chunk(b"phdr", &phdr), chunk(b"pbag", &pbag), chunk(b"pmod", &pmod), chunk(b"pgen", &pgen),
            chunk(b"inst", &inst), chunk(b"ibag", &ibag), chunk(b"imod", &imod), chunk(b"igen", &igen),
            chunk(b"shdr", &shdr),
        ]);
        let mut body = b"sfbk".to_vec();
        body.extend(info);
        body.extend(sdta);
        body.extend(pdta);
        chunk(b"RIFF", &body)
    }

    /// 一個音軌：A4（69）彈 `ticks` 個 tick，預設速度 120 BPM、每拍 480 tick，所以 480 tick = 0.5 秒。
    pub fn midi(ticks: u32) -> Vec<u8> {
        fn vlq(mut v: u32) -> Vec<u8> {
            let mut out = vec![(v & 0x7f) as u8];
            v >>= 7;
            while v > 0 {
                out.insert(0, ((v & 0x7f) as u8) | 0x80);
                v >>= 7;
            }
            out
        }
        let mut trk = vec![0x00, 0x90, 69, 100];
        trk.extend(vlq(ticks));
        trk.extend([0x80, 69, 0]);
        trk.extend([0x00, 0xff, 0x2f, 0x00]);
        let mut v = b"MThd".to_vec();
        v.extend(6u32.to_be_bytes());
        v.extend(0u16.to_be_bytes());
        v.extend(1u16.to_be_bytes());
        v.extend(480u16.to_be_bytes());
        v.extend(b"MTrk");
        v.extend((trk.len() as u32).to_be_bytes());
        v.extend(trk);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> Arc<SoundFont> {
        Arc::new(SoundFont::new(&mut testdata::soundfont().as_slice()).unwrap())
    }

    #[test]
    fn renders_a_note_at_the_right_pitch_and_length() {
        let out = render(&testdata::midi(480), &font(), SAMPLE_RATE).unwrap();
        let frames = out.len() / 2;
        // 樂曲 0.5 秒，加上放開後的殘響（測試音色沒有設 release，很快就靜下來）
        assert!(frames >= 22_050 && frames <= 22_050 + 3 * 44_100, "長度 {frames}");
        // 0.1–0.4 秒之間：有聲音，左聲道的過零次數對應約 440 Hz
        let left: Vec<f32> = out.chunks(2).map(|c| c[0]).collect();
        let seg = &left[4_410..17_640];
        let rms = (seg.iter().map(|s| s * s).sum::<f32>() / seg.len() as f32).sqrt();
        assert!(rms > 0.01, "rms {rms}");
        let crossings = seg.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        let hz = crossings as f64 / 2.0 / (seg.len() as f64 / 44_100.0);
        assert!((hz - 440.0).abs() < 15.0, "頻率 {hz}");
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn streamed_wav_matches_in_memory_render() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("o.wav");
        let frames = render_to_wav(&testdata::midi(480), &font(), SAMPLE_RATE, &out).unwrap();
        let mem = render(&testdata::midi(480), &font(), SAMPLE_RATE).unwrap();
        // 串流版以 4096 為一塊判斷殘響結束，長度最多差一塊
        assert!(frames >= 22_050 && (frames as i64 - (mem.len() / 2) as i64).abs() <= 4096, "{frames} vs {}", mem.len() / 2);
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as u64, frames * 4, "data 長度有補回去");
        assert_eq!(bytes.len() as u64, 44 + frames * 4);
        // 前 0.1 秒的樣本跟記憶體版一樣（16-bit 量化誤差內）
        for i in 0..4410usize {
            let a = i16::from_le_bytes([bytes[44 + i * 4], bytes[45 + i * 4]]) as f32 / 32767.0;
            assert!((a - mem[i * 2].clamp(-1.0, 1.0)).abs() < 1e-3, "樣本 {i}");
        }
    }

    #[test]
    fn malicious_files_are_rejected_without_panicking() {
        // 0 個音軌（rustysynth 1.3.8 會 panic）
        let mut zero = testdata::midi(480);
        zero[10] = 0; zero[11] = 0;
        assert!(check_midi_structure(&zero).is_err());
        assert!(parse_midi(&zero).is_err());
        // MTrk 長度是「負數」（0xFFFFFFF0）
        let mut neg = testdata::midi(480);
        let at = 14 + 4;
        neg[at..at + 4].copy_from_slice(&0xFFFF_FFF0u32.to_be_bytes());
        assert!(parse_midi(&neg).is_err());
        // 音色檔宣告的區塊比檔案大
        let mut sf = testdata::soundfont();
        let smpl = sf.windows(4).position(|w| w == b"smpl").unwrap();
        sf[smpl + 4..smpl + 8].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        assert!(parse_sf2(&sf).is_err());
        assert!(parse_sf2(&testdata::soundfont()).is_ok());
        assert!(check_midi_structure(&testdata::midi(480)).is_ok());
    }

    #[test]
    fn rejects_garbage_and_empty() {
        assert!(render(b"not midi", &font(), SAMPLE_RATE).is_err());
        assert!(SoundFont::new(&mut &b"RIFF\0\0\0\0junk"[..]).is_err());
    }

    #[test]
    fn probe_and_cache_and_wav() {
        let _l = test_lock();
        let dir = tempfile::tempdir().unwrap();
        let mid = dir.path().join("a.mid");
        std::fs::write(&mid, testdata::midi(960)).unwrap();
        assert_eq!(probe_duration_ms(&mid).unwrap(), 1000);
        let bad = dir.path().join("b.mid");
        std::fs::write(&bad, b"MThd").unwrap();
        assert!(probe_duration_ms(&bad).is_err());

        // 沒設音色檔：給看得懂的錯誤
        set_soundfont(None);
        let err = rendered_in(dir.path(), &mid).unwrap_err();
        assert!(err.contains("音色檔"), "{err}");

        let sf = dir.path().join("t.sf2");
        std::fs::write(&sf, testdata::soundfont()).unwrap();
        assert!(check_soundfont(&sf).is_ok());
        assert!(check_soundfont(&dir.path().join("a.mid")).is_err(), "副檔名不對");
        set_soundfont(Some(sf.clone()));
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let wav = rendered_in(&cache, &mid).unwrap();
        let rendered = std::fs::read(&wav).unwrap();
        // 第二次直接用快取（不重新合成）：先在快取檔做記號，再要一次，記號還在
        std::fs::write(&wav, b"CACHED").unwrap();
        let before = std::fs::metadata(&wav).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(rendered_in(&cache, &mid).unwrap(), wav);
        assert_eq!(std::fs::read(&wav).unwrap(), b"CACHED");
        assert!(std::fs::metadata(&wav).unwrap().modified().unwrap() > before, "命中時更新修改時間（清理時最久沒用的先刪）");
        std::fs::write(&wav, &rendered).unwrap();

        // 合成出來的 WAV 用 symphonia 讀得回來
        use symphonia::core::{formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
        let file = std::fs::File::open(&wav).unwrap();
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("wav");
        let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap();
        let params = &probed.format.default_track().unwrap().codec_params;
        assert_eq!(params.sample_rate, Some(SAMPLE_RATE));
        assert_eq!(params.channels.unwrap().count(), 2);
        assert!(params.n_frames.unwrap() >= 44_100);

        // 非 MIDI 原樣回傳
        assert_eq!(playable_source(r"C:\m\a.flac").unwrap(), r"C:\m\a.flac");
        set_soundfont(None);
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("{i:016x}.wav")), b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::write(dir.path().join("使用者的.wav"), b"x").unwrap();
        prune_cache(dir.path(), 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, vec!["0000000000000003.wav".to_string(), "0000000000000004.wav".into(), "使用者的.wav".into()], "只刪自己產生的檔");
    }
}
