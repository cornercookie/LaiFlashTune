//! 章節與 CUE 編輯（P3-1 C）：在長檔目前的播放位置加分軌點，存成 P1-4 讀得懂的 .cue。
//!
//! - 一般長檔：同資料夾建 `<檔名>.cue`（已經有同名 .cue 就改那一份）。
//! - CUE 分軌：改它的 .cue，把那一軌從分軌點切成兩軌。
//! - 改既有的 .cue 之前先備份成 `.cue.bak`（已有備份就不再蓋）。寫出來是 UTF-8 加 BOM，P1-4 的解析器先試 UTF-8。
//! - 只處理一個 FILE 的 .cue；REM 只保留 GENRE、DATE。INDEX 00（前奏間隔）不保留，這點會寫在畫面上。

use std::path::{Path, PathBuf};

use crate::scanner::cue::{parse_cue_file, CueSheet, CueTrack};

/// 分軌點離其他分軌點、檔頭、檔尾至少要這麼遠。
pub const MIN_GAP_MS: i64 = 1000;

/// 毫秒換成 CUE 的 mm:ss:ff（每秒 75 格）。四捨五入到最近的格，跟解析器（也是四捨五入）對稱，
/// 讀進來再寫出去 INDEX 不會漂移。
pub fn msf(ms: i64) -> String {
    let frames_total = ((ms.max(0) as i128 * 75 + 500) / 1000) as i64;
    let (m, rest) = (frames_total / (75 * 60), frames_total % (75 * 60));
    format!("{:02}:{:02}:{:02}", m, rest / 75, rest % 75)
}

fn quote(v: &str) -> String {
    // CUE 的字串用雙引號包住，裡面不能有雙引號與換行
    format!("\"{}\"", v.replace(['"', '\r', '\n'], " ").trim())
}

fn file_type(file: &str) -> &'static str {
    match Path::new(file).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mp3") => "MP3",
        Some("aif") | Some("aiff") => "AIFF",
        _ => "WAVE",
    }
}

/// 把 CueSheet 寫成文字（不含 BOM）。
/// FILE 要寫的字串：音檔在 .cue 同一個資料夾（或底下）就寫相對路徑，整個資料夾搬家後 .cue 還能用。
fn file_ref(sheet: &CueSheet, cue_path: &Path) -> String {
    let file = Path::new(&sheet.file_path);
    if let Some(dir) = cue_path.parent() {
        if let Ok(rel) = file.strip_prefix(dir) {
            return rel.to_string_lossy().into_owned();
        }
    }
    sheet.file_path.clone()
}

pub fn render(sheet: &CueSheet, cue_path: &Path) -> String {
    let mut out = String::new();
    if let Some(g) = sheet.tracks.first().and_then(|t| t.genre.clone()) {
        out.push_str(&format!("REM GENRE {}\r\n", quote(&g)));
    }
    if let Some(d) = sheet.tracks.first().and_then(|t| t.date.clone()) {
        out.push_str(&format!("REM DATE {}\r\n", d.replace(['\r', '\n'], " ")));
    }
    if let Some(p) = &sheet.sheet_performer {
        out.push_str(&format!("PERFORMER {}\r\n", quote(p)));
    }
    if let Some(t) = &sheet.sheet_title {
        out.push_str(&format!("TITLE {}\r\n", quote(t)));
    }
    out.push_str(&format!("FILE {} {}\r\n", quote(&file_ref(sheet, cue_path)), file_type(&sheet.file_path)));
    for (i, t) in sheet.tracks.iter().enumerate() {
        out.push_str(&format!("  TRACK {:02} AUDIO\r\n", i + 1));
        if let Some(title) = &t.title {
            out.push_str(&format!("    TITLE {}\r\n", quote(title)));
        }
        if let Some(p) = &t.performer {
            out.push_str(&format!("    PERFORMER {}\r\n", quote(p)));
        }
        out.push_str(&format!("    INDEX 01 {}\r\n", msf(t.start_ms)));
    }
    out
}

/// 在 `at_ms`（實體檔裡的絕對位置）加一個分軌點。回傳新軌的編號（1 起算）。
pub fn insert_split(sheet: &mut CueSheet, at_ms: i64, title: Option<String>, duration_ms: i64) -> Result<usize, String> {
    if duration_ms <= 0 {
        return Err("不知道這首歌多長，不加分軌點".into());
    }
    if title.as_ref().is_some_and(|t| t.len() > 4096) {
        return Err("分軌名稱太長".into());
    }
    if at_ms < MIN_GAP_MS || at_ms > duration_ms - MIN_GAP_MS {
        return Err("分軌點離開頭或結尾太近（至少 1 秒）".into());
    }
    if sheet.tracks.iter().any(|t| (t.start_ms - at_ms).abs() < MIN_GAP_MS) {
        return Err("跟既有的分軌點太近（至少 1 秒）".into());
    }
    if sheet.tracks.len() >= 99 {
        return Err("CUE 最多 99 軌".into());
    }
    let pos = sheet.tracks.iter().position(|t| t.start_ms > at_ms).unwrap_or(sheet.tracks.len());
    let prev = pos.checked_sub(1).and_then(|i| sheet.tracks.get(i)).cloned();
    let new = CueTrack {
        index: 0,
        title: Some(title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("分軌 {}", pos + 1))),
        performer: prev.as_ref().and_then(|p| p.performer.clone()),
        start_ms: at_ms,
        end_ms: None,
        genre: prev.as_ref().and_then(|p| p.genre.clone()),
        date: prev.as_ref().and_then(|p| p.date.clone()),
    };
    sheet.tracks.insert(pos, new);
    renumber(sheet);
    Ok(pos + 1)
}

fn renumber(sheet: &mut CueSheet) {
    let starts: Vec<i64> = sheet.tracks.iter().map(|t| t.start_ms).collect();
    for (i, t) in sheet.tracks.iter_mut().enumerate() {
        t.index = (i + 1) as u8;
        t.end_ms = starts.get(i + 1).copied();
    }
}

/// 新的 .cue：整個檔案當第 1 軌，再加分軌點。
pub fn new_sheet(audio_path: &Path, cue_path: &Path, first_title: Option<String>, performer: Option<String>, album: Option<String>) -> CueSheet {
    let file_name = audio_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    CueSheet {
        file_path: file_name,
        cue_path: cue_path.to_string_lossy().into_owned(),
        sheet_title: album.filter(|a| !a.trim().is_empty()),
        sheet_performer: performer.clone().filter(|p| !p.trim().is_empty()),
        tracks: vec![CueTrack {
            index: 1,
            title: Some(first_title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "分軌 1".into())),
            performer: performer.filter(|p| !p.trim().is_empty()),
            start_ms: 0,
            end_ms: None,
            genre: None,
            date: None,
        }],
        track_errors: Vec::new(),
    }
}

/// 寫出 .cue（UTF-8 加 BOM）。既有的檔案先備份成 .cue.bak（已有備份就不再蓋）。
pub fn save(sheet: &CueSheet, cue_path: &Path) -> Result<Option<PathBuf>, String> {
    let mut backup = None;
    if cue_path.exists() {
        let bak = PathBuf::from(format!("{}.bak", cue_path.to_string_lossy()));
        // symlink_metadata：懸空的連結 exists() 會說沒有，這裡要當成「已經有東西」，不跟過去寫
        if std::fs::symlink_metadata(&bak).is_err() {
            let data = std::fs::read(cue_path).map_err(|e| format!("備份原本的 .cue 失敗：{e}"))?;
            crate::safefs::write_new(&bak, &data).map_err(|e| format!("備份原本的 .cue 失敗：{e}"))?;
            backup = Some(bak);
        }
    }
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(render(sheet, cue_path).as_bytes());
    // 暫存檔用只建新檔的方式寫，不覆蓋、不跟隨同名的既有檔案或連結
    let tmp = (0..100).map(|n| PathBuf::from(format!("{}.{}-{n}.tmp", cue_path.to_string_lossy(), std::process::id())))
        .find(|p| std::fs::symlink_metadata(p).is_err()).ok_or("寫 .cue 失敗：建不了暫存檔")?;
    crate::safefs::write_new(&tmp, &bytes).map_err(|e| format!("寫 .cue 失敗：{e}"))?;
    std::fs::rename(&tmp, cue_path).map_err(|e| { let _ = std::fs::remove_file(&tmp); format!("寫 .cue 失敗：{e}") })?;
    Ok(backup)
}

/// 讀既有的 .cue 並確認它指向 `audio_path`。
pub fn load_for(cue_path: &Path, audio_path: &Path) -> Result<CueSheet, String> {
    // 解析器碰到好幾個 FILE 只留最後一個；這種 .cue 改了會弄丟其他檔案的對應，不改。
    // 跟解析器一樣有上限，不整份讀
    let mut raw = Vec::new();
    {
        use std::io::Read;
        std::fs::File::open(cue_path).and_then(|f| f.take(1024 * 1024 + 1).read_to_end(&mut raw)).map_err(|e| format!("讀不了 .cue：{e}"))?;
    }
    if raw.len() > 1024 * 1024 { return Err(".cue 檔太大".into()); }
    let files = String::from_utf8_lossy(&raw).lines().filter(|l| l.trim_start().to_ascii_uppercase().starts_with("FILE ")).count();
    if files > 1 {
        return Err(format!("{} 對應好幾個音檔，這裡只改單一音檔的 .cue", cue_path.display()));
    }
    let sheet = parse_cue_file(cue_path).map_err(|e| format!("讀不了 {}：{e}", cue_path.display()))?;
    let target = cue_path.parent().unwrap_or(Path::new("")).join(&sheet.file_path);
    let same = target.to_string_lossy().to_lowercase() == audio_path.to_string_lossy().to_lowercase()
        || Path::new(&sheet.file_path).to_string_lossy().to_lowercase() == audio_path.to_string_lossy().to_lowercase();
    if !same {
        return Err(format!("{} 指向的是 {}，不是這首歌的檔案，不改它", cue_path.display(), sheet.file_path));
    }
    if !sheet.track_errors.is_empty() {
        return Err(format!("{} 有讀不懂的軌，先不改：{}", cue_path.display(), sheet.track_errors.join("；")));
    }
    Ok(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msf_format() {
        assert_eq!(msf(0), "00:00:00");
        assert_eq!(msf(1000), "00:01:00");
        assert_eq!(msf(61_500), "01:01:38", "61.5 秒＝4612.5 格，四捨五入");
        assert_eq!(msf(3_600_000), "60:00:00");
    }

    #[test]
    fn every_frame_survives_parse_then_write() {
        for f in 0..(75 * 5) {
            let s = format!("{:02}:{:02}:{:02}", f / 4500, (f / 75) % 60, f % 75);
            let ms = crate::scanner::cue::parse_msf(&s).unwrap();
            assert_eq!(msf(ms), s, "第 {f} 格");
        }
    }

    #[test]
    fn new_cue_split_round_trips_through_p14_parser() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("長檔.flac");
        std::fs::write(&audio, b"x").unwrap();
        let cue = dir.path().join("長檔.cue");
        let mut sheet = new_sheet(&audio, &cue, Some("第一段".into()), Some("歌手".into()), Some("專輯".into()));
        assert_eq!(insert_split(&mut sheet, 120_000, Some("第二段".into()), 600_000).unwrap(), 2);
        assert_eq!(insert_split(&mut sheet, 60_000, None, 600_000).unwrap(), 2, "插在中間會重新編號");
        assert!(insert_split(&mut sheet, 60_400, None, 600_000).is_err(), "太近");
        assert!(insert_split(&mut sheet, 599_500, None, 600_000).is_err(), "離結尾太近");
        assert_eq!(save(&sheet, &cue).unwrap(), None, "新檔不用備份");
        let back = load_for(&cue, &audio).unwrap();
        assert_eq!(back.tracks.len(), 3);
        assert_eq!(back.tracks.iter().map(|t| t.start_ms).collect::<Vec<_>>(), vec![0, 60_000, 120_000]);
        assert_eq!(back.tracks[0].title.as_deref(), Some("第一段"));
        assert_eq!(back.tracks[1].title.as_deref(), Some("分軌 2"));
        assert_eq!(back.tracks[2].title.as_deref(), Some("第二段"));
        assert_eq!(back.sheet_title.as_deref(), Some("專輯"));
        assert_eq!(back.tracks[1].performer.as_deref(), Some("歌手"));
        // 再改一次：原本的 .cue 會備份
        let mut again = back;
        insert_split(&mut again, 300_000, None, 600_000).unwrap();
        let bak = save(&again, &cue).unwrap().expect("備份");
        assert!(bak.is_file());
        assert_eq!(load_for(&cue, &audio).unwrap().tracks.len(), 4);
        // 已有備份就不再蓋
        assert_eq!(save(&again, &cue).unwrap(), None);
    }

    #[test]
    fn refuses_cue_for_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("a.flac");
        let cue = dir.path().join("a.cue");
        std::fs::write(&cue, "FILE \"b.flac\" WAVE\r\n  TRACK 01 AUDIO\r\n    INDEX 01 00:00:00\r\n").unwrap();
        assert!(load_for(&cue, &audio).unwrap_err().contains("不是這首歌"));
    }
}
