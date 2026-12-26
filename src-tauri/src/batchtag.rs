//! 批次標籤工具（P3-1 B）：依範本改檔名或搬資料夾、自動編號、從檔名填標籤、大小寫轉換。
//!
//! 每個工具都是先預覽、再執行。執行時後端用目前的檔案與資料庫重算一次計畫，不信任前端傳回來的預覽。
//! 失敗的檔案逐一列出；改檔名時資料庫更新失敗會把檔案搬回原名。CUE 整軌與 CUE 分軌一律不動。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{Song, TagEdit};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BatchOp {
    /// 依範本改檔名或搬資料夾。`base_dir` 空的＝每首歌原本的資料夾。
    #[serde(rename_all = "camelCase")]
    Rename { template: String, #[serde(default)] base_dir: String },
    /// 依 `song_ids` 的順序填音軌號 1..n 與總音軌數 n。
    Number,
    /// 從檔名（不含副檔名）填標籤，例如 `%artist% - %title%`。
    #[serde(rename_all = "camelCase")]
    FromFilename { pattern: String },
    /// 大小寫轉換。fields：title／artist／album／album_artist；mode：upper／lower／title／sentence。
    #[serde(rename_all = "camelCase")]
    Case { fields: Vec<String>, mode: String },
    /// 偵測 BPM 寫進 BPM 欄（P3-1 C）。
    Bpm,
    /// 簡繁轉換（P3-1 E），OpenCC 詞彙級對照。mode：s2twp（簡→繁，台灣用詞）、s2t（簡→繁）、tw2sp（繁→簡，台灣用詞轉回）、t2s（繁→簡）。
    #[serde(rename_all = "camelCase")]
    Chinese { fields: Vec<String>, mode: String },
}

/// 取得（並快取）OpenCC 轉換器。詞典在編譯時就嵌進執行檔，不用另外下載。
pub fn opencc(mode: &str) -> Result<&'static ferrous_opencc::OpenCC, String> {
    use ferrous_opencc::config::BuiltinConfig;
    use std::sync::OnceLock;
    static S2TWP: OnceLock<Result<ferrous_opencc::OpenCC, String>> = OnceLock::new();
    static S2T: OnceLock<Result<ferrous_opencc::OpenCC, String>> = OnceLock::new();
    static TW2SP: OnceLock<Result<ferrous_opencc::OpenCC, String>> = OnceLock::new();
    static T2S: OnceLock<Result<ferrous_opencc::OpenCC, String>> = OnceLock::new();
    let (cell, cfg) = match mode {
        "s2twp" => (&S2TWP, BuiltinConfig::S2twp),
        "s2t" => (&S2T, BuiltinConfig::S2t),
        "tw2sp" => (&TW2SP, BuiltinConfig::Tw2sp),
        "t2s" => (&T2S, BuiltinConfig::T2s),
        _ => return Err("簡繁轉換方式只能是簡→繁（台灣用詞）、簡→繁、繁→簡（台灣用詞轉回）、繁→簡".into()),
    };
    cell.get_or_init(|| ferrous_opencc::OpenCC::from_config(cfg).map_err(|e| format!("簡繁轉換詞典載入失敗：{e}")))
        .as_ref().map_err(|e| e.clone())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
    pub song_ids: Vec<i64>,
    pub op: BatchOp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRow {
    pub song_id: i64,
    pub name: String,
    /// "change"（會改）、"same"（不用改）、"skip"（不能改，看 reason）
    pub status: String,
    pub reason: Option<String>,
    /// 改檔名：(舊路徑, 新路徑)；標籤：每欄 (欄名, 舊值, 新值)
    pub changes: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BatchResult {
    pub changed: usize,
    pub unchanged: usize,
    pub failed: Vec<String>,
}

pub const MAX_SONGS: usize = 5000;
pub const VARS: &[&str] = &["title", "artist", "album", "albumartist", "genre", "year", "track", "disc", "filename"];

fn display_name(song: &Song) -> String {
    song.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| {
        Path::new(&song.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| song.path.clone())
    })
}

fn is_cue(song: &Song) -> bool {
    song.cue_path.is_some() || song.file_path.is_some()
}

/// Windows 檔名不能用的字元換成 `_`；去掉結尾的點與空白；保留名稱（CON、NUL…）前面加 `_`；空的變 `_`。
pub fn sanitize_component(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s2 = s.trim_start().to_string();
    s = s2;
    if s.is_empty() {
        return "_".into();
    }
    // Windows 保留名稱：點前面的空白也會被忽略（「NUL .x」也是 NUL）；COM／LPT 後面可以是上標的 ¹²³
    let stem = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let chars: Vec<char> = stem.chars().collect();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && chars.len() == 4
            && (chars[3].is_ascii_digit() || matches!(chars[3], '¹' | '²' | '³')));
    if reserved {
        s.insert(0, '_');
    }
    // 單一元件長度上限（NTFS 255 個 UTF-16 單位，留副檔名的空間）
    if s.encode_utf16().count() > 200 {
        let mut out = String::new();
        for c in s.chars() {
            if out.encode_utf16().count() + c.len_utf16() > 200 { break; }
            out.push(c);
        }
        s = out;
    }
    s
}

fn var_value(edit: &TagEdit, song: &Song, var: &str) -> String {
    let unknown = |v: &str| if v.trim().is_empty() { "未知".to_string() } else { v.trim().to_string() };
    match var {
        "title" => unknown(&edit.title),
        "artist" => unknown(&edit.artist),
        "album" => unknown(&edit.album),
        "albumartist" => if edit.album_artist.trim().is_empty() { unknown(&edit.artist) } else { edit.album_artist.trim().into() },
        "genre" => unknown(&edit.genre),
        "year" => edit.year.filter(|y| *y > 0).map(|y| y.to_string()).unwrap_or_else(|| "未知".into()),
        "track" => edit.track_number.filter(|n| *n > 0).map(|n| format!("{n:02}")).unwrap_or_else(|| "00".into()),
        "disc" => edit.disc_number.filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_else(|| "1".into()),
        "filename" => Path::new(&song.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// 檢查範本：變數都要認得，`%` 要成對，不能是絕對路徑或含 `..`。
pub fn check_template(template: &str) -> Result<(), String> {
    let t = template.trim();
    if t.is_empty() {
        return Err("範本是空的".into());
    }
    if t.len() > 512 {
        return Err("範本太長".into());
    }
    let mut rest = t;
    while let Some(i) = rest.find('%') {
        let after = &rest[i + 1..];
        let j = after.find('%').ok_or("範本的 % 沒有成對")?;
        let name = &after[..j];
        if !VARS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(format!("範本裡有不認得的變數：%{name}%"));
        }
        rest = &after[j + 1..];
    }
    if t.starts_with('\\') || t.starts_with('/') || t.contains(':') {
        return Err("範本要是相對路徑（不能以 \\ 開頭或含磁碟代號）".into());
    }
    for part in t.split(['\\', '/']) {
        if part.trim() == ".." || part.trim() == "." {
            return Err("範本不能含 . 或 ..".into());
        }
    }
    Ok(())
}

/// 套用範本，回傳相對路徑（不含副檔名）。每一層都各自清理。
pub fn render_template(template: &str, edit: &TagEdit, song: &Song) -> PathBuf {
    let mut out = PathBuf::new();
    for part in template.trim().split(['\\', '/']).filter(|p| !p.is_empty()) {
        let mut s = String::new();
        let mut rest = part;
        while let Some(i) = rest.find('%') {
            s.push_str(&rest[..i]);
            let after = &rest[i + 1..];
            match after.find('%') {
                Some(j) => {
                    s.push_str(&var_value(edit, song, &after[..j].to_ascii_lowercase()));
                    rest = &after[j + 1..];
                }
                None => { s.push_str(&rest[i..]); rest = ""; }
            }
        }
        s.push_str(rest);
        out.push(sanitize_component(&s));
    }
    out
}

fn lower_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 路徑是否在某個曲庫資料夾底下（字串比對，大小寫不分）。
pub fn within_roots(path: &Path, roots: &[String]) -> bool {
    let p = lower_key(path);
    roots.iter().any(|r| {
        let r = r.replace('/', "\\").trim_end_matches('\\').to_lowercase();
        !r.is_empty() && (p == r || p.starts_with(&format!("{r}\\")))
    })
}

fn has_parent_component(p: &Path) -> bool {
    p.components().any(|c| matches!(c, Component::ParentDir))
}

pub struct Ctx<'a> {
    pub songs: Vec<Song>,
    /// 每首歌目前檔案上的標籤（讀不到時用資料庫欄位）。
    pub tags: Vec<TagEdit>,
    pub roots: &'a [String],
}

/// 依範本算出每首歌的新路徑與狀態。
pub fn plan_rename(ctx: &Ctx, template: &str, base_dir: &str) -> Result<Vec<PreviewRow>, String> {
    check_template(template)?;
    let base = base_dir.trim();
    if !base.is_empty() {
        let b = Path::new(base);
        if !b.is_absolute() || has_parent_component(b) {
            return Err("目的資料夾要是完整路徑".into());
        }
        // 先確認是本機路徑（不是網路分享、不是指到遠端的連結），再用正規化後的路徑比曲庫界線：
        // 只比字串的話，經過 junction 的資料夾可以把檔案搬到曲庫外面
        crate::open_with::validate_local_path(b).or_else(|e| if b.exists() { Err(e) } else { Ok(()) })?;
        if !within_roots(b, ctx.roots) || !crate::open_with::path_within_roots(b, ctx.roots, true) {
            return Err("目的資料夾要在曲庫資料夾裡，不然下次掃描會找不到這些歌".into());
        }
    }
    let mut rows = Vec::new();
    let mut targets: HashMap<String, usize> = HashMap::new();
    for (song, edit) in ctx.songs.iter().zip(&ctx.tags) {
        let name = display_name(song);
        let mut row = PreviewRow { song_id: song.id, name, status: "change".into(), reason: None, changes: Vec::new() };
        if is_cue(song) {
            row.status = "skip".into();
            row.reason = Some("CUE 分軌：好幾首共用一個實體檔，不改檔名".into());
            rows.push(row);
            continue;
        }
        let from = PathBuf::from(&song.path);
        let ext = from.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = if base.is_empty() { from.parent().map(Path::to_path_buf).unwrap_or_default() } else { PathBuf::from(base) };
        let mut to = dir.join(render_template(template, edit, song));
        if !ext.is_empty() {
            let file = to.file_name().map(|n| format!("{}.{ext}", n.to_string_lossy())).unwrap_or_default();
            to.set_file_name(file);
        }
        row.changes.push(("path".into(), song.path.clone(), to.to_string_lossy().into_owned()));
        if lower_key(&to) == lower_key(&from) && to.to_string_lossy() == from.to_string_lossy() {
            row.status = "same".into();
        } else if !within_roots(&to, ctx.roots) || !crate::open_with::path_within_roots(&to, ctx.roots, true) {
            row.status = "skip".into();
            row.reason = Some("新路徑不在曲庫資料夾裡".into());
        } else if to.to_string_lossy().encode_utf16().count() > 259 {
            row.status = "skip".into();
            row.reason = Some("新路徑超過 260 個字元".into());
        } else if to.exists() && !crate::safefs::same_file(&to, &from) {
            row.status = "skip".into();
            row.reason = Some("新路徑已經有檔案，不覆蓋".into());
        } else if let Some(&other) = targets.get(&lower_key(&to)) {
            row.status = "skip".into();
            row.reason = Some(format!("跟「{}」改成同一個檔名", rows.get(other).map(|r: &PreviewRow| r.name.clone()).unwrap_or_default()));
        }
        if row.status == "change" {
            targets.insert(lower_key(&to), rows.len());
        }
        rows.push(row);
    }
    // 兩首撞名時，先出現的那首也要標出來（不知道使用者要哪一首，兩首都不改）
    let clashes: Vec<String> = rows.iter().filter(|r| r.status == "skip" && r.reason.as_deref().unwrap_or("").starts_with("跟「"))
        .filter_map(|r| r.changes.first().map(|c| lower_key(Path::new(&c.2)))).collect();
    for key in clashes {
        if let Some(&first) = targets.get(&key) {
            rows[first].status = "skip".into();
            rows[first].reason = Some("跟其他歌改成同一個檔名".into());
        }
    }
    Ok(rows)
}

fn case_convert(v: &str, mode: &str) -> String {
    match mode {
        "upper" => v.to_uppercase(),
        "lower" => v.to_lowercase(),
        "sentence" => {
            let lower = v.to_lowercase();
            let mut out = String::new();
            let mut done = false;
            for c in lower.chars() {
                if !done && c.is_alphabetic() { out.extend(c.to_uppercase()); done = true; } else { out.push(c); }
            }
            out
        }
        _ => {
            // title：每個字的第一個字母大寫，其他小寫；中文不受影響。
            let mut out = String::new();
            let mut start = true;
            for c in v.chars() {
                if c.is_alphanumeric() || c == '\'' {
                    if start { out.extend(c.to_uppercase()); } else { out.extend(c.to_lowercase()); }
                    start = false;
                } else {
                    out.push(c);
                    start = true;
                }
            }
            out
        }
    }
}

/// 把 `%artist% - %title%` 這種樣式變成解析器：回傳 (變數名, 前面的字面文字) 與最後的字面文字。
fn parse_pattern(pattern: &str) -> Result<(Vec<(String, String)>, String), String> {
    let mut parts = Vec::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('%') {
        let lit = rest[..i].to_string();
        let after = &rest[i + 1..];
        let j = after.find('%').ok_or("樣式的 % 沒有成對")?;
        let name = after[..j].to_ascii_lowercase();
        if !matches!(name.as_str(), "title" | "artist" | "album" | "albumartist" | "genre" | "year" | "track" | "disc" | "ignore") {
            return Err(format!("樣式裡有不能填的變數：%{name}%"));
        }
        if parts.iter().any(|(n, _): &(String, String)| n == &name && name != "ignore") {
            return Err(format!("%{name}% 出現兩次"));
        }
        if !parts.is_empty() && lit.is_empty() {
            return Err("兩個變數中間要有分隔文字，例如 %artist% - %title%".into());
        }
        parts.push((name, lit));
        rest = &after[j + 1..];
    }
    if parts.is_empty() {
        return Err("樣式裡至少要有一個變數".into());
    }
    Ok((parts, rest.to_string()))
}

/// 用樣式解析檔名，回傳每個變數的值；對不上就 None。
pub fn match_filename(pattern: &str, stem: &str) -> Result<Option<Vec<(String, String)>>, String> {
    let (parts, tail) = parse_pattern(pattern)?;
    let mut s = stem;
    let mut out = Vec::new();
    // 第一段字面文字要在開頭
    let first_lit = &parts[0].1;
    if !s.starts_with(first_lit.as_str()) { return Ok(None); }
    s = &s[first_lit.len()..];
    for (idx, (name, _)) in parts.iter().enumerate() {
        let next_lit = parts.get(idx + 1).map(|p| p.1.as_str()).unwrap_or(tail.as_str());
        let value = if idx + 1 == parts.len() {
            if next_lit.is_empty() { let v = s; s = ""; v } else {
                let Some(pos) = s.rfind(next_lit) else { return Ok(None) };
                if pos + next_lit.len() != s.len() { return Ok(None); }
                let v = &s[..pos]; s = ""; v
            }
        } else {
            let Some(pos) = s.find(next_lit) else { return Ok(None) };
            let v = &s[..pos];
            s = &s[pos + next_lit.len()..];
            v
        };
        let v = value.trim();
        if v.is_empty() { return Ok(None); }
        if name != "ignore" { out.push((name.clone(), v.to_string())); }
    }
    if !s.is_empty() { return Ok(None); }
    Ok(Some(out))
}

fn field_get(e: &TagEdit, f: &str) -> String {
    match f {
        "title" => e.title.clone(),
        "artist" => e.artist.clone(),
        "album" => e.album.clone(),
        "album_artist" | "albumartist" => e.album_artist.clone(),
        "genre" => e.genre.clone(),
        "year" => e.year.map(|v| v.to_string()).unwrap_or_default(),
        "track" | "track_number" => e.track_number.map(|v| v.to_string()).unwrap_or_default(),
        "track_total" => e.track_total.map(|v| v.to_string()).unwrap_or_default(),
        "disc" => e.disc_number.map(|v| v.to_string()).unwrap_or_default(),
        "bpm" => e.bpm.map(|v| v.to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn field_set(e: &mut TagEdit, f: &str, v: &str) -> Result<(), String> {
    let num = |v: &str| -> Result<Option<i32>, String> {
        let digits: String = v.trim().split('/').next().unwrap_or("").trim().to_string();
        if digits.is_empty() { return Ok(None); }
        digits.parse::<i32>().map(Some).map_err(|_| format!("「{v}」不是數字"))
    };
    match f {
        "title" => e.title = v.into(),
        "artist" => e.artist = v.into(),
        "album" => e.album = v.into(),
        "album_artist" | "albumartist" => e.album_artist = v.into(),
        "genre" => e.genre = v.into(),
        "year" => e.year = num(v)?,
        "track" | "track_number" => e.track_number = num(v)?,
        "track_total" => e.track_total = num(v)?,
        "disc" => e.disc_number = num(v)?,
        "bpm" => e.bpm = num(v)?,
        _ => return Err(format!("不能改的欄位：{f}")),
    }
    Ok(())
}

fn label(f: &str) -> &'static str {
    match f {
        "title" => "歌名", "artist" => "歌手", "album" => "專輯", "album_artist" | "albumartist" => "專輯歌手",
        "genre" => "曲風", "year" => "年份", "track" | "track_number" => "音軌號", "track_total" => "總音軌數",
        "disc" => "碟號", "bpm" => "BPM", _ => "欄位",
    }
}

/// 標籤類工具：算出每首歌要改的欄位。回傳每首的預覽列與改好的 TagEdit（只有 status=change 的會寫）。
pub fn plan_tags(ctx: &Ctx, op: &BatchOp) -> Result<Vec<(PreviewRow, TagEdit)>, String> {
    plan_tags_with(ctx, op, |_| Err("沒有提供 BPM 偵測".into()))
}

/// 同上，BPM 偵測由呼叫者提供（測試可以換掉真的解碼）。
pub fn plan_tags_with(ctx: &Ctx, op: &BatchOp, detect: impl Fn(&Song) -> Result<Option<f64>, String>) -> Result<Vec<(PreviewRow, TagEdit)>, String> {
    if let BatchOp::Case { fields, mode } = op {
        if !matches!(mode.as_str(), "upper" | "lower" | "title" | "sentence") {
            return Err("大小寫方式只能是全大寫、全小寫、每字首大寫、句首大寫".into());
        }
        if fields.is_empty() || fields.iter().any(|f| !matches!(f.as_str(), "title" | "artist" | "album" | "album_artist")) {
            return Err("大小寫只能改歌名、歌手、專輯、專輯歌手".into());
        }
    }
    if let BatchOp::FromFilename { pattern } = op {
        parse_pattern(pattern)?;
    }
    if let BatchOp::Chinese { fields, mode } = op {
        opencc(mode)?;
        if fields.is_empty() || fields.iter().any(|f| !matches!(f.as_str(), "title" | "artist" | "album" | "album_artist" | "genre")) {
            return Err("簡繁轉換只能改歌名、歌手、專輯、專輯歌手、曲風".into());
        }
    }
    let total = ctx.songs.len() as i32;
    let mut out = Vec::new();
    for (i, (song, edit)) in ctx.songs.iter().zip(&ctx.tags).enumerate() {
        let mut row = PreviewRow { song_id: song.id, name: display_name(song), status: "change".into(), reason: None, changes: Vec::new() };
        if let Some(r) = &edit.read_only_reason {
            row.status = "skip".into();
            row.reason = Some(r.clone());
            out.push((row, edit.clone()));
            continue;
        }
        let mut next = edit.clone();
        let mut sets: Vec<(String, String)> = Vec::new();
        match op {
            BatchOp::Number => {
                sets.push(("track_number".into(), (i as i32 + 1).to_string()));
                sets.push(("track_total".into(), total.to_string()));
            }
            BatchOp::FromFilename { pattern } => {
                let stem = Path::new(&song.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                match match_filename(pattern, &stem)? {
                    Some(vals) => sets.extend(vals),
                    None => {
                        row.status = "skip".into();
                        row.reason = Some(format!("檔名「{stem}」對不上樣式"));
                    }
                }
            }
            BatchOp::Case { fields, mode } => {
                for f in fields {
                    sets.push((f.clone(), case_convert(&field_get(edit, f), mode)));
                }
            }
            BatchOp::Bpm => {
                match detect(song) {
                    Ok(Some(bpm)) => sets.push(("bpm".into(), format!("{}", bpm.round() as i32))),
                    Ok(None) => { row.status = "skip".into(); row.reason = Some("偵測不到穩定的節奏".into()); }
                    Err(e) => { row.status = "skip".into(); row.reason = Some(e); }
                }
            }
            BatchOp::Chinese { fields, mode } => {
                let cc = opencc(mode)?;
                for f in fields {
                    sets.push((f.clone(), cc.convert(&field_get(edit, f))));
                }
            }
            BatchOp::Rename { .. } => return Err("改檔名不是標籤工具".into()),
        }
        for (f, v) in sets {
            let old = field_get(edit, &f);
            if let Err(e) = field_set(&mut next, &f, &v) {
                row.status = "skip".into();
                row.reason = Some(e);
                break;
            }
            let new = field_get(&next, &f);
            if old != new {
                row.changes.push((label(&f).into(), old, new));
            }
        }
        if row.status == "change" && row.changes.is_empty() {
            row.status = "same".into();
        }
        out.push((row, next));
    }
    Ok(out)
}

/// 執行改檔名：逐首搬檔，同一交易更新 songs.path；資料庫失敗就搬回去。同名的 .lrc 一起搬。
pub fn apply_rename(conn: &rusqlite::Connection, rows: &[PreviewRow], roots: &[String]) -> BatchResult {
    let mut result = BatchResult::default();
    for row in rows {
        match row.status.as_str() {
            "same" => { result.unchanged += 1; continue; }
            "skip" => { result.failed.push(format!("{}：{}", row.name, row.reason.clone().unwrap_or_default())); continue; }
            _ => {}
        }
        let Some((_, from, to)) = row.changes.first() else { continue };
        let (from, to) = (PathBuf::from(from), PathBuf::from(to));
        if let Some(parent) = to.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                result.failed.push(format!("{}：建不了資料夾（{e}）", row.name));
                continue;
            }
        }
        // 建完資料夾再確認一次在曲庫裡（建資料夾的過程中可能經過 junction）
        if !crate::open_with::path_within_roots(&to, roots, true) {
            result.failed.push(format!("{}：新路徑不在曲庫資料夾裡", row.name));
            continue;
        }
        // 只差大小寫＝同一個檔案，可以直接改；其他情況交給系統的「不覆蓋」改名，目的地有檔案就失敗
        let moved = if to.exists() && crate::safefs::same_file(&to, &from) {
            std::fs::rename(&from, &to)
        } else {
            crate::safefs::move_no_replace(&from, &to)
        };
        if let Err(e) = moved {
            let why = if to.exists() { "新路徑已經有檔案，不覆蓋".to_string() } else { format!("搬不動（{e}）") };
            result.failed.push(format!("{}：{why}", row.name));
            continue;
        }
        let db = conn.execute(
            "UPDATE songs SET path = ?1 WHERE id = ?2 AND path = ?3",
            rusqlite::params![to.to_string_lossy(), row.song_id, from.to_string_lossy()],
        );
        match db {
            Ok(1) => {
                result.changed += 1;
                let lrc_from = from.with_extension("lrc");
                let lrc_to = to.with_extension("lrc");
                if lrc_from.is_file() {
                    if let Err(e) = crate::safefs::move_no_replace(&lrc_from, &lrc_to) {
                        result.failed.push(format!("{}：歌曲改好了，但歌詞檔（.lrc）沒有跟著改名（{e}）", row.name));
                    }
                }
            }
            other => {
                let back = crate::safefs::move_no_replace(&to, &from);
                let why = match other { Ok(_) => "資料庫裡的路徑已經變了".to_string(), Err(e) => e.to_string() };
                result.failed.push(match back {
                    Ok(()) => format!("{}：資料庫沒更新（{why}），檔案已搬回原名", row.name),
                    Err(e) => format!("{}：資料庫沒更新（{why}），檔案也搬不回去（{e}），現在在 {}", row.name, crate::open_with::mask_local_path(&to.to_string_lossy())),
                });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: i64, path: &str) -> Song {
        Song { id, path: path.into(), title: Some(format!("t{id}")), ..Default::default() }
    }
    fn tag(title: &str, artist: &str, album: &str, track: Option<i32>) -> TagEdit {
        TagEdit { title: title.into(), artist: artist.into(), album: album.into(), track_number: track, ..Default::default() }
    }

    #[test]
    fn sanitize_and_template_rules() {
        assert_eq!(sanitize_component("AC/DC: Live?"), "AC_DC_ Live_");
        assert_eq!(sanitize_component("con"), "_con");
        assert_eq!(sanitize_component("COM1.txt"), "_COM1.txt");
        assert_eq!(sanitize_component("trailing. . "), "trailing");
        assert_eq!(sanitize_component(""), "_");
        assert_eq!(sanitize_component(".."), "_");
        assert!(check_template(r"%albumartist%\%album%\%track% - %title%").is_ok());
        assert!(check_template(r"%nope%").is_err());
        assert!(check_template(r"..\%title%").is_err());
        assert!(check_template(r"C:\%title%").is_err());
        assert!(check_template(r"%title").is_err());
        let s = song(1, r"C:\Music\x.flac");
        let e = TagEdit { title: "Song/1".into(), artist: "A".into(), album: "".into(), track_number: Some(3), ..Default::default() };
        assert_eq!(render_template(r"%albumartist%\%album%\%track% - %title%", &e, &s), PathBuf::from("A").join("未知").join("03 - Song_1"));
    }

    #[test]
    fn rename_plan_detects_conflicts_and_roots_and_cue() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let a = dir.path().join("a.mp3");
        let b = dir.path().join("b.mp3");
        let c = dir.path().join("c.mp3");
        for p in [&a, &b, &c] { std::fs::write(p, b"x").unwrap(); }
        std::fs::write(dir.path().join("taken.mp3"), b"x").unwrap();
        let mut cue = song(4, &format!("{}#1", dir.path().join("disc.flac").display()));
        cue.cue_path = Some("x.cue".into());
        let roots = vec![root.clone()];
        let ctx = Ctx {
            songs: vec![song(1, &a.to_string_lossy()), song(2, &b.to_string_lossy()), song(3, &c.to_string_lossy()), cue],
            tags: vec![tag("same", "x", "", None), tag("same", "x", "", None), tag("taken", "x", "", None), tag("q", "x", "", None)],
            roots: &roots,
        };
        let rows = plan_rename(&ctx, "%title%", "").unwrap();
        assert_eq!(rows[0].status, "skip", "{:?}", rows[0]);
        assert_eq!(rows[1].status, "skip", "兩首改成同名，兩首都不改");
        assert!(rows[2].reason.as_deref().unwrap().contains("已經有檔案"));
        assert!(rows[3].reason.as_deref().unwrap().contains("CUE"));
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(plan_rename(&ctx, "%title%", &elsewhere.path().to_string_lossy()).is_err(), "目的地要在曲庫裡");
    }

    #[test]
    fn rename_apply_moves_files_keeps_ids_and_rolls_back_on_db_failure() {
        let dir = tempfile::tempdir().unwrap();
        let roots = vec![dir.path().to_string_lossy().into_owned()];
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let mut songs = Vec::new();
        let mut tags = Vec::new();
        for i in 1..=20 {
            let p = dir.path().join(format!("old{i}.mp3"));
            std::fs::write(&p, b"x").unwrap();
            conn.execute("INSERT INTO songs (id, path, duration_ms, file_mtime, play_count) VALUES (?1, ?2, 1000, 1, ?3)",
                rusqlite::params![i, p.to_string_lossy(), i * 10]).unwrap();
            songs.push(song(i, &p.to_string_lossy()));
            tags.push(tag(&format!("曲{i}"), "歌手", "專輯", Some(i as i32)));
        }
        std::fs::write(dir.path().join("old1.lrc"), b"[00:01]x").unwrap();
        conn.execute("INSERT INTO playlists (name, created_at) VALUES ('p', '2026-01-01')", []).unwrap();
        let pid = conn.last_insert_rowid();
        for i in 1..=20i64 {
            conn.execute("INSERT INTO playlist_items (playlist_id, song_id, position, added_at) VALUES (?1, ?2, ?2, '2026-01-01')", [pid, i]).unwrap();
        }
        let ctx = Ctx { songs, tags, roots: &roots };
        let rows = plan_rename(&ctx, r"%artist%\%album%\%track% - %title%", "").unwrap();
        assert!(rows.iter().all(|r| r.status == "change"), "{rows:?}");
        // 讓第 20 首的資料庫更新失敗：先把資料庫裡的路徑改掉（模擬預覽後被別的動作改過）
        conn.execute("UPDATE songs SET path = 'changed' WHERE id = 20", []).unwrap();
        let r = apply_rename(&conn, &rows, &roots);
        assert_eq!(r.changed, 19, "{:?}", r.failed);
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].contains("搬回原名"), "{:?}", r.failed);
        assert!(dir.path().join("old20.mp3").is_file(), "失敗的要搬回去");
        let new1 = dir.path().join("歌手").join("專輯").join("01 - 曲1.mp3");
        assert!(new1.is_file());
        assert!(new1.with_extension("lrc").is_file(), ".lrc 跟著搬");
        let (path, plays): (String, i64) = conn.query_row("SELECT path, play_count FROM songs WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(path, new1.to_string_lossy());
        assert_eq!(plays, 10, "播放次數跟著同一個 id");
        let items: i64 = conn.query_row("SELECT COUNT(*) FROM playlist_items WHERE playlist_id = ?1", [pid], |r| r.get(0)).unwrap();
        assert_eq!(items, 20, "歌單項目都還在（用 song_id 連）");
    }

    #[test]
    fn filename_pattern_parsing() {
        let m = |p: &str, s: &str| match_filename(p, s).unwrap();
        assert_eq!(m("%artist% - %title%", "周杰倫 - 晴天"), Some(vec![("artist".into(), "周杰倫".into()), ("title".into(), "晴天".into())]));
        assert_eq!(m("%track%. %artist% - %title%", "03. A - B - C"), Some(vec![("track".into(), "03".into()), ("artist".into(), "A".into()), ("title".into(), "B - C".into())]));
        assert_eq!(m("%artist% - %title%", "沒有分隔"), None);
        assert_eq!(m("[%ignore%] %title%", "[x] 歌"), Some(vec![("title".into(), "歌".into())]));
        assert!(match_filename("%artist%%title%", "x").is_err(), "變數之間要有分隔");
        assert!(match_filename("%path%", "x").is_err());
    }

    #[test]
    fn tag_plans_number_case_and_from_filename() {
        let roots: Vec<String> = Vec::new();
        let ctx = Ctx {
            songs: vec![song(1, r"C:\m\A - hello world.mp3"), song(2, r"C:\m\no-pattern.mp3")],
            tags: vec![tag("hello WORLD", "a", "", Some(9)), TagEdit { read_only_reason: Some("唯讀".into()), ..tag("x", "", "", None) }],
            roots: &roots,
        };
        let n = plan_tags(&ctx, &BatchOp::Number).unwrap();
        assert_eq!(n[0].1.track_number, Some(1));
        assert_eq!(n[0].1.track_total, Some(2));
        assert_eq!(n[1].0.status, "skip");
        let c = plan_tags(&ctx, &BatchOp::Case { fields: vec!["title".into()], mode: "title".into() }).unwrap();
        assert_eq!(c[0].1.title, "Hello World");
        let c = plan_tags(&ctx, &BatchOp::Case { fields: vec!["title".into()], mode: "sentence".into() }).unwrap();
        assert_eq!(c[0].1.title, "Hello world");
        assert!(plan_tags(&ctx, &BatchOp::Case { fields: vec!["path".into()], mode: "upper".into() }).is_err());
        let f = plan_tags(&ctx, &BatchOp::FromFilename { pattern: "%artist% - %title%".into() }).unwrap();
        assert_eq!(f[0].1.artist, "A");
        assert_eq!(f[0].1.title, "hello world");
        assert_eq!(f[0].0.changes.len(), 2);
        let b = plan_tags_with(&ctx, &BatchOp::Bpm, |s| if s.id == 1 { Ok(Some(127.6)) } else { Ok(None) }).unwrap();
        assert_eq!(b[0].1.bpm, Some(128));
        assert_eq!(b[0].0.changes, vec![("BPM".to_string(), String::new(), "128".to_string())]);
        assert_eq!(b[1].0.status, "skip");
    }

    #[test]
    fn chinese_conversion_uses_phrases_not_just_characters() {
        // 詞彙級：「软件」→「軟體」、「头发」→「頭髮」（單字對照會變成「軟件」「頭發」）
        let cc = opencc("s2twp").unwrap();
        assert_eq!(cc.convert("软件"), "軟體");
        assert_eq!(cc.convert("头发"), "頭髮");
        assert_eq!(opencc("t2s").unwrap().convert("頭髮"), "头发");
        assert_eq!(opencc("tw2sp").unwrap().convert("軟體"), "软件");
        assert!(opencc("x").is_err());
        assert_eq!(opencc("s2t").unwrap().convert("后来"), "後來", "只換字的方式");
        // 來回：台灣用詞轉過去再轉回來
        let tw = opencc("s2twp").unwrap().convert("我的软件和头发");
        assert_eq!(opencc("tw2sp").unwrap().convert(&tw), "我的软件和头发");
        let roots: Vec<String> = Vec::new();
        let ctx = Ctx { songs: vec![song(1, r"C:\m\a.mp3")], tags: vec![tag("后来", "刘若英", "我等你", None)], roots: &roots };
        let plan = plan_tags(&ctx, &BatchOp::Chinese { fields: vec!["title".into(), "artist".into()], mode: "s2twp".into() }).unwrap();
        assert_eq!(plan[0].1.title, "後來");
        assert_eq!(plan[0].1.artist, "劉若英");
        assert_eq!(plan[0].1.album, "我等你", "沒選的欄位不動");
        assert!(plan_tags(&ctx, &BatchOp::Chinese { fields: vec!["path".into()], mode: "s2t".into() }).is_err());
        assert!(plan_tags(&ctx, &BatchOp::Chinese { fields: vec!["title".into()], mode: "zz".into() }).is_err(), "不合法的方式");
    }
}
