#[path = "cue.rs"]
pub(crate) mod cue;

use self::cue::{build_virtual_tracks, parse_all_cues, physical_files_from_cues, scan_path_key};
use crate::db::{covers_dir, diff_songs, upsert_song, UpsertOutcome};
use crate::models::{DbState, NewSong, ScanError, ScanProgress};
use crate::open_with::{mask_local_path, path_within_roots, validate_local_path};
use lofty::{AudioFile, ItemKey, Tag};
use pinyin::{to_pinyin_vec, Pinyin};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::UNIX_EPOCH;
use std::io::Read;
use tauri::{AppHandle, Emitter};
use walkdir::WalkDir;

/// 格式矩陣：掃描與右鍵開啟的副檔名清單都從這裡產生
/// P0 驗收範圍：期別欄是「P0」「AIFF 補掃描」「M4B 補」「已有」的列
const FORMAT_MATRIX: &[FormatEntry] = &[
    // MP3、MP1、MP2
    FormatEntry { ext: "mp3", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    FormatEntry { ext: "mp1", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "mp2", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // FLAC
    FormatEntry { ext: "flac", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::Existing },
    // WAV、AIFF
    FormatEntry { ext: "wav", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::Existing },
    FormatEntry { ext: "aiff", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::AiffScan },
    FormatEntry { ext: "aif", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::AiffScan },
    // Ogg Vorbis、Speex
    FormatEntry { ext: "ogg", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    FormatEntry { ext: "spx", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // Opus
    FormatEntry { ext: "opus", backend: Backend::Ffmpeg, meta: MetaBackend::Lofty, tier: Tier::P0 },
    // AAC、ALAC、M4A、M4B、MP4
    FormatEntry { ext: "aac", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    FormatEntry { ext: "m4a", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    FormatEntry { ext: "m4b", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::M4bScan },
    FormatEntry { ext: "mp4", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    FormatEntry { ext: "alac", backend: Backend::Symphonia, meta: MetaBackend::Lofty, tier: Tier::P0 },
    // APE
    FormatEntry { ext: "ape", backend: Backend::Ffmpeg, meta: MetaBackend::Lofty, tier: Tier::P0 },
    // WavPack
    FormatEntry { ext: "wv", backend: Backend::Ffmpeg, meta: MetaBackend::Lofty, tier: Tier::P0 },
    // TTA
    FormatEntry { ext: "tta", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // TAK
    FormatEntry { ext: "tak", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // Musepack
    FormatEntry { ext: "mpc", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // WMA
    FormatEntry { ext: "wma", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // DSD
    FormatEntry { ext: "dsf", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "dff", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // AC3、DTS
    FormatEntry { ext: "ac3", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "dts", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // Matroska、WebM 音訊
    FormatEntry { ext: "mka", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "webm", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // ATRAC
    FormatEntry { ext: "aa3", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "at3", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "oma", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // 模組音樂
    FormatEntry { ext: "mod", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "xm", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "it", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "s3m", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "mtm", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "umx", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "mo3", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    // MIDI（P3-6）：用使用者選的 SoundFont 先合成成 WAV，再走 symphonia。
    FormatEntry { ext: "mid", backend: Backend::Symphonia, meta: MetaBackend::Midi, tier: Tier::P0 },
    FormatEntry { ext: "midi", backend: Backend::Symphonia, meta: MetaBackend::Midi, tier: Tier::P0 },
    // 壓縮模組
    FormatEntry { ext: "mdz", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "s3z", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "xmz", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
    FormatEntry { ext: "itz", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::P0 },
        // OptimFROG - 受阻：本機 ffmpeg 沒有解碼器
        FormatEntry { ext: "ofr", backend: Backend::Ffmpeg, meta: MetaBackend::Ffprobe, tier: Tier::Blocked },
    ];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    Symphonia,
    Ffmpeg,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MetaBackend {
    Lofty,
    Ffprobe,
    /// MIDI：只讀長度（rustysynth），沒有標籤。
    Midi,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Existing,      // 已有
    P0,            // 本期驗收
    AiffScan,      // AIFF 補掃描
    M4bScan,       // M4B 補
    Blocked,       // 受阻
    Future,        // P3/P4
}

struct FormatEntry {
    ext: &'static str,
    backend: Backend,
    meta: MetaBackend,
    tier: Tier,
}

/// 取得本期驗收範圍內的所有副檔名（掃描與右鍵開啟用）
pub fn supported_extensions() -> Vec<&'static str> {
    FORMAT_MATRIX
        .iter()
        .filter(|e| matches!(e.tier, Tier::Existing | Tier::P0 | Tier::AiffScan | Tier::M4bScan))
        .map(|e| e.ext)
        .collect()
}

/// 取得本期驗收範圍內的 ffmpeg 格式副檔名
pub fn ffmpeg_extensions() -> Vec<&'static str> {
    FORMAT_MATRIX
        .iter()
        .filter(|e| matches!(e.tier, Tier::Existing | Tier::P0 | Tier::AiffScan | Tier::M4bScan) && e.backend == Backend::Ffmpeg)
        .map(|e| e.ext)
        .collect()
}

/// 取得本期驗收範圍內的 symphonia 格式副檔名
pub fn symphonia_extensions() -> Vec<&'static str> {
    FORMAT_MATRIX
        .iter()
        .filter(|e| matches!(e.tier, Tier::Existing | Tier::P0 | Tier::AiffScan | Tier::M4bScan) && e.backend == Backend::Symphonia)
        .map(|e| e.ext)
        .collect()
}

/// 檢查副檔名是否為受阻格式
pub fn is_blocked_format(ext: &str) -> bool {
    FORMAT_MATRIX.iter().any(|e| e.ext == ext && e.tier == Tier::Blocked)
}

/// 檢查副檔名是否為未來格式（P3/P4）
pub fn is_future_format(ext: &str) -> bool {
    FORMAT_MATRIX.iter().any(|e| e.ext == ext && e.tier == Tier::Future)
}

/// 取得格式的中繼資料後端（受阻格式回傳 None）
pub fn meta_backend_for(ext: &str) -> Option<MetaBackend> {
    FORMAT_MATRIX.iter()
        .find(|e| e.ext == ext && e.tier != Tier::Blocked)
        .map(|e| e.meta)
}

/// 取得格式的播放後端（受阻格式回傳 None，不會進入播放路徑）
pub fn playback_backend_for(ext: &str) -> Option<Backend> {
    FORMAT_MATRIX.iter()
        .find(|e| e.ext == ext && e.tier != Tier::Blocked)
        .map(|e| e.backend)
}

/// 封面縮圖目標尺寸
const COVER_SIZE: u32 = 200;

/// 掃描指定的音樂資料夾，建立/更新資料庫與封面縮圖。
/// 進度透過 Tauri event `scan-progress` 傳給前端。
#[tauri::command]
pub fn scan_music_folders(
    app: AppHandle,
    state: tauri::State<'_, DbState>,
    folders: Vec<String>,
) -> Result<ScanProgress, String> {
    // 第一階段：走訪所有音樂資料夾，收集音檔與 .cue 路徑
    // SE1：首次檔案系統存取前必須先驗證本機路徑
    let mut audio_files: Vec<PathBuf> = Vec::new();
    let mut cue_files: Vec<PathBuf> = Vec::new();
    let supported_exts = supported_extensions();
    for folder in &folders {
        let path = Path::new(folder);
        if validate_local_path(path).is_err() {
            continue;
        }
        if !path.is_dir() {
            continue;
        }
        for entry in WalkDir::new(path)
            .into_iter()
            .filter_entry(|e| !is_hidden(e))
            .filter_map(|e| e.ok())
        {
            let p = entry.into_path();
            // SE1：在 is_file() / metadata() 之前先驗證本機路徑，避免符號連結轉往網路
            if crate::open_with::validate_local_path(&p).is_err() {
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .unwrap_or_default();
            if ext == "cue" {
                cue_files.push(p);
            } else if is_audio_file(&p, &supported_exts) {
                audio_files.push(p);
            }
        }
    }

    // CUE 解析、真實檔名解析、安全驗證與中繼資料補齊集中在可測函式
    let cue_scan = resolve_cue_tracks(&cue_files, &folders);
    let mut scan_errors = cue_scan.errors;
    let accepted_virtual_tracks = cue_scan.accepted_tracks;
    let excluded_physical_keys = cue_scan.excluded_physical_keys;
    let parsed_cue_paths = cue_scan.parsed_cue_paths;
    let missing_track_paths = cue_scan.missing_track_paths;

    // 第二階段：取得每個音檔的 mtime + size，與 DB 做增量差比
    // 被 CUE 引用的實體檔不進入一般音檔流程。
    let file_meta: Vec<(PathBuf, i64, i64)> = audio_files
        .par_iter()
        .filter_map(|p| {
            if excluded_physical_keys.contains(&scan_path_key(p)) {
                return None;
            }
            let md = std::fs::metadata(p).ok()?;
            let mtime = md
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as i64;
            let size = md.len() as i64;
            Some((p.clone(), mtime, size))
        })
        .collect();

    let total = file_meta.len() as i64 + accepted_virtual_tracks.len() as i64;
    let scanned = AtomicI64::new(0);

    // 通知前端掃描開始
    let _ = app.emit(
        "scan-progress",
        ScanProgress {
            scanned: 0,
            total,
            current_file: "準備掃描...".to_string(),
            stage: "scanning".to_string(),
            errors: Vec::new(),
        },
    );

    let mut conn = state.conn.lock().expect("資料庫 mutex 中毒");
    let meta_for_diff: Vec<(String, i64, Option<i64>)> = file_meta
        .iter()
        .map(|(p, m, s)| (p.to_string_lossy().to_string(), *m, Some(*s)))
        .collect();
    let (need_rescan, missing) = diff_songs(&conn, &meta_for_diff).map_err(|e| e.to_string())?;

    for (path, _, _) in &meta_for_diff {
        let _ = conn.execute("UPDATE songs SET missing = 0 WHERE path = ?1", [path]);
    }
    for path in &missing {
        if path_under_folders(path, &folders) {
            let _ = conn.execute("UPDATE songs SET missing = 1 WHERE path = ?1", [path]);
        }
    }
    let existing: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT path FROM songs").map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.filter_map(Result::ok).collect()
    };
    drop(conn); // 釋放鎖，後續批次寫入再取用

    let need_set: HashMap<String, bool> = need_rescan.iter().cloned().map(|p| (p, true)).collect();

    // 新增的檔案不在 need_rescan 裡。沒有這段，第一次掃描會寫入 0 首。
    let to_process: Vec<&PathBuf> = file_meta
        .iter()
        .filter(|(p, _, _)| {
            let key = p.to_string_lossy().to_string();
            !existing.contains(&key) || need_set.contains_key(&key)
        })
        .map(|(p, _, _)| p)
        .collect();

    let results: Vec<ScanResult> = to_process
        .par_iter()
        .map(|p| {
            let n = scanned.fetch_add(1, Ordering::Relaxed) + 1;
            // 每 50 個檔案發一次進度，避免事件洪水
            if n % 50 == 0 || n == total {
                let _ = app.emit(
                    "scan-progress",
                    ScanProgress {
                        scanned: n,
                        total,
                        current_file: p.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        stage: "scanning".to_string(),
                        errors: Vec::new(),
                    },
                );
            }
            process_single_file(p)
        })
        .collect();

    // 第四階段：批次寫入資料庫（單一交易，快速）並彙整掃描錯誤清單
    let mut new_songs: Vec<NewSong> = Vec::new();
    for r in results {
        match r {
            ScanResult::Song(song, mut errs) => {
                scan_errors.append(&mut errs);
                new_songs.push(song);
            }
            ScanResult::Rejected(mut errs) => {
                scan_errors.append(&mut errs);
            }
            ScanResult::Skipped(mut errs) => {
                scan_errors.append(&mut errs);
            }
        }
    }

    let virtual_track_count = accepted_virtual_tracks.len();
    let accepted_paths: HashSet<String> = accepted_virtual_tracks
        .iter()
        .map(|t| t.path.clone())
        .collect();
    new_songs.extend(accepted_virtual_tracks);

    let mut conn = state.conn.lock().expect("資料庫 mutex 中毒");
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    for song in &new_songs {
        match upsert_song(&tx, song) {
            Ok(UpsertOutcome::Inserted(_)) | Ok(UpsertOutcome::Updated(_)) => {}
            Ok(UpsertOutcome::SourceConflict {
                song_id,
                existing_cue_path,
                incoming_cue_path,
            }) => {
                let reason = format!(
                    "CUE 來源衝突：song_id={}，既有 cue_path={}，待寫入 cue_path={}",
                    song_id, existing_cue_path, incoming_cue_path
                );
                scan_errors.push(ScanError {
                    path: mask_local_path(&song.path),
                    reason: mask_local_path(&reason),
                });
            }
            Err(e) => return Err(format!("資料庫寫入失敗: {}", e)),
        }
    }
    // 合法缺檔的虛擬曲目在 upsert 後補標 missing=1（NewSong 本身沒有 missing 欄位）。
    for path in &missing_track_paths {
        tx.execute("UPDATE songs SET missing = 1 WHERE path = ?1", [path])
            .map_err(|e| e.to_string())?;
    }
    mark_removed_cue_tracks(&tx, &parsed_cue_paths, &accepted_paths).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(conn);

    // 通知前端掃描完成，攜帶逐檔錯誤清單
    let _ = app.emit(
        "scan-progress",
        ScanProgress {
            scanned: total,
            total,
            current_file: "掃描完成".to_string(),
            stage: "finished".to_string(),
            errors: scan_errors.clone(),
        },
    );

    Ok(ScanProgress {
        scanned: total,
        total,
        current_file: format!(
            "共處理 {} 首新/變更歌曲（含 {} 首虛擬曲目）",
            new_songs.len(),
            virtual_track_count
        ),
        stage: "finished".to_string(),
        errors: scan_errors,
    })
}

/// CUE 解析與驗證結果，供掃描主流程與獨立測試共用。
#[derive(Debug)]
pub struct CueScanOutcome {
    /// 通過安全驗證並補齊中繼資料的虛擬曲目
    pub accepted_tracks: Vec<NewSong>,
    /// 應從一般音檔掃描排除的實體檔路徑鍵
    pub excluded_physical_keys: HashSet<String>,
    /// 解析、來源衝突、路徑驗證等非阻斷錯誤
    pub errors: Vec<ScanError>,
    /// 本輪成功解析過的 CUE 路徑，供重掃標記移除軌使用
    pub parsed_cue_paths: HashSet<String>,
    /// 合法但缺檔的虛擬曲目路徑；寫入後需標為 missing=1
    pub missing_track_paths: HashSet<String>,
}

/// CUE 相關錯誤統一遮蔽路徑後輸出，避免本機使用者目錄外洩。
fn cue_scan_error(path: &str, reason: impl AsRef<str>) -> ScanError {
    ScanError {
        path: mask_local_path(path),
        reason: mask_local_path(reason.as_ref()),
    }
}

/// 從 CUE 檔清單與掃描資料夾解析出虛擬曲目、排除集合與錯誤。
/// 不依賴 Tauri State，也不存取資料庫；同一實體檔只探測一次中繼資料。
pub fn resolve_cue_tracks(cue_files: &[PathBuf], folders: &[String]) -> CueScanOutcome {
    let (cue_sheets, parse_errors) = parse_all_cues(cue_files);
    let mut errors: Vec<ScanError> = parse_errors
        .into_iter()
        .map(|error| cue_scan_error(&error.path, error.reason))
        .collect();
    let parsed_cue_paths: HashSet<String> = cue_sheets
        .values()
        .flat_map(|sheets| sheets.iter().map(|sheet| sheet.cue_path.clone()))
        .collect();
    let (virtual_tracks, build_errors) = build_virtual_tracks(&cue_sheets, folders);
    errors.extend(
        build_errors
            .into_iter()
            .map(|error| cue_scan_error(&error.path, error.reason)),
    );

    let mut accepted_tracks: Vec<NewSong> = Vec::new();
    let mut seen_virtual_paths: HashSet<String> = HashSet::new();
    let mut missing_track_paths: HashSet<String> = HashSet::new();

    for mut track in virtual_tracks {
        let declared = match track.file_path.take() {
            Some(path) => path,
            None => continue,
        };
        let declared_path = Path::new(&declared);

        let resolved_path = match resolve_real_physical_path(
            declared_path,
            folders,
            &default_read_dir_entries,
        ) {
            Ok(Some(path)) => path,
            Ok(None) => declared_path.to_path_buf(),
            Err(reason) => {
                errors.push(cue_scan_error(&declared, reason));
                continue;
            }
        };

        // 解析出真實檔後直接對 resolved_path 驗證，不經 path_within_roots／canonicalize；
        // 先完成最終路徑與本機磁碟驗證才重建識別。
        if let Err(reason) = validate_resolved_local(&resolved_path, folders) {
            errors.push(cue_scan_error(&declared, reason));
            continue;
        }

        // 路徑形式維持走訪形式，不產生 \\?\ 前綴；以同一解析後路徑重建虛擬 path（保留 #曲號）與 file_path。
        let resolved_key = scan_path_key(&resolved_path);
        if let Some((_, track_index)) = track.path.rsplit_once('#') {
            track.path = format!("{resolved_key}#{track_index}");
        }
        track.file_path = Some(resolved_key);

        let (missing, error_reason) = validate_physical_file(&resolved_path, folders);
        if let Some(reason) = error_reason {
            errors.push(cue_scan_error(&declared, reason));
            continue;
        }

        // 不同大小寫的 CUE 宣告可能解析到同一實體檔與曲號，以重建後的 path 為準擋下後來者。
        if !seen_virtual_paths.insert(track.path.clone()) {
            let reason = format!(
                "CUE 來源衝突：解析後虛擬曲目路徑 {} 已存在，略過 {}",
                track.path, declared
            );
            errors.push(cue_scan_error(&track.path, reason));
            continue;
        }

        if missing == 1 {
            missing_track_paths.insert(track.path.clone());
        }
        accepted_tracks.push(track);
    }

    let (metadata_errors, rejected_physical_keys) = apply_physical_metadata(&mut accepted_tracks);
    errors.extend(metadata_errors);
    let mut excluded_physical_keys = physical_files_from_cues(&accepted_tracks);
    // 被拒絕素材的實體檔同樣排除，避免一般掃描再重複處理並產生不一致結果。
    excluded_physical_keys.extend(rejected_physical_keys);

    CueScanOutcome {
        accepted_tracks,
        excluded_physical_keys,
        errors,
        parsed_cue_paths,
        missing_track_paths,
    }
}

/// 列舉回傳的單筆結果；注入點讓測試能確認「驗證前完全沒有列舉」與「逐筆錯誤即拒絕」。
type ReadDirEntriesFn<'a> =
    dyn Fn(&Path) -> Result<Vec<Result<std::fs::DirEntry, std::io::Error>>, std::io::Error> + 'a;

fn default_read_dir_entries(dir: &Path) -> Result<Vec<Result<std::fs::DirEntry, std::io::Error>>, std::io::Error> {
    std::fs::read_dir(dir).map(|entries| entries.collect())
}

/// 在任何檔案系統存取之前，先以純字串拒絕 UNC、裝置命名空間與替代資料流。
fn reject_non_local_declared_path(declared: &Path) -> Result<(), String> {
    let raw = declared.to_string_lossy();
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err("CUE FILE 拒絕 UNC 或裝置命名空間路徑".to_string());
    }
    // 磁碟代號（C:）以外出現冒號：替代資料流或協定前綴，不得交給檔案系統解析。
    let mut chars = raw.char_indices();
    let mut drive_colon = false;
    if let Some((_, first)) = chars.next() {
        if first.is_ascii_alphabetic() {
            if let Some((_, second)) = chars.next() {
                if second == ':' {
                    drive_colon = true;
                }
            }
        }
    }
    for (index, ch) in raw.char_indices() {
        if ch == ':' && !(drive_colon && index == 1) {
            return Err("CUE FILE 拒絕含替代資料流的路徑".to_string());
        }
    }
    Ok(())
}

/// 宣告路徑在任何 exists／canonicalize／read_dir 之前的安全檢查。
fn validate_declared_path_safety(declared_path: &Path, folders: &[String]) -> Result<(), String> {
    reject_non_local_declared_path(declared_path)?;
    let parent = declared_path.parent().unwrap_or(Path::new(""));
    if !crate::open_with::raw_path_within_roots(parent, folders) {
        return Err(format!("CUE FILE 目錄不在掃描資料夾內：{}", parent.display()));
    }
    crate::open_with::validate_final_path_local(declared_path)
        .map_err(|reason| format!("CUE FILE 宣告路徑驗證失敗：{reason}"))
}

/// 解析完成後的最終驗證：resolved_path 已是最終路徑，先純字串比對掃描根目錄，
/// 再做逐層 handle 最終路徑與本機磁碟驗證。
fn validate_resolved_local(resolved_path: &Path, folders: &[String]) -> Result<(), String> {
    if !crate::open_with::raw_path_within_roots(resolved_path, folders) {
        return Err("解析後路徑不在掃描資料夾內".to_string());
    }

    crate::open_with::validate_final_path_local(resolved_path)
        .map_err(|reason| format!("解析後路徑驗證失敗：{reason}"))
}

/// 在 FILE 所在目錄找磁碟上的真實檔名。
/// Ok(None) 表示合法缺檔；Err 表示列目錄失敗、列舉項目錯誤或大小寫不明確。
fn resolve_real_physical_path(
    declared_path: &Path,
    folders: &[String],
    read_dir_entries: &ReadDirEntriesFn<'_>,
) -> Result<Option<PathBuf>, String> {
    validate_declared_path_safety(declared_path, folders)?;

    let dir = declared_path.parent().unwrap_or(Path::new(""));
    let file_name = declared_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if file_name.is_empty() {
        return Ok(None);
    }

    // 安全檢查通過後才做界線複核；path_within_roots 內部會 canonicalize。
    if !path_within_roots(dir, folders, true) {
        return Err(format!("CUE FILE 目錄不在掃描資料夾內：{}", dir.display()));
    }

    let entries =
        read_dir_entries(dir).map_err(|_| format!("無法讀取 CUE 所在目錄：{}", dir.display()))?;
    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|_| format!("列舉 CUE 所在目錄失敗：{}", dir.display()))?
            .path();
        let name = path.file_name().and_then(|value| value.to_str()).unwrap_or("");
        // 先比對檔名，再對相符候選逐層驗證，最後才查檔案類型，避免未驗證的 is_file() 觸發網路 I/O。
        if name == file_name || name.eq_ignore_ascii_case(file_name) {
            if crate::open_with::validate_local_path(&path).is_err() {
                continue;
            }
            if path.is_file() {
                candidates.push(path);
            }
        }
    }

    choose_real_physical_path(file_name, candidates, dir, false)
}

/// 純選擇邏輯：完全相同者優先；只有一個不分大小寫相符時採用；多個相符而無完全相同者拒絕。
fn choose_real_physical_path(
    file_name: &str,
    candidates: Vec<PathBuf>,
    dir: &Path,
    list_dir_failed: bool,
) -> Result<Option<PathBuf>, String> {
    if list_dir_failed {
        return Err(format!("無法讀取 CUE 所在目錄：{}", dir.display()));
    }

    let mut case_insensitive: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let name = candidate
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if name == file_name {
            return Ok(Some(candidate));
        }
        if name.eq_ignore_ascii_case(file_name) {
            case_insensitive.push(candidate);
        }
    }

    match case_insensitive.len() {
        0 => Ok(None),
        1 => Ok(case_insensitive.into_iter().next()),
        count => Err(format!(
            "CUE FILE 大小寫不明確：在 {} 中找到 {} 個同名檔案",
            dir.display(),
            count
        )),
    }
}

/// 每個實體檔的單次探測結果；封面由同檔所有虛擬曲目共用（Q5）。
struct PhysicalFileMetadata {
    mtime: i64,
    size: i64,
    meta: FfprobeMeta,
    cover_path: Option<String>,
}

/// 區分拒絕來源：只有原生 bounded reader 的拒絕要保留並排除整組虛擬曲目，
/// 舊有封面／標籤 precheck 拒絕仍沿用原本的 ffprobe 後備行為。
#[derive(Debug)]
enum LoftyMetaError {
    /// 與一般掃描相同的明確拒絕（嵌入封面、標籤超標、原生 bounded reader 拒絕）：保留錯誤並排除曲目。
    HardRejected(Vec<ScanError>),
    /// 讀取失敗等可後備的錯誤：走 ffprobe，失敗則以空中繼資料繼續。
    SoftFailure(Vec<ScanError>),
}

/// 以掃描器既有的 lofty 讀取路徑與標籤預算取得中繼資料。
/// 回傳 Ok(None) 表示格式不支援或檔案過大，交給呼叫者走 ffprobe 後備。
/// 回傳 Err 時由呼叫者依拒絕來源決定是否保留錯誤並排除曲目。
fn lofty_meta_for_scan(path: &Path, masked: &str) -> Result<Option<FfprobeMeta>, LoftyMetaError> {
    const LOFTY_MAX_FILE_SIZE: u64 = 50 * 1024 * 1024;

    // 原生格式走 vendor lofty 的 bounded reader；拒絕時不再退回一般 lofty。
    let native = match native_bounded_for_scan(path, masked) {
        Ok(value) => value,
        Err(ScanResult::Rejected(errors)) => return Err(LoftyMetaError::HardRejected(errors)),
        Err(ScanResult::Skipped(errors)) => return Err(LoftyMetaError::SoftFailure(errors)),
        Err(ScanResult::Song(_, errors)) => return Err(LoftyMetaError::SoftFailure(errors)),
    };
    let use_legacy_lofty = !matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .and_then(|e| meta_backend_for(&e)),
        Some(MetaBackend::Ffprobe | MetaBackend::Midi),
    );

    if native.is_none() && use_legacy_lofty {
        // 與 process_single_file 相同：嵌入封面與超標標籤在 lofty 讀取前拒絕。
        match has_embedded_cover_precheck(path) {
            Ok(CoverStatus::HasCover) => {
                return Err(LoftyMetaError::HardRejected(vec![ScanError {
                    path: masked.to_owned(),
                    reason: "檔案包含嵌入封面，拒絕入庫".to_string(),
                }]));
            }
            Ok(CoverStatus::NoCover) | Ok(CoverStatus::CheckFailed) | Err(_) => {}
        }
        if let Err(budget) = precheck_tag_budget(path) {
            let err = |r| vec![ScanError { path: masked.to_owned(), reason: r }];
            return Err(match budget {
                TagBudget::Over(r) => LoftyMetaError::HardRejected(err(r)),
                TagBudget::Unreadable(r) => LoftyMetaError::SoftFailure(err(r)),
            });
        }
    }

    let tagged = if let Some(tagged) = native {
        Some(tagged)
    } else if use_legacy_lofty {
        let Ok(metadata) = std::fs::metadata(path) else {
            return Ok(None);
        };
        if metadata.len() > LOFTY_MAX_FILE_SIZE {
            None
        } else {
            lofty::read_from_path(path).ok()
        }
    } else {
        None
    };
    let Some(tagged) = tagged else {
        return Ok(None);
    };

    let props = tagged.properties();
    let mut meta = FfprobeMeta {
        duration_ms: props.duration().as_millis() as i64,
        sample_rate: props.sample_rate().map(|v| v as i32),
        channels: props.channels().map(|v| v as i32),
        bitrate: props.audio_bitrate().map(|v| v as i32),
        tags: HashMap::new(),
    };

    let mut total_tag_bytes = 0usize;
    if let Some(tag) = tagged.primary_tag() {
        for (key, dst) in [
            (ItemKey::TrackTitle, "title"),
            (ItemKey::TrackArtist, "artist"),
            (ItemKey::AlbumTitle, "album"),
            (ItemKey::AlbumArtist, "album_artist"),
            (ItemKey::Genre, "genre"),
            (ItemKey::Year, "date"),
            (ItemKey::TrackNumber, "track"),
            (ItemKey::DiscNumber, "disc"),
        ] {
            if let Ok(Some(value)) = limited_tag(tag, &key, &mut total_tag_bytes) {
                meta.tags.insert(dst.to_string(), value);
            }
        }

        for (key, dst) in [
            (ItemKey::ReplayGainTrackGain, "replaygain_track_gain"),
            (ItemKey::ReplayGainTrackPeak, "replaygain_track_peak"),
            (ItemKey::ReplayGainAlbumGain, "replaygain_album_gain"),
            (ItemKey::ReplayGainAlbumPeak, "replaygain_album_peak"),
        ] {
            if let Some(value) = tag.get_string(&key) {
                let value = value.to_string();
                if !value.trim().is_empty() {
                    meta.tags.insert(dst.to_string(), value);
                }
            }
        }

        for item in tag.items() {
            if let ItemKey::Unknown(full) = item.key() {
                let full_l = full.to_ascii_lowercase();
                let short = full_l.split(':').last().unwrap_or(&full_l).to_string();
                if (short.starts_with("replaygain_") || short.starts_with("r128_"))
                    && !meta.tags.contains_key(&short)
                {
                    let value = item
                        .value()
                        .text()
                        .map(|s| s.to_string())
                        .or_else(|| item.value().locator().map(|s| s.to_string()))
                        .unwrap_or_default();
                    if !value.trim().is_empty() {
                        meta.tags.insert(short, value);
                    }
                }
            }
        }
    }

    Ok(Some(meta))
}

/// 補齊已接受曲目的檔案中繼資料、標籤回落、末軌時長、共用封面與拼音。
/// 中繼資料優先用 lofty；只有「可後備」的失敗才走 ffprobe。
/// 回傳 (明確拒絕的錯誤, 遭拒絕的實體檔路徑)；呼叫者須排除這些虛擬曲目。
fn apply_physical_metadata(tracks: &mut Vec<NewSong>) -> (Vec<ScanError>, HashSet<String>) {
    let mut by_path: HashMap<String, PhysicalFileMetadata> = HashMap::new();
    let mut errors: Vec<ScanError> = Vec::new();
    let mut rejected_paths: HashSet<String> = HashSet::new();

    for track in tracks.iter() {
        let Some(file_path) = track.file_path.as_ref() else {
            continue;
        };
        if by_path.contains_key(file_path) {
            continue;
        }
        let path = Path::new(file_path);
        let Ok(file_metadata) = std::fs::metadata(path) else {
            continue;
        };
        let mtime = file_metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let size = file_metadata.len() as i64;
        let masked = mask_local_path(file_path);
        let meta = match lofty_meta_for_scan(path, &masked) {
            Ok(Some(meta)) => meta,
            Ok(None) => match ffprobe_meta_limited(path) {
                Ok((meta, tag_errors)) => {
                    errors.extend(tag_errors);
                    meta
                }
                Err(_) => FfprobeMeta::empty(),
            },
            // 原生 bounded reader 的明確拒絕不得被 ffprobe 後備吞掉；
            // 記錄錯誤並排除整組虛擬曲目。
            Err(LoftyMetaError::HardRejected(errs)) => {
                errors.extend(errs);
                rejected_paths.insert(file_path.clone());
                continue;
            }
            // 舊有 precheck／檔案系統拒絕維持原行為，交給 ffprobe 後備，但仍套用標籤預算。
            Err(LoftyMetaError::SoftFailure(_)) => match ffprobe_meta_limited(path) {
                Ok((meta, tag_errors)) => {
                    errors.extend(tag_errors);
                    meta
                }
                Err(_) => FfprobeMeta::empty(),
            },
        };
        let cover_path = sidecar_cover_path(path);
        by_path.insert(
            file_path.clone(),
            PhysicalFileMetadata {
                mtime,
                size,
                meta,
                cover_path,
            },
        );
    }

    for track in tracks.iter_mut() {
        // 拼音一律由 CUE 最終欄位產生；缺檔時沒有檔案中繼資料也要能搜尋。
        let (title_pinyin, title_initial) = compute_pinyin(track.title.as_deref().unwrap_or(""));
        let (artist_pinyin, artist_initial) = compute_pinyin(track.artist.as_deref().unwrap_or(""));
        track.title_pinyin = if title_pinyin.is_empty() {
            None
        } else {
            Some(title_pinyin)
        };
        track.artist_pinyin = if artist_pinyin.is_empty() {
            None
        } else {
            Some(artist_pinyin)
        };
        track.title_pinyin_initial = if title_initial.is_empty() {
            None
        } else {
            Some(title_initial)
        };
        track.artist_pinyin_initial = if artist_initial.is_empty() {
            None
        } else {
            Some(artist_initial)
        };

        let Some(file_path) = track.file_path.clone() else {
            continue;
        };
        let Some(info) = by_path.get(&file_path) else {
            continue;
        };

        track.file_mtime = info.mtime;
        track.file_size = Some(info.size);
        track.format = Path::new(&file_path)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_lowercase());
        track.sample_rate = info.meta.sample_rate;
        track.channels = info.meta.channels;
        track.bitrate = info.meta.bitrate;
        track.cover_path = info.cover_path.clone();

        track.replaygain_track_gain = info
            .meta
            .tags
            .get("replaygain_track_gain")
            .and_then(|value| parse_gain_db(Some(value)));
        track.replaygain_track_peak = info
            .meta
            .tags
            .get("replaygain_track_peak")
            .and_then(|value| parse_peak(Some(value)));
        track.replaygain_album_gain = info
            .meta
            .tags
            .get("replaygain_album_gain")
            .and_then(|value| parse_gain_db(Some(value)));
        track.replaygain_album_peak = info
            .meta
            .tags
            .get("replaygain_album_peak")
            .and_then(|value| parse_peak(Some(value)));
        if track.replaygain_track_gain.is_none() {
            if let Some(value) = info.meta.tags.get("r128_track_gain") {
                track.replaygain_track_gain = parse_r128_gain(value);
            }
        }
        if track.replaygain_album_gain.is_none() {
            if let Some(value) = info.meta.tags.get("r128_album_gain") {
                track.replaygain_album_gain = parse_r128_gain(value);
            }
        }

        // CUE 資料優先；缺欄才回落到檔案標籤。
        if track.title.is_none() {
            track.title = info.meta.tags.get("title").cloned();
        }
        if track.artist.is_none() {
            track.artist = info.meta.tags.get("artist").cloned();
        }
        if track.album.is_none() {
            track.album = info.meta.tags.get("album").cloned();
        }
        if track.genre.is_none() {
            track.genre = info.meta.tags.get("genre").cloned();
        }
        if track.year.is_none() {
            track.year = info
                .meta
                .tags
                .get("date")
                .and_then(|value| value.parse::<i32>().ok());
        }

        // 末軌沒有 CUE 終點時，用檔案總長扣除起點。
        if track.end_ms == 0 && info.meta.duration_ms > track.start_ms {
            track.duration_ms = info.meta.duration_ms - track.start_ms;
        }
    }

    tracks.retain(|track| {
        track
            .file_path
            .as_ref()
            .map(|path| !rejected_paths.contains(path))
            .unwrap_or(true)
    });
    (errors, rejected_paths)
}

/// 封面取整軌所在資料夾的側載圖，所有虛擬曲目共用同一路徑。
/// SE7 仍不載入嵌入封面，因此這裡只處理資料夾內的獨立封面檔。
pub(crate) fn sidecar_cover_path(physical_path: &Path) -> Option<String> {
    let dir = physical_path.parent()?;
    for name in [
        "cover.jpg",
        "folder.jpg",
        "album.jpg",
        "cover.png",
        "folder.png",
        "album.png",
    ] {
        let candidate = dir.join(name);
        if validate_local_path(&candidate).is_err() {
            continue;
        }
        if candidate.is_file() {
            return Some(scan_path_key(&candidate));
        }
    }
    None
}

/// 重掃時只把移除的虛擬曲目標為 missing=1，不刪除列，保留 song_id 與歌單引用。
fn mark_removed_cue_tracks(
    tx: &rusqlite::Transaction<'_>,
    parsed_cue_paths: &HashSet<String>,
    accepted_paths: &HashSet<String>,
) -> rusqlite::Result<()> {
    if parsed_cue_paths.is_empty() {
        return Ok(());
    }

    let placeholders = parsed_cue_paths
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = if accepted_paths.is_empty() {
        format!("SELECT path FROM songs WHERE cue_path IN ({})", placeholders)
    } else {
        let accepted_placeholders = accepted_paths
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "SELECT path FROM songs WHERE cue_path IN ({}) AND path NOT IN ({})",
            placeholders, accepted_placeholders
        )
    };
    let mut params: Vec<&dyn rusqlite::ToSql> = parsed_cue_paths
        .iter()
        .map(|path| path as &dyn rusqlite::ToSql)
        .collect();
    params.extend(
        accepted_paths
            .iter()
            .map(|path| path as &dyn rusqlite::ToSql),
    );

    let removed: Vec<String> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for path in removed {
        tx.execute("UPDATE songs SET missing = 1 WHERE path = ?1", [&path])?;
    }
    Ok(())
}

/// 驗證實體檔路徑合法性與界線，回傳 (missing, error_reason)。
fn validate_physical_file(physical_path: &Path, folders: &[String]) -> (i32, Option<String>) {
    if !path_within_roots(physical_path, folders, true) {
        return (1, Some("路徑不在掃描資料夾內".to_string()));
    }

    if physical_path.exists() {
        if validate_local_path(physical_path).is_err() {
            return (
                1,
                Some("路徑驗證失敗（非本機路徑或重解析點指向網路）".to_string()),
            );
        }
        (0, None)
    } else {
        let mut current = physical_path.to_path_buf();
        while !current.exists() {
            if !current.pop() {
                return (
                    1,
                    Some("無法找到存在的上層目錄進行驗證".to_string()),
                );
            }
        }
        if validate_local_path(&current).is_err() {
            return (
                1,
                Some("上層目錄驗證失敗（非本機路徑或重解析點指向網路）".to_string()),
            );
        }
        (1, None)
    }
}

/// ffprobe 探測結果（SP5 後備、SE6 上限）
struct FfprobeMeta {
    duration_ms: i64,
    sample_rate: Option<i32>,
    channels: Option<i32>,
    bitrate: Option<i32>,
    tags: HashMap<String, String>,
}

impl FfprobeMeta {
    fn empty() -> Self {
        Self {
            duration_ms: 0,
            sample_rate: None,
            channels: None,
            bitrate: None,
            tags: HashMap::new(),
        }
    }
}

fn normalize_ffprobe_tag_key(raw: &str) -> String {
    let key = raw.to_ascii_lowercase();
    let short = key.split(':').last().unwrap_or(&key);
    if short.starts_with("replaygain_") || short.starts_with("r128_") {
        short.to_string()
    } else {
        key
    }
}

fn collect_limited_ffprobe_tags(
    masked_path: &str,
    value: &serde_json::Value,
    audio_stream: &serde_json::Value,
) -> (HashMap<String, String>, Vec<ScanError>) {
    let mut tags = HashMap::new();
    let mut errors = Vec::new();
    let mut total_tag_bytes = 0usize;
    let mut saw_over_budget = false;

    let mut push_tag = |raw_key: &str, raw_value: &str, saw_over_budget: &mut bool| {
        if *saw_over_budget {
            return;
        }
        let key = normalize_ffprobe_tag_key(raw_key);
        if tags.contains_key(&key) {
            return;
        }
        if raw_value.len() > TAG_FIELD_MAX {
            errors.push(ScanError {
                path: masked_path.to_owned(),
                reason: "ffprobe 標籤欄位超過大小上限，已捨棄".to_string(),
            });
            return;
        }
        if total_tag_bytes + raw_value.len() > TAG_TOTAL_MAX {
            *saw_over_budget = true;
            errors.push(ScanError {
                path: masked_path.to_owned(),
                reason: "ffprobe 標籤總長超過上限，已捨棄後續欄位".to_string(),
            });
            return;
        }
        total_tag_bytes += raw_value.len();
        tags.insert(key, raw_value.to_string());
    };

    if let Some(fmt_tags) = value["format"]["tags"].as_object() {
        for (k, v) in fmt_tags {
            if let Some(s) = v.as_str() {
                push_tag(k, s, &mut saw_over_budget);
            }
        }
    }
    if !saw_over_budget {
        if let Some(stream_tags) = audio_stream["tags"].as_object() {
            for (k, v) in stream_tags {
                if let Some(s) = v.as_str() {
                    push_tag(k, s, &mut saw_over_budget);
                }
            }
        }
    }

    (tags, errors)
}

/// ffprobe 後備中繼資料（SE6：64 KB / 10 秒上限）
/// 只要聲道數（P3-1 D：ffmpeg 後備解碼時保留單聲道）。
pub(crate) fn probe_channels(path: &Path) -> Option<i32> {
    ffprobe_meta(path).ok().and_then(|m| m.channels)
}

fn ffprobe_meta(path: &Path) -> Result<FfprobeMeta, String> {
    ffprobe_meta_limited(path).map(|(meta, _)| meta)
}

/// ffprobe 後備中繼資料，套用與一般掃描相同的 4 KiB/16 KiB 標籤預算。
fn ffprobe_meta_limited(path: &Path) -> Result<(FfprobeMeta, Vec<ScanError>), String> {
    let masked = mask_local_path(&path.to_string_lossy());
    // 先開檔驗證並取最終路徑，持有 handle 到 ffprobe 啟動完成；失敗直接拒絕，不退回原始路徑。
    let file = crate::open_with::open_validated_file(path).map_err(|e| e.to_string())?;
    let final_path = crate::open_with::get_final_path_from_handle(&file).map_err(|e| e.to_string())?;
    let ffprobe_path = crate::tools::locate("ffprobe.exe")
        .map(|(p, _, _)| p)
        .ok_or("找不到 ffprobe")?;
    let value = crate::audio_decode::ffprobe_json_with_handle(&ffprobe_path, &final_path, file)?;

    let streams = value["streams"].as_array().ok_or("無音訊串流")?;
    let audio_stream = streams.iter().find(|s| s["codec_type"] == "audio").ok_or("無音訊串流")?;

    let sample_rate = audio_stream["sample_rate"]
        .as_str()
        .and_then(|s| s.parse::<i32>().ok());
    let channels = audio_stream["channels"].as_u64().map(|v| v as i32);
    let bitrate = audio_stream["bit_rate"]
        .as_str()
        .and_then(|s| s.parse::<i32>().ok())
        .or_else(|| {
            value["format"]["bit_rate"]
                .as_str()
                .and_then(|s| s.parse::<i32>().ok())
        });
    let duration = value["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse::<f64>().ok())
        .unwrap_or(0.0);
    let duration_ms = (duration * 1000.0) as i64;

    let (tags, tag_errors) = collect_limited_ffprobe_tags(&masked, &value, audio_stream);

    Ok((
        FfprobeMeta {
            duration_ms,
            sample_rate,
            channels,
            bitrate,
            tags,
        },
        tag_errors,
    ))
}

/// SE7：標籤大小上限（單欄 4 KB、總計 16 KB），超長則截斷並記錯誤
const TAG_FIELD_MAX: usize = 4 * 1024;
const TAG_TOTAL_MAX: usize = 16 * 1024;
pub(crate) const SAMPLE_RATE_MIN: i32 = 8000;
pub(crate) const SAMPLE_RATE_MAX: i32 = 384000;
pub(crate) const CHANNELS_MIN: i32 = 1;
pub(crate) const CHANNELS_MAX: i32 = 8;

/// SE7：掃描單一檔案的結果契約
#[derive(Debug, Clone)]
pub enum ScanResult {
    /// 正常入庫，攜帶非阻斷錯誤（如單欄超長捨棄）
    Song(NewSong, Vec<ScanError>),
    /// 拒絕入庫（封面預檢拒絕、取樣率/聲道非法、封包超標、總標籤超標等），錯誤仍彙整
    Rejected(Vec<ScanError>),
    /// 檔案系統層級跳過（路徑驗證失敗、metadata 讀取失敗），攜帶錯誤供前端顯示
    Skipped(Vec<ScanError>),
}

/// SE7：封面預檢的三態結果。無法驗證時採拒絕路徑，不視為「沒有封面」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverStatus {
    NoCover,      // 確定沒有嵌入封面
    HasCover,     // 偵測到嵌入封面
    CheckFailed,  // 無法驗證（開檔失敗、短讀、未知格式、解析失敗）
}

fn has_embedded_cover_precheck(path: &Path) -> Result<CoverStatus, String> {
    let Ok(mut file) = std::fs::File::open(path) else {
        // 無法開啟檔案 = 檔案系統層級失敗，非業務拒絕；回傳 CheckFailed 由呼叫者決定
        return Ok(CoverStatus::CheckFailed);
    };
    let mut header = [0u8; 16];
    if file.read_exact(&mut header).is_err() {
        return Ok(CoverStatus::CheckFailed);
    }

    // FLAC：fLaC 標頭後接 metadata block，類型 6 = PICTURE。
    // 第一個 metadata block 標頭在 offset 4（fLaC 四位元組之後）。
    if &header[0..4] == b"fLaC" {
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(4)).map_err(|e| format!("FLAC 定位失敗: {e}"))?;
        return scan_flac_picture(&mut file);
    }

    // MP3 ID3v2："ID3" 標頭，掃描 frame 尋找 APIC
    if &header[0..3] == b"ID3" {
        return scan_id3v2_apic(&mut file, &header);
    }

    // MP4：ftyp box，掃描 box 尋找 covr
    if &header[4..8] == b"ftyp" {
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(0)).map_err(|e| format!("MP4 定位失敗: {e}"))?;
        return scan_mp4_covr(&mut file, 0, 2 * 1024 * 1024, 0);
    }

    // 未知格式：無法預先偵測封面，fail-open，交由 lofty/ffprobe 後續處理
    Ok(CoverStatus::NoCover)
}

/// 掃描 FLAC metadata block 尋找 PICTURE（block type 6）。
/// file 位置應已定位到第一個 metadata block 標頭（offset 4）。
fn scan_flac_picture(file: &mut std::fs::File) -> Result<CoverStatus, String> {
    use std::io::Read;
    let mut last = false;
    while !last {
        let mut bh = [0u8; 1];
        if file.read_exact(&mut bh).is_err() {
            return Err("讀取 FLAC block 標頭失敗".to_string());
        }
        last = bh[0] & 0x80 != 0;
        let block_type = bh[0] & 0x7f;
        let mut size_buf = [0u8; 3];
        if file.read_exact(&mut size_buf).is_err() {
            return Err("讀取 FLAC block 大小失敗".to_string());
        }
        let size = u32::from_be_bytes([0, size_buf[0], size_buf[1], size_buf[2]]) as u64;
        if block_type == 6 {
            // PICTURE 區塊存在，視為有嵌入封面
            return Ok(CoverStatus::HasCover);
        }
        // 跳過此 block 內容
        let mut remaining = size;
        let mut buf = [0u8; 8192];
        while remaining > 0 {
            let take = remaining.min(buf.len() as u64) as usize;
            if file.read_exact(&mut buf[..take]).is_err() {
                return Err("跳過 FLAC block 內容失敗".to_string());
            }
            remaining -= take as u64;
        }
    }
    Ok(CoverStatus::NoCover)
}

/// 掃描 ID3v2 frame 尋找 APIC（封面圖片 frame）。
/// file 位置已在檔案開頭，header 為前 16 bytes；需先 seek 到 offset 10（標頭長度）再走訪 frame。
fn scan_id3v2_apic(file: &mut std::fs::File, header: &[u8; 16]) -> Result<CoverStatus, String> {
    use std::io::{Read, Seek, SeekFrom};
    // ID3v2 標頭大小（synchsafe integer，4 bytes，7 bits per byte）
    let b0 = header[6] as u32;
    let b1 = header[7] as u32;
    let b2 = header[8] as u32;
    let b3 = header[9] as u32;
    let tag_size = (b0 << 21) | (b1 << 14) | (b2 << 7) | b3;
    let tag_size = tag_size as u64;
    // ID3v2 標頭長度固定 10 bytes，frame 從 offset 10 開始
    file.seek(SeekFrom::Start(10)).map_err(|e| format!("ID3v2 定位失敗: {e}"))?;
    let mut remaining = tag_size.saturating_sub(10);
    let mut buf = [0u8; 10];
    while remaining >= 10 {
        if file.read_exact(&mut buf).is_err() {
            return Err("讀取 ID3v2 frame 標頭失敗".to_string());
        }
        let frame_id = &buf[0..4];
        if frame_id == b"APIC" {
            return Ok(CoverStatus::HasCover);
        }
        let frame_size = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as u64;
        let _flags = u16::from_be_bytes([buf[8], buf[9]]);
        if frame_size == 0 {
            break;
        }
        let skip = frame_size.min(remaining);
        let mut skipped = 0;
        let mut tmp = [0u8; 8192];
        while skipped < skip {
            let take = (skip - skipped).min(tmp.len() as u64) as usize;
            if file.read_exact(&mut tmp[..take]).is_err() {
                return Err("跳過 ID3v2 frame 內容失敗".to_string());
            }
            skipped += take as u64;
        }
        remaining = remaining.saturating_sub(skip);
    }
    Ok(CoverStatus::NoCover)
}

/// 掃描 MP4 box 尋找 covr（封面 box），支援巢狀 box 走訪。
/// file 位置應已定位到起始位置；limit 為掃描上限位元組數；depth 為遞迴深度上限，防止惡意巢狀 box 導致棧溢位（DoS）。
fn scan_mp4_covr(file: &mut std::fs::File, start: u64, limit: u64, depth: u32) -> Result<CoverStatus, String> {
    use std::io::{Read, Seek, SeekFrom};
    const MAX_DEPTH: u32 = 16;
    if depth >= MAX_DEPTH {
        return Err("MP4 container 巢狀過深，採拒絕路徑".to_string());
    }
    let mut pos = start;
    let end = start.saturating_add(limit);
    let mut header = [0u8; 8];
    while pos < end {
        if file.seek(SeekFrom::Start(pos)).is_err() {
            return Err("MP4 box 定位失敗".to_string());
        }
        if file.read_exact(&mut header).is_err() {
            break;
        }
        let size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        if size == 0 {
            // size == 0 表示本 box 佔用至檔案/父 box 結尾，無法推導下一個 box 位置，停止掃描
            break;
        }
        if size < 8 {
            return Err("MP4 box 大小異常".to_string());
        }
        // 檢查 type 是否為 covr（4 bytes ASCII）
        if header[4] == b'c' && header[5] == b'o' && header[6] == b'v' && header[7] == b'r' {
            return Ok(CoverStatus::HasCover);
        }
        // 若是 container box（moov/meta/ilst/trak 等），遞迴走訪子 box
        let box_type = &header[4..8];
        let is_container = matches!(box_type, b"moov" | b"meta" | b"ilst" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"edts");
        if is_container && size > 8 {
            let child_start = pos.saturating_add(8);
            let child_len = size.saturating_sub(8);
            match scan_mp4_covr(file, child_start, child_len, depth.saturating_add(1))? {
                CoverStatus::HasCover => return Ok(CoverStatus::HasCover),
                CoverStatus::CheckFailed => return Err("MP4 container 掃描失敗".to_string()),
                CoverStatus::NoCover => {}
            }
        }
        let next = size.saturating_sub(8);
        pos = pos.saturating_add(8).saturating_add(next);
        if pos > end {
            break;
        }
    }
    Ok(CoverStatus::NoCover)
}

/// 標籤預算預檢。`Over` 為超標（明確拒絕），`Unreadable` 為讀取失敗（可後備）。
enum TagBudget { Over(String), Unreadable(String) }
fn precheck_tag_budget(path: &Path) -> Result<(), TagBudget> {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Err(TagBudget::Unreadable("無法開啟檔案".to_string()));
    };
    let mut header = [0u8; 16];
    if file.read_exact(&mut header).is_err() {
        return Err(TagBudget::Unreadable("無法讀取檔案標頭".to_string()));
    }

    // ID3v2：標頭第 6-9 bytes 為 tag size（synchsafe，7 bits per byte）
    if &header[0..3] == b"ID3" {
        let b0 = header[6] as u32;
        let b1 = header[7] as u32;
        let b2 = header[8] as u32;
        let b3 = header[9] as u32;
        let tag_size = (b0 << 21) | (b1 << 14) | (b2 << 7) | b3;
        if tag_size as usize > TAG_TOTAL_MAX {
            return Err(TagBudget::Over(format!(
                "標籤宣告總大小 {} bytes 超過上限 {} bytes",
                tag_size, TAG_TOTAL_MAX
            ))) ;
        }
        return Ok(());
    }

    // FLAC：解析 metadata block，累計 VORBIS_COMMENT（類型 4）大小
    if &header[0..4] == b"fLaC" {
        use std::io::{Seek, SeekFrom};
        if file.seek(SeekFrom::Start(4)).is_err() {
            return Err(TagBudget::Unreadable("FLAC 定位失敗".to_string()));
        }
        let mut last = false;
        let mut total_comments = 0usize;
        while !last {
            let mut bh = [0u8; 1];
            if file.read_exact(&mut bh).is_err() {
                return Err(TagBudget::Unreadable("無法讀取 FLAC block 標頭".to_string()));
            }
            last = bh[0] & 0x80 != 0;
            let block_type = bh[0] & 0x7f;
            let mut size_buf = [0u8; 3];
            if file.read_exact(&mut size_buf).is_err() {
                return Err(TagBudget::Unreadable("無法讀取 FLAC block 大小".to_string()));
            }
            let size = u32::from_be_bytes([0, size_buf[0], size_buf[1], size_buf[2]]) as usize;
            if block_type == 4 {
                total_comments += size;
                if total_comments > TAG_TOTAL_MAX {
                    return Err(TagBudget::Over(format!(
                        "標籤宣告總大小 {} bytes 超過上限 {} bytes",
                        total_comments, TAG_TOTAL_MAX
                    ))) ;
                }
            }
            // 跳過此 block 內容
            let mut remaining = size;
            let mut buf = [0u8; 8192];
            while remaining > 0 {
                let take = remaining.min(buf.len()) as usize;
                if file.read_exact(&mut buf[..take]).is_err() {
                    return Err(TagBudget::Unreadable("跳過 FLAC block 內容失敗".to_string()));
                }
                remaining -= take;
            }
        }
        return Ok(());
    }

    // MP4：ftyp header，標籤大小難以僅靠檔案標頭準確判斷，fail-open，交由 lofty/ffprobe 後續處理
    if &header[4..8] == b"ftyp" {
        return Ok(());
    }

    // 未知格式：無法預先判斷標籤大小，fail-open，交由 lofty/ffprobe 後續處理
    Ok(())
}

fn parse_gain_db(s: Option<&String>) -> Option<f32> {
    let v = s?.trim().trim_end_matches("dB").trim().trim_end_matches("db").trim();
    let n: f32 = v.parse().ok()?;
    if !n.is_finite() || n < -60.0 || n > 60.0 { None } else { Some(n) }
}

fn parse_r128_gain(s: &str) -> Option<f32> {
    let n: i16 = s.trim().parse().ok()?;
    let v = n as f32 / 256.0 + 5.0;
    if !v.is_finite() || v < -60.0 || v > 60.0 { None } else { Some(v) }
}

fn parse_peak(s: Option<&String>) -> Option<f32> {
    let n: f32 = s?.trim().parse().ok()?;
    if !n.is_finite() || n <= 0.0 || n > 2.0 { None } else { Some(n) }
}

fn limited_tag(tag: &Tag, key: &ItemKey, total: &mut usize) -> Result<Option<String>, bool> {
    // Ok(None)：欄位不存在，不是超限；Err(_)：超過預算，記錄 ScanError；Ok(Some(s))：正常
    let Some(s) = tag.get_string(&key).map(|s| s.to_string()) else {
        return Ok(None);
    };
    if s.len() > TAG_FIELD_MAX {
        return Err(true); // 單欄超長
    }
    if *total + s.len() > TAG_TOTAL_MAX {
        return Err(true); // 總長超標
    }
    *total += s.len();
    Ok(Some(s))
}

/// 處理單一音樂檔案。沒有標籤或時長讀不到仍入庫，用檔名當歌名，失敗記入錯誤清單。
fn native_bounded_for_scan(path: &std::path::Path, masked: &str) -> Result<Option<lofty::TaggedFile>, ScanResult> {
    use std::io::{Read, Seek};
    let skipped = || ScanResult::Skipped(vec![ScanError {path: masked.to_owned(),reason:"無法讀取音訊標頭".into()}]);

    let mut f = crate::open_with::open_validated_file(path).map_err(|_| skipped())?;

    let metadata = f.metadata().map_err(|_| skipped())?;
    if metadata.len() > 50 * 1024 * 1024 {
        return Ok(None);
    }

    let mut buf = [0u8; 4];
    f.rewind().map_err(|_| skipped())?;
    f.read_exact(&mut buf).map_err(|_| skipped())?;

    f.rewind().map_err(|_| skipped())?;
    let (result, reason) = match &buf {
        b"fLaC" => (lofty::flac::scan::read_native_flac_for_scan(&mut f).map(Some), "FLAC 中繼資料無效"),
        b"OggS" => (lofty::ogg::scan::read_ogg_for_scan(&mut f), "Ogg 中繼資料無效"),
        b"MAC " => (lofty::ape::read_ape_for_scan(&mut f).map(Some), "APE 中繼資料無效"),
        b"wvpk" => (lofty::wavpack::read_wavpack_for_scan(&mut f).map(Some), "WavPack 中繼資料無效"),
        b"RIFF" | b"FORM" => (lofty::iff::scan::read_iff_for_scan(&mut f), "WAV／AIFF 中繼資料無效"),
        _ if &buf[..3] == b"ID3" || (buf[0] == 0xff && (buf[1] & 0xe0) == 0xe0) => {
            let kind = lofty::Probe::new(&mut f).guess_file_type()
                .map_err(|_| skipped())?.file_type();
            f.rewind().map_err(|_| skipped())?;
            match kind {
                Some(lofty::FileType::MPEG) => (lofty::mpeg::read_mpeg_for_scan(&mut f).map(Some), "MP3 中繼資料無效"),
                Some(lofty::FileType::AAC) => (lofty::aac::read_adts_for_scan(&mut f).map(Some), "AAC 中繼資料無效"),
                Some(lofty::FileType::FLAC) => (lofty::flac::scan::read_native_flac_for_scan(&mut f).map(Some), "FLAC 中繼資料無效"),
                Some(lofty::FileType::APE) => (lofty::ape::read_ape_for_scan(&mut f).map(Some), "APE 中繼資料無效"),
                _ => return Ok(None),
            }
        }
        _ => {
            if metadata.len() < 8 {
                return Ok(None);
            }
            let mut header = [0; 8];
            f.read_exact(&mut header).map_err(|_| skipped())?;
            if &header[4..8] != b"ftyp" {
                return Ok(None);
            }
            f.rewind().map_err(|_| skipped())?;
            (lofty::mp4::scan::read_mp4_for_scan(&mut f).map(Some), "MP4 中繼資料無效")
        }
    };
    result.map_err(|_| ScanResult::Rejected(vec![ScanError {
        path: masked.to_owned(),
        reason: reason.to_owned(),
    }]))
}

fn process_single_file(path: &Path) -> ScanResult {
    // XF2：錯誤輸出統一使用遮蔽後的本機路徑，每檔只計算一次共用。
    // 檔案系統存取與 NewSong 的曲庫路徑仍使用原始路徑，不受遮蔽影響。
    let masked_path = crate::open_with::mask_local_path(&path.to_string_lossy());
    // SE1：首次檔案系統存取前必須先驗證本機路徑
    if validate_local_path(path).is_err() {
        return ScanResult::Skipped(vec![ScanError {
            path: masked_path.clone(),
            reason: "路徑驗證失敗，跳過".to_string(),
        }]);
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return ScanResult::Skipped(vec![ScanError {
            path: masked_path.clone(),
            reason: "無法讀取檔案 metadata，跳過".to_string(),
        }]);
    };
    let Ok(modified) = metadata.modified() else {
        return ScanResult::Skipped(vec![ScanError {
            path: masked_path.clone(),
            reason: "無法讀取檔案修改時間，跳過".to_string(),
        }]);
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return ScanResult::Skipped(vec![ScanError {
            path: masked_path.clone(),
            reason: "檔案修改時間異常，跳過".to_string(),
        }]);
    };
    let mtime = duration.as_millis() as i64;
    let size = metadata.len() as i64;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("未命名").to_string();
    let format = path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).filter(|e| !e.is_empty());

    let mut errors = Vec::new();

    let native = match native_bounded_for_scan(path, &masked_path) {
        Ok(result) => result,
        Err(outcome) => return outcome,
    };
    let use_legacy_lofty = !matches!(
        format.as_deref().and_then(meta_backend_for), Some(MetaBackend::Ffprobe | MetaBackend::Midi),
    );
    if native.is_none() && use_legacy_lofty {
        // SE7：封面預檢（在 lofty::read_from_path 之前偵測嵌入圖片；偵測到則直接拒絕入庫）
        match has_embedded_cover_precheck(path) {
            Ok(CoverStatus::HasCover) => {
                errors.push(ScanError {
                    path: masked_path.clone(),
                    reason: "檔案包含嵌入封面，拒絕入庫".to_string(),
                });
                return ScanResult::Rejected(errors);
            }
            // NoCover / CheckFailed：fail-open，交由 lofty/ffprobe 後續處理；驗證失敗不自動拒絕
            Ok(CoverStatus::NoCover) | Ok(CoverStatus::CheckFailed) | Err(_) => {}
        }

        // SE7：配置前標籤大小預檢（在 lofty::read_from_path 之前；總標籤超標則拒絕整檔）
        if let Err(budget) = precheck_tag_budget(path) {
            let reason = match budget { TagBudget::Over(r) | TagBudget::Unreadable(r) => r };
            errors.push(ScanError { path: masked_path.clone(), reason });
            return ScanResult::Rejected(errors);
        }
    }

    let mut duration_ms = 0i64;
    let mut sample_rate: Option<i32> = None;
    let mut channels: Option<i32> = None;
    let mut bitrate: Option<i32> = None;
    let mut tags: HashMap<String, String> = HashMap::new();
    let mut total_tag_bytes: usize = 0;

    const LOFTY_MAX_FILE_SIZE: u64 = 50 * 1024 * 1024; // 50 MB

    // 嘗試 lofty 讀取（≤ 50 MB，且未偵測到嵌入封面）
    let lofty_result = if native.is_some() {
        native
    } else if use_legacy_lofty && metadata.len() <= LOFTY_MAX_FILE_SIZE {
        lofty::read_from_path(path).ok()
    } else {
        None
    };

    let lofty_ok = if let Some(tagged) = lofty_result {
        let props = tagged.properties();
        duration_ms = props.duration().as_millis() as i64;
        // 不使用 .filter(|v| *v > 0) 過濾零值，保留原始值以便驗證
        sample_rate = props.sample_rate().map(|v| v as i32);
        channels = props.channels().map(|v| v as i32);
        bitrate = props.audio_bitrate().map(|v| v as i32);
        if let Some(tag) = tagged.primary_tag() {
            for (key, dst) in [
                (ItemKey::TrackTitle, "title"),
                (ItemKey::TrackArtist, "artist"),
                (ItemKey::AlbumTitle, "album"),
                (ItemKey::AlbumArtist, "album_artist"),
                (ItemKey::Genre, "genre"),
                (ItemKey::Year, "date"),
                (ItemKey::TrackNumber, "track"),
                (ItemKey::DiscNumber, "disc"),
            ] {
                match limited_tag(tag, &key, &mut total_tag_bytes) {
                    Ok(Some(s)) => {
                        tags.insert(dst.to_string(), s);
                    }
                    Ok(None) => {
                        // 欄位不存在，不是超限，不記錄錯誤
                    }
                    Err(_) => {
                        // 第二層裁切：單欄超長或總長超標，記錄 ScanError，繼續其他欄位
                        // XF2：reason 不回顯標籤鍵名，改用靜態訊息
                        errors.push(ScanError {
                            path: masked_path.clone(),
                            reason: "標籤欄位超過大小上限，已捨棄".to_string(),
                        });
                    }
                }
            }

            // ReplayGain 專用 ItemKey（ID3/APE/Vorbis）
            for (key, dst) in [
                (ItemKey::ReplayGainTrackGain, "replaygain_track_gain"),
                (ItemKey::ReplayGainTrackPeak, "replaygain_track_peak"),
                (ItemKey::ReplayGainAlbumGain, "replaygain_album_gain"),
                (ItemKey::ReplayGainAlbumPeak, "replaygain_album_peak"),
            ] {
                if let Some(s) = tag.get_string(&key) {
                    let s = s.to_string();
                    if !s.trim().is_empty() {
                        tags.insert(dst.to_string(), s);
                    }
                }
            }

            // MP4 / Opus 等 Unknown 鍵
            for item in tag.items() {
                if let ItemKey::Unknown(full) = item.key() {
                    let full_l = full.to_ascii_lowercase();
                    let short = full_l.split(':').last().unwrap_or(&full_l).to_string();
                    if (short.starts_with("replaygain_") || short.starts_with("r128_"))
                        && !tags.contains_key(&short)
                    {
                        let val = item
                            .value()
                            .text()
                            .map(|s| s.to_string())
                            .or_else(|| item.value().locator().map(|s| s.to_string()))
                            .unwrap_or_default();
                        if !val.trim().is_empty() {
                            tags.insert(short, val);
                        }
                    }
                }
            }
        }
        true
    } else {
        false
    };

    // MIDI（P3-6）：長度由 rustysynth 解析；合成固定 44.1 kHz 雙聲道。沒有標籤，歌名用檔名。
    let is_midi = format.as_deref().and_then(meta_backend_for) == Some(MetaBackend::Midi);
    if is_midi {
        match crate::midi::probe_duration_ms(path) {
            Ok(ms) => {
                duration_ms = ms;
                sample_rate = Some(crate::midi::SAMPLE_RATE as i32);
                channels = Some(2);
            }
            Err(reason) => {
                errors.push(ScanError { path: masked_path.clone(), reason });
                return ScanResult::Rejected(errors);
            }
        }
    }

    // ffprobe 後備（lofty 失敗或 >50 MB；標籤套用相同 4 KB/16 KB 預算，SE2）
    if !lofty_ok && !is_midi {
        match ffprobe_meta_limited(path) {
            Ok((meta, tag_errors)) => {
                errors.extend(tag_errors);
                tags.extend(meta.tags);
                duration_ms = meta.duration_ms;
                sample_rate = meta.sample_rate;
                channels = meta.channels;
                bitrate = meta.bitrate;
            }
            Err(e) => {
                // XF2：ffprobe 錯誤字串皆為既定的通用訊息（找不到執行檔、逾時、配額、JSON 解析失敗等），
                // 不含子程序原始輸出，直接沿用
                errors.push(ScanError {
                    path: masked_path.clone(),
                    reason: e,
                });
                return ScanResult::Rejected(errors);
            }
        }
    }

    // SE7：取樣率與聲道驗證（先檢查 0 值再檢查範圍；非法值拒絕入庫）
    let mut rejected = false;
    match sample_rate {
        Some(0) => {
            errors.push(ScanError {
                path: masked_path.clone(),
                reason: "取樣率為 0，視為非法值".to_string(),
            });
            rejected = true;
        }
        Some(sr) if sr < SAMPLE_RATE_MIN || sr > SAMPLE_RATE_MAX => {
            errors.push(ScanError {
                path: masked_path.clone(),
                reason: format!("取樣率 {sr} Hz 超出有效範圍"),
            });
            rejected = true;
        }
        _ => {}
    }
    match channels {
        Some(0) => {
            errors.push(ScanError {
                path: masked_path.clone(),
                reason: "聲道為 0，視為非法值".to_string(),
            });
            rejected = true;
        }
        Some(ch) if ch < CHANNELS_MIN || ch > CHANNELS_MAX => {
            errors.push(ScanError {
                path: masked_path.clone(),
                reason: format!("聲道 {ch} 超出有效範圍"),
            });
            rejected = true;
        }
        _ => {}
    }
    if rejected {
        return ScanResult::Rejected(errors);
    }

    let title = tags.remove("title").filter(|s| !s.trim().is_empty()).or(Some(stem));
    let artist = tags.remove("artist");
    let album = tags.remove("album");
    let album_artist = tags.remove("album_artist");
    let genre = tags.remove("genre");
    let year = tags.remove("date").and_then(|s| s.parse::<i32>().ok());
    let track_number = tag_number(tags.get("track").map(|s| s.as_str()));
    let disc_number = tag_number(tags.get("disc").map(|s| s.as_str()));

    // ReplayGain 解析
    let mut rg_track_gain = parse_gain_db(tags.get("replaygain_track_gain"));
    let rg_track_peak = parse_peak(tags.get("replaygain_track_peak"));
    let mut rg_album_gain = parse_gain_db(tags.get("replaygain_album_gain"));
    let rg_album_peak = parse_peak(tags.get("replaygain_album_peak"));
    if rg_track_gain.is_none() {
        if let Some(v) = tags.get("r128_track_gain") {
            rg_track_gain = parse_r128_gain(v);
        }
    }
    if rg_album_gain.is_none() {
        if let Some(v) = tags.get("r128_album_gain") {
            rg_album_gain = parse_r128_gain(v);
        }
    }


    let (title_pinyin, title_pinyin_initial) = compute_pinyin(title.as_deref().unwrap_or(""));
    let (artist_pinyin, artist_pinyin_initial) = compute_pinyin(artist.as_deref().unwrap_or(""));

    ScanResult::Song(
        NewSong {
            path: path.to_string_lossy().to_string(),
            title,
            artist,
            album,
            album_artist,
            genre,
            year,
            duration_ms,
            file_mtime: mtime,
            file_size: Some(size),
            cover_path: None, // SE7：不載入嵌入封面
            title_pinyin: if title_pinyin.is_empty() { None } else { Some(title_pinyin) },
            artist_pinyin: if artist_pinyin.is_empty() { None } else { Some(artist_pinyin) },
            title_pinyin_initial: if title_pinyin_initial.is_empty() { None } else { Some(title_pinyin_initial) },
            artist_pinyin_initial: if artist_pinyin_initial.is_empty() { None } else { Some(artist_pinyin_initial) },
            track_number,
            disc_number,
            format,
            file_path: None,
            cue_path: None,
            start_ms: 0,
            end_ms: 0,
            bitrate,
            sample_rate,
            channels,
            replaygain_track_gain: rg_track_gain,
            replaygain_track_peak: rg_track_peak,
            replaygain_album_gain: rg_album_gain,
            replaygain_album_peak: rg_album_peak,
        },
        errors,
    )
}

fn tag_number(raw: Option<&str>) -> Option<i32> {
    let head = raw?.split(['/', ';']).next()?.trim();
    let n: i32 = head.parse().ok()?;
    if n <= 0 { None } else { Some(n) }
}

fn path_under_folders(path: &str, folders: &[String]) -> bool {
    let norm = path.replace('/', "\\").to_lowercase();
    folders.iter().any(|folder| {
        let mut prefix = folder.replace('/', "\\");
        if !prefix.ends_with('\\') {
            prefix.push('\\');
        }
        norm.starts_with(&prefix.to_lowercase())
    })
}

/// 從嵌入封面圖片產生 200x200 JPG 縮圖，儲存於 data/covers/，回傳縮圖路徑。
#[allow(dead_code)]
fn generate_cover_thumbnail(image_data: &[u8], source_path: &Path) -> Option<String> {
    cover_thumbnail_into(&covers_dir(), image_data, source_path)
}

/// 同上，但可以指定資料夾（測試與標籤編輯用）。
pub(crate) fn cover_thumbnail_into(cover_dir: &Path, image_data: &[u8], source_path: &Path) -> Option<String> {
    let img = image::load_from_memory(image_data).ok()?;
    // JPEG 不能存透明通道，先轉成 RGB。
    let img = image::DynamicImage::ImageRgb8(img.resize(COVER_SIZE, COVER_SIZE, image::imageops::FilterType::Triangle).to_rgb8());
    let hash = path_hash(source_path);
    let out_path = cover_dir.join(format!("{}.jpg", hash));
    img.save_with_format(&out_path, image::ImageFormat::Jpeg).ok()?;
    Some(out_path.to_string_lossy().to_string())
}

/// 計算拼音與拼音首字母（例如：周杰倫 -> zhoujielun / zjl）。
pub(crate) fn compute_pinyin(text: &str) -> (String, String) {
    if text.is_empty() {
        return (String::new(), String::new());
    }
    let pinyin: String = to_pinyin_vec(text, Pinyin::plain).join(" ");
    let initial: String = to_pinyin_vec(text, Pinyin::first_letter).join("");
    (pinyin, initial)
}

fn path_hash(path: &Path) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

fn is_audio_file(path: &Path, supported_exts: &[&str]) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => supported_exts.contains(&ext.to_lowercase().as_str()),
        None => false,
    }
}

fn is_hidden(entry: &walkdir::DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .map(|s| s.starts_with('.'))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::get_song;

    #[test]
    fn test_format_matrix_extensions() {
        let exts = supported_extensions();
        // 基本格式應該都在
        assert!(exts.contains(&"mp3"));
        assert!(exts.contains(&"flac"));
        assert!(exts.contains(&"wav"));
        assert!(exts.contains(&"aiff"));
        assert!(exts.contains(&"ogg"));
        assert!(exts.contains(&"opus"));
        assert!(exts.contains(&"m4a"));
        assert!(exts.contains(&"m4b"));
        assert!(exts.contains(&"ape"));
        assert!(exts.contains(&"wv"));
        assert!(exts.contains(&"tta"));
        
        // 受阻格式不應該在
        assert!(!exts.contains(&"ofr"));
        assert!(exts.contains(&"mid"), "P3-6 起 MIDI 可掃描");
        assert!(!exts.contains(&"cda"));
    }

    #[test]
    fn midi_scans_with_duration_and_filename_title() {
        let dir = tempfile::tempdir().unwrap();
        let mid = dir.path().join("小步舞曲.mid");
        std::fs::write(&mid, crate::midi::testdata::midi(960)).unwrap();
        match process_single_file(&mid) {
            ScanResult::Song(song, errs) => {
                assert!(errs.is_empty(), "{errs:?}");
                assert_eq!(song.duration_ms, 1000);
                assert_eq!(song.title.as_deref(), Some("小步舞曲"));
            }
            other => panic!("MIDI 應該入庫：{:?}", match other { ScanResult::Rejected(e) | ScanResult::Skipped(e) => e, _ => vec![] }),
        }
        let bad = dir.path().join("bad.mid");
        std::fs::write(&bad, b"MThd\0\0").unwrap();
        assert!(matches!(process_single_file(&bad), ScanResult::Rejected(_)));
        assert_eq!(playback_backend_for("mid"), Some(Backend::Symphonia));
        assert_eq!(meta_backend_for("midi"), Some(MetaBackend::Midi));
    }

    #[test]
    fn test_meta_backend_for() {
        assert_eq!(meta_backend_for("mp3"), Some(MetaBackend::Lofty));
        assert_eq!(meta_backend_for("flac"), Some(MetaBackend::Lofty));
        assert_eq!(meta_backend_for("ape"), Some(MetaBackend::Lofty));
        assert_eq!(meta_backend_for("tta"), Some(MetaBackend::Ffprobe));
        assert_eq!(meta_backend_for("wma"), Some(MetaBackend::Ffprobe));
        assert_eq!(meta_backend_for("ofr"), None);
    }

    #[test]
    fn test_playback_backend_for() {
        assert_eq!(playback_backend_for("mp3"), Some(Backend::Symphonia));
        assert_eq!(playback_backend_for("flac"), Some(Backend::Symphonia));
        assert_eq!(playback_backend_for("ape"), Some(Backend::Ffmpeg));
        assert_eq!(playback_backend_for("wma"), Some(Backend::Ffmpeg));
    }

    #[test]
    fn test_is_blocked_format() {
        assert!(is_blocked_format("ofr"));
        assert!(!is_blocked_format("mp3"));
        assert!(!is_blocked_format("flac"));
    }

    #[test]
    fn test_precheck_tag_budget_id3_oversized() {
        use std::io::Write;
        use std::fs::File;
        // 建立一個 ID3v2 標頭，tag size = 20000 bytes（> 16 KB = 16384）
        // synchsafe 編碼 20000 = 0x00 0x01 0x1C 0x20
        let mut id3_header = b"ID3\x03\x00\x00\x00\x01\x1c\x20".to_vec();
        id3_header.resize(16, 0); // 補充到 16 bytes 以滿足 read_exact
        let path = std::env::temp_dir().join(format!("se7_test_oversized_{}.id3", std::process::id()));
        {
            let mut f = File::create(&path).expect("建立測試檔案失敗");
            f.write_all(&id3_header).expect("寫入測試檔案失敗");
        }
        let result = precheck_tag_budget(&path);
        assert!(result.is_err(), "超過 16 KB 的標籤應回傳 Err");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_precheck_tag_budget_id3_within_limit() {
        use std::io::Write;
        use std::fs::File;
        // 建立一個 ID3v2 標頭，tag size = 1000 bytes（< 16 KB = 16384）
        // synchsafe 編碼 1000 = 0x00 0x00 0x07 0xD8
        let mut id3_header = b"ID3\x03\x00\x00\x00\x00\x00\x07\xd8".to_vec();
        id3_header.resize(16, 0); // 補充到 16 bytes 以滿足 read_exact
        let path = std::env::temp_dir().join(format!("se7_test_within_{}.id3", std::process::id()));
        {
            let mut f = File::create(&path).expect("建立測試檔案失敗");
            f.write_all(&id3_header).expect("寫入測試檔案失敗");
        }
        let result = precheck_tag_budget(&path);
        assert!(result.is_ok(), "未超過 16 KB 的標籤應回傳 Ok");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_limited_tag_oversized_field() {
        let oversized = "x".repeat(TAG_FIELD_MAX + 1);
        let within = "ok".to_string();

        assert!(TAG_FIELD_MAX == 4 * 1024);
        assert!(TAG_TOTAL_MAX == 16 * 1024);
        assert!(oversized.len() > TAG_FIELD_MAX);
        assert!(within.len() <= TAG_FIELD_MAX);
        assert!(within.len() <= TAG_TOTAL_MAX);
    }

    #[test]
    fn test_collect_limited_ffprobe_tags_applies_budget() {
        let oversized = "v".repeat(TAG_FIELD_MAX + 1);
        let value = serde_json::json!({
            "format": {
                "tags": {
                    "title": oversized,
                    "artist": "Artist"
                }
            }
        });
        let audio = serde_json::json!({
            "tags": {
                "album": "Album"
            }
        });
        let (tags, errors) = collect_limited_ffprobe_tags("masked.flac", &value, &audio);
        assert!(!tags.contains_key("title"));
        assert_eq!(tags.get("artist").map(String::as_str), Some("Artist"));
        assert_eq!(tags.get("album").map(String::as_str), Some("Album"));
        assert!(errors.iter().any(|e| e.reason.contains("超過大小上限")));
    }

    /// XF2：早期拒絕（遠端路徑）時，ScanError.path 應為遮蔽後路徑，不外洩使用者目錄。
    /// 選 UNC 路徑是因為 validate_local_path 的步驟 1 在任何檔案系統存取前就以字串檢查拒絕，
    /// 測試結果與本機暫存檔或使用者檔案無關，任何環境下都一致。
    #[test]
    fn test_process_single_file_masks_path_on_early_unsupported() {
        let path = Path::new(r"\\server\Users\alice\Music\song.mp3");
        match process_single_file(path) {
            ScanResult::Skipped(errors) => {
                assert_eq!(errors.len(), 1, "遠端路徑應產生一筆 Skipped 錯誤");
                assert_eq!(
                    errors[0].path,
                    r"\\server\Users\%USER%\Music\song.mp3",
                    "使用者目錄應遮蔽為 %USER%"
                );
                assert_eq!(errors[0].reason, "路徑驗證失敗，跳過");
            }
            other => panic!("遠端路徑應走 Skipped，實際為 {:?}", other),
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生跨頁註解的 Ogg Vorbis 與 Opus"]
    fn bounded_ogg_scan_keeps_normal_tags_after_discarding_long_comments() {
        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        let metadata = folder.path().join("normal.ffmetadata");
        std::fs::write(&metadata, format!(
            ";FFMETADATA1\ncomment={}\ntitle=Ogg scan fixture\nREPLAYGAIN_TRACK_GAIN=-7.25 dB\n",
            "q".repeat(270 * 1024),
        )).unwrap();

        for (name, codec) in [("comments.ogg", "libvorbis"), ("comments.opus", "libopus")] {
            let path = folder.path().join(name);
            let mut generate = std::process::Command::new(&ffmpeg);
            generate.args([
                "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.3", "-f", "ffmetadata", "-i",
            ]).arg(&metadata).args(["-map_metadata", "1", "-c:a", codec]).arg(&path)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                generate.creation_flags(0x0800_0000);
            }
            assert!(generate.status().unwrap().success(), "failed to generate {name}");
            assert!(path.metadata().unwrap().len() > 256 * 1024);
            let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
            let tag = tagged.primary_tag().unwrap();
            assert_eq!(tag.get_string(&lofty::ItemKey::TrackTitle), Some("Ogg scan fixture"));
            assert_eq!(tag.get_string(&lofty::ItemKey::Comment), None);
            assert!(tagged.properties().audio_bitrate().is_some_and(|bitrate| bitrate <= 256));

            match process_single_file(&path) {
                ScanResult::Song(song, errors) => {
                    assert!(errors.is_empty());
                    assert_eq!(song.title.as_deref(), Some("Ogg scan fixture"));
                    assert_eq!(song.sample_rate, Some(48_000));
                    assert_eq!(song.channels, Some(1));
                    assert_eq!(song.replaygain_track_gain, Some(-7.25));
                    assert!((290..=310).contains(&song.duration_ms), "{name}: {}", song.duration_ms);
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生帶有正常 APEv2 標籤的 WavPack"]
    fn bounded_ape_tags_keep_wavpack_audio_properties_and_short_fields() {
        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fixture.wv");
        let comment = format!("comment={}", "w".repeat(8_192));
        let mut generate = std::process::Command::new(&ffmpeg);
        generate.args([
            "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
            "sine=frequency=440:sample_rate=48000:duration=0.3", "-c:a", "wavpack",
            "-metadata", &comment, "-metadata", "title=WavPack scan fixture",
            "-metadata", "REPLAYGAIN_TRACK_GAIN=-6.5 dB",
        ]).arg(&path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            generate.creation_flags(0x0800_0000);
        }
        assert!(generate.status().unwrap().success());
        let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.get_string(&lofty::ItemKey::Comment), None);
        match process_single_file(&path) {
            ScanResult::Song(song, errors) => {
                assert!(errors.is_empty());
                assert_eq!(song.title.as_deref(), Some("WavPack scan fixture"));
                assert_eq!(song.sample_rate, Some(48_000));
                assert_eq!(song.channels, Some(1));
                assert_eq!(song.replaygain_track_gain, Some(-6.5));
                assert_eq!(song.duration_ms, 300);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生合成 ID3v2.3 與 ID3v2.4 MP3"]
    fn bounded_id3_tags_keep_mpeg_title_and_properties() {
        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        for version in ["3", "4"] {
            let path = folder.path().join(format!("fixture-v{version}.mp3"));
            let comment = format!("comment={}", "m".repeat(8_192));
            let mut generate = std::process::Command::new(&ffmpeg);
            generate.args([
                "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=440:sample_rate=44100:duration=0.3", "-c:a", "libmp3lame",
                "-id3v2_version", version, "-metadata", &comment, "-metadata", "title=MP3 scan fixture",
                "-metadata", "REPLAYGAIN_TRACK_GAIN=-5.0 dB",
            ]).arg(&path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                generate.creation_flags(0x0800_0000);
            }
            assert!(generate.status().unwrap().success());
            let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
            let tag = tagged.primary_tag().unwrap();
            assert_eq!(tag.get_string(&lofty::ItemKey::Comment), None);
            match process_single_file(&path) {
                ScanResult::Song(song, errors) => {
                    assert!(errors.is_empty());
                    assert_eq!(song.title.as_deref(), Some("MP3 scan fixture"));
                    assert_eq!(song.sample_rate, Some(44_100));
                    assert_eq!(song.channels, Some(1));
                    assert_eq!(song.replaygain_track_gain, Some(-5.0));
                    assert!((285..=370).contains(&song.duration_ms));
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生合成 WAV 與 AIFF"]
    fn bounded_iff_scan_keeps_audio_properties_and_short_id3_fields() {
        use lofty::TagExt;

        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        let mut tags = lofty::Tag::new(lofty::TagType::ID3v2);
        assert!(tags.insert_text(lofty::ItemKey::TrackTitle, "IFF scan fixture".into()));
        assert!(tags.insert_text(lofty::ItemKey::Comment, "t".repeat(8_192)));
        let mut tag_bytes = Vec::new();
        tags.dump_to(&mut tag_bytes).unwrap();
        assert!(tag_bytes.len() > 4_096);

        for (name, codec, little_endian) in [
            ("tagged.wav", "pcm_s16le", true),
            ("tagged.aiff", "pcm_s16be", false),
        ] {
            let path = folder.path().join(name);
            let mut generate = std::process::Command::new(&ffmpeg);
            generate.args([
                "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.3", "-c:a", codec,
            ]).arg(&path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                generate.creation_flags(0x0800_0000);
            }
            assert!(generate.status().unwrap().success());
            let size_bytes = |size: usize| {
                let size = u32::try_from(size).unwrap();
                if little_endian { size.to_le_bytes() } else { size.to_be_bytes() }
            };
            let mut audio = std::fs::read(&path).unwrap();
            audio.extend_from_slice(b"ID3 ");
            audio.extend_from_slice(&size_bytes(tag_bytes.len()));
            audio.extend_from_slice(&tag_bytes);
            if tag_bytes.len() % 2 != 0 {
                audio.push(0);
            }
            let size = size_bytes(audio.len() - 8);
            audio[4..8].copy_from_slice(&size);
            std::fs::write(&path, audio).unwrap();
            let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
            assert_eq!(tagged.primary_tag().unwrap().get_string(&lofty::ItemKey::Comment), None);
            match process_single_file(&path) {
                ScanResult::Song(song, errors) => {
                    assert!(errors.is_empty());
                    assert_eq!(song.title.as_deref(), Some("IFF scan fixture"));
                    assert_eq!(song.sample_rate, Some(48_000));
                    assert_eq!(song.channels, Some(1));
                    assert_eq!(song.duration_ms, 300);
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生有標題、曲號及封面的正常 AAC"]
    fn bounded_mp4_scan_keeps_aac_properties_without_reading_cover_or_long_comment() {
        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fixture.m4a");
        let artwork = folder.path().join("fixture.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([40, 80, 120])).save(&artwork).unwrap();
        let comment = format!("comment={}", "p".repeat(8_192));
        let mut generate = std::process::Command::new(&ffmpeg);
        generate.args([
            "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
            "sine=frequency=440:sample_rate=48000:duration=0.3", "-i",
        ]).arg(&artwork).args([
            "-map", "0:a", "-map", "1:v", "-c:a", "aac", "-c:v", "png",
            "-disposition:v", "attached_pic", "-movflags", "+faststart",
            "-metadata", &comment, "-metadata", "title=MP4 scan fixture", "-metadata", "track=2/7",
        ]).arg(&path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            generate.creation_flags(0x0800_0000);
        }
        assert!(generate.status().unwrap().success());
        let default_tags = lofty::read_from_path(&path).unwrap();
        let original = default_tags.primary_tag().unwrap();
        assert!(!original.pictures().is_empty());
        assert_eq!(original.get_string(&lofty::ItemKey::TrackNumber), Some("2"));
        let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert!(tag.pictures().is_empty());
        assert_eq!(tag.get_string(&lofty::ItemKey::Comment), None);
        match process_single_file(&path) {
            ScanResult::Song(song, errors) => {
                assert!(errors.is_empty());
                assert_eq!(song.title.as_deref(), Some("MP4 scan fixture"));
                assert_eq!(song.track_number, Some(2));
                assert_eq!(song.sample_rate, Some(48_000));
                assert_eq!(song.channels, Some(1));
                assert!((290..=350).contains(&song.duration_ms));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    #[ignore = "需要本機 FFmpeg 產生標準 ADTS AAC 與原生 FLAC"]
    fn bounded_scan_keeps_audio_properties_with_external_id3_prefixes() {
        use lofty::TagExt;

        let ffmpeg = crate::tools::locate("ffmpeg.exe").unwrap().0;
        let folder = tempfile::tempdir().unwrap();
        let mut tags = lofty::Tag::new(lofty::TagType::ID3v2);
        assert!(tags.insert_text(lofty::ItemKey::TrackTitle, "ID3 prefix fixture".into()));
        assert!(tags.insert_text(lofty::ItemKey::Comment, "l".repeat(8_192)));
        let mut prefix = Vec::new();
        tags.dump_to(&mut prefix).unwrap();
        for (name, codec, format) in [
            ("prefixed.aac", "aac", "adts"),
            ("prefixed.flac", "flac", "flac"),
        ] {
            let path = folder.path().join(name);
            let mut generate = std::process::Command::new(&ffmpeg);
            generate.args([
                "-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.3", "-c:a", codec, "-f", format,
            ]).arg(&path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                generate.creation_flags(0x0800_0000);
            }
            assert!(generate.status().unwrap().success());
            let mut file_bytes = prefix.clone();
            file_bytes.extend_from_slice(&std::fs::read(&path).unwrap());
            std::fs::write(&path, file_bytes).unwrap();

            let tagged = native_bounded_for_scan(&path, "fixture").unwrap().unwrap();
            let id3 = tagged.tag(lofty::TagType::ID3v2).unwrap();
            assert_eq!(id3.get_string(&lofty::ItemKey::TrackTitle), Some("ID3 prefix fixture"));
            assert_eq!(id3.get_string(&lofty::ItemKey::Comment), None);
            match process_single_file(&path) {
                ScanResult::Song(song, errors) => {
                    assert!(errors.is_empty());
                    assert_eq!(song.sample_rate, Some(48_000));
                    assert_eq!(song.channels, Some(1));
                    assert!((240..=400).contains(&song.duration_ms), "{name}: {}", song.duration_ms);
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test] fn native_flac_scan_reaches_song() {
        use super::*;

        use std::path::Path;
        use std::env;

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_44100_stereo.flac");
        assert!(native_bounded_for_scan(&path, "fixture").unwrap().is_some());

        match process_single_file(&path) {
            ScanResult::Song(song, errors) => {
                assert!(errors.is_empty());
                assert_eq!(song.sample_rate, Some(44100));
                assert_eq!(song.channels, Some(2));
                assert_eq!(song.duration_ms, 3000);
                assert!(song.cover_path.is_none());
            }
            other => panic!("{other:?}"),
        }
    }

    fn scan_folders(dir: &Path) -> Vec<String> {
        vec![dir.to_string_lossy().to_string()]
    }

    fn write_cue(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    /// fmt chunk 的聲道數寫成 0，讓 lofty 的 IFF bounded reader 明確拒絕。
    fn write_invalid_channel_wav(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn virtual_song(path: &str, cue_path: &str, title: &str) -> NewSong {
        NewSong {
            path: path.to_string(),
            title: Some(title.to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            album_artist: None,
            genre: None,
            year: None,
            duration_ms: 1_800_000,
            file_mtime: 1,
            file_size: Some(1_000_000),
            cover_path: None,
            title_pinyin: None,
            artist_pinyin: None,
            title_pinyin_initial: None,
            artist_pinyin_initial: None,
            track_number: Some(1),
            disc_number: None,
            format: Some("flac".to_string()),
            bitrate: None,
            sample_rate: None,
            channels: None,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            replaygain_album_gain: None,
            replaygain_album_peak: None,
            file_path: Some(r"C:\Music\Album.flac".to_string()),
            cue_path: Some(cue_path.to_string()),
            start_ms: 0,
            end_ms: 1_800_000,
        }
    }

    fn song_id(result: UpsertOutcome) -> i64 {
        match result {
            UpsertOutcome::Inserted(id) | UpsertOutcome::Updated(id) => id,
            UpsertOutcome::SourceConflict { song_id, .. } => song_id,
        }
    }

    #[test]
    fn test_apply_physical_metadata_uses_lofty_duration_without_ffprobe() {
        // 直接驗證 lofty 路徑可在不依賴 ffprobe 的情況下讀到 FLAC 時長。
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/formats/sample_44100_stereo.flac");
        let lofty_meta = lofty_meta_for_scan(&path, "fixture")
            .expect("lofty 掃描不應回傳拒絕")
            .expect("FLAC fixture 應由 lofty 讀取");
        assert_eq!(lofty_meta.duration_ms, 3000);

        let key = scan_path_key(&path);
        let mut tracks = vec![NewSong::default()];
        tracks[0].path = format!("{}#1", key);
        tracks[0].file_path = Some(key);
        tracks[0].start_ms = 0;
        tracks[0].end_ms = 0;
        let (errors, rejected) = apply_physical_metadata(&mut tracks);
        assert!(errors.is_empty());
        assert!(rejected.is_empty());
        assert_eq!(tracks[0].duration_ms, 3000);
        assert_eq!(tracks[0].sample_rate, Some(44_100));
        assert_eq!(tracks[0].channels, Some(2));
    }

    /// 同一份遭 lofty bounded reader 拒絕的素材，一般掃描與 CUE 掃描都必須保留拒絕，
    /// CUE 路徑還要排除該實體檔的所有虛擬曲目。
    #[test]
    fn rejected_wav_is_rejected_in_both_general_and_cue_scan() {
        let dir = tempfile::tempdir().unwrap();
        let wav = write_invalid_channel_wav(dir.path(), "invalid.wav");

        match process_single_file(&wav) {
            ScanResult::Rejected(errors) => assert!(
                errors.iter().any(|error| error.reason.contains("WAV／AIFF 中繼資料無效")),
                "一般掃描應保留明確拒絕：{errors:?}"
            ),
            other => panic!("一般掃描不得吞掉拒絕：{other:?}"),
        }

        let content = r#"TITLE "Rejected Album"
FILE "invalid.wav" WAVE
  TRACK 01 AUDIO
    TITLE "第一曲"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "第二曲"
    INDEX 01 00:01:00
"#;
        let cue = write_cue(dir.path(), "invalid.cue", content);
        let outcome = resolve_cue_tracks(&[cue], &scan_folders(dir.path()));
        assert!(
            outcome.errors.iter().any(|error| error.reason.contains("WAV／AIFF 中繼資料無效")),
            "CUE 掃描應保留同一拒絕：{:?}", outcome.errors
        );
        assert!(outcome.accepted_tracks.is_empty(), "遭拒絕實體檔的虛擬曲目應全部排除");
        assert!(
            outcome.excluded_physical_keys.contains(&scan_path_key(&wav)),
            "遭拒絕實體檔仍須進入排除集合"
        );
    }

    #[test]
    fn test_resolve_cue_tracks_accepts_virtual_tracks_and_excludes_physical_file() {
        // a：有 CUE 時產生虛擬曲目，路徑為走訪形式，整軌進排除集合
        let dir = tempfile::tempdir().unwrap();
        let flac = dir.path().join("album.flac");
        let cover = dir.path().join("cover.jpg");
        std::fs::write(&flac, b"dummy").unwrap();
        std::fs::write(&cover, b"dummy-cover").unwrap();

        let content = r#"TITLE "Album Title"
PERFORMER "Album Artist"
FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "第一曲"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "第二曲"
    PERFORMER "Track Artist"
    INDEX 01 03:30:00
  TRACK 03 AUDIO
    TITLE "第三曲"
    INDEX 01 07:45:00
"#;
        let cue = write_cue(dir.path(), "album.cue", content);
        let outcome = resolve_cue_tracks(&[cue], &scan_folders(dir.path()));

        assert!(outcome.errors.is_empty(), "不預期有掃描錯誤：{:?}", outcome.errors);
        assert_eq!(outcome.accepted_tracks.len(), 3);
        let cover_key = scan_path_key(&cover);
        for (index, track) in outcome.accepted_tracks.iter().enumerate() {
            assert!(!track.path.starts_with(r"\\?\"), "path 不可為 UNC 展開形式");
            let file_path = track.file_path.as_deref().unwrap();
            assert!(!file_path.starts_with(r"\\?\"), "file_path 不可為 UNC 展開形式");
            assert!(track.path.ends_with(&format!("#{}", index + 1)));
            assert_eq!(track.album.as_deref(), Some("Album Title"));
            assert_eq!(track.album_artist.as_deref(), Some("Album Artist"));
            if index == 1 {
                assert_eq!(track.artist.as_deref(), Some("Track Artist"));
            } else {
                assert_eq!(track.artist.as_deref(), Some("Album Artist"));
            }
            assert_eq!(track.cover_path.as_deref(), Some(cover_key.as_str()), "Q5：所有軌共用整軌封面");
            assert!(track.title_pinyin.is_some());
            assert!(track.title_pinyin_initial.is_some());
        }
        assert!(outcome.excluded_physical_keys.contains(&scan_path_key(&flac)));
        assert_eq!(outcome.parsed_cue_paths.len(), 1);
    }

    #[test]
    fn test_resolve_cue_tracks_accepts_missing_physical_file() {
        // b：合法缺檔仍接受入庫，missing=1
        let dir = tempfile::tempdir().unwrap();
        let content = r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "缺檔曲"
    INDEX 01 00:00:00
"#;
        let cue = write_cue(dir.path(), "album.cue", content);
        let outcome = resolve_cue_tracks(&[cue], &scan_folders(dir.path()));

        assert!(outcome.errors.is_empty(), "合法缺檔不應記錯誤：{:?}", outcome.errors);
        assert_eq!(outcome.accepted_tracks.len(), 1);
        assert!(outcome.missing_track_paths.contains(&outcome.accepted_tracks[0].path));
        assert!(outcome.accepted_tracks[0].title_pinyin.is_some(), "缺檔曲的拼音仍應產生");
        let declared = dir.path().join("album.flac");
        assert!(outcome.excluded_physical_keys.contains(&scan_path_key(&declared)));
    }

    #[test]
    fn test_validate_resolved_local_accepts_local_file_and_missing_file_inside_root() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("album.flac");
        std::fs::write(&file, b"dummy").unwrap();
        let folders = scan_folders(dir.path());

        assert!(validate_resolved_local(&file, &folders).is_ok());
        assert!(validate_resolved_local(&dir.path().join("missing.flac"), &folders).is_ok());
    }

    #[test]
    fn test_validate_resolved_local_rejects_path_outside_scan_root() {
        let scan_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside_file = outside_dir.path().join("outside.flac");
        std::fs::write(&outside_file, b"dummy").unwrap();
        let folders = scan_folders(scan_dir.path());

        let err = validate_resolved_local(&outside_file, &folders).unwrap_err();
        assert!(err.contains("不在掃描資料夾內"), "實際錯誤：{err}");
    }

    #[test]
    fn test_validate_declared_path_safety_rejects_remote_and_outside_before_enumeration() {
        let dir = tempfile::tempdir().unwrap();
        let folders = scan_folders(dir.path());
        let valid = dir.path().join("album.flac");
        std::fs::write(&valid, b"dummy").unwrap();
        assert!(validate_declared_path_safety(&valid, &folders).is_ok());

        let outside = tempfile::tempdir().unwrap();
        let escaped = outside.path().join("album.flac");
        assert!(validate_declared_path_safety(&escaped, &folders).is_err());

        for malicious in [
            r"\\server\share\album.flac",
            r"\\?\C:\music\album.flac",
            r"\\.\C:\music\album.flac",
            "album.flac:ads",
        ] {
            assert!(
                validate_declared_path_safety(Path::new(malicious), &folders).is_err(),
                "惡意宣告路徑應拒絕：{malicious}"
            );
        }
    }

    #[test]
    fn test_resolve_real_physical_path_validates_declared_safety_before_read_dir() {
        let dir = tempfile::tempdir().unwrap();
        let folders = scan_folders(dir.path());
        let calls = std::cell::Cell::new(0);
        let counting_read_dir = |path: &Path| {
            calls.set(calls.get() + 1);
            default_read_dir_entries(path)
        };

        let outside = tempfile::tempdir().unwrap();
        let declared = outside.path().join("album.flac");
        std::fs::write(&declared, b"dummy").unwrap();
        assert!(resolve_real_physical_path(&declared, &folders, &counting_read_dir).is_err());
        assert_eq!(calls.get(), 0, "宣告路徑安全檢查失敗時不得列舉目錄");

        std::fs::write(dir.path().join("Album.flac"), b"dummy").unwrap();
        let declared = dir.path().join("album.flac");
        assert!(resolve_real_physical_path(&declared, &folders, &counting_read_dir).is_ok());
        assert!(calls.get() > 0);
    }

    #[test]
    fn test_resolve_real_physical_path_rejects_unc_and_ads_before_enumeration() {
        let dir = tempfile::tempdir().unwrap();
        let folders = scan_folders(dir.path());
        let calls = std::cell::Cell::new(0);
        let counting_read_dir = |path: &Path| {
            calls.set(calls.get() + 1);
            default_read_dir_entries(path)
        };

        let malicious = [
            r"\\server\share\album.flac",
            r"\\?\C:\music\album.flac",
            r"\\.\C:\music\album.flac",
            "album.flac:ads",
            "//server/share/album.flac",
        ];
        for value in malicious {
            let declared = Path::new(value);
            let result = resolve_real_physical_path(declared, &folders, &counting_read_dir);
            assert!(result.is_err(), "惡意路徑應拒絕: {value}");
        }
        assert_eq!(calls.get(), 0, "驗證前不得列舉任何目錄");

        let outside = dir.path().join("..").join("..").join("album.flac");
        let result = resolve_real_physical_path(&outside, &folders, &counting_read_dir);
        assert!(result.is_err(), "掃描界線外的相對路徑應拒絕");
        assert_eq!(calls.get(), 0, "界線檢查失敗時不得列舉目錄");
    }

    #[test]
    fn test_resolve_cue_tracks_rejects_unc_and_ads_file_with_scan_error() {
        let dir = tempfile::tempdir().unwrap();
        let uncs = [
            r"\\server\share\album.flac",
            r"\\?\C:\music\album.flac",
            "album.flac:ads",
        ];
        for (index, file_value) in uncs.iter().enumerate() {
            let content = format!(
                "FILE \"{file_value}\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Bad\"\n    INDEX 01 00:00:00\n"
            );
            let cue = write_cue(dir.path(), &format!("bad{index}.cue"), &content);
            let outcome = resolve_cue_tracks(&[cue], &scan_folders(dir.path()));
            assert!(outcome.accepted_tracks.is_empty(), "惡意 FILE 不應入庫: {file_value}");
            assert!(
                outcome.errors.iter().any(|error| error.reason.contains("拒絕")),
                "應記錄 ScanError: {file_value}，實際 {:?}",
                outcome.errors
            );
        }
    }

    #[test]
    fn test_resolve_real_physical_path_rejects_directory_entry_error() {
        let dir = tempfile::tempdir().unwrap();
        let folders = scan_folders(dir.path());
        std::fs::write(dir.path().join("album.flac"), b"dummy").unwrap();
        let declared = dir.path().join("album.flac");
        let failing_read_dir = |_path: &Path| {
            Ok::<Vec<Result<std::fs::DirEntry, std::io::Error>>, std::io::Error>(vec![Err(
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "entry error"),
            )])
        };
        let result = resolve_real_physical_path(&declared, &folders, &failing_read_dir);
        assert!(result.is_err(), "列舉項目錯誤應拒絕，不得忽略");
        assert!(result.unwrap_err().contains("列舉"));
    }

    #[test]
    fn test_resolve_real_physical_path_checks_file_attribute_only_for_matching_name() {
        let dir = tempfile::tempdir().unwrap();
        let folders = scan_folders(dir.path());
        let declared = dir.path().join("wanted.flac");
        let other = dir.path().join("other.flac");
        std::fs::write(&other, b"dummy").unwrap();
        let injected = |_path: &Path| {
            let entry = std::fs::read_dir(dir.path())
                .unwrap()
                .find(|entry| entry.as_ref().is_ok_and(|e| e.path() == other))
                .unwrap();
            Ok::<Vec<Result<std::fs::DirEntry, std::io::Error>>, std::io::Error>(vec![entry])
        };
        let result = resolve_real_physical_path(&declared, &folders, &injected);
        assert!(matches!(result, Ok(None)), "不相符名稱不應成為候選：{result:?}");
    }

    #[test]
    fn test_resolve_cue_tracks_rejects_file_outside_scan_folder() {
        let scan_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside_name = outside_dir.path().file_name().unwrap().to_string_lossy();
        std::fs::write(outside_dir.path().join("album.flac"), b"dummy").unwrap();

        let content = format!(
            r#"FILE "..\{}\album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1"
    INDEX 01 00:00:00
"#,
            outside_name
        );
        let cue = write_cue(scan_dir.path(), "album.cue", &content);
        let outcome = resolve_cue_tracks(&[cue], &scan_folders(scan_dir.path()));

        assert!(outcome.accepted_tracks.is_empty());
        assert!(outcome.excluded_physical_keys.is_empty());
        assert!(outcome.errors.iter().any(|error| error.reason.contains("掃描資料夾內")));
    }

    #[test]
    fn test_resolve_cue_tracks_uses_real_case_and_rejects_ambiguous_case() {
        let dir = tempfile::tempdir().unwrap();
        let actual = dir.path().join("Album.flac");
        std::fs::write(&actual, b"dummy").unwrap();

        let content = r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1"
    INDEX 01 00:00:00
"#;
        let cue = write_cue(dir.path(), "album.cue", content);
        let outcome = resolve_cue_tracks(&[cue], &scan_folders(dir.path()));

        assert!(outcome.errors.is_empty());
        assert_eq!(outcome.accepted_tracks.len(), 1);
        let track = &outcome.accepted_tracks[0];
        let resolved = track.file_path.as_deref().unwrap();
        assert_eq!(resolved, scan_path_key(&actual).as_str());
        let (declared_prefix, track_index) = track.path.rsplit_once('#').unwrap();
        assert_eq!(track_index, "1");
        assert_eq!(declared_prefix, resolved, "path 前段必須與 file_path 一致");
        assert_eq!(declared_prefix, scan_path_key(&actual).as_str());
        assert!(outcome.excluded_physical_keys.contains(&scan_path_key(&actual)));
        assert!(!outcome.excluded_physical_keys.contains(&scan_path_key(&dir.path().join("album.flac"))));

        let candidates = vec![dir.path().join("Album.flac"), dir.path().join("ALBUM.flac")];
        let ambiguous = choose_real_physical_path("album.flac", candidates, dir.path(), false);
        assert!(ambiguous.is_err());
        assert!(ambiguous.unwrap_err().contains("大小寫不明確"));

        let exact_candidates = vec![dir.path().join("Album.flac"), dir.path().join("album.flac")];
        let exact = choose_real_physical_path("album.flac", exact_candidates, dir.path(), false).unwrap();
        assert_eq!(exact, Some(dir.path().join("album.flac")));
    }

    #[test]
    fn test_resolve_cue_tracks_rejects_same_track_after_case_resolution() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Album.flac"), b"dummy").unwrap();
        let lower = write_cue(dir.path(), "lower.cue", r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Lower"
    INDEX 01 00:00:00
"#);
        let upper = write_cue(dir.path(), "upper.cue", r#"FILE "ALBUM.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Upper"
    INDEX 01 00:00:00
"#);

        let outcome = resolve_cue_tracks(&[lower, upper], &scan_folders(dir.path()));

        assert_eq!(outcome.accepted_tracks.len(), 1);
        assert!(outcome.errors.iter().any(|error| error.reason.contains("來源衝突")));
        let track = &outcome.accepted_tracks[0];
        let (prefix, track_index) = track.path.rsplit_once('#').unwrap();
        assert_eq!(track_index, "1");
        assert_eq!(prefix, scan_path_key(&dir.path().join("Album.flac")).as_str());
        assert_eq!(prefix, track.file_path.as_deref().unwrap());
    }

    #[test]
    fn test_resolve_cue_tracks_keeps_first_cue_on_same_track_conflict() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("album.flac"), b"dummy").unwrap();
        let cue1 = write_cue(dir.path(), "cd1.cue", r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1 from CUE1"
    INDEX 01 00:00:00
"#);
        let cue2 = write_cue(dir.path(), "cd2.cue", r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Track 1 from CUE2"
    INDEX 01 00:00:00
"#);

        let outcome = resolve_cue_tracks(&[cue1, cue2], &scan_folders(dir.path()));

        assert!(outcome.errors.iter().any(|error| error.reason.contains("來源衝突")));
        assert_eq!(outcome.accepted_tracks.len(), 1);
        assert_eq!(outcome.accepted_tracks[0].title.as_deref(), Some("Track 1 from CUE1"));
    }

    #[test]
    fn test_resolve_cue_tracks_isolates_damaged_cue() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("album.flac"), b"dummy").unwrap();
        let good = write_cue(dir.path(), "good.cue", r#"FILE "album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Good Track"
    INDEX 01 00:00:00
"#);
        let bad = write_cue(dir.path(), "bad.cue", r#"TRACK 01 AUDIO
  TITLE "Bad Track"
  INDEX 01 00:00:00
"#);

        let outcome = resolve_cue_tracks(&[good, bad], &scan_folders(dir.path()));

        assert!(outcome.errors.iter().any(|error| error.reason.contains("缺少 FILE")));
        assert_eq!(outcome.accepted_tracks.len(), 1);
        assert_eq!(outcome.accepted_tracks[0].title.as_deref(), Some("Good Track"));
    }

    #[test]
    fn test_mark_removed_cue_tracks_marks_missing_without_delete() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let cue_path = r"C:\Music\Album.cue";
        let path1 = r"C:\Music\Album.flac#1";
        let path2 = r"C:\Music\Album.flac#2";
        let first = virtual_song(path1, cue_path, "Track 1");
        let second = virtual_song(path2, cue_path, "Track 2");
        let id1 = song_id(upsert_song(&conn, &first).unwrap());
        let id2 = song_id(upsert_song(&conn, &second).unwrap());

        let parsed = HashSet::from([cue_path.to_string()]);
        let accepted = HashSet::from([path1.to_string()]);
        let tx = conn.transaction().unwrap();
        mark_removed_cue_tracks(&tx, &parsed, &accepted).unwrap();
        tx.commit().unwrap();

        let kept = get_song(&conn, id1).unwrap().unwrap();
        let removed = get_song(&conn, id2).unwrap().unwrap();
        assert_eq!(kept.missing, 0);
        assert_eq!(removed.missing, 1, "移除軌應標 missing=1");
        assert_eq!(removed.id, id2, "移除軌不可刪列，song_id 應保留");
    }

    #[test]
    fn test_mark_removed_cue_tracks_when_all_tracks_removed() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let cue_path = r"C:\Music\Album.cue";
        let path = r"C:\Music\Album.flac#1";
        let id = song_id(upsert_song(&conn, &virtual_song(path, cue_path, "第一曲")).unwrap());

        let parsed = HashSet::from([cue_path.to_string()]);
        let accepted = HashSet::new();
        let tx = conn.transaction().unwrap();
        mark_removed_cue_tracks(&tx, &parsed, &accepted).unwrap();
        tx.commit().unwrap();

        let removed = get_song(&conn, id).unwrap().unwrap();
        assert_eq!(removed.missing, 1);
        assert_eq!(removed.id, id, "移除軌不可刪列");
    }

    #[test]
    fn test_playlist_survives_cue_rescan_add_remove_modify() {
        let dir = tempfile::tempdir().unwrap();
        let flac_path = dir.path().join("Album.flac");
        std::fs::write(&flac_path, b"fake-flac-content").unwrap();

        let cue_path = dir.path().join("Album.cue");
        let cue_v1 = r#"TITLE "Album"
PERFORMER "Artist"
FILE "Album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "One"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Two"
    INDEX 01 03:00:00
  TRACK 03 AUDIO
    TITLE "Three"
    INDEX 01 06:00:00
"#;
        std::fs::write(&cue_path, cue_v1).unwrap();

        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let folders = scan_folders(dir.path());

        let apply_cue_scan = |conn: &mut rusqlite::Connection,
                               cue_files: &[std::path::PathBuf],
                               folders: &[String]| {
            let outcome = resolve_cue_tracks(cue_files, folders);
            assert!(
                outcome.errors.is_empty(),
                "CUE 掃描不應有錯誤：{:?}",
                outcome.errors
            );
            let accepted_paths: HashSet<String> = outcome
                .accepted_tracks
                .iter()
                .map(|track| track.path.clone())
                .collect();
            let tx = conn.transaction().unwrap();
            for track in &outcome.accepted_tracks {
                crate::db::upsert_song(&tx, track).unwrap();
            }
            mark_removed_cue_tracks(&tx, &outcome.parsed_cue_paths, &accepted_paths).unwrap();
            tx.commit().unwrap();
            outcome
        };

        let outcome_v1 = apply_cue_scan(&mut conn, std::slice::from_ref(&cue_path), &folders);
        assert_eq!(outcome_v1.accepted_tracks.len(), 3);

        let playlist_id = crate::db::create_playlist(
            &conn,
            &crate::models::NewPlaylist {
                name: "CUE Rescan".to_string(),
                sort_order: 0,
                is_smart: Some(0),
            },
        )
        .unwrap();

        let mut original_song_ids = Vec::new();
        for (idx, track) in outcome_v1.accepted_tracks.iter().enumerate() {
            let song_id: i64 = conn
                .query_row(
                    "SELECT id FROM songs WHERE path = ?1",
                    rusqlite::params![track.path],
                    |row| row.get(0),
                )
                .unwrap_or_else(|_| panic!("第一次掃描後找不到虛擬曲目: {}", track.path));
            crate::db::add_song_to_playlist(
                &conn,
                &crate::models::NewPlaylistItem {
                    playlist_id,
                    song_id,
                    position: idx as i32,
                },
            )
            .unwrap();
            original_song_ids.push(song_id);
        }
        assert_eq!(original_song_ids.len(), 3);

        let cue_v2 = r#"TITLE "Album"
PERFORMER "Artist"
FILE "Album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "One (Remaster)"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Two"
    INDEX 01 03:10:00
  TRACK 04 AUDIO
    TITLE "Four"
    INDEX 01 09:00:00
"#;
        std::fs::write(&cue_path, cue_v2).unwrap();

        let outcome_v2 = apply_cue_scan(&mut conn, std::slice::from_ref(&cue_path), &folders);
        assert_eq!(outcome_v2.accepted_tracks.len(), 3);

        let items = crate::db::list_playlist_items(&conn, playlist_id).unwrap();
        assert_eq!(items.len(), 3, "歌單項目數量不應改變");
        let playlist_song_ids: Vec<i64> = items.iter().map(|item| item.song_id).collect();
        assert_eq!(playlist_song_ids, original_song_ids, "playlist_items.song_id 應保持不變");

        let track1 = get_song(&conn, original_song_ids[0]).unwrap().unwrap();
        assert_eq!(track1.title.as_deref(), Some("One (Remaster)"));
        assert_eq!(track1.missing, 0);

        let track2 = get_song(&conn, original_song_ids[1]).unwrap().unwrap();
        assert_eq!(track2.start_ms, 190_000);
        assert_eq!(track2.missing, 0);
        assert_eq!(track1.end_ms, 190_000, "第 1 軌 end_ms 應隨第 2 軌新起點更新");

        let track3 = get_song(&conn, original_song_ids[2]).unwrap().unwrap();
        assert_eq!(track3.missing, 1, "移除軌應只標 missing，不刪列");

        let flac_key = scan_path_key(&flac_path);
        let track4_path = format!("{flac_key}#4");
        let track4_id: i64 = conn
            .query_row(
                "SELECT id FROM songs WHERE path = ?1",
                rusqlite::params![track4_path],
                |row| row.get(0),
            )
            .unwrap_or_else(|_| panic!("找不到新增的虛擬曲目: {track4_path}"));
        let track4 = get_song(&conn, track4_id).unwrap().unwrap();
        assert_eq!(track4.missing, 0);
        assert_eq!(track4.title.as_deref(), Some("Four"));

        let physical_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM songs WHERE path = ?1",
                rusqlite::params![flac_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(physical_count, 0, "被 CUE 引用的實體檔不應寫入 songs");
    }

    /// AC 真實素材：從 SONICLEDGER_AC_DIR 複製到暫存資料夾後再操作，不改動素材本身。
    fn ac_real_fixture() -> Option<tempfile::TempDir> {
        let Ok(value) = std::env::var("SONICLEDGER_AC_DIR") else {
            println!("略過：未設定 SONICLEDGER_AC_DIR");
            return None;
        };
        let source = std::path::PathBuf::from(value);
        let dir = tempfile::tempdir().expect("建立 AC 暫存資料夾失敗");
        for name in [
            "album.flac",
            "album.cue",
            "album.lrc",
            "long.flac",
            "long.cue",
            "other.flac",
        ] {
            let from = source.join(name);
            assert!(from.is_file(), "AC 素材不存在：{}", from.display());
            std::fs::copy(&from, dir.path().join(name))
                .unwrap_or_else(|e| panic!("複製 AC 素材失敗 {}：{e}", from.display()));
        }
        // 冷启动时外部 ffprobe 可能讓首筆探測逾時；先喚醒工具與檔案快取。
        // 正式斷言仍只看 resolve_cue_tracks 回傳的內容，不放寬任何期望。
        for name in ["album.flac", "long.flac", "other.flac"] {
            let _ = ffprobe_meta(&dir.path().join(name));
        }
        Some(dir)
    }

    fn ac_find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        if needle.is_empty() {
            return Some(0);
        }
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    fn ac_assert_ms_near(actual: i64, expected: i64, tolerance: i64, label: &str) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{label} 應接近 {expected}±{tolerance}，實際 {actual}"
        );
    }

    /// AC1：Big5 CUE 真實掃描後只列出虛擬曲目；原整軌在列表中消失。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_big5_cue_scan_lists_virtual_tracks_only() {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let long_path = dir.path().join("long.flac");
        let other_path = dir.path().join("other.flac");
        let album_key = scan_path_key(&album_path);
        let long_key = scan_path_key(&long_path);
        let other_key = scan_path_key(&other_path);
        let cue_files = vec![
            dir.path().join("album.cue"),
            dir.path().join("long.cue"),
        ];
        let folders = scan_folders(dir.path());

        let outcome = resolve_cue_tracks(&cue_files, &folders);
        assert!(
            outcome.errors.is_empty(),
            "真實 Big5 CUE 不應產生掃描錯誤：{:?}",
            outcome.errors
        );
        assert_eq!(outcome.accepted_tracks.len(), 5, "album 3 軌 + long 2 軌");

        let album_tracks: Vec<_> = outcome
            .accepted_tracks
            .iter()
            .filter(|t| t.file_path.as_deref() == Some(album_key.as_str()))
            .collect();
        assert_eq!(album_tracks.len(), 3);
        assert_eq!(album_tracks[0].title.as_deref(), Some("第一首：春天"));
        assert_eq!(album_tracks[0].artist.as_deref(), Some("測試歌手"));
        assert_eq!(album_tracks[0].start_ms, 0);
        assert_eq!(album_tracks[0].end_ms, 10_493);
        ac_assert_ms_near(album_tracks[0].duration_ms, 10_493, 1, "album 第 1 軌長度");
        assert_eq!(album_tracks[1].title.as_deref(), Some("第二首：夏夜"));
        assert_eq!(album_tracks[1].artist.as_deref(), Some("客串歌手"));
        assert_eq!(album_tracks[1].start_ms, 10_493);
        assert_eq!(album_tracks[1].end_ms, 20_000);
        ac_assert_ms_near(album_tracks[1].duration_ms, 9_507, 1, "album 第 2 軌長度");
        assert_eq!(album_tracks[2].title.as_deref(), Some("第三首：秋風"));
        assert_eq!(album_tracks[2].start_ms, 20_000);
        assert_eq!(album_tracks[2].end_ms, 0, "末軌 end_ms=0 表示播到檔尾");
        ac_assert_ms_near(album_tracks[2].duration_ms, 10_000, 1, "album 末軌長度");

        let long_tracks: Vec<_> = outcome
            .accepted_tracks
            .iter()
            .filter(|t| t.file_path.as_deref() == Some(long_key.as_str()))
            .collect();
        assert_eq!(long_tracks.len(), 2);
        assert_eq!(long_tracks[1].title.as_deref(), Some("長軌下半"));
        assert_eq!(long_tracks[1].start_ms, 480_267);
        assert_eq!(long_tracks[1].end_ms, 0);
        ac_assert_ms_near(long_tracks[1].duration_ms, 479_733, 1, "long 末軌長度");

        assert!(outcome.excluded_physical_keys.contains(&album_key));
        assert!(outcome.excluded_physical_keys.contains(&long_key));
        assert!(!outcome.excluded_physical_keys.contains(&other_key));

        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        for path in [&album_path, &long_path, &other_path] {
            match process_single_file(path) {
                ScanResult::Song(song, errors) => {
                    assert!(errors.is_empty(), "真實音檔掃描不應有錯誤：{errors:?}");
                    crate::db::upsert_song(&conn, &song).unwrap();
                }
                other => panic!("真實音檔應正常入庫，實際：{other:?}"),
            }
        }
        let before = crate::db::list_songs(&conn, 100, 0, "path", "ASC").unwrap();
        assert_eq!(before.len(), 3, "加 CUE 前應有三首實體曲目");

        for track in &outcome.accepted_tracks {
            crate::db::upsert_song(&conn, track).unwrap();
        }
        let after = crate::db::list_songs(&conn, 100, 0, "path", "ASC").unwrap();
        assert_eq!(after.len(), 6, "加 CUE 後應列出 5 首虛擬曲目 + other.flac");
        let after_keys: HashSet<String> = after
            .iter()
            .map(|song| scan_path_key(std::path::Path::new(&song.path)))
            .collect();
        let expected: HashSet<String> = outcome
            .accepted_tracks
            .iter()
            .map(|track| track.path.clone())
            .chain(std::iter::once(other_key.clone()))
            .collect();
        assert_eq!(after_keys, expected, "列表應只含虛擬曲目與未被 CUE 引用的實體檔");
        assert!(!after_keys.contains(&album_key), "album.flac 整軌應從列表消失");
        assert!(!after_keys.contains(&long_key), "long.flac 整軌應從列表消失");
        assert!(after_keys.contains(&other_key), "other.flac 應保留在列表");
    }

    /// AC4：Big5 CUE 改名與刪軌後，歌單 song_id 不變，刪軌只標 missing。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_rescan_after_cue_title_change_keeps_playlist() {
        let Some(dir) = ac_real_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let cue_path = dir.path().join("album.cue");
        let album_key = scan_path_key(&album_path);
        let folders = scan_folders(dir.path());

        let apply_cue_scan = |conn: &mut rusqlite::Connection| {
            let outcome = resolve_cue_tracks(std::slice::from_ref(&cue_path), &folders);
            assert!(
                outcome.errors.is_empty(),
                "真實 CUE 重掃不應有錯誤：{:?}",
                outcome.errors
            );
            let accepted: HashSet<String> = outcome
                .accepted_tracks
                .iter()
                .map(|track| track.path.clone())
                .collect();
            let tx = conn.transaction().unwrap();
            for track in &outcome.accepted_tracks {
                crate::db::upsert_song(&tx, track).unwrap();
            }
            mark_removed_cue_tracks(&tx, &outcome.parsed_cue_paths, &accepted).unwrap();
            tx.commit().unwrap();
            outcome
        };

        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();

        let outcome_v1 = apply_cue_scan(&mut conn);
        assert_eq!(outcome_v1.accepted_tracks.len(), 3);
        let track_paths: Vec<String> = (1..=3).map(|n| format!("{album_key}#{n}")).collect();
        let track_ids: Vec<i64> = track_paths
            .iter()
            .map(|path| {
                conn.query_row(
                    "SELECT id FROM songs WHERE path = ?1",
                    rusqlite::params![path],
                    |row| row.get(0),
                )
                .unwrap_or_else(|_| panic!("第一次掃描後找不到虛擬曲目: {path}"))
            })
            .collect();

        let playlist_id = crate::db::create_playlist(
            &conn,
            &crate::models::NewPlaylist {
                name: "AC4 真實 CUE".to_string(),
                sort_order: 0,
                is_smart: Some(0),
            },
        )
        .unwrap();
        for (idx, song_id) in track_ids.iter().enumerate() {
            crate::db::add_song_to_playlist(
                &conn,
                &crate::models::NewPlaylistItem {
                    playlist_id,
                    song_id: *song_id,
                    position: idx as i32,
                },
            )
            .unwrap();
        }

        let raw_v1 = std::fs::read(&cue_path).unwrap();
        let old_title = encoding_rs::BIG5.encode("第二首：夏夜").0;
        let new_title = encoding_rs::BIG5.encode("第二首：改名").0;
        assert_eq!(old_title.len(), new_title.len(), "Big5 新舊標題長度應相同");
        let title_pos = ac_find_bytes(&raw_v1, &old_title).expect("真實 CUE 應含 Big5 舊標題");
        let mut raw_v2 = raw_v1.clone();
        raw_v2[title_pos..title_pos + old_title.len()].copy_from_slice(&new_title);
        std::fs::write(&cue_path, &raw_v2).unwrap();

        let outcome_v2 = apply_cue_scan(&mut conn);
        assert_eq!(outcome_v2.accepted_tracks.len(), 3);
        let track2 = get_song(&conn, track_ids[1]).unwrap().unwrap();
        assert_eq!(track2.id, track_ids[1], "改名不應換 song_id");
        assert_eq!(track2.title.as_deref(), Some("第二首：改名"));
        let items_v2 = crate::db::list_playlist_items(&conn, playlist_id).unwrap();
        assert_eq!(
            items_v2.iter().map(|item| item.song_id).collect::<Vec<_>>(),
            track_ids,
            "改名重掃後歌單 song_id 應不變"
        );

        let track3_marker = encoding_rs::BIG5.encode("  TRACK 03 AUDIO").0;
        let track3_pos = ac_find_bytes(&raw_v2, &track3_marker).expect("真實 CUE 應含第 3 軌");
        std::fs::write(&cue_path, &raw_v2[..track3_pos]).unwrap();

        let outcome_v3 = apply_cue_scan(&mut conn);
        assert_eq!(outcome_v3.accepted_tracks.len(), 2);
        let track3 = get_song(&conn, track_ids[2]).unwrap().unwrap();
        assert_eq!(track3.id, track_ids[2], "移除軌不可刪列");
        assert_eq!(track3.missing, 1, "移除軌應標 missing=1");
        assert_eq!(track3.title.as_deref(), Some("第三首：秋風"));
        let items_v3 = crate::db::list_playlist_items(&conn, playlist_id).unwrap();
        assert_eq!(
            items_v3.iter().map(|item| item.song_id).collect::<Vec<_>>(),
            track_ids,
            "刪軌重掃後歌單 song_id 應不變"
        );
    }
}
