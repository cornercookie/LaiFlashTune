//! 批次轉檔（P3-2）：多首一起轉、平行處理、ffmpeg 回報的真實進度、可以取消、失敗逐一列出。
//!
//! - 格式：mp3、m4a（AAC）、ALAC、flac、wav、ogg、opus、WavPack、wma；APE、MPC 等用使用者自己設定的外部編碼器。
//! - 輸出模式：一對一；同一個資料夾合併成一個檔案並產生 CUE；全部合併成一個檔案並產生 CUE。
//! - 檔名用 P3-1 的範本；撞名或已有檔案就列出來、整批不開始，絕不覆蓋（ffmpeg 也加 `-n`）。
//! - 標籤：`-map_metadata 0`，再用 lofty 補寫（CUE 分軌用資料庫的欄位）；封面另外複製（各容器寫法不同）。
//! - 正規化：寫 ReplayGain 標籤（預設），或 loudnorm 線性雙次（第一次量、第二次用量到的值、`linear=true`，最後換回原取樣率；
//!   只在一對一模式）。兩者分開選。
//! - 取消：殺掉正在跑的 ffmpeg，刪掉沒做完的輸出檔。

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::models::{Song, TagEdit};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Format {
    pub key: &'static str,
    pub label: &'static str,
    pub ext: &'static str,
    pub encoder: &'static str,
    pub lossless: bool,
    /// lofty 能不能寫這個格式的標籤與封面
    pub taggable: bool,
}

pub const FORMATS: &[Format] = &[
    Format { key: "mp3", label: "MP3", ext: "mp3", encoder: "libmp3lame", lossless: false, taggable: true },
    Format { key: "m4a", label: "M4A（AAC）", ext: "m4a", encoder: "aac", lossless: false, taggable: true },
    Format { key: "alac", label: "ALAC（.m4a）", ext: "m4a", encoder: "alac", lossless: true, taggable: true },
    Format { key: "flac", label: "FLAC", ext: "flac", encoder: "flac", lossless: true, taggable: true },
    Format { key: "wav", label: "WAV", ext: "wav", encoder: "pcm_s16le", lossless: true, taggable: true },
    Format { key: "ogg", label: "Ogg Vorbis", ext: "ogg", encoder: "libvorbis", lossless: false, taggable: true },
    Format { key: "opus", label: "Opus", ext: "opus", encoder: "libopus", lossless: false, taggable: true },
    Format { key: "wavpack", label: "WavPack", ext: "wv", encoder: "wavpack", lossless: true, taggable: true },
    Format { key: "wma", label: "WMA", ext: "wma", encoder: "wmav2", lossless: false, taggable: false },
];

pub fn format(key: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.key == key)
}

/// 使用者自己設定的外部命令列編碼器（APE 的 mac.exe、MPC 的 mpcenc.exe…）。ffmpeg 先解成 WAV，再交給它。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEncoder {
    pub name: String,
    pub ext: String,
    pub path: String,
    /// 參數範本，要有 %input% 與 %output%，例如 `%input% %output% -c2000`
    pub args: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConvertOptions {
    /// FORMATS 的 key，或 `ext:<外部編碼器名稱>`
    pub format: String,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    /// Vorbis 品質 0–10
    #[serde(default)]
    pub quality: Option<f32>,
    /// FLAC 壓縮等級 0–12
    #[serde(default)]
    pub flac_level: Option<u8>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// 16 或 24（只對 wav、flac、wavpack、alac 有意義）
    #[serde(default)]
    pub bit_depth: Option<u8>,
    /// 1 或 2
    #[serde(default)]
    pub channels: Option<u8>,
    pub output_dir: String,
    /// 做完後要不要關機（後端記住，做完才允許前端呼叫關機；見 power.rs）
    #[serde(default)]
    pub shutdown_after: bool,
    /// 一對一模式的檔名範本（P3-1 的變數），空的＝原檔名
    #[serde(default)]
    pub template: String,
    /// "single"、"perFolder"、"all"
    #[serde(default = "default_mode")]
    pub mode: String,
    /// "none"、"replaygain"、"loudnorm"
    #[serde(default = "default_norm")]
    pub normalize: String,
    #[serde(default = "yes")]
    pub keep_tags: bool,
    #[serde(default = "yes")]
    pub keep_cover: bool,
    #[serde(default)]
    pub workers: Option<usize>,
}

fn default_mode() -> String { "single".into() }
fn default_norm() -> String { "replaygain".into() }
fn yes() -> bool { true }

/// 一個工作：一首轉一首，或好幾首合成一首。
#[derive(Debug, Clone)]
pub struct Job {
    pub inputs: Vec<Input>,
    pub output: PathBuf,
    pub name: String,
    /// 合併模式時寫在旁邊的 .cue 路徑
    pub cue: Option<PathBuf>,
    pub tags: TagEdit,
    pub cover_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub song_id: i64,
    pub path: String,
    pub start_ms: i64,
    /// 0＝到檔尾
    pub len_ms: i64,
    pub duration_ms: i64,
    pub title: String,
    pub performer: String,
    pub rate: u32,
}

fn input_for(song: &Song) -> Input {
    let (path, start, len) = match &song.file_path {
        Some(fp) => {
            let st = song.start_ms.max(0);
            let end = if song.end_ms > st { song.end_ms } else { 0 };
            (fp.clone(), st, if end > 0 { end - st } else { 0 })
        }
        None => (song.path.clone(), 0, 0),
    };
    let duration = if len > 0 { len } else { (song.duration_ms - start).max(0) };
    Input {
        song_id: song.id,
        path,
        start_ms: start,
        len_ms: len,
        duration_ms: duration,
        title: song.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| {
            Path::new(&song.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        }),
        performer: song.artist.clone().unwrap_or_default(),
        rate: song.sample_rate.unwrap_or(0).max(0) as u32,
    }
}

pub fn check_options(o: &ConvertOptions, externals: &[ExternalEncoder]) -> Result<(), String> {
    if let Some(name) = o.format.strip_prefix("ext:") {
        let e = externals.iter().find(|e| e.name == name).ok_or_else(|| format!("找不到外部編碼器「{name}」"))?;
        check_external(e)?;
    } else if format(&o.format).is_none() {
        return Err(format!("不支援的格式：{}", o.format));
    }
    if !matches!(o.mode.as_str(), "single" | "perFolder" | "all") {
        return Err("輸出模式只能是一對一、每個資料夾合併、全部合併".into());
    }
    if !matches!(o.normalize.as_str(), "none" | "replaygain" | "loudnorm") {
        return Err("正規化只能是不做、寫 ReplayGain、loudnorm".into());
    }
    if o.normalize == "loudnorm" && o.mode != "single" {
        return Err("loudnorm 只能用在一對一模式；合併模式請選寫 ReplayGain".into());
    }
    if let Some(b) = o.bitrate_kbps { if !(32..=512).contains(&b) { return Err("位元率要在 32 到 512 kbps 之間".into()); } }
    if let Some(q) = o.quality { if !(0.0..=10.0).contains(&q) { return Err("品質要在 0 到 10 之間".into()); } }
    if let Some(l) = o.flac_level { if l > 12 { return Err("FLAC 壓縮等級要在 0 到 12 之間".into()); } }
    if let Some(r) = o.sample_rate { if !matches!(r, 8000 | 11025 | 16000 | 22050 | 32000 | 44100 | 48000 | 88200 | 96000 | 176400 | 192000) { return Err(format!("不支援的取樣率：{r}")); } }
    if let Some(d) = o.bit_depth { if !matches!(d, 16 | 24) { return Err("位元深度只能是 16 或 24".into()); } }
    if let Some(c) = o.channels { if !matches!(c, 1 | 2) { return Err("聲道只能是單聲道或立體聲".into()); } }
    if !o.template.trim().is_empty() {
        crate::batchtag::check_template(&o.template)?;
    }
    Ok(())
}

pub const EXTERNAL_KEY: &str = "convert_external_encoders";

pub fn load_externals(conn: &rusqlite::Connection) -> Vec<ExternalEncoder> {
    crate::db::get_config_value(conn, EXTERNAL_KEY).ok().flatten()
        .and_then(|v| serde_json::from_str::<Vec<ExternalEncoder>>(&v).ok())
        .unwrap_or_default()
        .into_iter().filter(|e| check_external(e).is_ok()).collect()
}

pub fn save_externals(conn: &rusqlite::Connection, list: &[ExternalEncoder]) -> Result<(), String> {
    if list.len() > 16 { return Err("外部編碼器最多 16 個".into()); }
    let mut names = std::collections::HashSet::new();
    // 程式路徑只能是已經存過的，或這次在檔案對話框親手選的：網頁內容（例如被注入的腳本）不能自己指定要執行什麼
    let saved: std::collections::HashSet<String> = load_externals(conn).into_iter().map(|e| e.path.trim().to_lowercase()).collect();
    let picked = picked().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for e in list {
        check_external(e)?;
        let key = e.path.trim().to_lowercase();
        if !saved.contains(&key) && !picked.contains(&key) {
            return Err(format!("「{}」的程式要用「選擇程式」挑選", e.name));
        }
        if !names.insert(e.name.trim().to_lowercase()) { return Err(format!("名稱重複：{}", e.name)); }
        if e.args.len() > 512 || e.name.len() > 40 { return Err("名稱或參數太長".into()); }
    }
    let v = serde_json::to_string(list).map_err(|e| e.to_string())?;
    crate::db::save_config_kv(conn, EXTERNAL_KEY, &v).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FormatInfo {
    pub key: String,
    pub label: String,
    pub ext: String,
    pub lossless: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConvertInfo {
    pub ffmpeg: bool,
    pub formats: Vec<FormatInfo>,
    pub externals: Vec<ExternalEncoder>,
    pub default_workers: usize,
}

pub fn info(conn: &rusqlite::Connection) -> ConvertInfo {
    ConvertInfo {
        ffmpeg: crate::tools::locate("ffmpeg.exe").is_some(),
        formats: FORMATS.iter().map(|f| FormatInfo { key: f.key.into(), label: f.label.into(), ext: f.ext.into(), lossless: f.lossless }).collect(),
        externals: load_externals(conn),
        default_workers: default_workers(),
    }
}

/// 這次執行期間使用者在檔案對話框親手選過的程式（小寫完整路徑）。
fn picked() -> &'static Mutex<std::collections::HashSet<String>> {
    static CELL: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Default::default()))
}

/// 記下使用者在原生檔案對話框選的程式（只有後端的對話框會呼叫這個）。
pub fn remember_picked(path: &str) {
    picked().lock().unwrap_or_else(|e| e.into_inner()).insert(path.trim().to_lowercase());
}

/// 命令列殼層與直譯器：能拿參數執行任意指令，不能當外部編碼器。
const REFUSED_PROGRAMS: &[&str] = &[
    "cmd.exe", "powershell.exe", "pwsh.exe", "powershell_ise.exe", "wscript.exe", "cscript.exe", "mshta.exe",
    "rundll32.exe", "regsvr32.exe", "conhost.exe", "explorer.exe", "bash.exe", "wsl.exe", "sh.exe", "msiexec.exe",
    "schtasks.exe", "reg.exe", "forfiles.exe", "certutil.exe", "bitsadmin.exe", "wmic.exe",
];

pub fn check_external(e: &ExternalEncoder) -> Result<(), String> {
    if e.name.trim().is_empty() || e.ext.trim().is_empty() || !e.ext.chars().all(|c| c.is_ascii_alphanumeric()) || e.ext.len() > 8 {
        return Err("外部編碼器要有名稱與副檔名（只能英數字）".into());
    }
    let p = Path::new(e.path.trim());
    if !p.is_absolute() || !p.extension().map(|x| x.eq_ignore_ascii_case("exe")).unwrap_or(false) {
        return Err(format!("「{}」的程式路徑要是完整路徑的 .exe", e.name));
    }
    if !e.args.contains("%input%") || !e.args.contains("%output%") {
        return Err(format!("「{}」的參數範本要有 %input% 與 %output%", e.name));
    }
    let file = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if REFUSED_PROGRAMS.contains(&file.as_str()) {
        return Err(format!("「{}」是命令列殼層或直譯器，不能當外部編碼器", e.name));
    }
    // 本機磁碟上的檔案（不是網路分享、不是指到遠端的連結）
    crate::open_with::validate_local_path(p).map_err(|_| format!("「{}」的程式要是本機磁碟上的檔案", e.name))?;
    Ok(())
}

fn out_ext(o: &ConvertOptions, externals: &[ExternalEncoder]) -> String {
    match o.format.strip_prefix("ext:") {
        Some(name) => externals.iter().find(|e| e.name == name).map(|e| e.ext.to_ascii_lowercase()).unwrap_or_else(|| "bin".into()),
        None => format(&o.format).map(|f| f.ext.to_string()).unwrap_or_else(|| "bin".into()),
    }
}

fn folder_of(path: &str) -> String {
    Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 排出工作清單：算好輸出路徑，撞名、已有檔案、輸出資料夾不存在都在這裡擋下。
pub fn plan(songs: &[Song], tags: &[TagEdit], o: &ConvertOptions, externals: &[ExternalEncoder]) -> Result<Vec<Job>, String> {
    check_options(o, externals)?;
    if songs.is_empty() {
        return Err("沒有選到歌".into());
    }
    let dir = PathBuf::from(o.output_dir.trim());
    if o.output_dir.trim().is_empty() || !dir.is_dir() {
        return Err("輸出資料夾不存在".into());
    }
    let ext = out_ext(o, externals);
    let mut jobs = Vec::new();
    match o.mode.as_str() {
        "single" => {
            for (song, tag) in songs.iter().zip(tags) {
                let rel = if o.template.trim().is_empty() {
                    let stem = if song.file_path.is_some() {
                        format!("{:02} - {}", tag.track_number.unwrap_or(0), input_for(song).title)
                    } else {
                        Path::new(&song.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                    };
                    PathBuf::from(crate::batchtag::sanitize_component(&stem))
                } else {
                    crate::batchtag::render_template(&o.template, tag, song)
                };
                let mut out = dir.join(rel);
                let file = format!("{}.{ext}", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                out.set_file_name(file);
                jobs.push(Job {
                    inputs: vec![input_for(song)],
                    name: input_for(song).title,
                    output: out,
                    cue: None,
                    tags: tag.clone(),
                    cover_from: Some(song.file_path.clone().unwrap_or_else(|| song.path.clone())),
                });
            }
        }
        mode => {
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            for (i, song) in songs.iter().enumerate() {
                let key = if mode == "all" { String::new() } else { folder_of(song.file_path.as_deref().unwrap_or(&song.path)).to_lowercase() };
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, v)) => v.push(i),
                    None => groups.push((key, vec![i])),
                }
            }
            for (_, idx) in groups {
                let first = &songs[idx[0]];
                let ft = &tags[idx[0]];
                let folder_name = Path::new(&folder_of(first.file_path.as_deref().unwrap_or(&first.path)))
                    .file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "合併".into());
                let base = if !ft.album.trim().is_empty() { ft.album.trim().to_string() } else if mode == "all" { "合併".into() } else { folder_name };
                let out = dir.join(format!("{}.{ext}", crate::batchtag::sanitize_component(&base)));
                let album_artist = if ft.album_artist.trim().is_empty() { ft.artist.clone() } else { ft.album_artist.clone() };
                let tags = TagEdit {
                    title: base.clone(),
                    artist: album_artist.clone(),
                    album: ft.album.clone(),
                    album_artist,
                    genre: ft.genre.clone(),
                    year: ft.year,
                    ..Default::default()
                };
                jobs.push(Job {
                    inputs: idx.iter().map(|&i| input_for(&songs[i])).collect(),
                    name: base,
                    cue: Some(out.with_extension("cue")),
                    output: out,
                    tags,
                    cover_from: Some(first.file_path.clone().unwrap_or_else(|| first.path.clone())),
                });
            }
        }
    }
    // 不覆蓋：已有檔案、兩個工作寫到同一個檔名
    let mut seen = std::collections::HashSet::new();
    let mut problems = Vec::new();
    for j in &jobs {
        let key = j.output.to_string_lossy().to_lowercase();
        if j.output.exists() {
            problems.push(format!("{} 已經有檔案", j.output.display()));
        } else if !seen.insert(key) {
            problems.push(format!("好幾首都會寫到 {}", j.output.display()));
        }
        if let Some(c) = &j.cue {
            if c.exists() { problems.push(format!("{} 已經有檔案", c.display())); }
        }
        if j.output.to_string_lossy().encode_utf16().count() > 259 {
            problems.push(format!("{} 超過 260 個字元", j.output.display()));
        }
    }
    if !problems.is_empty() {
        problems.sort();
        problems.dedup();
        return Err(format!("沒有開始，因為不覆蓋既有檔案：{}", problems.join("；")));
    }
    Ok(jobs)
}

/// 編碼參數（`-c:a` 之後那一段），不含輸入輸出。外部編碼器時是解成 WAV 的參數。
pub fn codec_args(o: &ConvertOptions) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let depth24 = o.bit_depth == Some(24);
    let mut a = match o.format.as_str() {
        "mp3" => vec![s("-c:a"), s("libmp3lame"), s("-b:a"), format!("{}k", o.bitrate_kbps.unwrap_or(320).clamp(32, 320))],
        "m4a" => vec![s("-c:a"), s("aac"), s("-b:a"), format!("{}k", o.bitrate_kbps.unwrap_or(256).clamp(32, 512))],
        "alac" => {
            let mut v = vec![s("-c:a"), s("alac")];
            if let Some(d) = o.bit_depth { v.extend([s("-sample_fmt"), if d == 24 { s("s32p") } else { s("s16p") }]); }
            v
        }
        "flac" => {
            let mut v = vec![s("-c:a"), s("flac"), s("-compression_level"), o.flac_level.unwrap_or(5).to_string()];
            if let Some(d) = o.bit_depth { v.extend([s("-sample_fmt"), if d == 24 { s("s32") } else { s("s16") }]); }
            v
        }
        "wav" => vec![s("-c:a"), s(if depth24 { "pcm_s24le" } else { "pcm_s16le" })],
        "ogg" => vec![s("-c:a"), s("libvorbis"), s("-q:a"), format!("{}", o.quality.unwrap_or(6.0))],
        "opus" => vec![s("-c:a"), s("libopus"), s("-b:a"), format!("{}k", o.bitrate_kbps.unwrap_or(160).clamp(32, 512))],
        "wavpack" => {
            let mut v = vec![s("-c:a"), s("wavpack")];
            if let Some(d) = o.bit_depth { v.extend([s("-sample_fmt"), if d == 24 { s("s32p") } else { s("s16p") }]); }
            v
        }
        "wma" => vec![s("-c:a"), s("wmav2"), s("-b:a"), format!("{}k", o.bitrate_kbps.unwrap_or(192).clamp(32, 320))],
        _ => vec![s("-c:a"), s(if depth24 { "pcm_s24le" } else { "pcm_s16le" })], // 外部編碼器：先解成 WAV
    };
    // Opus 只吃 48 kHz（ffmpeg 會自己轉）；其他照選的取樣率
    if let Some(r) = o.sample_rate {
        if o.format != "opus" { a.extend([s("-ar"), r.to_string()]); }
    }
    if let Some(c) = o.channels {
        a.extend([s("-ac"), c.to_string()]);
    }
    a
}

/// 一對一的 ffmpeg 參數。`af` 是額外的濾波器（loudnorm 第二次）。
pub fn single_args(input: &Input, input_path: &str, output: &str, o: &ConvertOptions, af: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-n", "-protocol_whitelist", "file,pipe", "-progress", "pipe:1", "-nostats"]
        .iter().map(|s| s.to_string()).collect();
    if input.start_ms > 0 {
        a.extend(["-ss".into(), format!("{:.3}", input.start_ms as f64 / 1000.0)]);
    }
    if input.len_ms > 0 {
        a.extend(["-t".into(), format!("{:.3}", input.len_ms as f64 / 1000.0)]);
    }
    a.extend(["-i".into(), input_path.into(), "-vn".into()]);
    if o.keep_tags && input.start_ms == 0 && input.len_ms == 0 {
        a.extend(["-map_metadata".into(), "0".into()]);
    } else {
        a.extend(["-map_metadata".into(), "-1".into()]);
    }
    if let Some(f) = af {
        a.extend(["-af".into(), f.into()]);
    }
    a.extend(codec_args(o));
    a.push(output.into());
    a
}

/// 合併的 ffmpeg 參數：每個輸入轉成同一個取樣率與聲道再串接。
pub fn merge_args(inputs: &[(Input, String)], output: &str, o: &ConvertOptions) -> Vec<String> {
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-n", "-progress", "pipe:1", "-nostats"]
        .iter().map(|s| s.to_string()).collect();
    for (inp, path) in inputs {
        // -protocol_whitelist 是「每個輸入」各自的選項：只放在最前面的話，第二個以後的輸入沒有白名單（審查實測）
        a.extend(["-protocol_whitelist".into(), "file,pipe".into()]);
        if inp.start_ms > 0 { a.extend(["-ss".into(), format!("{:.3}", inp.start_ms as f64 / 1000.0)]); }
        if inp.len_ms > 0 { a.extend(["-t".into(), format!("{:.3}", inp.len_ms as f64 / 1000.0)]); }
        a.extend(["-i".into(), path.clone()]);
    }
    let rate = o.sample_rate.unwrap_or_else(|| inputs.first().map(|(i, _)| i.rate).filter(|r| *r > 0).unwrap_or(44100));
    let rate = if o.format == "opus" { 48000 } else { rate };
    let layout = if o.channels == Some(1) { "mono" } else { "stereo" };
    let mut fc = String::new();
    for i in 0..inputs.len() {
        fc.push_str(&format!("[{i}:a]aresample={rate},aformat=sample_fmts=fltp:channel_layouts={layout}[a{i}];"));
    }
    for i in 0..inputs.len() {
        fc.push_str(&format!("[a{i}]"));
    }
    fc.push_str(&format!("concat=n={}:v=0:a=1[out]", inputs.len()));
    a.extend(["-filter_complex".into(), fc, "-map".into(), "[out]".into(), "-map_metadata".into(), "-1".into()]);
    let mut c = codec_args(o);
    // 取樣率與聲道已在濾波器裡處理
    if let Some(i) = c.iter().position(|x| x == "-ar") { c.drain(i..i + 2); }
    if let Some(i) = c.iter().position(|x| x == "-ac") { c.drain(i..i + 2); }
    a.extend(c);
    a.push(output.into());
    a
}

/// 合併時的 CUE：每首的起點是前面幾首長度的總和。
pub fn merge_cue(job: &Job) -> crate::scanner::cue::CueSheet {
    let file = job.output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut tracks = Vec::new();
    let mut at = 0i64;
    for (i, inp) in job.inputs.iter().enumerate() {
        tracks.push(crate::scanner::cue::CueTrack {
            index: (i + 1) as u8,
            title: Some(inp.title.clone()),
            performer: Some(inp.performer.clone()).filter(|p| !p.is_empty()),
            start_ms: at,
            end_ms: None,
            genre: None,
            date: None,
        });
        at += inp.duration_ms;
    }
    crate::scanner::cue::CueSheet {
        file_path: file,
        cue_path: job.cue.as_ref().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default(),
        sheet_title: Some(job.tags.album.clone()).filter(|a| !a.trim().is_empty()),
        sheet_performer: Some(job.tags.album_artist.clone()).filter(|a| !a.trim().is_empty()),
        tracks,
        track_errors: Vec::new(),
    }
}

/// 讀 `-progress pipe:1` 的一行，回傳已輸出的微秒數。
pub fn parse_progress_line(line: &str) -> Option<i64> {
    let v = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms="))?;
    v.trim().parse::<i64>().ok().filter(|n| *n >= 0)
}

/// 讀 loudnorm `print_format=json` 輸出的量測值，組成第二次的濾波器（線性模式，目標 −18 LUFS，真峰值 −1 dBTP）。
pub fn loudnorm_second_pass(stderr: &str, rate: u32) -> Result<String, String> {
    let start = stderr.rfind('{').ok_or("loudnorm 沒有輸出量測值")?;
    let end = stderr[start..].find('}').map(|i| start + i + 1).ok_or("loudnorm 的量測值不完整")?;
    let v: serde_json::Value = serde_json::from_str(&stderr[start..end]).map_err(|e| format!("loudnorm 的量測值看不懂：{e}"))?;
    let get = |k: &str| -> Result<String, String> {
        let s = v.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("loudnorm 少了 {k}"))?;
        let n: f64 = s.trim().parse().map_err(|_| format!("loudnorm 的 {k} 不是數字：{s}"))?;
        if !n.is_finite() { return Err(format!("loudnorm 的 {k} 不是有限的數字（可能是靜音）")); }
        Ok(format!("{n}"))
    };
    Ok(format!(
        "loudnorm=I=-18:TP=-1:LRA=11:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true,aresample={}",
        get("input_i")?, get("input_tp")?, get("input_lra")?, get("input_thresh")?, get("target_offset")?, rate.max(8000)
    ))
}

/// 把參數範本切成參數（空白分隔，雙引號包住的算一個），再代入路徑。
pub fn external_args(template: &str, input: &str, output: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has = false;
    for c in template.chars() {
        match c {
            '"' => { quoted = !quoted; has = true; }
            c if c.is_whitespace() && !quoted => {
                if has || !cur.is_empty() { out.push(std::mem::take(&mut cur)); has = false; }
            }
            c => cur.push(c),
        }
    }
    if has || !cur.is_empty() { out.push(cur); }
    out.into_iter().map(|a| a.replace("%input%", input).replace("%output%", output)).collect()
}

// ---------------- 執行 ----------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub batch: u64,
    pub index: usize,
    pub name: String,
    /// "queued"、"running"、"done"、"failed"、"cancelled"
    pub state: String,
    pub percent: f64,
    pub message: Option<String>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    pub batch: u64,
    pub total: usize,
    pub done: usize,
    pub failed: Vec<String>,
    pub cancelled: bool,
}

struct Running {
    cancel: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Arc<Mutex<Option<Child>>>>>>,
}

fn registry() -> &'static Mutex<std::collections::HashMap<u64, Running>> {
    static R: OnceLock<Mutex<std::collections::HashMap<u64, Running>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

static NEXT_BATCH: AtomicU64 = AtomicU64::new(1);

pub fn default_workers() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).clamp(1, 8)
}

/// 取消一批：設旗標、殺掉正在跑的 ffmpeg 或外部編碼器。
pub fn cancel(batch: u64) -> bool {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = reg.get(&batch) else { return false };
    r.cancel.store(true, Ordering::SeqCst);
    for c in r.children.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if let Some(child) = c.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = child.kill();
        }
    }
    true
}

/// 開始一批，馬上回傳批號；進度由 `on_progress` 回報，全部結束呼叫 `on_done`。
pub fn start(
    jobs: Vec<Job>,
    o: ConvertOptions,
    externals: Vec<ExternalEncoder>,
    ffmpeg: PathBuf,
    on_progress: Arc<dyn Fn(Progress) + Send + Sync>,
    on_done: Arc<dyn Fn(BatchSummary) + Send + Sync>,
) -> u64 {
    let batch = NEXT_BATCH.fetch_add(1, Ordering::SeqCst);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let children: Arc<Mutex<Vec<Arc<Mutex<Option<Child>>>>>> = Arc::new(Mutex::new(Vec::new()));
    registry().lock().unwrap_or_else(|e| e.into_inner()).insert(batch, Running { cancel: cancel_flag.clone(), children: children.clone() });
    let total = jobs.len();
    let queue: Arc<Mutex<VecDeque<(usize, Job)>>> = Arc::new(Mutex::new(jobs.into_iter().enumerate().collect()));
    let summary = Arc::new(Mutex::new(BatchSummary { batch, total, ..Default::default() }));
    let workers = o.workers.unwrap_or_else(default_workers).clamp(1, 16).min(total.max(1));
    let o = Arc::new(o);
    let externals = Arc::new(externals);
    let remaining = Arc::new(AtomicU64::new(workers as u64));
    for _ in 0..workers {
        let (queue, summary, o, externals, ffmpeg, on_progress, on_done, cancel_flag, children, remaining) =
            (queue.clone(), summary.clone(), o.clone(), externals.clone(), ffmpeg.clone(), on_progress.clone(), on_done.clone(), cancel_flag.clone(), children.clone(), remaining.clone());
        std::thread::spawn(move || {
            let slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
            children.lock().unwrap_or_else(|e| e.into_inner()).push(slot.clone());
            loop {
                let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                let Some((index, job)) = next else { break };
                let report = |state: &str, percent: f64, message: Option<String>, output: Option<String>| {
                    on_progress(Progress { batch, index, name: job.name.clone(), state: state.into(), percent, message, output });
                };
                if cancel_flag.load(Ordering::SeqCst) {
                    report("cancelled", 0.0, None, None);
                    continue;
                }
                report("running", 0.0, None, None);
                // 失敗或取消時只刪這個工作自己產生的檔案：開始前就在的（別的程式在 plan 之後建的）不碰
                let existed = Existed::of(&job);
                let result = if existed.output {
                    Err(format!("{} 已經有檔案，不覆蓋", job.output.display()))
                } else {
                    run_job(&job, &o, &externals, &ffmpeg, &slot, &cancel_flag, &|p| report("running", p, None, None))
                };
                let mut s = summary.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(note) => { s.done += 1; drop(s); report("done", 100.0, note, Some(job.output.to_string_lossy().into_owned())); }
                    Err(e) if cancel_flag.load(Ordering::SeqCst) => { s.cancelled = true; drop(s); cleanup(&job, &existed); report("cancelled", 0.0, Some(e), None); }
                    Err(e) => { s.failed.push(format!("{}：{e}", job.name)); drop(s); cleanup(&job, &existed); report("failed", 0.0, Some(e), None); }
                }
            }
            if remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
                registry().lock().unwrap_or_else(|e| e.into_inner()).remove(&batch);
                let mut s = summary.lock().unwrap_or_else(|e| e.into_inner()).clone();
                s.cancelled |= cancel_flag.load(Ordering::SeqCst);
                on_done(s);
            }
        });
    }
    batch
}

/// 工作開始前哪些檔案已經在了。
struct Existed { output: bool, cue: bool, temp: bool }

impl Existed {
    fn of(job: &Job) -> Self {
        Existed {
            output: job.output.exists(),
            cue: job.cue.as_ref().is_some_and(|c| c.exists()),
            temp: temp_wav(job).exists(),
        }
    }
}

fn cleanup(job: &Job, existed: &Existed) {
    if !existed.output { let _ = std::fs::remove_file(&job.output); }
    if let Some(c) = &job.cue { if !existed.cue { let _ = std::fs::remove_file(c); } }
    if !existed.temp { let _ = std::fs::remove_file(temp_wav(job)); }
}

fn temp_wav(job: &Job) -> PathBuf {
    PathBuf::from(format!("{}.sonicledger-tmp.wav", job.output.to_string_lossy()))
}

/// 等子程序結束。子程序留在 slot 裡，取消時才殺得到；不在鎖住的狀態下 wait。
fn wait_slot(slot: &Arc<Mutex<Option<Child>>>) -> Option<std::io::Result<std::process::ExitStatus>> {
    loop {
        {
            let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
            let child = g.as_mut()?;
            match child.try_wait() {
                Ok(Some(status)) => { g.take(); return Some(Ok(status)); }
                Ok(None) => {}
                Err(e) => { g.take(); return Some(Err(e)); }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 跑一次 ffmpeg，讀進度。total_ms 是預期的輸出長度。回傳 stderr（loudnorm 第一次要用）。
fn run_ffmpeg(ffmpeg: &Path, args: &[String], total_ms: i64, slot: &Arc<Mutex<Option<Child>>>, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<String, String> {
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("ffmpeg 開不起來：{e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    if cancel.load(Ordering::SeqCst) {
        if let Some(c) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() { let _ = c.kill(); }
    }
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr { let _ = e.by_ref().take(256 * 1024).read_to_string(&mut s); }
        s
    });
    if let Some(out) = stdout {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(us) = parse_progress_line(&line) {
                if total_ms > 0 {
                    progress(((us as f64 / 1000.0) / total_ms as f64 * 100.0).clamp(0.0, 99.0));
                }
            }
        }
    }
    let status = wait_slot(slot);
    let err = err_thread.join().unwrap_or_default();
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消".into());
    }
    match status {
        Some(Ok(s)) if s.success() => Ok(err),
        Some(Ok(_)) => Err(format!("ffmpeg 失敗：{}", crate::open_with::sanitize_log(err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("沒有訊息")))),
        Some(Err(e)) => Err(format!("ffmpeg 等待失敗：{e}")),
        None => Err("ffmpeg 沒有跑起來".into()),
    }
}

fn validated(path: &str) -> Result<(std::fs::File, String), String> {
    let handle = crate::open_with::open_validated_file(Path::new(path))?;
    let final_path = crate::open_with::get_final_path_from_handle(&handle)?;
    Ok((handle, final_path))
}

fn run_job(job: &Job, o: &ConvertOptions, externals: &[ExternalEncoder], ffmpeg: &Path, slot: &Arc<Mutex<Option<Child>>>, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Option<String>, String> {
    let external = o.format.strip_prefix("ext:").and_then(|n| externals.iter().find(|e| e.name == n)).cloned();
    let encode_target = if external.is_some() { temp_wav(job) } else { job.output.clone() };
    let total: i64 = job.inputs.iter().map(|i| i.duration_ms).sum();
    let mut notes: Vec<String> = Vec::new();
    // 開檔驗證（SE11：本機檔、不是重解析到遠端），handle 留到轉完
    let mut handles = Vec::new();
    let mut paths = Vec::new();
    for inp in &job.inputs {
        let (h, p) = validated(&inp.path)?;
        handles.push(h);
        paths.push((inp.clone(), p));
    }
    // 檔名範本可以帶子資料夾（例如 %albumartist%\%album%\…），先建好。
    // 範本的每一段都經過 sanitize_component，plan 也確認過輸出在選的資料夾底下。
    for target in [&job.output, &encode_target] {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("建不了輸出資料夾：{e}"))?;
        }
    }
    let out_s = encode_target.to_string_lossy().into_owned();
    if job.inputs.len() == 1 {
        let (inp, path) = &paths[0];
        let af = if o.normalize == "loudnorm" {
            // 第一次：量
            let mut measure: Vec<String> = ["-nostdin", "-hide_banner", "-protocol_whitelist", "file,pipe", "-nostats"].iter().map(|s| s.to_string()).collect();
            if inp.start_ms > 0 { measure.extend(["-ss".into(), format!("{:.3}", inp.start_ms as f64 / 1000.0)]); }
            if inp.len_ms > 0 { measure.extend(["-t".into(), format!("{:.3}", inp.len_ms as f64 / 1000.0)]); }
            measure.extend(["-i".into(), path.clone(), "-vn".into(), "-af".into(), "loudnorm=I=-18:TP=-1:LRA=11:print_format=json".into(), "-f".into(), "null".into(), "-".into()]);
            let err = run_ffmpeg(ffmpeg, &measure, 0, slot, cancel, &|_| {})?;
            let rate = o.sample_rate.unwrap_or(if inp.rate > 0 { inp.rate } else { 44100 });
            Some(loudnorm_second_pass(&err, rate)?)
        } else {
            None
        };
        let mut args = single_args(inp, path, &out_s, o, af.as_deref());
        if external.is_some() {
            // 解成 WAV 給外部編碼器
            let n = args.len();
            args.truncate(n - 1);
            if let Some(i) = args.iter().position(|x| x == "-c:a") { args.truncate(i); }
            args.extend(codec_args(&ConvertOptions { format: "wav".into(), ..o.clone() }));
            args.push(out_s.clone());
        }
        run_ffmpeg(ffmpeg, &args, total, slot, cancel, progress)?;
    } else {
        let mut args = merge_args(&paths, &out_s, o);
        if external.is_some() {
            let n = args.len();
            args.truncate(n - 1);
            if let Some(i) = args.iter().position(|x| x == "-c:a") { args.truncate(i); }
            args.extend(codec_args(&ConvertOptions { format: "wav".into(), ..o.clone() }));
            args.push(out_s.clone());
        }
        run_ffmpeg(ffmpeg, &args, total, slot, cancel, progress)?;
    }
    drop(handles);
    if let Some(e) = &external {
        let tmp = temp_wav(job);
        let args = external_args(&e.args, &tmp.to_string_lossy(), &job.output.to_string_lossy());
        let mut cmd = Command::new(e.path.trim());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn().map_err(|err| format!("{} 開不起來：{err}", e.name));
        let child = match child { Ok(c) => c, Err(err) => { let _ = std::fs::remove_file(&tmp); return Err(err); } };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let status = wait_slot(slot);
        let _ = std::fs::remove_file(&tmp);
        if cancel.load(Ordering::SeqCst) { return Err("已取消".into()); }
        match status {
            Some(Ok(s)) if s.success() && job.output.is_file() => {}
            Some(Ok(s)) => return Err(format!("{} 結束碼 {:?}，沒有產生檔案", e.name, s.code())),
            _ => return Err(format!("{} 沒有跑完", e.name)),
        }
    }
    if !job.output.is_file() {
        return Err("ffmpeg 結束了，但沒有產生檔案".into());
    }
    let out = job.output.to_string_lossy().into_owned();
    let taggable = format(&o.format).map(|f| f.taggable).unwrap_or(false)
        || external.as_ref().map(|e| matches!(e.ext.to_ascii_lowercase().as_str(), "ape" | "wv" | "flac" | "mp3")).unwrap_or(false);
    if o.keep_tags {
        if taggable {
            let t = job.tags.clone();
            if let Err(e) = crate::tagedit::write(&out, &t) { notes.push(format!("標籤沒寫進去：{e}")); }
        } else if job.inputs.len() > 1 || job.inputs[0].start_ms > 0 || job.inputs[0].len_ms > 0 {
            notes.push("這個格式寫不了標籤".into());
        }
    }
    if o.keep_cover && taggable {
        if let Some(src) = &job.cover_from {
            let cover = crate::tagedit::embedded_cover(src).ok().flatten().map(|(_, d)| d)
                .or_else(|| crate::scanner::sidecar_cover_path(Path::new(src)).and_then(|p| std::fs::read(p).ok()));
            if let Some(data) = cover {
                let mime = match image::guess_format(&data) { Ok(image::ImageFormat::Png) => lofty::MimeType::Png, _ => lofty::MimeType::Jpeg };
                if let Err(e) = crate::tagedit::set_cover(&out, mime, data) { notes.push(format!("封面沒寫進去：{e}")); }
            }
        }
    }
    if o.normalize == "replaygain" {
        match crate::rgcalc::measure(&out, 0, 0) {
            Ok((g, _)) if taggable => { if let Err(e) = crate::rgcalc::write_tags(&out, &g, None) { notes.push(format!("ReplayGain 沒寫進去：{e}")); } }
            Ok(_) => notes.push("這個格式寫不了 ReplayGain 標籤".into()),
            Err(e) => notes.push(format!("ReplayGain 沒算出來：{e}")),
        }
    }
    if let Some(cue) = &job.cue {
        crate::cueedit::save(&merge_cue(job), cue)?;
    }
    progress(100.0);
    Ok(if notes.is_empty() { None } else { Some(notes.join("；")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(format: &str, dir: &str) -> ConvertOptions {
        ConvertOptions {
            format: format.into(), bitrate_kbps: None, quality: None, flac_level: None, sample_rate: None, bit_depth: None, channels: None,
            output_dir: dir.into(), shutdown_after: false, template: String::new(), mode: "single".into(), normalize: "none".into(), keep_tags: true, keep_cover: true, workers: None,
        }
    }
    fn song(id: i64, path: &str, album: &str) -> Song {
        Song { id, path: path.into(), title: Some(format!("曲{id}")), album: Some(album.into()), duration_ms: 60_000, sample_rate: Some(44100), ..Default::default() }
    }

    #[test]
    fn options_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_string_lossy().into_owned();
        assert!(check_options(&opts("mp3", &d), &[]).is_ok());
        assert!(check_options(&opts("ape", &d), &[]).is_err());
        let mut o = opts("mp3", &d); o.normalize = "loudnorm".into(); o.mode = "all".into();
        assert!(check_options(&o, &[]).is_err(), "loudnorm 只能一對一");
        let mut o = opts("mp3", &d); o.bitrate_kbps = Some(1000);
        assert!(check_options(&o, &[]).is_err());
        let exe = std::path::Path::new(&d).join("mac.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let ext = ExternalEncoder { name: "APE".into(), ext: "ape".into(), path: exe.to_string_lossy().into_owned(), args: "%input% %output% -c2000".into() };
        assert!(check_options(&opts("ext:APE", &d), &[ext.clone()]).is_ok());
        assert!(check_external(&ExternalEncoder { args: "%input%".into(), ..ext.clone() }).is_err());
        assert!(check_external(&ExternalEncoder { path: "mac.exe".into(), ..ext.clone() }).is_err());
        assert!(check_external(&ExternalEncoder { path: r"\\host\share\x.exe".into(), ..ext.clone() }).is_err(), "網路分享上的程式不行");
        let cmd = std::path::Path::new(&d).join("CMD.EXE");
        std::fs::write(&cmd, b"MZ").unwrap();
        assert!(check_external(&ExternalEncoder { path: cmd.to_string_lossy().into_owned(), ..ext.clone() }).is_err(), "殼層不行");
        // 存設定：程式要是存過的、或這次在檔案對話框選的
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        assert!(save_externals(&conn, &[ext.clone()]).unwrap_err().contains("選擇程式"));
        remember_picked(&ext.path);
        save_externals(&conn, &[ext.clone()]).unwrap();
        assert_eq!(load_externals(&conn).len(), 1);
    }

    #[test]
    fn plan_paths_conflicts_and_merge_groups() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_string_lossy().into_owned();
        let songs = vec![song(1, r"C:\m\A\x.flac", "專輯A"), song(2, r"C:\m\A\y.flac", "專輯A"), song(3, r"C:\m\B\z.flac", "")];
        let tags: Vec<TagEdit> = songs.iter().map(|s| TagEdit { title: s.title.clone().unwrap(), album: s.album.clone().unwrap(), artist: "歌手".into(), track_number: Some(s.id as i32), ..Default::default() }).collect();
        let jobs = plan(&songs, &tags, &opts("opus", &d), &[]).unwrap();
        assert_eq!(jobs.len(), 3);
        assert_eq!(jobs[0].output, dir.path().join("x.opus"));
        let mut o = opts("flac", &d); o.template = "%track% - %title%".into();
        let jobs = plan(&songs, &tags, &o, &[]).unwrap();
        assert_eq!(jobs[1].output, dir.path().join("02 - 曲2.flac"));
        // 已有檔案：整批不開始
        std::fs::write(dir.path().join("x.mp3"), b"x").unwrap();
        assert!(plan(&songs, &tags, &opts("mp3", &d), &[]).unwrap_err().contains("已經有檔案"));
        // 撞名
        let dup = vec![song(1, r"C:\m\A\x.flac", "a"), song(2, r"C:\m\B\x.flac", "a")];
        assert!(plan(&dup, &tags[..2], &opts("ogg", &d), &[]).unwrap_err().contains("好幾首"));
        // 每個資料夾合併
        let mut o = opts("flac", &d); o.mode = "perFolder".into();
        let jobs = plan(&songs, &tags, &o, &[]).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].inputs.len(), 2);
        assert_eq!(jobs[0].output, dir.path().join("專輯A.flac"));
        assert_eq!(jobs[1].output, dir.path().join("B.flac"), "沒有專輯名就用資料夾名");
        assert_eq!(jobs[0].cue, Some(dir.path().join("專輯A.cue")));
        let cue = merge_cue(&jobs[0]);
        assert_eq!(cue.tracks.iter().map(|t| t.start_ms).collect::<Vec<_>>(), vec![0, 60_000]);
        let mut o = opts("flac", &d); o.mode = "all".into();
        assert_eq!(plan(&songs, &tags, &o, &[]).unwrap().len(), 1);
    }

    #[test]
    fn args_progress_loudnorm_and_external_parsing() {
        let inp = Input { song_id: 1, path: "in.flac".into(), start_ms: 5000, len_ms: 30_000, duration_ms: 30_000, title: "t".into(), performer: String::new(), rate: 44100 };
        let mut o = opts("mp3", "x");
        o.bitrate_kbps = Some(192); o.sample_rate = Some(48000); o.channels = Some(2);
        let a = single_args(&inp, "in.flac", "out.mp3", &o, None);
        let j = a.join(" ");
        assert!(j.contains("-ss 5.000 -t 30.000 -i in.flac"), "{j}");
        assert!(j.contains("-map_metadata -1"), "CUE 分軌不複製整軌的標籤：{j}");
        assert!(j.contains("-c:a libmp3lame -b:a 192k -ar 48000 -ac 2"), "{j}");
        assert!(j.starts_with("-nostdin -hide_banner -n -protocol_whitelist file,pipe"), "不覆蓋、只允許本機協議：{j}");
        let m = merge_args(&[(inp.clone(), "a.flac".into()), (Input { start_ms: 0, len_ms: 0, ..inp.clone() }, "b.flac".into())], "out.flac", &opts("flac", "x"));
        let mj = m.join(" ");
        assert!(mj.contains("[0:a]aresample=44100,aformat=sample_fmts=fltp:channel_layouts=stereo[a0];[1:a]aresample=44100"), "{mj}");
        assert!(mj.contains("[a0][a1]concat=n=2:v=0:a=1[out]"), "{mj}");
        // 每個 -i 前面都要有自己的協議白名單
        for (i, v) in m.iter().enumerate().filter(|(_, v)| v.as_str() == "-i") {
            let _ = v;
            let before = &m[..i];
            let last_wl = before.iter().rposition(|x| x == "-protocol_whitelist").expect("沒有白名單");
            assert!(!before[last_wl..].iter().any(|x| x == "-i"), "第 {i} 個參數的 -i 前面沒有自己的白名單：{mj}");
        }
        assert_eq!(parse_progress_line("out_time_us=1500000"), Some(1_500_000));
        assert_eq!(parse_progress_line("out_time_us=N/A"), None);
        let stderr = "...\n[Parsed_loudnorm_0 @ x]\n{\n\t\"input_i\" : \"-20.31\",\n\t\"input_tp\" : \"-3.2\",\n\t\"input_lra\" : \"6.1\",\n\t\"input_thresh\" : \"-30.6\",\n\t\"output_i\" : \"-18.0\",\n\t\"target_offset\" : \"0.12\"\n}\n";
        let f = loudnorm_second_pass(stderr, 44100).unwrap();
        assert_eq!(f, "loudnorm=I=-18:TP=-1:LRA=11:measured_I=-20.31:measured_TP=-3.2:measured_LRA=6.1:measured_thresh=-30.6:offset=0.12:linear=true,aresample=44100");
        assert!(loudnorm_second_pass("{\"input_i\" : \"-inf\", \"input_tp\": \"-inf\", \"input_lra\": \"0\", \"input_thresh\": \"-inf\", \"target_offset\": \"inf\"}", 44100).is_err());
        assert_eq!(external_args(r#"-q 5 "%input%" "%output%""#, r"C:\a b\x.wav", r"C:\o\y.mpc"), vec!["-q", "5", r"C:\a b\x.wav", r"C:\o\y.mpc"]);
    }

    #[test]
    fn output_tags_cover_and_merged_cue_round_trip() {
        // 轉檔結果的標籤與封面：run_job 轉完後走同一套 tagedit 寫入；這裡用 ffmpeg 產生的 opus 測那一步
        let dir = tempfile::tempdir().unwrap();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_48000_stereo.opus");
        let out = dir.path().join("o.opus");
        std::fs::copy(&src, &out).unwrap();
        let out_s = out.to_string_lossy().into_owned();
        let t = TagEdit { title: "標題".into(), artist: "歌手".into(), album: "專輯".into(), track_number: Some(2), track_total: Some(9), ..Default::default() };
        crate::tagedit::write(&out_s, &t).unwrap();
        let png = dir.path().join("c.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3])).save(&png).unwrap();
        let (mime, data) = crate::tagedit::load_cover_image(&png).unwrap();
        crate::tagedit::set_cover(&out_s, mime, data.clone()).unwrap();
        let back = crate::tagedit::read(&Song { id: 1, path: out_s.clone(), ..Default::default() });
        assert_eq!((back.title.as_str(), back.album.as_str(), back.track_number, back.track_total), ("標題", "專輯", Some(2), Some(9)));
        assert!(back.has_cover);
        assert_eq!(crate::tagedit::embedded_cover(&out_s).unwrap().unwrap().1, data);
        // 合併的 CUE 寫出來，P1-4 解析器讀回來分軌點一致
        let audio = dir.path().join("合併.flac");
        std::fs::write(&audio, b"x").unwrap();
        let mk = |id: i64, d: i64| Input { song_id: id, path: "x".into(), start_ms: 0, len_ms: 0, duration_ms: d, title: format!("曲{id}"), performer: "歌手".into(), rate: 44100 };
        let job = Job {
            inputs: vec![mk(1, 61_234), mk(2, 120_000), mk(3, 5_000)],
            output: audio.clone(),
            name: "合併".into(),
            cue: Some(audio.with_extension("cue")),
            tags: TagEdit { album: "專輯".into(), album_artist: "歌手".into(), ..Default::default() },
            cover_from: None,
        };
        crate::cueedit::save(&merge_cue(&job), job.cue.as_ref().unwrap()).unwrap();
        let sheet = crate::cueedit::load_for(job.cue.as_ref().unwrap(), &audio).unwrap();
        let starts: Vec<i64> = sheet.tracks.iter().map(|t| t.start_ms).collect();
        // CUE 的時間單位是 1/75 秒，起點會落在 13.3 ms 的格子上
        for (got, want) in starts.iter().zip([0, 61_234, 181_234]) {
            assert!((got - want).abs() <= 14, "{starts:?}");
        }
        assert_eq!(sheet.tracks[1].title.as_deref(), Some("曲2"));
    }

    #[test]
    fn queue_reports_every_job_once_and_finishes_once() {
        // 編碼器不存在：每個工作都失敗，但每個都要回報一次，結束只通知一次
        let dir = tempfile::tempdir().unwrap();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_44100_stereo.flac");
        let jobs: Vec<Job> = (0..50).map(|i| Job {
            inputs: vec![Input { song_id: i, path: src.to_string_lossy().into_owned(), start_ms: 0, len_ms: 0, duration_ms: 1000, title: format!("{i}"), performer: String::new(), rate: 44100 }],
            output: dir.path().join(format!("{i}.opus")),
            name: format!("{i}"),
            cue: None,
            tags: TagEdit::default(),
            cover_from: None,
        }).collect();
        let finals = Arc::new(Mutex::new(Vec::new()));
        let summary = Arc::new(Mutex::new(None));
        let (f2, s2) = (finals.clone(), summary.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut o = opts("opus", &dir.path().to_string_lossy());
        o.workers = Some(4);
        start(jobs, o, Vec::new(), dir.path().join("no-ffmpeg.exe"),
            Arc::new(move |p: Progress| if p.state != "running" { f2.lock().unwrap().push(p.index); }),
            Arc::new(move |s: BatchSummary| { *s2.lock().unwrap() = Some(s); let _ = tx.send(()); }));
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("要結束");
        std::thread::sleep(std::time::Duration::from_millis(100));
        let s = summary.lock().unwrap().clone().unwrap();
        assert_eq!((s.total, s.done, s.failed.len(), s.cancelled), (50, 0, 50, false));
        let mut f = finals.lock().unwrap().clone();
        f.sort();
        assert_eq!(f, (0..50).collect::<Vec<_>>(), "每個工作剛好一次最終狀態");
        assert!(!dir.path().join("0.opus").exists(), "失敗的不留檔案");
    }

    /// 給 Docker 驗證用：把參數範本寫到 CONVERT_ARGS_OUT 指定的檔案（每行一組，以 \t 分隔），
    /// 再由殼層腳本換成 Linux 路徑交給真的 ffmpeg 跑。沒設環境變數就什麼都不做。
    #[test]
    fn dump_args_for_external_ffmpeg_check() {
        let Ok(out) = std::env::var("CONVERT_ARGS_OUT") else { return };
        let mut lines = Vec::new();
        let inp = Input { song_id: 1, path: "IN".into(), start_ms: 0, len_ms: 0, duration_ms: 1000, title: "t".into(), performer: String::new(), rate: 44100 };
        for f in FORMATS {
            let mut o = opts(f.key, "x");
            if f.key == "flac" { o.bit_depth = Some(24); o.sample_rate = Some(48000); }
            lines.push(format!("{}\t{}", f.ext, single_args(&inp, "IN", "OUT", &o, None).join("\t")));
        }
        let cut = Input { start_ms: 200, len_ms: 500, ..inp.clone() };
        lines.push(format!("mp3\t{}", single_args(&cut, "IN", "OUT", &opts("mp3", "x"), None).join("\t")));
        lines.push(format!("flac\t{}", merge_args(&[(inp.clone(), "IN".into()), (cut, "IN2".into())], "OUT", &opts("flac", "x")).join("\t")));
        let ln = loudnorm_second_pass("{\"input_i\":\"-20\",\"input_tp\":\"-3\",\"input_lra\":\"5\",\"input_thresh\":\"-30\",\"target_offset\":\"0\"}", 44100).unwrap();
        lines.push(format!("ogg\t{}", single_args(&inp, "IN", "OUT", &opts("ogg", "x"), Some(&ln)).join("\t")));
        std::fs::write(out, lines.join("\n")).unwrap();
    }
}
