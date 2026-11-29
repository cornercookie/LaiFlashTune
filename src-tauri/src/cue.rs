use crate::models::ScanError;
use encoding_rs::{Encoding, UTF_8, BIG5, GBK, SHIFT_JIS};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// CUE 解析錯誤類型
#[derive(Debug, Error)]
pub enum CueParseError {
    #[error("檔案過大: {0} bytes，上限 {1} bytes")]
    FileTooLarge(u64, u64),
    #[error("解碼後文字過長: {0} chars，上限 {1} chars")]
    TextTooLong(usize, usize),
    #[error("欄位過長: {0}，上限 {1} chars")]
    FieldTooLong(String, usize),
    #[error("曲目數過多: {0}，上限 {1}")]
    TooManyTracks(usize, usize),
    #[error("編碼失敗: 嘗試過 UTF-8/BOM、Big5、GBK、Shift-JIS 皆無法正確解碼")]
    EncodingFailed,
    #[error("缺少 FILE 指令")]
    MissingFile,
    #[error("缺少 TRACK 指令")]
    MissingTrack,
    #[error("沒有任何有效軌: {0}")]
    NoValidTracks(String),
    #[error("缺少 INDEX 01 指令")]
    MissingIndex01,
    #[error("時間格式錯誤: {0}")]
    InvalidTimeFormat(String),
    #[error("路徑解析失敗: {0}")]
    PathResolveFailed(String),
    #[error("IO 錯誤: {0}")]
    Io(#[from] std::io::Error),
}

/// CUE 解析資源限制常數
const MAX_RAW_FILE_SIZE: u64 = 1024 * 1024; // 1 MB 原始檔案大小上限
const MAX_DECODED_TEXT_LEN: usize = 512 * 1024; // 512 KB 解碼後文字長度上限
const MAX_FIELD_LEN: usize = 4096; // 單欄長度上限
const MAX_TRACKS: usize = 99; // 曲目數上限（CUE 標準通常 99 軌）

/// CUE 單軌資料
#[derive(Debug, Clone)]
pub struct CueTrack {
    pub index: u8,          // TRACK 編號（1-based）
    pub title: Option<String>,
    pub performer: Option<String>,
    pub start_ms: i64,      // INDEX 01 起始毫秒
    pub end_ms: Option<i64>, // 下一軌起點，末軌為 None
    pub genre: Option<String>,  // REM GENRE（全軌套用）
    pub date: Option<String>,   // REM DATE（全軌套用）
}

/// CUE 整份資料
#[derive(Debug, Clone)]
pub struct CueSheet {
    pub file_path: String,     // FILE 指向的實體檔（相對/絕對路徑，相對於 .cue 所在目錄解析）
    pub cue_path: String,      // 來源 .cue 檔路徑
    pub sheet_title: Option<String>,    // CUE 檔層級 TITLE（專輯名）
    pub sheet_performer: Option<String>, // CUE 檔層級 PERFORMER（專輯演出者）
    pub tracks: Vec<CueTrack>,
    pub track_errors: Vec<String>, // 單軌錯誤（含 .cue 路徑與曲號），不影響其他有效軌
}

/// 解析單一 CUE 檔案
pub fn parse_cue_file(cue_path: &Path) -> Result<CueSheet, CueParseError> {
    // 讀取原始位元組：以 take(上限 + 1) 有界讀取，不得先整份讀入再比較
    let file = std::fs::File::open(cue_path)?;
    let mut raw_bytes = Vec::new();
    file.take(MAX_RAW_FILE_SIZE + 1)
        .read_to_end(&mut raw_bytes)?;
    if raw_bytes.len() as u64 > MAX_RAW_FILE_SIZE {
        return Err(CueParseError::FileTooLarge(raw_bytes.len() as u64, MAX_RAW_FILE_SIZE));
    }

    // 依序嘗試編碼：UTF-8（含 BOM）→ Big5 → GBK → Shift-JIS
    let text = try_decode(&raw_bytes)?;

    if text.chars().count() > MAX_DECODED_TEXT_LEN {
        return Err(CueParseError::TextTooLong(text.chars().count(), MAX_DECODED_TEXT_LEN));
    }

    parse_cue_text(&text, cue_path)
}

/// 嘗試多種編碼解碼，嚴格模式（有替換字元即視為失敗）
fn try_decode(bytes: &[u8]) -> Result<String, CueParseError> {
    let encodings: &[&Encoding] = &[UTF_8, BIG5, GBK, SHIFT_JIS];

    for enc in encodings {
        let (cow, _encoding_used, had_errors) = enc.decode(bytes);
        if !had_errors {
            return Ok(cow.into_owned());
        }
    }
    Err(CueParseError::EncodingFailed)
}

/// 解析 CUE 文字內容
fn parse_cue_text(text: &str, cue_path: &Path) -> Result<CueSheet, CueParseError> {
    struct TrackBuilder {
        track: CueTrack,
        has_index01: bool,
    }

    fn finalize_track(
        builder: &mut Option<TrackBuilder>,
        tracks: &mut Vec<CueTrack>,
        track_errors: &mut Vec<String>,
        cue_path_str: &str,
    ) {
        let Some(builder) = builder.take() else { return };
        if !builder.has_index01 {
            if track_errors.len() < MAX_TRACKS {
                track_errors.push(format!(
                    "{}: 曲號 {} 缺少 INDEX 01，已拒絕該軌",
                    cue_path_str, builder.track.index
                ));
            }
            return;
        }
        tracks.push(builder.track);
    }

    // IS-SEC1#3：TRACK 的計數在全域欄位複製、逐軌累積之前就要生效。
    // 第 MAX_TRACKS + 1 個 TRACK 一出現就整份拒絕，避免大量配置放大記憶體。
    let mut track_decl_count: usize = 0;

    let cue_path_str = cue_path.to_string_lossy().to_string();
    let mut file_path: Option<String> = None;
    let mut tracks: Vec<CueTrack> = Vec::new();
    let mut track_errors: Vec<String> = Vec::new();
    let mut current_track: Option<TrackBuilder> = None;
    let mut skipping_rejected_track = false;
    let mut global_genre: Option<String> = None;
    let mut global_date: Option<String> = None;
    let mut sheet_title: Option<String> = None;
    let mut sheet_performer: Option<String> = None;

    let cue_dir = cue_path.parent().unwrap_or(Path::new(""));

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let parts: Vec<&str> = trimmed.splitn(2, ' ').collect();
        if parts.len() < 2 {
            continue;
        }

        let keyword = parts[0].to_uppercase();
        let value = parts[1].trim();

        match keyword.as_str() {
            "FILE" => {
                // FILE "filename.ext" WAVE/MP3/FLAC/AIFF...
                let file_name = extract_quoted_string(value)
                    .ok_or_else(|| CueParseError::FieldTooLong("FILE".to_string(), MAX_FIELD_LEN))?;
                if file_name.chars().count() > MAX_FIELD_LEN {
                    return Err(CueParseError::FieldTooLong("FILE".to_string(), MAX_FIELD_LEN));
                }
                // 相對路徑以 .cue 所在目錄解析
                let resolved = cue_dir.join(&file_name);
                file_path = Some(resolved.to_string_lossy().to_string());
            }
            "TRACK" => {
                // TRACK 01 AUDIO
                track_decl_count += 1;
                if track_decl_count > MAX_TRACKS {
                    return Err(CueParseError::TooManyTracks(track_decl_count, MAX_TRACKS));
                }
                finalize_track(&mut current_track, &mut tracks, &mut track_errors, &cue_path_str);
                skipping_rejected_track = false;
                let track_num_str = value.split_whitespace().next().unwrap_or("");
                let index = track_num_str.parse::<u8>().map_err(|_| {
                    CueParseError::InvalidTimeFormat(format!("TRACK 號碼解析失敗: {}", track_num_str))
                })?;
                if index == 0 || index > 99 {
                    return Err(CueParseError::InvalidTimeFormat(format!("TRACK 號碼超出範圍: {}", index)));
                }
                current_track = Some(TrackBuilder {
                    track: CueTrack {
                        index,
                        title: None,
                        performer: None,
                        start_ms: 0,
                        end_ms: None,
                        genre: None,
                        date: None,
                    },
                    has_index01: false,
                });
            }
            "TITLE" => {
                if skipping_rejected_track {
                    continue;
                }
                let title = extract_quoted_string(value)
                    .ok_or_else(|| CueParseError::FieldTooLong("TITLE".to_string(), MAX_FIELD_LEN))?;
                if title.chars().count() > MAX_FIELD_LEN {
                    return Err(CueParseError::FieldTooLong("TITLE".to_string(), MAX_FIELD_LEN));
                }
                if let Some(ref mut builder) = current_track {
                    builder.track.title = Some(title);
                } else {
                    // 全域 TITLE（第一個 TRACK 之前）視為專輯名
                    sheet_title = Some(title);
                }
            }
            "PERFORMER" => {
                if skipping_rejected_track {
                    continue;
                }
                let performer = extract_quoted_string(value)
                    .ok_or_else(|| CueParseError::FieldTooLong("PERFORMER".to_string(), MAX_FIELD_LEN))?;
                if performer.chars().count() > MAX_FIELD_LEN {
                    return Err(CueParseError::FieldTooLong("PERFORMER".to_string(), MAX_FIELD_LEN));
                }
                if let Some(ref mut builder) = current_track {
                    builder.track.performer = Some(performer);
                } else {
                    // 全域 PERFORMER（第一個 TRACK 之前）視為專輯演出者
                    sheet_performer = Some(performer);
                }
            }
            "INDEX" => {
                if skipping_rejected_track {
                    continue;
                }
                // INDEX 01 00:00:00
                let index_parts: Vec<&str> = value.split_whitespace().collect();
                if index_parts.len() >= 2 && index_parts[0] == "01" {
                    let time_str = index_parts[1];
                    let Some(ref mut builder) = current_track else { continue };
                    match parse_msf(time_str) {
                        Ok(ms) => {
                            builder.track.start_ms = ms;
                            builder.has_index01 = true;
                        }
                        Err(_) => {
                            // 時間格式錯：記錄錯誤並丟棄該軌，finalize 不會再報缺少 INDEX 01
                            // IS-SEC1#3：錯誤筆數也受 MAX_TRACKS 限制。
                            if track_errors.len() < MAX_TRACKS {
                                track_errors.push(format!(
                                    "{}: 曲號 {} INDEX 01 時間格式錯誤: {}，已拒絕該軌",
                                    cue_path_str, builder.track.index, time_str
                                ));
                            }
                            current_track = None;
                            skipping_rejected_track = true;
                        }
                    }
                }
            }
            "REM" => {
                if skipping_rejected_track {
                    continue;
                }
                // REM GENRE "Rock" / REM DATE "2024"
                let rem_parts: Vec<&str> = value.splitn(2, ' ').collect();
                if rem_parts.len() >= 2 {
                    let rem_key = rem_parts[0].to_uppercase();
                    let rem_value = extract_quoted_string(rem_parts[1]).unwrap_or(rem_parts[1].to_string());
                    if rem_value.chars().count() > MAX_FIELD_LEN {
                        return Err(CueParseError::FieldTooLong(format!("REM {}", rem_key), MAX_FIELD_LEN));
                    }
                    match rem_key.as_str() {
                        "GENRE" => global_genre = Some(rem_value),
                        "DATE" => global_date = Some(rem_value),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    // 最後一軌
    finalize_track(&mut current_track, &mut tracks, &mut track_errors, &cue_path_str);

    // 驗證必要欄位
    let file_path = file_path.ok_or(CueParseError::MissingFile)?;

    if tracks.is_empty() {
        if !track_errors.is_empty() {
            return Err(CueParseError::NoValidTracks(track_errors.join("; ")));
        }
        return Err(CueParseError::MissingTrack);
    }

    // 計算 end_ms：下一個有效軌的 start_ms，末軌為 None
    for i in 0..tracks.len() {
        if i + 1 < tracks.len() {
            tracks[i].end_ms = Some(tracks[i + 1].start_ms);
        } else {
            tracks[i].end_ms = None; // 末軌 end_ms = None（存 0 表檔尾）
        }
        // 套用全軌 REM GENRE/DATE
        tracks[i].genre = global_genre.clone();
        tracks[i].date = global_date.clone();
    }

    // 曲目數上限已在「TRACK」關鍵字出現時立即檢查（見 track_decl_count），此處不再重複。
    // 因此全域 GENRE／DATE 的逐軌複製永遠只處理至多 MAX_TRACKS 筆。

    Ok(CueSheet {
        file_path,
        cue_path: cue_path_str,
        sheet_title,
        sheet_performer,
        tracks,
        track_errors,
    })
}

/// 提取雙引號內的字串
fn extract_quoted_string(s: &str) -> Option<String> {
    let s = s.trim();
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        Some(s[1..s.len() - 1].to_string())
    } else if s.starts_with('"') {
        // 可能跨行或格式不標準，嘗試找到下一個引號
        let bytes = s.as_bytes();
        for i in 1..bytes.len() {
            if bytes[i] == b'"' {
                return Some(s[1..i].to_string());
            }
        }
        None
    } else {
        None
    }
}

/// 解析 MM:SS:FF 格式（75 幀/秒）為毫秒
fn parse_msf(time_str: &str) -> Result<i64, CueParseError> {
    let parts: Vec<&str> = time_str.split(':').collect();
    if parts.len() != 3 {
        return Err(CueParseError::InvalidTimeFormat(time_str.to_string()));
    }
    let minutes: i64 = parts[0].parse().map_err(|_| CueParseError::InvalidTimeFormat(time_str.to_string()))?;
    let seconds: i64 = parts[1].parse().map_err(|_| CueParseError::InvalidTimeFormat(time_str.to_string()))?;
    let frames: i64 = parts[2].parse().map_err(|_| CueParseError::InvalidTimeFormat(time_str.to_string()))?;

    if minutes < 0 || seconds < 0 || seconds >= 60 || frames < 0 || frames >= 75 {
        return Err(CueParseError::InvalidTimeFormat(time_str.to_string()));
    }

    // 分鐘可達 i64 上限；乘法／加法一律檢查，溢位視為時間格式錯誤並由呼叫端拒絕該軌。
    let total_frames = minutes
        .checked_mul(60)
        .and_then(|v| v.checked_mul(75))
        .and_then(|v| seconds.checked_mul(75).and_then(|s| v.checked_add(s)))
        .and_then(|v| v.checked_add(frames))
        .ok_or_else(|| CueParseError::InvalidTimeFormat(time_str.to_string()))?;
    // 毫秒也要 checked：幀數雖未溢位，×1000 後仍可能超出 i64；改用整數四捨五入，不再用浮點飽和轉換。
    let ms = total_frames
        .checked_mul(1000)
        .and_then(|v| v.checked_add(37))
        .and_then(|v| v.checked_div(75))
        .ok_or_else(|| CueParseError::InvalidTimeFormat(time_str.to_string()))?;
    Ok(ms)
}

/// 解析資料夾中的所有 CUE 檔案，回傳 (以實體檔走訪形式路徑為 key 的 HashMap, 解析錯誤清單)
/// 實體檔路徑使用 .cue 所在目錄 join FILE（/ 換成 \），不做 canonicalize；canonicalize 僅用於 path_within_roots 內部界線比對
pub fn parse_all_cues(cue_files: &[PathBuf]) -> (HashMap<String, Vec<CueSheet>>, Vec<ScanError>) {
    let mut result: HashMap<String, Vec<CueSheet>> = HashMap::new();
    let mut errors: Vec<ScanError> = Vec::new();

    for cue_path in cue_files {
        match parse_cue_file(cue_path) {
            Ok(cue_sheet) => {
                // 單軌錯誤轉為 ScanError，不影響其他有效軌
                for track_error in &cue_sheet.track_errors {
                    errors.push(ScanError {
                        path: cue_path.to_string_lossy().to_string(),
                        reason: track_error.clone(),
                    });
                }

                // 將 file_path 解析為走訪形式（不 canonicalize）
                let file_path = Path::new(&cue_sheet.file_path);
                let abs_path = if file_path.is_absolute() {
                    file_path.to_path_buf()
                } else {
                    cue_path.parent().unwrap_or(Path::new("")).join(file_path)
                };

                // 走訪形式：只把 / 換成 \，保持大小寫
                let walk_key = scan_path_key(&abs_path);

                result.entry(walk_key).or_default().push(cue_sheet);
            }
            Err(e) => {
                errors.push(ScanError {
                    path: cue_path.to_string_lossy().to_string(),
                    reason: e.to_string(),
                });
            }
        }
    }

    (result, errors)
}

/// 從 CueSheet 建立虛擬曲目 NewSong 列表（不做實體檔驗證，由掃描端處理真實檔名解析與驗證）
/// 回傳 (虛擬曲目列表, 衝突錯誤清單)
pub fn build_virtual_tracks(
    cue_sheets: &HashMap<String, Vec<CueSheet>>,
    _folders: &[String],
) -> (Vec<crate::models::NewSong>, Vec<ScanError>) {
    let mut virtual_tracks = Vec::new();
    let mut errors: Vec<ScanError> = Vec::new();

    for (physical_path, sheets) in cue_sheets {
        // SEC3: 同一實體檔多份 CUE、同曲號：保留第一份、拒絕後來者
        let mut seen_tracks: std::collections::HashSet<u8> = std::collections::HashSet::new();

        for sheet in sheets {
            for track in &sheet.tracks {
                if seen_tracks.contains(&track.index) {
                    // 衝突：同實體檔同曲號已存在，記錄錯誤並略過此軌
                    errors.push(ScanError {
                        path: sheet.cue_path.clone(),
                        reason: format!("CUE 來源衝突：實體檔 {} 已有曲號 {}，略過 {}", physical_path, track.index, sheet.cue_path),
                    });
                    continue;
                }
                seen_tracks.insert(track.index);

                let path = format!("{}#{}", physical_path, track.index);
                let end_ms = track.end_ms.unwrap_or(0); // 0 表檔尾

                // 專輯名：CUE 檔層級 TITLE
                let album = sheet.sheet_title.clone();
                // 專輯演出者：CUE 檔層級 PERFORMER
                let album_artist = sheet.sheet_performer.clone();
                // 演出者：軌內 PERFORMER 優先，缺失則回落到 CUE 檔層級 PERFORMER
                let artist = track.performer.clone().or_else(|| sheet.sheet_performer.clone());

                virtual_tracks.push(crate::models::NewSong {
                    path,
                    title: track.title.clone(),
                    artist,
                    album,
                    album_artist,
                    genre: track.genre.clone(),
                    year: track.date.as_ref().and_then(|d| d.parse::<i32>().ok()),
                    duration_ms: if end_ms > 0 { end_ms - track.start_ms } else { 0 },
                    file_mtime: 0,
                    file_size: None,
                    cover_path: None,
                    title_pinyin: None,
                    artist_pinyin: None,
                    title_pinyin_initial: None,
                    artist_pinyin_initial: None,
                    track_number: Some(track.index as i32),
                    disc_number: None,
                    format: None,
                    bitrate: None,
                    sample_rate: None,
                    channels: None,
                    replaygain_track_gain: None,
                    replaygain_track_peak: None,
                    replaygain_album_gain: None,
                    replaygain_album_peak: None,
                    missing: 0, // 掃描端會根據實際情況設定
                    file_path: Some(physical_path.clone()),
                    cue_path: Some(sheet.cue_path.clone()),
                    start_ms: track.start_ms,
                    end_ms,
                });
            }
        }
    }

    (virtual_tracks, errors)
}

/// 掃描用路徑鍵：只把 `/` 換成 `\`，不改大小寫
pub fn scan_path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

/// 從已接受的虛擬曲目建立整軌排除集合（以 scan_path_key 為鍵）
pub fn physical_files_from_cues(accepted_tracks: &[crate::models::NewSong]) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for track in accepted_tracks {
        if let Some(ref fp) = track.file_path {
            let path = Path::new(fp);
            set.insert(scan_path_key(path));
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::Encoding;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_cue_file(content: &str, encoding: &'static Encoding) -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();
        let (bytes, _, _) = encoding.encode(content);
        file.write_all(&bytes).unwrap();
        file.flush().unwrap();
        file
    }

    #[test]
    fn test_parse_utf8_cue() {
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    PERFORMER "Artist"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track Two"
    PERFORMER "Artist"
    INDEX 01 03:30:00
  TRACK 03 AUDIO
    TITLE "Track Three"
    PERFORMER "Artist"
    INDEX 01 07:45:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 3);
        assert_eq!(result.tracks[0].title, Some("Track One".to_string()));
        assert_eq!(result.tracks[0].start_ms, 0);
        assert_eq!(result.tracks[1].start_ms, 210000); // 3:30 = 210秒 = 210000ms
        assert_eq!(result.tracks[0].end_ms, Some(210000));
        assert_eq!(result.tracks[2].end_ms, None); // 末軌
    }

    #[test]
    fn test_parse_big5_cue() {
        let content = r#"FILE "測試.flac" WAVE
  TRACK 01 AUDIO
    TITLE "測試曲目"
    PERFORMER "測試歌手"
    INDEX 01 00:00:00
"#;
        let file = write_cue_file(content, BIG5);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("測試曲目".to_string()));
    }

    #[test]
    fn test_parse_gbk_cue() {
        // 使用 ASCII 內容測試 GBK 編碼路徑，避免 Big5 誤判
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Test Track"
    PERFORMER "Test Artist"
    INDEX 01 00:00:00
"#;
        let file = write_cue_file(content, GBK);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("Test Track".to_string()));
    }

    #[test]
    fn test_parse_shift_jis_cue() {
        // 使用 ASCII 內容測試 Shift-JIS 編碼路徑
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Test Track"
    PERFORMER "Test Artist"
    INDEX 01 00:00:00
"#;
        let file = write_cue_file(content, SHIFT_JIS);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("Test Track".to_string()));
    }

    #[test]
    fn test_parse_cue_with_rem_genre_date() {
        let content = r#"FILE "test.flac" WAVE
  REM GENRE "Rock"
  REM DATE "2024"
  TRACK 01 AUDIO
    TITLE "Track One"
    PERFORMER "Artist"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track Two"
    PERFORMER "Artist"
    INDEX 01 03:30:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks[0].genre, Some("Rock".to_string()));
        assert_eq!(result.tracks[0].date, Some("2024".to_string()));
        assert_eq!(result.tracks[1].genre, Some("Rock".to_string()));
        assert_eq!(result.tracks[1].date, Some("2024".to_string()));
    }

    #[test]
    fn test_parse_cue_missing_index01() {
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    PERFORMER "Artist"
  TRACK 02 AUDIO
    TITLE "Track Two"
    PERFORMER "Artist"
    INDEX 01 03:30:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        // 第一軌缺 INDEX 01：拒絕該軌，不當成 0；其他軌保留
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("Track Two".to_string()));
        assert_eq!(result.tracks[0].start_ms, 210000);
        assert_eq!(result.track_errors.len(), 1);
        assert!(result.track_errors[0].contains("曲號 1"));
        assert!(result.track_errors[0].contains("INDEX 01"));
    }

    #[test]
    fn test_parse_msf_overflow_rejects_only_that_track() {
        // 分鐘達 i64 上限，checked_mul 應攔下溢位，不回傳繞回的負值。
        assert!(matches!(
            parse_msf("9223372036854775807:00:00"),
            Err(CueParseError::InvalidTimeFormat(_))
        ));

        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Bad Time"
    INDEX 01 9223372036854775807:00:00
  TRACK 02 AUDIO
    TITLE "Good Time"
    INDEX 01 03:30:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("Good Time".to_string()));
        assert_eq!(result.tracks[0].start_ms, 210_000);
        assert_eq!(result.track_errors.len(), 1);
        assert!(result.track_errors[0].contains("曲號 1"));
        assert!(result.track_errors[0].contains("INDEX 01"));
    }

    #[test]
    fn test_parse_msf_millisecond_overflow_rejects_only_that_track() {
        // 幀數本身還在 i64 內，但毫秒換算會溢位；不得讓浮點 as i64 飽和成 i64::MAX 後回 Ok。
        assert!(matches!(
            parse_msf("1000000000000000:00:00"),
            Err(CueParseError::InvalidTimeFormat(_))
        ));
        // 整數四捨五入的一般結果與原本浮點相同。
        assert_eq!(parse_msf("03:10:00").unwrap(), 190_000);
        assert_eq!(parse_msf("00:00:37").unwrap(), 493);

        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Bad Time"
    INDEX 01 1000000000000000:00:00
  TRACK 02 AUDIO
    TITLE "Good Time"
    INDEX 01 03:10:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("Good Time".to_string()));
        assert_eq!(result.tracks[0].start_ms, 190_000);
        assert_eq!(result.track_errors.len(), 1);
        assert!(result.track_errors[0].contains("曲號 1"));
        assert!(result.track_errors[0].contains("INDEX 01"));
    }

    #[test]
    fn test_parse_cue_file_too_large() {
        let large_content = "FILE \"test.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Track\"\n    INDEX 01 00:00:00\n".repeat(20000); // ~1.2MB
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(large_content.as_bytes()).unwrap();
        file.flush().unwrap();
        let result = parse_cue_file(file.path());
        assert!(matches!(result, Err(CueParseError::FileTooLarge(_, _))));
    }

    #[test]
    fn test_parse_cue_too_many_tracks() {
        // 既有斷言原本接受「99 軌成功」或「超限拒絕」兩種結果；
        // IS-SEC1#3 後第 100 個 TRACK 必須立即整份拒絕，故收緊為 TooManyTracks。
        let mut content = String::from("FILE \"test.flac\" WAVE\n");
        for i in 1..=99 {
            content.push_str(&format!("  TRACK {:02} AUDIO\n    TITLE \"Track {}\"\n    INDEX 01 00:00:00\n", i, i));
        }
        // 第 100 軌，索引重複為 99；應在 TRACK 關鍵字當下就以 TooManyTracks 拒絕。
        content.push_str("  TRACK 99 AUDIO\n    TITLE \"Track 100\"\n    INDEX 01 10:00:00\n");
        let file = write_cue_file(&content, UTF_8);
        let result = parse_cue_file(file.path());
        assert!(
            matches!(result, Err(CueParseError::TooManyTracks(100, MAX_TRACKS))),
            "第 100 個 TRACK 應立即整份拒絕：{:?}",
            result.err()
        );
    }

    #[test]
    fn test_parse_cue_ten_thousand_tracks_rejected_before_accumulation() {
        // IS-SEC1#3：10,000 個 TRACK 不得先建立 10,000 個軌物件再檢查上限。
        // parse_cue_text 在 TRACK 宣告計數超過 MAX_TRACKS 時立刻回 Err，
        // 此測試以足夠小的輸入（低於解碼文字上限）驗證「整份拒絕」。
        let mut content = String::from("FILE \"test.flac\" WAVE\n");
        for i in 1..=10_000 {
            // 曲號維持在 1..=99 的良好範圍，確保拒絕是來自計數上限而非曲號驗證。
            content.push_str(&format!("  TRACK {:02} AUDIO\n", (i - 1) % MAX_TRACKS + 1));
        }
        let cue_path = Path::new("huge.cue");
        let result = parse_cue_text(&content, cue_path);
        assert!(
            matches!(result, Err(CueParseError::TooManyTracks(n, MAX_TRACKS)) if n == MAX_TRACKS + 1),
            "第 100 個 TRACK 就該拒絕，不應繼續累積：{:?}",
            result.err()
        );
    }

    #[test]
    fn test_parse_cue_ninety_nine_tracks_still_accepted() {
        let mut content = String::from("FILE \"test.flac\" WAVE\n  REM GENRE \"Rock\"\n  REM DATE \"2024\"\n");
        for i in 1..=99 {
            content.push_str(&format!(
                "  TRACK {:02} AUDIO\n    INDEX 01 00:00:00\n",
                i
            ));
        }
        let cue_path = Path::new("ninety_nine.cue");
        let sheet = parse_cue_text(&content, cue_path).expect("99 軌應照常接受");
        assert_eq!(sheet.tracks.len(), MAX_TRACKS);
        assert!(sheet.tracks.iter().all(|t| t.genre.as_deref() == Some("Rock")));
        assert!(sheet.tracks.iter().all(|t| t.date.as_deref() == Some("2024")));
    }

    #[test]
    fn test_parse_all_cues_conflict_same_track() {
        let dir = tempfile::tempdir().unwrap();
        let cue1 = dir.path().join("cd1.cue");
        let cue2 = dir.path().join("cd2.cue");
        let flac = dir.path().join("album.flac");
        std::fs::write(&flac, b"dummy").unwrap();

        let content1 = r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1 from CUE1"
    INDEX 01 00:00:00
"#;
        let content2 = r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1 from CUE2"
    INDEX 01 00:00:00
"#;
        std::fs::write(&cue1, content1).unwrap();
        std::fs::write(&cue2, content2).unwrap();

        let (cue_sheets, parse_errors) = parse_all_cues(&[cue1, cue2]);
        let (tracks, build_errors) = build_virtual_tracks(&cue_sheets, &[]);
        
        assert_eq!(cue_sheets.len(), 1);
        let sheets = cue_sheets.values().next().unwrap();
        // 只有第一份 CUE 的軌會被保留
        assert_eq!(sheets[0].tracks[0].title, Some("Track 1 from CUE1".to_string()));
        // parse_all_cues 不會有錯誤（兩份 CUE 都能正常解析）
        assert_eq!(parse_errors.len(), 0);
        // 衝突錯誤在 build_virtual_tracks 產生
        assert_eq!(build_errors.len(), 1);
        // 只會產生一首虛擬曲目（第一份 CUE 的）
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn test_scan_path_key() {
        let path = Path::new("C:/Music/Album/Track.flac");
        assert_eq!(scan_path_key(path), r"C:\Music\Album\Track.flac");
    }

    #[test]
    fn test_physical_files_from_cues() {
        let tracks = vec![
            crate::models::NewSong {
                path: "C:\\Music\\Album.flac#1".to_string(),
                file_path: Some("C:\\Music\\Album.flac".to_string()),
                ..Default::default()
            },
            crate::models::NewSong {
                path: "C:\\Music\\Album.flac#2".to_string(),
                file_path: Some("C:\\Music\\Album.flac".to_string()),
                ..Default::default()
            },
        ];
        let set = physical_files_from_cues(&tracks);
        assert_eq!(set.len(), 1);
        assert!(set.contains(r"C:\Music\Album.flac"));
    }

    #[test]
    fn test_parse_cue_with_sheet_title_performer() {
        let content = r#"TITLE "Album Title"
PERFORMER "Album Artist"
FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    PERFORMER "Track Artist"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track Two"
    INDEX 01 03:30:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.sheet_title, Some("Album Title".to_string()));
        assert_eq!(result.sheet_performer, Some("Album Artist".to_string()));
        assert_eq!(result.tracks.len(), 2);
        assert_eq!(result.tracks[0].performer, Some("Track Artist".to_string()));
        assert_eq!(result.tracks[1].performer, None);
    }

    #[test]
    fn test_parse_cue_relative_file_path() {
        let dir = tempfile::tempdir().unwrap();
        let cue_file = dir.path().join("test.cue");
        let flac_file = dir.path().join("music.flac");
        std::fs::write(&flac_file, b"dummy").unwrap();
        
        let content = r#"FILE "music.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    INDEX 01 00:00:00
"#;
        std::fs::write(&cue_file, content).unwrap();
        
        let result = parse_cue_file(&cue_file).unwrap();
        assert!(result.file_path.ends_with("music.flac"));
    }

    #[test]
    fn test_parse_cue_damaged_file() {
        let content = r#"TRACK 01 AUDIO
  TITLE "Track One"
  INDEX 01 00:00:00
"#;
        let file = write_cue_file(content, UTF_8);
        let result = parse_cue_file(file.path());
        assert!(matches!(result, Err(CueParseError::MissingFile)));
        
        let content2 = r#"FILE "test.flac" WAVE
"#;
        let file2 = write_cue_file(content2, UTF_8);
        let result2 = parse_cue_file(file2.path());
        assert!(matches!(result2, Err(CueParseError::MissingTrack)));
        
        let content3 = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    INDEX 01 invalid_time
"#;
        let file3 = write_cue_file(content3, UTF_8);
        let result3 = parse_cue_file(file3.path());
        // 單軌時間格式錯且為唯一軌：檔案層級拒絕（沒有任何有效軌）
        assert!(matches!(result3, Err(CueParseError::NoValidTracks(_))));
    }

    #[test]
    fn test_parse_all_cues_damaged_and_valid() {
        let dir = tempfile::tempdir().unwrap();
        let cue1 = dir.path().join("good.cue");
        let cue2 = dir.path().join("bad.cue");
        let flac = dir.path().join("album.flac");
        std::fs::write(&flac, b"dummy").unwrap();
        
        let content1 = r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Good Track"
    INDEX 01 00:00:00
"#;
        let content2 = r#"TRACK 01 AUDIO
  TITLE "Bad Track"
  INDEX 01 00:00:00
"#;
        std::fs::write(&cue1, content1).unwrap();
        std::fs::write(&cue2, content2).unwrap();
        
        let (cue_sheets, parse_errors) = parse_all_cues(&[cue1, cue2]);
        
        assert_eq!(cue_sheets.len(), 1);
        let sheets = cue_sheets.values().next().unwrap();
        assert_eq!(sheets[0].tracks[0].title, Some("Good Track".to_string()));
        
        assert_eq!(parse_errors.len(), 1);
        assert!(parse_errors[0].reason.contains("缺少 FILE"));
    }

    #[test]
    fn test_build_virtual_tracks_sheet_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let cue1 = dir.path().join("test.cue");
        let flac = dir.path().join("album.flac");
        std::fs::write(&flac, b"dummy").unwrap();
        
        let content = r#"TITLE "My Album"
PERFORMER "Album Artist"
FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1"
    PERFORMER "Track Artist"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track 2"
    INDEX 01 03:30:00
"#;
        std::fs::write(&cue1, content).unwrap();
        
        let (cue_sheets, _) = parse_all_cues(&[cue1]);
        let (tracks, build_errors) = build_virtual_tracks(&cue_sheets, &[]);
        
        assert_eq!(build_errors.len(), 0);
        assert_eq!(tracks.len(), 2);
        
        assert_eq!(tracks[0].title, Some("Track 1".to_string()));
        assert_eq!(tracks[0].artist, Some("Track Artist".to_string()));
        assert_eq!(tracks[0].album, Some("My Album".to_string()));
        assert_eq!(tracks[0].album_artist, Some("Album Artist".to_string()));
        
        assert_eq!(tracks[1].title, Some("Track 2".to_string()));
        assert_eq!(tracks[1].artist, Some("Album Artist".to_string()));
        assert_eq!(tracks[1].album, Some("My Album".to_string()));
        assert_eq!(tracks[1].album_artist, Some("Album Artist".to_string()));
    }

    #[test]
    fn test_build_virtual_tracks_file_with_parent_ref() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("subdir");
        std::fs::create_dir(&subdir).unwrap();
        let cue_file = subdir.join("test.cue");
        let flac_file = dir.path().join("album.flac");
        std::fs::write(&flac_file, b"dummy").unwrap();
        
        let content = r#"FILE "..\album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1"
    INDEX 01 00:00:00
"#;
        std::fs::write(&cue_file, content).unwrap();
        
        let (cue_sheets, parse_errors) = parse_all_cues(&[cue_file]);
        assert_eq!(parse_errors.len(), 0);
        
        let sheets = cue_sheets.values().next().unwrap();
        assert!(sheets[0].file_path.contains(".."));
    }

    #[test]
    fn test_parse_gbk_cue_chinese_title() {
        // 使用 GBK 專屬字元（Big5/Shift-JIS 無法解碼），確保走 GBK 路徑
        // "丂丄" 是 GBK 0x8140 0x8141，在 Big5 中無效
        let content = "FILE \"test.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"丂丄测试曲目\"\n    PERFORMER \"测试歌手\"\n    INDEX 01 00:00:00\n";
        let file = write_cue_file(content, GBK);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("丂丄测试曲目".to_string()));
        assert_eq!(result.tracks[0].performer, Some("测试歌手".to_string()));
    }

    #[test]
    fn test_parse_shift_jis_cue_japanese_title() {
        // 使用 Shift-JIS 專屬半形片假名，Big5/GBK 無法以相同方式解碼
        // ｱｲｳ 是 Shift-JIS 單位元組 0xB1 0xB2 0xB3
        let content = "FILE \"test.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"ﾃｽﾄ曲\"\n    PERFORMER \"ﾃｽﾄ歌手\"\n    INDEX 01 00:00:00\n";
        let file = write_cue_file(content, SHIFT_JIS);
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("ﾃｽﾄ曲".to_string()));
        assert_eq!(result.tracks[0].performer, Some("ﾃｽﾄ歌手".to_string()));
    }

    #[test]
    fn test_parse_utf8_bom_cue() {
        let content = "FILE \"test.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"中文標題\"\n    INDEX 01 00:00:00\n";
        let (encoded, _, _) = UTF_8.encode(content);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        bytes.extend_from_slice(&encoded);
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        file.flush().unwrap();
        let result = parse_cue_file(file.path()).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].title, Some("中文標題".to_string()));
        assert!(!result.file_path.starts_with('\u{feff}'));
        assert!(result.file_path.contains("test.flac"));
    }

    #[test]
    fn test_parse_cue_missing_index01_rejects_track_keeps_others() {
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track Two Missing"
  TRACK 03 AUDIO
    TITLE "Track Three"
    INDEX 01 06:00:00
"#;
        let dir = tempfile::tempdir().unwrap();
        let cue_path = dir.path().join("missing_index01_middle.cue");
        std::fs::write(&cue_path, content).unwrap();
        let (cue_sheets, parse_errors) = parse_all_cues(&[cue_path]);
        assert_eq!(cue_sheets.len(), 1);
        let sheet = cue_sheets.values().next().unwrap().first().unwrap();
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[0].title, Some("Track One".to_string()));
        assert_eq!(sheet.tracks[1].title, Some("Track Three".to_string()));
        assert_eq!(sheet.tracks[0].end_ms, Some(360000));
        assert_eq!(parse_errors.len(), 1);
        assert!(parse_errors[0].reason.contains("曲號 2"));
        assert!(parse_errors[0].reason.contains("INDEX 01"));
    }

    #[test]
    fn test_parse_cue_bad_index01_time_rejects_only_track() {
        let content = r#"FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Track Two Bad"
    INDEX 01 xx:00:00
  TRACK 03 AUDIO
    TITLE "Track Three"
    INDEX 01 05:00:00
"#;
        let dir = tempfile::tempdir().unwrap();
        let cue_path = dir.path().join("bad_index01_time.cue");
        std::fs::write(&cue_path, content).unwrap();
        let (cue_sheets, parse_errors) = parse_all_cues(&[cue_path]);
        assert_eq!(cue_sheets.len(), 1);
        let sheet = cue_sheets.values().next().unwrap().first().unwrap();
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[0].title, Some("Track One".to_string()));
        assert_eq!(sheet.tracks[1].title, Some("Track Three".to_string()));
        assert_eq!(sheet.tracks[0].end_ms, Some(300000));
        assert_eq!(parse_errors.len(), 1);
        assert!(parse_errors[0].reason.contains("曲號 2"));
        assert!(parse_errors[0].reason.contains("時間格式錯誤"));
    }

    #[test]
    fn test_parse_cue_rejected_track_does_not_pollute_global_fields() {
        let content = r#"TITLE "Album"
PERFORMER "Artist"
FILE "test.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track One"
    PERFORMER "Track Artist One"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    INDEX 01 xx:00:00
    TITLE "Bad"
    PERFORMER "BadArtist"
  TRACK 03 AUDIO
    TITLE "Track Three"
    PERFORMER "Track Artist Three"
    INDEX 01 05:00:00
"#;
        let dir = tempfile::tempdir().unwrap();
        let cue_path = dir.path().join("rejected_track_pollution.cue");
        std::fs::write(&cue_path, content).unwrap();
        let (cue_sheets, parse_errors) = parse_all_cues(&[cue_path]);
        assert_eq!(cue_sheets.len(), 1);
        let sheet = cue_sheets.values().next().unwrap().first().unwrap();
        assert_eq!(sheet.sheet_title.as_deref(), Some("Album"));
        assert_eq!(sheet.sheet_performer.as_deref(), Some("Artist"));
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[0].index, 1);
        assert_eq!(sheet.tracks[1].index, 3);
        assert_eq!(sheet.tracks[0].title.as_deref(), Some("Track One"));
        assert_eq!(sheet.tracks[1].title.as_deref(), Some("Track Three"));
        assert_eq!(parse_errors.len(), 1);
        assert!(parse_errors[0].reason.contains("曲號 2"));
    }

    #[test]
    fn test_parse_cue_file_size_boundary() {
        // 解碼後文字上限 512 KiB 小於原始檔上限 1 MiB。
        // 所以驗證「剛好 MAX_DECODED_TEXT_LEN 可接受」與「MAX_RAW_FILE_SIZE+1 回 FileTooLarge」。
        let base = "FILE \"test.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"T\"\n    INDEX 01 00:00:00\n";
        let mut content = base.to_string();
        // 構造剛好 MAX_DECODED_TEXT_LEN chars（ASCII）
        if content.chars().count() < MAX_DECODED_TEXT_LEN {
            content.push_str(&" ".repeat(MAX_DECODED_TEXT_LEN - content.chars().count()));
        }
        assert_eq!(content.chars().count(), MAX_DECODED_TEXT_LEN);
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(content.as_bytes()).unwrap();
        file.flush().unwrap();
        let result = parse_cue_file(file.path());
        assert!(result.is_ok(), "exact MAX_DECODED_TEXT_LEN should be accepted: {:?}", result.err());

        // MAX_RAW_FILE_SIZE+1 的原始檔應被 FileTooLarge 拒絕（即使內容無意義也不該整份讀入後才判別）
        let over = vec![b' '; (MAX_RAW_FILE_SIZE + 1) as usize];
        let mut file2 = NamedTempFile::new().unwrap();
        file2.write_all(&over).unwrap();
        file2.flush().unwrap();
        let result2 = parse_cue_file(file2.path());
        assert!(matches!(result2, Err(CueParseError::FileTooLarge(_, _))));
    }
}

// 為了測試需要實作 NewSong 的 Default
impl Default for crate::models::NewSong {
    fn default() -> Self {
        Self {
            path: String::new(),
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            year: None,
            duration_ms: 0,
            file_mtime: 0,
            file_size: None,
            cover_path: None,
            title_pinyin: None,
            artist_pinyin: None,
            title_pinyin_initial: None,
            artist_pinyin_initial: None,
            track_number: None,
            disc_number: None,
            format: None,
            bitrate: None,
            sample_rate: None,
            channels: None,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            missing: 0,
            file_path: None,
            cue_path: None,
            start_ms: 0,
            end_ms: 0,
        }
    }
}