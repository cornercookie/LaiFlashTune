#[cfg(windows)]
use std::os::windows::process::CommandExt;
use crate::db::{db_lock, get_song};
use crate::models::{ConvertRequest, DbState, LibraryFacet, Song, TagEdit};
use crate::open_with::sanitize_log;
use crate::open_with::validate_local_path;
use crate::scanner::compute_pinyin;
use crate::tools::{locate, ffmpeg_available as tools_ffmpeg_available};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SONG_COLS: &str = "id, path, title, artist, album, album_artist, genre, year, duration_ms, \
    file_mtime, file_size, cover_path, title_pinyin, artist_pinyin, title_pinyin_initial, \
    artist_pinyin_initial, added_at, play_count, last_played_at, track_number, disc_number, \
    format, bitrate, sample_rate, channels, missing, replaygain_track_gain, replaygain_track_peak, \
    replaygain_album_gain, replaygain_album_peak, file_path, cue_path, start_ms, end_ms, rating, auto_rating, skip_count";

fn song_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Song> {
    Ok(Song {
        id: row.get(0)?,
        path: row.get(1)?,
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        album_artist: row.get(5)?,
        genre: row.get(6)?,
        year: row.get(7)?,
        duration_ms: row.get(8)?,
        file_mtime: row.get(9)?,
        file_size: row.get(10)?,
        cover_path: row.get(11)?,
        title_pinyin: row.get(12)?,
        artist_pinyin: row.get(13)?,
        title_pinyin_initial: row.get(14)?,
        artist_pinyin_initial: row.get(15)?,
        added_at: row.get(16)?,
        play_count: row.get(17)?,
        last_played_at: row.get(18)?,
        track_number: row.get(19)?,
        disc_number: row.get(20)?,
        format: row.get(21)?,
        bitrate: row.get(22)?,
        sample_rate: row.get(23)?,
        channels: row.get(24)?,
        missing: row.get::<_, Option<i32>>(25)?.unwrap_or(0),
        replaygain_track_gain: row.get(26)?,
        replaygain_track_peak: row.get(27)?,
        replaygain_album_gain: row.get(28)?,
        replaygain_album_peak: row.get(29)?,
        file_path: row.get(30)?,
        cue_path: row.get(31)?,
        start_ms: row.get(32)?,
        end_ms: row.get(33)?,
        rating: row.get(34)?,
        auto_rating: row.get(35)?,
        skip_count: row.get::<_, Option<i64>>(36)?.unwrap_or(0),
    })
}

fn order_sql(order_by: &str, order_dir: &str) -> String {
    let col = match order_by {
        "title" | "artist" | "album" | "genre" | "year" | "duration_ms" | "play_count" | "path" | "file_mtime" | "added_at" => order_by,
        _ => "title",
    };
    let dir = if order_dir.eq_ignore_ascii_case("desc") { "DESC" } else { "ASC" };
    format!("{col} {dir}")
}

fn facet_column(field: &str) -> Result<&'static str, String> {
    match field {
        "artist" => Ok("artist"),
        "album" => Ok("album"),
        "genre" => Ok("genre"),
        _ => Err("只支援 artist、album、genre".into()),
    }
}

/// 演出者 / 專輯 / 曲風計數。空值併成「未知」。
pub fn library_facets(state: &DbState, field: &str) -> Result<Vec<LibraryFacet>, String> {
    if field == "folder" {
        return folder_facets(state);
    }
    let col = facet_column(field)?;
    let conn = db_lock(state);
    let sql = format!(
        "SELECT COALESCE(NULLIF({col}, ''), '未知'), COUNT(*) FROM songs WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL) GROUP BY 1 ORDER BY 1"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| Ok(LibraryFacet { key: row.get(0)?, count: row.get(1)? }))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

fn folder_facets(state: &DbState) -> Result<Vec<LibraryFacet>, String> {
    let conn = db_lock(state);
    let mut stmt = conn.prepare("SELECT path FROM songs WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)").map_err(|e| e.to_string())?;
    let paths = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok);
    let mut map: BTreeMap<String, i64> = BTreeMap::new();
    for path in paths {
        if let Some(parent) = Path::new(&path).parent() {
            *map.entry(parent.to_string_lossy().to_string()).or_insert(0) += 1;
        }
    }
    Ok(map.into_iter().map(|(key, count)| LibraryFacet { key, count }).collect())
}

/// 依欄位取出歌曲。folder 用路徑前綴，其餘用等值。
pub fn songs_by_field(
    state: &DbState,
    field: &str,
    value: &str,
    limit: i64,
    offset: i64,
    order_by: &str,
    order_dir: &str,
) -> Result<Vec<Song>, String> {
    let conn = db_lock(state);
    let order = if field == "album" {
        "COALESCE(disc_number, 9999) ASC, COALESCE(track_number, 9999) ASC, title COLLATE NOCASE ASC".to_string()
    } else {
        order_sql(order_by, order_dir)
    };
    let exclude_clause = "WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)";
    let (sql, param) = if field == "folder" {
        let prefix = if value.ends_with('\\') || value.ends_with('/') { value.to_string() } else { format!("{value}\\") };
        (format!("SELECT {SONG_COLS} FROM songs {exclude_clause} AND substr(path, 1, length(?1)) = ?1 ORDER BY {order} LIMIT ?2 OFFSET ?3"), prefix)
    } else {
        let col = facet_column(field)?;
        let stored = if value == "未知" { String::new() } else { value.to_string() };
        (format!("SELECT {SONG_COLS} FROM songs {exclude_clause} AND COALESCE({col}, '') = ?1 ORDER BY {order} LIMIT ?2 OFFSET ?3"), stored)
    };
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![param, limit, offset], |row| song_from_row(row))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// 最近播放，同一首只留最後一次。
pub fn list_recent(state: &DbState, limit: i64) -> Result<Vec<Song>, String> {
    let conn = db_lock(state);
    let sql = format!(
        "SELECT {SONG_COLS} FROM songs s
         JOIN (SELECT song_id, MAX(played_at) AS played FROM play_history GROUP BY song_id) h
           ON h.song_id = s.id
         ORDER BY h.played DESC LIMIT ?1"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([limit], |row| song_from_row(row)).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// 組標題的封面縮圖上限：原圖超過這個大小就不讀，避免一張超大圖拖慢清單。
const COVER_THUMB_MAX_BYTES: u64 = 16 * 1024 * 1024;
const COVER_THUMB_SIZE: u32 = 64;

/// 讀 `songs.cover_path` 指向的圖檔，縮成 64px JPEG，回傳 data URL（P2-1 組標題用）。
/// 路徑只來自資料庫（掃描時寫入），仍再驗證一次是本機檔案；讀不到、太大、不是圖檔都回傳 None，不報錯。
pub fn cover_thumb(state: &DbState, song_id: i64) -> Result<Option<String>, String> {
    let cover: Option<String> = {
        let conn = db_lock(state);
        conn.query_row("SELECT cover_path FROM songs WHERE id = ?1", [song_id], |r| r.get(0))
            .unwrap_or(None)
    };
    let Some(cover) = cover else { return Ok(None) };
    let path = PathBuf::from(&cover);
    if validate_local_path(&path).is_err() || !path.is_file() {
        return Ok(None);
    }
    match std::fs::metadata(&path) {
        Ok(meta) if meta.len() <= COVER_THUMB_MAX_BYTES => {}
        _ => return Ok(None),
    }
    let Ok(bytes) = std::fs::read(&path) else { return Ok(None) };
    Ok(cover_thumb_from_bytes(&bytes))
}

pub(crate) fn cover_thumb_from_bytes(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(COVER_THUMB_SIZE, COVER_THUMB_SIZE).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(thumb).write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64_encode(out.get_ref())))
}

/// 標準 base64（含 = 補位）。只用在小圖，不另外加套件。
pub(crate) fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 讀取檔案上的標籤，不改資料庫。讀不到檔案或唯讀格式時用資料庫的欄位，並寫明原因（P3-1）。
pub fn read_tags(state: &DbState, song_id: i64) -> Result<TagEdit, String> {
    let song = {
        let conn = db_lock(state);
        get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?
    };
    Ok(crate::tagedit::read(&song))
}

/// 寫入標籤到檔案，並更新資料庫（搜尋索引由觸發器跟著更新）。失敗就不假裝已存。
pub fn write_tags(state: &DbState, edit: &TagEdit) -> Result<(), String> {
    let song = {
        let conn = db_lock(state);
        get_song(&conn, edit.song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?
    };
    if let Some(reason) = crate::tagedit::read_only_reason(&song) {
        return Err(reason);
    }
    // 寫檔時不拿資料庫鎖（大檔重寫要一點時間）；寫成功才更新資料庫
    crate::tagedit::write(&song.path, edit)?;
    let conn = db_lock(state);

    let (title_py, title_init) = compute_pinyin(edit.title.trim());
    let (artist_py, artist_init) = compute_pinyin(edit.artist.trim());
    let opt = |v: &str| { let v = v.trim(); if v.is_empty() { None } else { Some(v.to_string()) } };
    conn.execute(
        "UPDATE songs SET title=?1, artist=?2, album=?3, genre=?4, year=?5, \
         title_pinyin=?6, artist_pinyin=?7, title_pinyin_initial=?8, artist_pinyin_initial=?9, \
         track_number=?11, disc_number=?12, album_artist=?13 \
         WHERE id=?10",
        rusqlite::params![
            edit.title.trim(), edit.artist.trim(), edit.album.trim(), edit.genre.trim(), positive(edit.year),
            title_py, artist_py, title_init, artist_init, edit.song_id,
            positive(edit.track_number), positive(edit.disc_number), opt(&edit.album_artist)
        ],
    ).map_err(|e| e.to_string())?;
    // 搜尋索引由 songs 上的觸發器同步（db.rs ensure_search_index），這裡不另外寫。
    Ok(())
}

/// 換封面（P3-1）：寫進檔案，重做 data/covers 的縮圖並更新 cover_path。回傳新的 cover_path。
pub fn set_cover(state: &DbState, song_id: i64, image_path: &str) -> Result<Option<String>, String> {
    let conn = db_lock(state);
    let song = get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?;
    if let Some(reason) = crate::tagedit::read_only_reason(&song) {
        return Err(reason);
    }
    let image = PathBuf::from(image_path.trim());
    validate_local_path(&image)?;
    let (mime, data) = crate::tagedit::load_cover_image(&image)?;
    crate::tagedit::set_cover(&song.path, mime, data.clone())?;
    let thumb = crate::tagedit::thumbnail_into(&crate::db::covers_dir(), &data, &song.path);
    if let Some(t) = &thumb {
        conn.execute("UPDATE songs SET cover_path = ?1 WHERE id = ?2", rusqlite::params![t, song_id]).map_err(|e| e.to_string())?;
    }
    Ok(thumb.or(song.cover_path))
}

/// 移除嵌入封面（P3-1）。cover_path 若是我們產生的縮圖就刪掉，改回同資料夾的 cover.jpg（沒有就清空）。
pub fn remove_cover(state: &DbState, song_id: i64) -> Result<Option<String>, String> {
    let conn = db_lock(state);
    let song = get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?;
    if let Some(reason) = crate::tagedit::read_only_reason(&song) {
        return Err(reason);
    }
    crate::tagedit::remove_cover(&song.path)?;
    let covers = crate::db::covers_dir();
    let mut cover = song.cover_path.clone();
    if let Some(c) = &song.cover_path {
        let cp = PathBuf::from(c);
        if cp.parent().map(|p| p == covers.as_path()).unwrap_or(false) {
            let _ = std::fs::remove_file(&cp);
            cover = crate::scanner::sidecar_cover_path(Path::new(&song.path));
            conn.execute("UPDATE songs SET cover_path = ?1 WHERE id = ?2", rusqlite::params![cover, song_id]).map_err(|e| e.to_string())?;
        }
    }
    Ok(cover)
}

/// 匯出嵌入封面到使用者選的路徑（P3-1）。不覆蓋既有檔案。
pub fn export_cover(state: &DbState, song_id: i64, out_path: &str) -> Result<String, String> {
    let song = {
        let conn = db_lock(state);
        get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?
    };
    if song.cue_path.is_some() || song.file_path.is_some() {
        return Err("CUE 分軌沒有自己的封面".into());
    }
    let out = PathBuf::from(out_path.trim());
    if !out.is_absolute() {
        return Err("路徑要是完整路徑".into());
    }
    let parent = out.parent().ok_or("路徑不正確")?;
    // 檢查資料夾（檔案還不存在，validate_local_path 檢查不了它）：本機、不是網路分享
    validate_local_path(parent)?;
    if !parent.is_dir() {
        return Err("輸出資料夾不存在".into());
    }
    crate::tagedit::export_cover(&song.path, &out).map(|p| p.to_string_lossy().into_owned())
}

fn batch_ctx_parts(state: &DbState, song_ids: &[i64]) -> Result<(Vec<Song>, Vec<TagEdit>, Vec<String>), String> {
    if song_ids.is_empty() {
        return Err("沒有選到歌".into());
    }
    if song_ids.len() > crate::batchtag::MAX_SONGS {
        return Err(format!("一次最多 {} 首", crate::batchtag::MAX_SONGS));
    }
    let (songs, roots) = {
        let conn = db_lock(state);
        let mut songs = Vec::with_capacity(song_ids.len());
        for id in song_ids {
            if let Some(s) = get_song(&conn, *id).map_err(|e| e.to_string())? {
                songs.push(s);
            }
        }
        let roots: Vec<String> = crate::db::list_music_folders(&conn).map_err(|e| e.to_string())?.into_iter().map(|f| f.path).collect();
        (songs, roots)
    };
    let tags = songs.iter().map(crate::tagedit::read).collect();
    Ok((songs, tags, roots))
}

/// 偵測一首歌的 BPM（P3-1 C）：跳過開頭（最多 30 秒或全長的四分之一），分析 60 秒。CUE 分軌只看自己那一段。
pub fn detect_bpm_for(song: &Song) -> Result<Option<f64>, String> {
    let (path, start, len) = match &song.file_path {
        Some(fp) => {
            let st = song.start_ms.max(0);
            // end_ms 是 0 表示到檔案結尾；分軌的 duration_ms 是整軌長度
            // 最後一軌的 end_ms 是 0；那時軌的結尾＝起點＋這一軌的長度（duration_ms 是軌長，不是整檔長）
            let end = if song.end_ms > st { song.end_ms } else { st + song.duration_ms.max(0) };
            (fp.clone(), st, (end - st).max(0))
        }
        None => (song.path.clone(), 0, song.duration_ms.max(0)),
    };
    let skip = (len / 4).min(30_000);
    let span = if len > 0 { (len - skip).min(60_000) } else { 60_000 };
    let mono = crate::analysis::decode_mono(&path, start + skip, span)?;
    Ok(crate::analysis::detect_bpm(&mono))
}

/// 在目前的播放位置加 CUE 分軌點（P3-1 C）。`position_ms` 是這首歌自己的時間（CUE 分軌從那一軌開頭算）。
/// 回傳給使用者看的結果說明。
pub fn add_cue_split(state: &DbState, song_id: i64, position_ms: i64, title: Option<String>) -> Result<String, String> {
    let song = {
        let conn = db_lock(state);
        get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?
    };
    let (audio, cue, at, duration) = match (&song.file_path, &song.cue_path) {
        // 分軌點要落在這一軌裡面：上限是這一軌的結尾（整檔的絕對時間），不是這一軌的長度
        (Some(fp), Some(cp)) => {
            let st = song.start_ms.max(0);
            let end = if song.end_ms > st { song.end_ms } else { st + song.duration_ms.max(0) };
            (PathBuf::from(fp), PathBuf::from(cp), st.checked_add(position_ms.max(0)).ok_or("播放位置不對")?, end)
        }
        (None, None) => {
            let audio = PathBuf::from(&song.path);
            (audio.clone(), audio.with_extension("cue"), position_ms, song.duration_ms)
        }
        _ => return Err("這首歌的 CUE 資料不完整".into()),
    };
    validate_local_path(&audio)?;
    let mut sheet = if cue.exists() {
        crate::cueedit::load_for(&cue, &audio)?
    } else {
        crate::cueedit::new_sheet(&audio, &cue, song.title.clone(), song.artist.clone(), song.album.clone())
    };
    let n = crate::cueedit::insert_split(&mut sheet, at, title, duration)?;
    let backup = crate::cueedit::save(&sheet, &cue)?;
    let mut msg = format!("已在 {} 加第 {n} 軌，存到 {}。重新掃描這個資料夾後會出現分軌。", crate::cueedit::msf(at), cue.display());
    if let Some(b) = backup {
        msg.push_str(&format!("原本的 .cue 備份在 {}。", b.display()));
    }
    Ok(msg)
}

/// ReplayGain 計算（P3-1 D）。`write` 為 false 只算不寫。寫入時同時更新資料庫的四個 ReplayGain 欄位，播放馬上用新值。
/// CUE 分軌會算，但不寫（好幾首共用一個實體檔）。
pub fn replaygain(state: &DbState, song_ids: &[i64], with_album: bool, write: bool) -> Result<Vec<crate::rgcalc::RgRow>, String> {
    if song_ids.is_empty() {
        return Err("沒有選到歌".into());
    }
    if song_ids.len() > crate::batchtag::MAX_SONGS {
        return Err(format!("一次最多 {} 首", crate::batchtag::MAX_SONGS));
    }
    let songs: Vec<Song> = {
        let conn = db_lock(state);
        let mut v = Vec::new();
        for id in song_ids {
            if let Some(s) = get_song(&conn, *id).map_err(|e| e.to_string())? { v.push(s); }
        }
        v
    };
    let computed = crate::rgcalc::compute(&songs, with_album);
    let mut rows = Vec::with_capacity(computed.len());
    for (song, mut row, _) in computed {
        if write {
            if let (Some(track), None) = (row.track, &row.error) {
                if let Some(reason) = crate::tagedit::read_only_reason(&song) {
                    row.error = Some(reason);
                } else {
                    match crate::rgcalc::write_tags(&song.path, &track, row.album.as_ref()) {
                        Ok(()) => {
                            row.written = true;
                            let conn = db_lock(state);
                            let a = row.album;
                            conn.execute(
                                "UPDATE songs SET replaygain_track_gain=?1, replaygain_track_peak=?2, replaygain_album_gain=?3, replaygain_album_peak=?4 WHERE id=?5",
                                rusqlite::params![track.gain_db as f32, track.peak as f32, a.map(|g| g.gain_db as f32), a.map(|g| g.peak as f32), song.id],
                            ).map_err(|e| e.to_string())?;
                        }
                        Err(e) => row.error = Some(e),
                    }
                }
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

/// 開始批次轉檔（P3-2）。先排好工作（撞名或已有檔案就整批不開始），馬上回傳批號；進度與結束用事件
/// `convert-progress`、`convert-done` 通知前端。
pub fn convert_start(
    state: &DbState,
    song_ids: &[i64],
    options: crate::convert::ConvertOptions,
    on_progress: std::sync::Arc<dyn Fn(crate::convert::Progress) + Send + Sync>,
    on_done: std::sync::Arc<dyn Fn(crate::convert::BatchSummary) + Send + Sync>,
) -> Result<(u64, usize), String> {
    let ffmpeg = locate("ffmpeg.exe").map(|(p, _, _)| p).ok_or("這台電腦找不到 ffmpeg，無法轉檔")?;
    if song_ids.len() > crate::batchtag::MAX_SONGS {
        return Err(format!("一次最多 {} 首", crate::batchtag::MAX_SONGS));
    }
    let (songs, externals) = {
        let conn = db_lock(state);
        let mut v = Vec::new();
        for id in song_ids {
            if let Some(s) = get_song(&conn, *id).map_err(|e| e.to_string())? { v.push(s); }
        }
        (v, crate::convert::load_externals(&conn))
    };
    let tags: Vec<TagEdit> = songs.iter().map(crate::tagedit::read).collect();
    let out_dir = PathBuf::from(options.output_dir.trim());
    validate_local_path(&out_dir)?;
    let jobs = crate::convert::plan(&songs, &tags, &options, &externals)?;
    let n = jobs.len();
    Ok((crate::convert::start(jobs, options, externals, ffmpeg, on_progress, on_done), n))
}

/// 批次工具預覽（P3-1 B）。
pub fn batch_preview(state: &DbState, req: &crate::batchtag::BatchRequest) -> Result<Vec<crate::batchtag::PreviewRow>, String> {
    let (songs, tags, roots) = batch_ctx_parts(state, &req.song_ids)?;
    let ctx = crate::batchtag::Ctx { songs, tags, roots: &roots };
    match &req.op {
        crate::batchtag::BatchOp::Rename { template, base_dir } => crate::batchtag::plan_rename(&ctx, template, base_dir),
        op => Ok(crate::batchtag::plan_tags_with(&ctx, op, detect_bpm_for)?.into_iter().map(|(row, _)| row).collect()),
    }
}

/// 批次工具執行（P3-1 B）：用目前的檔案與資料庫重算計畫再做，不信任前端的預覽。
pub fn batch_apply(state: &DbState, req: &crate::batchtag::BatchRequest) -> Result<crate::batchtag::BatchResult, String> {
    let (songs, tags, roots) = batch_ctx_parts(state, &req.song_ids)?;
    let ctx = crate::batchtag::Ctx { songs, tags, roots: &roots };
    match &req.op {
        crate::batchtag::BatchOp::Rename { template, base_dir } => {
            let rows = crate::batchtag::plan_rename(&ctx, template, base_dir)?;
            let conn = db_lock(state);
            Ok(crate::batchtag::apply_rename(&conn, &rows, &roots))
        }
        op => {
            let plan = crate::batchtag::plan_tags_with(&ctx, op, detect_bpm_for)?;
            let mut result = crate::batchtag::BatchResult::default();
            for (row, mut edit) in plan {
                match row.status.as_str() {
                    "same" => result.unchanged += 1,
                    "skip" => result.failed.push(format!("{}：{}", row.name, row.reason.unwrap_or_default())),
                    _ => {
                        edit.song_id = row.song_id;
                        match write_tags(state, &edit) {
                            Ok(()) => result.changed += 1,
                            Err(e) => result.failed.push(format!("{}：{e}", row.name)),
                        }
                    }
                }
            }
            Ok(result)
        }
    }
}

/// 用本機 ffmpeg 轉檔。沒有 ffmpeg 或沒有輸出檔就回錯誤，不回假路徑。
pub fn convert_audio(state: &DbState, req: &ConvertRequest) -> Result<String, String> {
    let ffmpeg_path = locate("ffmpeg.exe").map(|(p, _, _)| p).ok_or("這台電腦找不到 ffmpeg，無法轉檔")?;
    let ext = match req.format.as_str() {
        "mp3" | "flac" | "wav" | "ogg" => req.format.as_str(),
        _ => return Err("只支援 mp3、flac、wav、ogg".into()),
    };
    let conn = db_lock(state);
    let song = get_song(&conn, req.song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?;
    let dir = PathBuf::from(req.output_dir.trim());
    if req.output_dir.trim().is_empty() || !dir.is_dir() {
        return Err("輸出資料夾不存在。請填一個已經存在的路徑".into());
    }
    let stem = Path::new(&song.path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c > '\u{007f}' { c } else { '_' }).collect();
    let output = dir.join(format!("{safe}.{ext}"));
    let kbps = req.bitrate_kbps.unwrap_or(320).clamp(64, 320);
    let rate = format!("{kbps}k");
    let input_path = PathBuf::from(&song.path);
    let source_handle = crate::open_with::open_validated_file(&input_path)?;
    let input = crate::open_with::get_final_path_from_handle(&source_handle)?;

    let mut cmd = Command::new(&ffmpeg_path);
    cmd.creation_flags(0x0800_0000);
    // SE11：本機轉檔只允許 file/pipe 協議，且白名單必須在 -i 之前。
    cmd.args(["-nostdin", "-y", "-protocol_whitelist", "file,pipe", "-i"]);
    cmd.arg(&input).arg("-vn");
    match ext {
        "mp3" => { cmd.args(["-c:a", "libmp3lame", "-b:a", &rate]); }
        "flac" => { cmd.args(["-c:a", "flac"]); }
        "wav" => { cmd.args(["-c:a", "pcm_s16le"]); }
        "ogg" => { cmd.args(["-c:a", "libvorbis", "-q:a", "6"]); }
        _ => {}
    }
    cmd.arg(&output);

    // SE3-1: 使用獨立 stderr 讀取執行緒與持久化 Sanitizer，避免 ffmpeg 因 stderr 緩衝區滿而阻塞
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("無法執行 ffmpeg: {e}"))?;

    let stderr = child.stderr.take().ok_or("ffmpeg 無 stderr")?;
    let stderr_thread = crate::open_with::spawn_stderr_sanitizer(Some(stderr), None);

    let status = child.wait().map_err(|e| format!("ffmpeg 等待失敗: {e}"))?;
    let _ = stderr_thread.join();
    drop(source_handle);

    if !status.success() {
        // stderr 已在執行緒中清洗並記錄，這裡只回傳通用錯誤
        return Err("轉檔失敗（詳細錯誤請見 open-with.log）".into());
    }
    if !output.exists() {
        return Err("ffmpeg 結束了，但沒有產生檔案".into());
    }
    Ok(output.to_string_lossy().to_string())
}

/// 依路徑找已掃描的歌曲。找不到就由前端用檔名直接播。
pub fn song_by_path(state: &DbState, path: &str) -> Result<Option<Song>, String> {
    let conn = db_lock(state);
    let alt = if path.contains('/') { path.replace('/', "\\") } else { path.replace('\\', "/") };
    let sql = format!("SELECT {SONG_COLS} FROM songs WHERE path = ?1 OR path = ?2 LIMIT 1");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map(rusqlite::params![path, alt], |row| song_from_row(row))
        .map_err(|e| e.to_string())?;
    match rows.next() {
        Some(row) => Ok(Some(row.map_err(|e| e.to_string())?)),
        None => Ok(None),
    }
}
pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err("檔案不在這個路徑".into());
    }
    Command::new("explorer")
        .arg(format!("/select,{path}"))
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("無法開啟檔案總管: {e}"))?;
    Ok(())
}

fn positive(n: Option<i32>) -> Option<i32> {
    n.filter(|v| *v > 0)
}

pub fn classify_drop(paths: &[String]) -> crate::models::DropPaths {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for path in paths {
        let p = Path::new(path);
        // SE1：拖放入口必須先驗證本機路徑
        if validate_local_path(p).is_err() {
            continue;
        }
        if p.is_dir() {
            dirs.push(path.clone());
        } else if p.is_file() {
            files.push(path.clone());
        }
    }
    crate::models::DropPaths { files, dirs }
}

pub fn list_radio(state: &DbState) -> Result<Vec<crate::models::RadioStation>, String> {
    let conn = db_lock(state);
    let mut stmt = conn.prepare("SELECT id, name, url, created_at FROM radio_stations ORDER BY id ASC").map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], |row| {
        Ok(crate::models::RadioStation {
            id: row.get(0)?,
            name: row.get(1)?,
            url: row.get(2)?,
            created_at: row.get(3)?,
        })
    }).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

pub fn save_radio(state: &DbState, name: &str, url: &str) -> Result<i64, String> {
    let name = name.trim();
    let url = url.trim();
    if name.is_empty() {
        return Err("電台名稱不能是空的".into());
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只接受 http 或 https 串流網址".into());
    }
    let conn = db_lock(state);
    conn.execute(
        "INSERT INTO radio_stations (name, url, created_at) VALUES (?1, ?2, ?3)",
        rusqlite::params![name, url, chrono::Utc::now().to_rfc3339()],
    ).map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn rename_radio(state: &DbState, id: i64, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("電台名稱不能是空的".into());
    }
    let conn = db_lock(state);
    let n = conn.execute("UPDATE radio_stations SET name = ?1 WHERE id = ?2", rusqlite::params![name, id]).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("找不到這個電台".into());
    }
    Ok(())
}

pub fn delete_radio(state: &DbState, id: i64) -> Result<(), String> {
    let conn = db_lock(state);
    conn.execute("DELETE FROM radio_stations WHERE id = ?1", [id]).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn write_tags_batch(state: &DbState, batch: &crate::models::TagBatch) -> Result<crate::models::TagBatchResult, String> {
    if batch.song_ids.is_empty() {
        return Err("沒有選到歌".into());
    }
    if batch.artist.is_none() && batch.album.is_none() && batch.genre.is_none() && batch.year.is_none() {
        return Err("沒有要改的欄位".into());
    }
    let mut updated = 0i64;
    let mut failed = Vec::new();
    for id in &batch.song_ids {
        let result = read_tags(state, *id).and_then(|mut edit| {
            if let Some(v) = &batch.artist { edit.artist = v.clone(); }
            if let Some(v) = &batch.album { edit.album = v.clone(); }
            if let Some(v) = &batch.genre { edit.genre = v.clone(); }
            if batch.year.is_some() { edit.year = batch.year; }
            let label = if edit.title.is_empty() { format!("歌曲 {id}") } else { edit.title.clone() };
            write_tags(state, &edit).map_err(|e| format!("{label}: {e}"))
        });
        match result {
            Ok(()) => updated += 1,
            Err(e) => failed.push(e),
        }
    }
    Ok(crate::models::TagBatchResult { updated, failed })
}


#[cfg(test)]
mod tests {
    use super::*;
    use lofty::{ItemKey, Tag};

    /// 產生 0.1 秒的靜音 WAV，並先放一個空標籤（write_tags 只改既有的主要標籤）。
    fn tagged_wav(dir: &std::path::Path) -> String {
        let path = dir.join("t.wav");
        let (rate, ch, n) = (8000u32, 1u16, 800u32);
        let data_len = n * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&ch.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat(0u8).take(data_len as usize));
        std::fs::write(&path, b).unwrap();
        let mut f = lofty::read_from_path(&path).unwrap();
        let kind = f.primary_tag_type();
        let mut tag = Tag::new(kind);
        tag.insert_text(ItemKey::Comment, "fixture".into()); // 空標籤不會被存檔
        f.insert_tag(tag);
        f.save_to_path(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// 資料夾分類計數必須排除被虛擬曲目引用的整軌實體檔，只算虛擬曲目與一般歌曲。
    #[test]
    fn library_facets_folder_excludes_physical_file_referenced_by_cue_tracks() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();

        conn.execute(
            "INSERT INTO songs (path, duration_ms, file_mtime, file_path, cue_path, start_ms, end_ms) \
             VALUES (?1, 10000, 1, NULL, NULL, 0, 0)",
            [r"C:\m\disc.flac"],
        ).unwrap();
        for (path, start_ms) in [(r"C:\m\disc.flac#1", 0), (r"C:\m\disc.flac#2", 5000)] {
            conn.execute(
                "INSERT INTO songs (path, duration_ms, file_mtime, file_path, cue_path, start_ms, end_ms) \
                 VALUES (?1, 1000, 1, ?2, ?3, ?4, 0)",
                rusqlite::params![path, r"C:\m\disc.flac", r"C:\m\disc.cue", start_ms],
            ).unwrap();
        }
        conn.execute(
            "INSERT INTO songs (path, duration_ms, file_mtime, file_path, cue_path, start_ms, end_ms) \
             VALUES (?1, 1000, 1, NULL, NULL, 0, 0)",
            [r"C:\other\song.mp3"],
        ).unwrap();

        let state = DbState { conn: std::sync::Mutex::new(conn) };
        let facets = library_facets(&state, "folder").unwrap();
        let folder_m = facets.iter().find(|f| f.key == r"C:\m").expect("C:\\m facet must exist");
        assert_eq!(folder_m.count, 2, "實體整軌不得重複計入資料夾分類");
    }

    #[test]
    fn write_tags_succeeds_and_search_follows() {
        let dir = tempfile::tempdir().unwrap();
        let wav = tagged_wav(dir.path());
        let conn = crate::db::open_connection(&dir.path().join("t.db")).unwrap();
        crate::db::init_db(&conn).unwrap();
        conn.execute(
            "INSERT INTO songs (path, title, artist, duration_ms, file_mtime) VALUES (?1, '舊歌名', '舊歌手', 100, 1)",
            [&wav],
        ).unwrap();
        let id = conn.last_insert_rowid();
        let state = DbState { conn: std::sync::Mutex::new(conn) };
        let edit = TagEdit {
            song_id: id, title: "新歌名測試".into(), artist: "新歌手".into(), album: "專輯".into(),
            genre: "Rock".into(), year: Some(2020), track_number: Some(3), disc_number: None,
            ..Default::default()
        };
        write_tags(&state, &edit).expect("tag write must report success after the file and row are updated");
        let conn = state.conn.lock().unwrap();
        assert_eq!(crate::db::search_songs(&conn, "新歌名測試", 10).unwrap().total, 1);
        assert_eq!(crate::db::search_songs(&conn, "舊歌名", 10).unwrap().total, 0);
        drop(conn);

        let batch = crate::models::TagBatch { song_ids: vec![id], artist: Some("批次歌手".into()), album: None, genre: None, year: None };
        let r = write_tags_batch(&state, &batch).unwrap();
        assert_eq!((r.updated, r.failed.len()), (1, 0), "batch must not list a written song as failed: {:?}", r.failed);
        let conn = state.conn.lock().unwrap();
        assert_eq!(crate::db::search_songs(&conn, "批次歌手", 10).unwrap().total, 1);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (input, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64_encode(input.as_bytes()), want);
        }
    }

    #[test]
    fn cover_thumb_reads_db_path_and_shrinks_to_64px() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("cover.png");
        image::RgbImage::from_pixel(400, 300, image::Rgb([200, 10, 10])).save(&png).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        conn.execute("INSERT INTO songs (path, duration_ms, file_mtime, cover_path) VALUES ('C:/a.flac', 1, 1, ?1)", [png.to_string_lossy().to_string()]).unwrap();
        let with = conn.last_insert_rowid();
        conn.execute("INSERT INTO songs (path, duration_ms, file_mtime) VALUES ('C:/b.flac', 1, 1)", []).unwrap();
        let without = conn.last_insert_rowid();
        conn.execute("INSERT INTO songs (path, duration_ms, file_mtime, cover_path) VALUES ('C:/c.flac', 1, 1, ?1)", [dir.path().join("nope.jpg").to_string_lossy().to_string()]).unwrap();
        let broken = conn.last_insert_rowid();
        let state = DbState { conn: std::sync::Mutex::new(conn) };
        let url = cover_thumb(&state, with).unwrap().expect("有封面就要回傳縮圖");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let raw = url.trim_start_matches("data:image/jpeg;base64,");
        assert!(raw.len() < 8000, "縮圖應該很小：{} 字元", raw.len());
        assert_eq!(cover_thumb(&state, without).unwrap(), None);
        assert_eq!(cover_thumb(&state, broken).unwrap(), None, "檔案不見了回傳 None，不報錯");
        assert_eq!(cover_thumb(&state, 9999).unwrap(), None);
        assert_eq!(cover_thumb_from_bytes(b"not an image"), None);
    }
}
