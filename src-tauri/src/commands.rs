#[cfg(windows)]
use std::os::windows::process::CommandExt;
use crate::db::{
    add_music_folder, add_song_to_playlist, create_playlist, db_lock, delete_playlist, delete_song,
    get_lyrics, get_song, increment_play_count, init_db, list_music_folders, list_playlist_items,
    list_playlists, list_songs, load_config, mark_missing_songs, record_play_history, remove_from_playlist,
    get_config_value, remove_music_folder, save_config_kv, save_lyrics, search_songs, set_lyrics_offset,
    update_playlist, update_playlist_order,
    add_smart_playlist_rule, list_smart_playlist_rules, delete_smart_playlist_rules, query_smart_playlist_songs,
};
use crate::models::{
    AppConfig, CuePlaybackInfo, DbState, Lyrics, MusicFolder, NewMusicFolder, NewPlaylist,
    NewPlaylistItem, NewSong, PlayHistory, Playlist, PlaylistItem, PlaylistOrderUpdate,
    PlayerCommand, PlayerState, PlayMode, SearchResult, Song, SmartPlaylistRule,
};
use crate::open_with::{log_line, sanitize_log};
use crate::output_control::{self, OutputError, OutputMode, OutputOptions, OutputOutcome, OutputReply};
use crate::scanner::scan_music_folders;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};

// ============================================================================
// 播放器控制命令（音訊執行緒透過 mpsc 接收，UI 執行緒只發指令）
// ============================================================================

/// 以最後一個 `#` 切開前端虛擬曲目路徑；實體檔本身含 `#` 時仍可正確切分。
fn split_virtual_track_path(path: &str) -> Option<(&str, &str)> {
    path.rsplit_once('#')
}

/// 虛擬識別的前段必須與 DB 的實體檔路徑一致，避免用虛擬識別直接開檔。
fn validate_virtual_track_path(path: &str, db_file_path: &str) -> Result<(), String> {
    let Some((prefix, track_index)) = split_virtual_track_path(path) else {
        return Err("虛擬曲目路徑缺少分軌編號".to_string());
    };
    if track_index.is_empty() {
        return Err("虛擬曲目路徑的分軌編號不可為空".to_string());
    }
    if prefix != db_file_path {
        return Err("虛擬曲目路徑與資料庫實體檔路徑不一致".to_string());
    }
    Ok(())
}

struct CommandPlaybackData {
    rg: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
    cue: CuePlaybackInfo,
}

/// 命令執行緒查 DB 一次，取得 ReplayGain 與分軌中繼資料；音訊執行緒不再查 DB。
fn playback_data_for_song(
    db_state: &tauri::State<'_, DbState>,
    path: &str,
    song_id: i64,
) -> Result<CommandPlaybackData, String> {
    let conn = db_lock(db_state);
    playback_data_for_song_conn(&conn, path, song_id)
}

/// 從既有連線組裝播放資料，方便在不啟動 Tauri 的單元測試中驗證。
fn playback_data_for_song_conn(
    conn: &rusqlite::Connection,
    path: &str,
    song_id: i64,
) -> Result<CommandPlaybackData, String> {
    let song = get_song(conn, song_id).map_err(|e| format!("查詢歌曲失敗: {e}"))?;
    let rg = crate::db::get_replaygain(conn, song_id).unwrap_or((None, None, None, None));

    // song_id=0 或查無資料時當一般歌曲處理：播放器直接以傳入的 path 開檔。
    // 只有查到虛擬曲目且 path 前段不符才算錯誤。
    let cue = match song {
        Some(song) if song.file_path.is_some() => {
            let file_path = song.file_path.unwrap_or_default();
            let track_duration_ms = song.duration_ms;
            validate_virtual_track_path(path, &file_path)?;
            CuePlaybackInfo {
                file_path: Some(file_path),
                cue_path: song.cue_path,
                cue_start_ms: song.start_ms,
                cue_end_ms: song.end_ms,
                track_duration_ms,
            }
        }
        _ => CuePlaybackInfo::default(),
    };

    Ok(CommandPlaybackData { rg, cue })
}

/// 載入並播放一首歌曲（path、song_id、token）。
#[tauri::command]
pub fn player_load(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    path: String,
    song_id: i64,
    token: u64,
) -> Result<(), String> {
    crate::open_with::log_line(&format!("CMD player_load path={path} song_id={song_id} token={token}"));
    let data = playback_data_for_song(&db_state, &path, song_id)?;
    let tx = state.tx.lock().map_err(|e| e.to_string())?;
    let tx = tx.as_ref().ok_or("播放器尚未初始化")?;
    tx.send(PlayerCommand::Load {
        path,
        song_id,
        token,
        rg_track_gain: data.rg.0,
        rg_track_peak: data.rg.1,
        rg_album_gain: data.rg.2,
        rg_album_peak: data.rg.3,
        cue_file_path: data.cue.file_path,
        cue_path: data.cue.cue_path,
        cue_start_ms: data.cue.cue_start_ms,
        cue_end_ms: data.cue.cue_end_ms,
        cue_duration_ms: data.cue.track_duration_ms,
    })
        .map_err(|e| e.to_string())
}

/// 設定下一首（立即回傳，背景準備）。
#[tauri::command]
pub fn player_set_next(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    path: String,
    song_id: i64,
    token: u64,
    play_seq: Option<u64>,
) -> Result<(), String> {
    crate::open_with::log_line(&format!("CMD player_set_next path={path} song_id={song_id} token={token}"));
    let data = playback_data_for_song(&db_state, &path, song_id)?;
    let cmd = PlayerCommand::SetNext {
        path,
        song_id,
        token,
        play_seq,
        rg_track_gain: data.rg.0,
        rg_track_peak: data.rg.1,
        rg_album_gain: data.rg.2,
        rg_album_peak: data.rg.3,
        cue_file_path: data.cue.file_path,
        cue_path: data.cue.cue_path,
        cue_start_ms: data.cue.cue_start_ms,
        cue_end_ms: data.cue.cue_end_ms,
        cue_duration_ms: data.cue.track_duration_ms,
    };
    send_cmd(state, cmd)
}

/// 清除下一首。
#[tauri::command]
pub fn player_clear_next(
    state: State<'_, PlayerState>,
    no_next: Option<bool>,
    play_seq: Option<u64>,
) -> Result<(), String> {
    crate::open_with::log_line("CMD player_clear_next");
    send_cmd(state, PlayerCommand::ClearNext { no_next: no_next.unwrap_or(false), play_seq })
}

/// 預載下一首（用於無縫切歌，gapless）。保留相容性，內部轉為 SetNext。
#[tauri::command]
pub fn player_preload(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    path: String,
    song_id: i64,
) -> Result<(), String> {
    let token = 0; // 相容模式不帶 token
    let data = playback_data_for_song(&db_state, &path, song_id)?;
    let cmd = PlayerCommand::SetNext {
        path,
        song_id,
        token,
        play_seq: None,
        rg_track_gain: data.rg.0,
        rg_track_peak: data.rg.1,
        rg_album_gain: data.rg.2,
        rg_album_peak: data.rg.3,
        cue_file_path: data.cue.file_path,
        cue_path: data.cue.cue_path,
        cue_start_ms: data.cue.cue_start_ms,
        cue_end_ms: data.cue.cue_end_ms,
        cue_duration_ms: data.cue.track_duration_ms,
    };
    send_cmd(state, cmd)
}

#[tauri::command]
pub fn player_play(state: State<'_, PlayerState>) -> Result<(), String> {
    crate::open_with::log_line("CMD player_play called");
    send_cmd(state, PlayerCommand::Play)
}

#[tauri::command]
pub fn player_pause(state: State<'_, PlayerState>) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Pause)
}

#[tauri::command]
pub fn player_toggle(state: State<'_, PlayerState>) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Toggle)
}

#[tauri::command]
pub fn player_stop(state: State<'_, PlayerState>) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Stop)
}

#[tauri::command]
pub fn player_next(state: State<'_, PlayerState>) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Next)
}

#[tauri::command]
pub fn player_prev(state: State<'_, PlayerState>) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Prev)
}

#[tauri::command]
pub fn player_seek(
    state: State<'_, PlayerState>,
    position_ms: i64,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::Seek { position_ms })
}

#[tauri::command]
pub fn player_set_volume(
    state: State<'_, PlayerState>,
    volume: f32,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetVolume { volume })
}

#[tauri::command]
pub fn player_set_mode(
    state: State<'_, PlayerState>,
    mode: PlayMode,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetMode { mode })
}

/// 取得目前播放位置（毫秒）。
#[tauri::command]
pub fn player_position(_state: State<'_, PlayerState>) -> Result<i64, String> {
    // position 由前端透過 timer 轮询，這裡預留介面；實際位置由 Sink.get_pos() 在音訊執行緒維護。
    // 為簡化，前端使用本地音訊元素或透過事件同步；此 command 回傳 0 作為佔位。
    Ok(0)
}

fn send_cmd(state: State<'_, PlayerState>, cmd: PlayerCommand) -> Result<(), String> {
    let tx = state.tx.lock().map_err(|e| e.to_string())?;
    let tx = tx.as_ref().ok_or("播放器尚未初始化")?;
    tx.send(cmd).map_err(|e| e.to_string())
}

/// 載入歌曲並停在指定位置，不開始播放。重新開啟時接進度用，避免 player_load 先出聲。
#[tauri::command]
pub fn player_prepare(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    path: String,
    song_id: i64,
    position_ms: i64,
    token: u64,
) -> Result<(), String> {
    crate::open_with::log_line(&format!("CMD player_prepare path={path} song_id={song_id} position_ms={position_ms} token={token}"));
    let data = playback_data_for_song(&db_state, &path, song_id)?;
    let cmd = PlayerCommand::Prepare {
        path,
        song_id,
        position_ms,
        token,
        rg_track_gain: data.rg.0,
        rg_track_peak: data.rg.1,
        rg_album_gain: data.rg.2,
        rg_album_peak: data.rg.3,
        cue_file_path: data.cue.file_path,
        cue_path: data.cue.cue_path,
        cue_start_ms: data.cue.cue_start_ms,
        cue_end_ms: data.cue.cue_end_ms,
        cue_duration_ms: data.cue.track_duration_ms,
    };
    send_cmd(state, cmd)
}

// ============================================================================
// 音樂庫 / 掃描
// ============================================================================

/// 掃描音樂資料夾（平行讀取 Tag、產生封面縮圖、寫入資料庫）。進度經由 event 傳給前端。
#[tauri::command]
pub fn scan_folders(
    app: AppHandle,
    state: State<'_, DbState>,
    folders: Vec<String>,
) -> Result<crate::models::ScanProgress, String> {
    scan_music_folders(app, state, folders)
}

/// 取得歌曲列表（分頁、排序）。
#[tauri::command]
pub fn get_songs(
    state: State<'_, DbState>,
    limit: i64,
    offset: i64,
    order_by: String,
    order_dir: String,
) -> Result<Vec<Song>, String> {
    let conn = db_lock(&state);
    list_songs(&conn, limit, offset, &order_by, &order_dir).map_err(|e| e.to_string())
}

/// 全文搜尋（FTS5，支援中文、拼音、拼音首字母、片段）。
#[tauri::command]
pub fn search_songs_cmd(
    state: State<'_, DbState>,
    query: String,
    limit: i64,
) -> Result<SearchResult, String> {
    let conn = db_lock(&state);
    search_songs(&conn, &query, limit).map_err(|e| e.to_string())
}

/// 取得單首歌曲。
#[tauri::command]
pub fn get_song_cmd(
    state: State<'_, DbState>,
    id: i64,
) -> Result<Option<Song>, String> {
    let conn = db_lock(&state);
    get_song(&conn, id).map_err(|e| e.to_string())
}

/// 播放完成：play_count +1，更新 last_played_at，寫入播放歷史。
#[tauri::command]
pub fn song_played(
    state: State<'_, DbState>,
    id: i64,
) -> Result<(), String> {
    let conn = db_lock(&state);
    increment_play_count(&conn, id).map_err(|e| e.to_string())
}

/// 記錄播放歷史（最近播放歌單使用）。
#[tauri::command]
pub fn record_history(
    state: State<'_, DbState>,
    id: i64,
) -> Result<(), String> {
    let conn = db_lock(&state);
    record_play_history(&conn, id).map_err(|e| e.to_string())
}

// ============================================================================
// 歌單管理
// ============================================================================

#[tauri::command]
pub fn create_playlist_cmd(
    state: State<'_, DbState>,
    playlist: NewPlaylist,
) -> Result<i64, String> {
    let conn = db_lock(&state);
    create_playlist(&conn, &playlist).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_playlists_cmd(state: State<'_, DbState>) -> Result<Vec<Playlist>, String> {
    let conn = db_lock(&state);
    list_playlists(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn update_playlist_cmd(
    state: State<'_, DbState>,
    id: i64,
    name: String,
) -> Result<(), String> {
    let conn = db_lock(&state);
    update_playlist(&conn, id, &name).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_playlist_cmd(state: State<'_, DbState>, id: i64) -> Result<(), String> {
    let conn = db_lock(&state);
    delete_playlist(&conn, id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn add_song_to_playlist_cmd(
    state: State<'_, DbState>,
    item: NewPlaylistItem,
) -> Result<i64, String> {
    let conn = db_lock(&state);
    crate::db::ensure_unlocked(&conn, item.playlist_id)?;
    add_song_to_playlist(&conn, &item).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_playlist_items_cmd(
    state: State<'_, DbState>,
    playlist_id: i64,
) -> Result<Vec<PlaylistItem>, String> {
    let conn = db_lock(&state);
    list_playlist_items(&conn, playlist_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_from_playlist_cmd(state: State<'_, DbState>, item_id: i64, playlist_id: Option<i64>) -> Result<(), String> {
    let conn = db_lock(&state);
    let owner = crate::db::item_playlist(&conn, item_id).map_err(|e| e.to_string())?;
    if let (Some(expected), Some(actual)) = (playlist_id, owner) {
        if expected != actual {
            return Err("這個項目不在目前的歌單，沒有刪除".into());
        }
    }
    if let Some(pid) = owner {
        crate::db::ensure_unlocked(&conn, pid)?;
    }
    remove_from_playlist(&conn, item_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn update_playlist_order_cmd(
    state: State<'_, DbState>,
    update: PlaylistOrderUpdate,
) -> Result<(), String> {
    let mut conn = db_lock(&state);
    crate::db::ensure_unlocked(&conn, update.playlist_id)?;
    update_playlist_order(&mut *conn, &update).map_err(|e| e.to_string())
}

/// 在指定位置加書籤（P2-3）。label 空白時用「曲名 mm:ss」。
#[tauri::command]
pub fn add_bookmark_cmd(state: State<'_, DbState>, song_id: i64, position_ms: i64, label: Option<String>) -> Result<i64, String> {
    let conn = db_lock(&state);
    crate::db::add_bookmark(&conn, song_id, position_ms, label.as_deref())
}

#[tauri::command]
pub fn list_bookmarks_cmd(state: State<'_, DbState>) -> Result<Vec<crate::models::Bookmark>, String> {
    let conn = db_lock(&state);
    crate::db::list_bookmarks(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_bookmark_cmd(state: State<'_, DbState>, id: i64, label: String) -> Result<(), String> {
    let conn = db_lock(&state);
    crate::db::rename_bookmark(&conn, id, &label)
}

#[tauri::command]
pub fn delete_bookmark_cmd(state: State<'_, DbState>, id: i64) -> Result<(), String> {
    let conn = db_lock(&state);
    crate::db::delete_bookmark(&conn, id).map(|_| ()).map_err(|e| e.to_string())
}

/// 手動評分（P2-4）：rating 0–5，null 清除。設定 `rating_write_tags` 是 "true" 時，同時寫進檔案標籤；
/// 寫檔失敗的逐一列在 failed，資料庫的評分照樣改（使用者在畫面上看得到哪些檔案沒寫進去）。
#[tauri::command(async)]
pub fn set_rating_cmd(state: State<'_, DbState>, song_ids: Vec<i64>, rating: Option<i32>) -> Result<crate::ratings::RatingResult, String> {
    if song_ids.is_empty() { return Err("沒有選到歌".into()); }
    if song_ids.len() > crate::batchtag::MAX_SONGS { return Err(format!("一次最多 {} 首", crate::batchtag::MAX_SONGS)); }
    // 資料庫在一個交易裡一次改完（全成功或全不改），放掉鎖之後才寫檔，寫檔慢也不會卡住其他查詢。
    let (write_tags, songs) = {
        let mut conn = db_lock(&state);
        let write_tags = crate::db::get_config_value(&conn, "rating_write_tags").ok().flatten().as_deref() == Some("true");
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for id in &song_ids {
            crate::ratings::set_rating(&tx, *id, rating)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        let songs: Vec<crate::models::Song> = if write_tags {
            song_ids.iter().filter_map(|id| crate::db::get_song(&conn, *id).ok().flatten()).collect()
        } else {
            Vec::new()
        };
        (write_tags, songs)
    };
    let updated = song_ids.len() as i64;
    let mut failed = Vec::new();
    if write_tags {
        for song in songs {
            let name = song.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| song.path.clone());
            if song.cue_path.is_some() {
                failed.push(format!("{name}：CUE 分軌共用一個實體檔，不寫進檔案"));
                continue;
            }
            if let Err(e) = crate::ratings::write_rating_tag(&song.path, rating) {
                failed.push(format!("{name}：{e}"));
            }
        }
    }
    Ok(crate::ratings::RatingResult { updated, failed })
}

/// 記一次聽歌結果（P2-4）：kind 是 "skip"（播不到 30% 就手動換歌）或 "complete"（自然播完）。回傳新的自動評分。
#[tauri::command]
pub fn record_listen_cmd(state: State<'_, DbState>, song_id: i64, kind: crate::ratings::ListenKind) -> Result<Option<i32>, String> {
    let mut conn = db_lock(&state);
    crate::ratings::record_listen(&mut *conn, song_id, kind)
}

/// 換掉全部的全域快捷鍵（P2-6）。回傳註冊成功的動作與失敗原因（格式不合、媒體鍵、被別的程式佔用）。
#[tauri::command]
pub fn set_global_hotkeys_cmd(bindings: Vec<crate::hotkeys::Binding>) -> Result<crate::hotkeys::RegisterResult, String> {
    crate::hotkeys::set_global(&bindings)
}

/// 偵測一首歌的 BPM（P3-1 C），不寫入。偵測不到回 None。
#[tauri::command(async)]
pub fn detect_bpm_cmd(state: State<'_, DbState>, song_id: i64) -> Result<Option<i32>, String> {
    let song = {
        let conn = db_lock(&state);
        crate::db::get_song(&conn, song_id).map_err(|e| e.to_string())?.ok_or("找不到歌曲")?
    };
    Ok(crate::extras::detect_bpm_for(&song)?.map(|b| b.round() as i32))
}

/// 在目前播放位置加 CUE 分軌點（P3-1 C）。回傳結果說明。
#[tauri::command(async)]
pub fn cue_add_split_cmd(state: State<'_, DbState>, song_id: i64, position_ms: i64, title: Option<String>) -> Result<String, String> {
    crate::extras::add_cue_split(&state, song_id, position_ms, title)
}

/// 計算 ReplayGain（P3-1 D）：EBU R128，參考 −18 LUFS。album 為 true 時同專輯一起算專輯值；write 為 false 只算不寫。
#[tauri::command(async)]
pub fn replaygain_calc_cmd(state: State<'_, DbState>, song_ids: Vec<i64>, album: bool, write: bool) -> Result<Vec<crate::rgcalc::RgRow>, String> {
    crate::extras::replaygain(&state, &song_ids, album, write)
}

/// 批次轉檔能用的格式、外部編碼器、預設平行數（P3-2）。
#[tauri::command]
pub fn convert_info_cmd(state: State<'_, DbState>) -> Result<crate::convert::ConvertInfo, String> {
    let conn = db_lock(&state);
    Ok(crate::convert::info(&conn))
}

/// 存外部命令列編碼器（P3-2）。路徑要是完整路徑的 .exe，參數要有 %input% 與 %output%。
#[tauri::command]
pub fn set_external_encoders_cmd(state: State<'_, DbState>, encoders: Vec<crate::convert::ExternalEncoder>) -> Result<(), String> {
    let conn = db_lock(&state);
    crate::convert::save_externals(&conn, &encoders)
}

/// 開始批次轉檔（P3-2）。回傳 [批號, 工作數]。進度事件：convert-progress、convert-done。
#[tauri::command(async)]
pub fn convert_start_cmd(app: AppHandle, state: State<'_, DbState>, song_ids: Vec<i64>, options: crate::convert::ConvertOptions) -> Result<(u64, usize), String> {
    let a1 = app.clone();
    let a2 = app;
    let shutdown_after = options.shutdown_after;
    crate::extras::convert_start(
        &state,
        &song_ids,
        options,
        std::sync::Arc::new(move |p| { let _ = a1.emit("convert-progress", p); }),
        std::sync::Arc::new(move |s| {
            // 勾了「完成後關機」而且沒被取消：允許一次關機（前端倒數 60 秒後才呼叫）
            if shutdown_after && !s.cancelled { crate::power::arm(crate::power::Kind::Shutdown); }
            let _ = a2.emit("convert-done", s);
        }),
    )
}

/// 取消一批轉檔（P3-2）：停掉正在跑的，刪掉沒做完的輸出檔。
#[tauri::command]
pub fn convert_cancel_cmd(batch: u64) -> Result<bool, String> {
    Ok(crate::convert::cancel(batch))
}

/// 轉檔完成後關機（P3-2）。前端先顯示可以取消的倒數，倒數完才呼叫這個；用 `/t 0`，
/// 因為 `/t` 大於 0 會隱含 `/f` 強制關閉其他程式（預審 #1）。
#[tauri::command]
pub fn shutdown_now_cmd() -> Result<(), String> {
    // 只有排程觸發的關機任務、或勾了「完成後關機」的轉檔做完，後端才會允許一次（見 power.rs）
    if !crate::power::take(crate::power::Kind::Shutdown) {
        return Err("現在沒有要關機的工作".into());
    }
    #[cfg(windows)]
    {
        // 用系統資料夾裡的 shutdown.exe 完整路徑，不讓執行檔旁邊同名的程式被先找到
        let exe = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("shutdown.exe");
        let status = std::process::Command::new(exe)
            .args(["/s", "/t", "0"])
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| format!("關機指令執行失敗：{e}"))?;
        if !status.success() {
            return Err("關機指令被拒絕".into());
        }
    }
    Ok(())
}

/// 電台網址若是播放清單（.pls、.m3u、.m3u8、.asx）就下載解析，回傳真正的串流網址（P3-3）。
#[tauri::command(async)]
pub fn radio_resolve_cmd(url: String) -> Result<String, String> {
    crate::radiorec::resolve(&url)
}

/// 開始錄目前播放的電台（P3-3）。
#[tauri::command]
pub fn radio_record_start_cmd(options: crate::radiorec::RecordOptions) -> Result<(), String> {
    crate::radiorec::start_recording(options)
}

/// 停止錄音（P3-3），檔案收好；要轉格式時在背景轉。
#[tauri::command]
pub fn radio_record_stop_cmd() -> Result<crate::radiorec::RecordStatus, String> {
    Ok(crate::radiorec::stop_recording())
}

/// 錄音狀態與目前的 ICY 標題（P3-3）。
#[tauri::command]
pub fn radio_record_status_cmd() -> Result<crate::radiorec::RecordStatus, String> {
    Ok(crate::radiorec::status())
}

/// 排程任務清單（P3-4），含下一次觸發時間。
#[tauri::command]
pub fn schedule_list_cmd(state: State<'_, DbState>) -> Result<Vec<crate::schedule::Task>, String> {
    let conn = db_lock(&state);
    crate::schedule::list(&conn)
}

/// 新增或修改排程任務（P3-4）。id 為 0 是新增。從現在開始算，不補之前錯過的。
#[tauri::command]
pub fn schedule_save_cmd(state: State<'_, DbState>, task: crate::schedule::Task) -> Result<i64, String> {
    let conn = db_lock(&state);
    crate::schedule::save(&conn, &task)
}

#[tauri::command]
pub fn schedule_delete_cmd(state: State<'_, DbState>, id: i64) -> Result<(), String> {
    let conn = db_lock(&state);
    crate::schedule::delete(&conn, id)
}

/// 讓電腦睡眠（hibernate=false）或休眠（P3-4 排程動作）。前端先寫入工作階段再呼叫。
#[tauri::command]
pub fn system_suspend_cmd(hibernate: bool) -> Result<(), String> {
    // 只有排程觸發的睡眠／休眠任務，後端才會允許一次（見 power.rs）
    let kind = if hibernate { crate::power::Kind::Hibernate } else { crate::power::Kind::Sleep };
    if !crate::power::take(kind) {
        return Err("現在沒有要讓電腦睡眠的排程".into());
    }
    crate::schedule::suspend(hibernate)
}

/// 使用者按了「取消關機」：清掉後端的關機許可（P3-2、P3-4）。
#[tauri::command]
pub fn power_cancel_cmd() -> Result<(), String> {
    crate::power::disarm_all();
    Ok(())
}

/// 開關頻譜取樣（P3-5）。關著的時候音訊執行緒只多讀一個原子變數。
#[tauri::command]
pub fn player_spectrum_enable_cmd(on: bool) -> Result<(), String> {
    crate::spectrum::set_enabled(on);
    Ok(())
}

/// 目前的頻譜（P3-5）：32 或 64 個 0–1 的值；沒有新樣本（暫停、停止）時全零。
#[tauri::command]
pub fn player_spectrum_cmd(bands: usize) -> Result<Vec<f32>, String> {
    Ok(crate::spectrum::snapshot(bands))
}

/// 換封面（P3-1）。image_path 是使用者選的 JPEG／PNG（其他格式會轉 JPEG）。回傳新的 cover_path。
#[tauri::command(async)]
pub fn set_cover_cmd(state: State<'_, DbState>, song_id: i64, image_path: String) -> Result<Option<String>, String> {
    crate::extras::set_cover(&state, song_id, &image_path)
}

/// 移除嵌入封面（P3-1）。回傳之後的 cover_path（同資料夾的 cover.jpg 或空）。
#[tauri::command(async)]
pub fn remove_cover_cmd(state: State<'_, DbState>, song_id: i64) -> Result<Option<String>, String> {
    crate::extras::remove_cover(&state, song_id)
}

/// 匯出嵌入封面（P3-1）。不覆蓋既有檔案。
#[tauri::command]
pub fn export_cover_cmd(state: State<'_, DbState>, song_id: i64, out_path: String) -> Result<String, String> {
    crate::extras::export_cover(&state, song_id, &out_path)
}

/// 選一個圖檔（P3-1 換封面用）。按取消回 None。
#[tauri::command]
pub fn pick_image_cmd() -> Result<Option<String>, String> {
    powershell_dialog("$d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = '圖片 (*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.webp)|*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.webp'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }")
}

/// 選匯出封面的位置（P3-1）。按取消回 None。
#[tauri::command]
pub fn pick_save_image_cmd() -> Result<Option<String>, String> {
    powershell_dialog("$d = New-Object System.Windows.Forms.SaveFileDialog; $d.FileName = 'cover'; $d.Filter = '圖片|*.jpg;*.png'; $d.OverwritePrompt = $false; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }")
}

/// MIDI 音色檔設定（P3-6）。
#[derive(serde::Serialize)]
pub struct MidiInfo {
    pub soundfont: Option<String>,
    pub cache_dir: String,
}

#[tauri::command]
pub fn midi_info_cmd() -> MidiInfo {
    MidiInfo {
        soundfont: crate::midi::soundfont_path().map(|p| p.to_string_lossy().into_owned()),
        cache_dir: crate::midi::cache_dir().to_string_lossy().into_owned(),
    }
}

/// 設定播 MIDI 用的音色檔（.sf2）；傳 None 清除。設定前會先讀一次檢查格式。
/// 要讀整個音色檔（可能幾百 MB），不在主執行緒跑。
#[tauri::command(async)]
pub fn midi_set_soundfont_cmd(state: State<'_, DbState>, path: Option<String>) -> Result<(), String> {
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
    let checked = match &path { Some(p) => Some(crate::midi::check_soundfont(p)?), None => None };
    let value = path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    {
        let conn = db_lock(&state);
        crate::db::save_config_kv(&conn, crate::midi::SOUNDFONT_KEY, &value).map_err(|e| e.to_string())?;
    }
    match (path, checked) {
        (Some(p), Some(font)) => crate::midi::set_checked_soundfont(p, font),
        _ => crate::midi::set_soundfont(None),
    }
    Ok(())
}

/// 選外部編碼器的程式（P3-2）。後端記住這是使用者親手選的，存設定時才接受這個路徑。按取消回 None。
#[tauri::command]
pub fn pick_external_encoder_cmd() -> Result<Option<String>, String> {
    let picked = powershell_dialog("$d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = '程式 (*.exe)|*.exe'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }")?;
    if let Some(p) = &picked {
        crate::convert::remember_picked(p);
    }
    Ok(picked)
}

/// 選音色檔（P3-6）。按取消回 None。
#[tauri::command]
pub fn pick_soundfont_cmd() -> Result<Option<String>, String> {
    powershell_dialog("$d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = 'SoundFont (*.sf2)|*.sf2'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }")
}

fn powershell_dialog(script: &str) -> Result<Option<String>, String> {
    let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
    let out = std::process::Command::new(ps)
        .args(["-NoProfile", "-STA", "-Command"])
        .arg(format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; {script}"))
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("無法開啟檔案選擇器: {e}"))?;
    if !out.status.success() {
        return Err(format!("檔案選擇器失敗: {}", sanitize_log(&String::from_utf8_lossy(&out.stderr))));
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if path.is_empty() { None } else { Some(path) })
}

/// 批次標籤工具預覽（P3-1 B）：改檔名、自動編號、從檔名填標籤、大小寫、BPM。不改任何東西。
/// 要讀很多檔案（BPM 還要解碼），不在主執行緒跑。
#[tauri::command(async)]
pub fn batch_tag_preview_cmd(state: State<'_, DbState>, req: crate::batchtag::BatchRequest) -> Result<Vec<crate::batchtag::PreviewRow>, String> {
    crate::extras::batch_preview(&state, &req)
}

/// 批次標籤工具執行（P3-1 B）。失敗的逐一列出。
#[tauri::command(async)]
pub fn batch_tag_apply_cmd(state: State<'_, DbState>, req: crate::batchtag::BatchRequest) -> Result<crate::batchtag::BatchResult, String> {
    crate::extras::batch_apply(&state, &req)
}

/// 曲庫統計（P2-7），只讀。
#[tauri::command]
pub fn library_stats_cmd(state: State<'_, DbState>) -> Result<crate::stats::LibraryStats, String> {
    let conn = db_lock(&state);
    crate::stats::library_stats(&conn, 10, 24).map_err(|e| e.to_string())
}

/// 鎖定或解鎖歌單（P2-2）。
#[tauri::command]
pub fn set_playlist_locked_cmd(state: State<'_, DbState>, id: i64, locked: bool) -> Result<(), String> {
    let conn = db_lock(&state);
    crate::db::ensure_not_smart(&conn, id)?;
    crate::db::set_playlist_locked(&conn, id, locked).map_err(|e| e.to_string())?;
    Ok(())
}

/// 移除同一首歌重複出現的項目，回傳移除幾筆。
#[tauri::command]
pub fn dedupe_playlist_cmd(state: State<'_, DbState>, playlist_id: i64) -> Result<usize, String> {
    let mut conn = db_lock(&state);
    crate::db::ensure_not_smart(&conn, playlist_id)?;
    crate::db::ensure_unlocked(&conn, playlist_id)?;
    crate::db::remove_exact_duplicates(&mut *conn, playlist_id).map_err(|e| e.to_string())
}

/// 列出疑似重複（同曲名＋歌手、長度差 2 秒內、不同檔案）的分組，不刪。
#[tauri::command]
pub fn similar_playlist_items_cmd(state: State<'_, DbState>, playlist_id: i64) -> Result<Vec<Vec<PlaylistItem>>, String> {
    let conn = db_lock(&state);
    crate::db::similar_playlist_items(&conn, playlist_id).map_err(|e| e.to_string())
}

/// 只從這個歌單移除缺檔的項目，回傳移除幾筆。
#[tauri::command]
pub fn remove_missing_from_playlist_cmd(state: State<'_, DbState>, playlist_id: i64) -> Result<usize, String> {
    let conn = db_lock(&state);
    crate::db::ensure_not_smart(&conn, playlist_id)?;
    crate::db::ensure_unlocked(&conn, playlist_id)?;
    crate::db::remove_missing_items(&conn, playlist_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn add_smart_rule_cmd(
    state: State<'_, DbState>,
    playlist_id: i64,
    field: String,
    operator: String,
    value: String,
) -> Result<i64, String> {
    let conn = db_lock(&state);
    add_smart_playlist_rule(&conn, playlist_id, &field, &operator, &value).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_smart_rules_cmd(
    state: State<'_, DbState>,
    playlist_id: i64,
) -> Result<Vec<SmartPlaylistRule>, String> {
    let conn = db_lock(&state);
    list_smart_playlist_rules(&conn, playlist_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn clear_smart_rules_cmd(state: State<'_, DbState>, playlist_id: i64) -> Result<(), String> {
    let conn = db_lock(&state);
    delete_smart_playlist_rules(&conn, playlist_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn smart_playlist_songs_cmd(
    state: State<'_, DbState>,
    playlist_id: i64,
    limit: i64,
    offset: i64,
) -> Result<Vec<Song>, String> {
    let conn = db_lock(&state);
    // 一次最多 5000 首（跟畫面一樣），不讓一次把整個曲庫丟回前端
    let (limit, offset) = (limit.clamp(1, 5000), offset.max(0));
    // P2-5：新版規格優先；舊版只有 smart_playlist_rules 的歌單換算成同樣的規格再查。
    let spec = crate::smart::spec_for(&conn, playlist_id).map_err(|e| e.to_string())?;
    crate::smart::query(&conn, &spec, limit, offset).map_err(|e| e.to_string())
}

/// 讀智慧歌單規格（P2-5）。舊版規則會換算成新格式回傳。
#[tauri::command]
pub fn get_smart_spec_cmd(state: State<'_, DbState>, playlist_id: i64) -> Result<crate::smart::SmartSpec, String> {
    let conn = db_lock(&state);
    // 規則壞掉時清單那邊會顯示錯誤；編輯器還是要打得開，從空的規則重新設定
    Ok(crate::smart::spec_for(&conn, playlist_id).unwrap_or_default())
}

/// 存智慧歌單規格：欄位、運算子、排序都要在白名單裡，值要符合型別，否則拒絕。
#[tauri::command]
pub fn save_smart_spec_cmd(state: State<'_, DbState>, playlist_id: i64, spec: crate::smart::SmartSpec) -> Result<crate::smart::SmartSpec, String> {
    let mut conn = db_lock(&state);
    // 只能改本來就是智慧歌單的、沒鎖定的歌單（不然一般歌單的項目會從畫面上消失，也改不回來）
    let is_smart: i64 = conn.query_row("SELECT COALESCE(is_smart, 0) FROM playlists WHERE id = ?1", [playlist_id], |r| r.get(0)).map_err(|_| "找不到這個歌單".to_string())?;
    if is_smart == 0 {
        return Err("這不是智慧歌單".into());
    }
    crate::db::ensure_unlocked(&conn, playlist_id)?;
    crate::smart::save_spec(&mut *conn, playlist_id, &spec)
}

// ============================================================================
// 歌詞
// ============================================================================

/// LRC 原始檔大小上限；讀到上限 + 1 位元組就視為超限。
const MAX_LRC_BYTES: u64 = 512 * 1024;
/// 解析後的歌詞行數與文字量上限；任一超出即拒絕整份歌詞。
const MAX_LRC_LINES: usize = 10_000;
const MAX_LRC_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[tauri::command]
pub fn save_lyrics_cmd(
    state: State<'_, DbState>,
    song_id: i64,
    lyrics: Lyrics,
) -> Result<(), String> {
    let conn = db_lock(&state);
    save_lyrics(&conn, song_id, &lyrics).map_err(|e| e.to_string())
}

/// 讀檔期間使用的歌曲來源快照。
#[derive(Debug, Clone, PartialEq)]
struct LyricsSourceSnapshot {
    source_path: String,
    start_ms: i64,
    end_ms: i64,
    /// 讀檔前歌詞列的來源與內容是否為空。
    lyrics_source: Option<String>,
    lyrics_empty: bool,
}

/// 寫回前重新查得的歌曲與歌詞列。
#[derive(Debug, Clone)]
struct LyricsSourceCurrent {
    source_path: String,
    start_ms: i64,
    end_ms: i64,
    lyrics: Option<Lyrics>,
}

#[derive(Debug, Clone)]
enum WritebackDecision {
    /// 來源或邊界已變，丟棄這次讀檔結果。
    Discard,
    /// 已有貼上或非空歌詞，直接回傳資料庫現有內容。
    KeepExisting(Option<Lyrics>),
    /// 寫入檔案歌詞，偏移取重查到的最新值。
    Write { offset_ms: i32 },
}

/// 寫回決策純函式：必須在取得 DB 鎖後、寫入前呼叫。
fn decide_lyrics_writeback(
    snapshot: &LyricsSourceSnapshot,
    current: &LyricsSourceCurrent,
) -> WritebackDecision {
    if current.source_path != snapshot.source_path
        || current.start_ms != snapshot.start_ms
        || current.end_ms != snapshot.end_ms
    {
        return WritebackDecision::Discard;
    }
    // 讀檔前就已是貼上的非空歌詞時，保留資料庫現有內容。
    if snapshot.lyrics_source.as_deref() == Some("paste") && !snapshot.lyrics_empty {
        return WritebackDecision::KeepExisting(current.lyrics.clone());
    }
    if let Some(lyrics) = &current.lyrics {
        if lyrics.source.as_deref() == Some("paste") || !lyrics.lines.is_empty() {
            return WritebackDecision::KeepExisting(Some(lyrics.clone()));
        }
    }
    WritebackDecision::Write {
        offset_ms: current.lyrics.as_ref().map(|l| l.offset_ms).unwrap_or(0),
    }
}

/// 把 Windows 路徑統一成正規的 `\\?\C:\...` 形式，供 Path 元件比對。
/// UNC、裝置命名空間與非本機磁碟代號一律拒絕。
fn to_verbatim_local_path(path: &str) -> Option<PathBuf> {
    if crate::open_with::local_drive_root(path).is_none() {
        return None;
    }
    if path.starts_with(r"\\?\") {
        // 保留原本大小寫；Path 元件比對在 Windows 上不分大小寫。
        return Some(PathBuf::from(path));
    }
    let mut chars = path.chars();
    let drive = chars.next()?.to_ascii_uppercase();
    let rest = path[2..].replace('/', "\\");
    Some(PathBuf::from(format!(r"\\?\{}:{}", drive, rest)))
}

/// handle 的最終路徑是否落在任一本機掃描根目錄內（Path 元件逐段比對）。
fn final_path_within_roots(final_path: &str, roots: &[String]) -> bool {
    let Some(final_norm) = to_verbatim_local_path(final_path) else {
        return false;
    };
    for root in roots {
        let Some(root_norm) = to_verbatim_local_path(root) else {
            continue;
        };
        // 元件比對可避免 `C:\Music` 誤收 `C:\Music2`。
        if final_norm.starts_with(&root_norm) {
            return true;
        }
    }
    false
}

/// 取得可信任的掃描根目錄：先 canonicalize，再排除非本機固定／可移除磁碟。
fn allowed_scan_roots(conn: &rusqlite::Connection) -> Result<Vec<String>, String> {
    let folders = list_music_folders(conn).map_err(|e| e.to_string())?;
    Ok(folders
        .into_iter()
        .filter_map(|folder| {
            let canonical = std::fs::canonicalize(&folder.path).ok()?;
            let text = canonical.to_string_lossy().into_owned();
            if crate::open_with::is_local_fixed_or_removable_path(&text) {
                Some(text)
            } else {
                None
            }
        })
        .collect())
}

/// 從歌曲列取得讀取 LRC 用的來源路徑：虛擬曲目用 file_path，一般歌曲用 path。
fn lyrics_source_path(song: &Song) -> String {
    song.file_path
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or(&song.path)
        .to_string()
}

#[tauri::command]
pub fn get_lyrics_cmd(state: State<'_, DbState>, song_id: i64) -> Result<Option<Lyrics>, String> {
    // 鎖內：查快取、記快照、取掃描根目錄，然後釋放鎖再讀檔。
    let (snapshot, roots) = {
        let conn = db_lock(&state);
        let initial_lyrics = get_lyrics(&conn, song_id).map_err(|e| e.to_string())?;
        if let Some(lyrics) = &initial_lyrics {
            if !lyrics.lines.is_empty() {
                return Ok(Some(lyrics.clone()));
            }
        }
        let Some(song) = get_song(&conn, song_id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let snapshot = LyricsSourceSnapshot {
            source_path: lyrics_source_path(&song),
            start_ms: song.start_ms,
            end_ms: song.end_ms,
            lyrics_source: initial_lyrics.as_ref().and_then(|l| l.source.clone()),
            lyrics_empty: initial_lyrics
                .as_ref()
                .map(|l| l.lines.is_empty())
                .unwrap_or(true),
        };
        (snapshot, allowed_scan_roots(&conn)?)
    };

    // 鎖外：開檔、檢查界線、有界讀取、解析並換算曲內時間。
    let Some(raw) = read_sidecar_lrc(&snapshot.source_path, &roots) else {
        return Ok(None);
    };
    let Some(parsed) = parse_lrc(&raw) else {
        return Ok(None);
    };
    let lines = lyrics_window(parsed, snapshot.start_ms, snapshot.end_ms);
    if lines.is_empty() {
        return Ok(None);
    }

    // 同一次持鎖內完成重查與寫入，避免與貼上歌詞、改偏移或重掃競態。
    let conn = db_lock(&state);
    let Some(current_song) = get_song(&conn, song_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let current = LyricsSourceCurrent {
        source_path: lyrics_source_path(&current_song),
        start_ms: current_song.start_ms,
        end_ms: current_song.end_ms,
        lyrics: get_lyrics(&conn, song_id).map_err(|e| e.to_string())?,
    };
    match decide_lyrics_writeback(&snapshot, &current) {
        WritebackDecision::Discard => Ok(None),
        WritebackDecision::KeepExisting(existing) => Ok(existing),
        WritebackDecision::Write { offset_ms } => {
            let lyrics = Lyrics {
                song_id,
                source: Some("file".into()),
                lines,
                offset_ms,
            };
            save_lyrics(&conn, song_id, &lyrics).map_err(|e| e.to_string())?;
            Ok(Some(lyrics))
        }
    }
}

#[tauri::command]
pub fn set_lyrics_offset_cmd(
    state: State<'_, DbState>,
    song_id: i64,
    offset_ms: i32,
) -> Result<(), String> {
    let conn = db_lock(&state);
    let changed = set_lyrics_offset(&conn, song_id, offset_ms).map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("這首還沒有歌詞，無法記偏移".into());
    }
    Ok(())
}

// ============================================================================
// 音樂資料夾與設定
// ============================================================================

#[tauri::command]
pub fn add_music_folder_cmd(
    state: State<'_, DbState>,
    folder: NewMusicFolder,
) -> Result<i64, String> {
    let conn = db_lock(&state);
    add_music_folder(&conn, &folder).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_music_folders_cmd(state: State<'_, DbState>) -> Result<Vec<MusicFolder>, String> {
    let conn = db_lock(&state);
    list_music_folders(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_music_folder_cmd(state: State<'_, DbState>, path: String) -> Result<(), String> {
    let conn = db_lock(&state);
    remove_music_folder(&conn, &path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn load_config_cmd(state: State<'_, DbState>) -> Result<AppConfig, String> {
    let conn = db_lock(&state);
    load_config(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_config_cmd(
    state: State<'_, DbState>,
    key: String,
    value: String,
) -> Result<(), String> {
    crate::db::check_public_config_key(&key)?;
    let conn = db_lock(&state);
    save_config_kv(&conn, &key, &value).map_err(|e| e.to_string())
}

/// 讀取 app_config 的單一鍵。沒有該鍵時回 null，不當成錯誤。
#[tauri::command]
pub fn get_config_cmd(state: State<'_, DbState>, key: String) -> Result<Option<String>, String> {
    crate::db::check_public_config_key(&key)?;
    let conn = db_lock(&state);
    get_config_value(&conn, &key).map_err(|e| e.to_string())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AppPaths {
    pub db: PathBuf,
    pub covers: PathBuf,
    pub config: PathBuf,
}

/// 取得可攜式資料路徑（讓前端知道資料放在執行檔旁的 data/）。
#[tauri::command]
pub fn app_paths() -> Result<AppPaths, String> {
    Ok(AppPaths {
        db: crate::db::db_path(),
        covers: crate::db::covers_dir(),
        config: crate::db::config_path(),
    })
}

/// 音訊執行緒的即時狀態。不要用 player_position，那個固定回 0。
#[tauri::command]
pub fn player_status(state: State<'_, PlayerState>) -> Result<crate::models::EngineSnapshot, String> {
    let status = state.status.lock().map_err(|e| e.to_string())?;
    Ok(status.clone())
}

/// 等化器增益向量必須剛好 BANDS（20）個值；舊 18 段陣列若被當前綴寫入，43 Hz 之後會全部錯位。
fn check_eq_bands_len(bands: &[f32]) -> Result<(), String> {
    if bands.len() != crate::eq::BANDS {
        return Err(format!("等化器需要 {} 段增益", crate::eq::BANDS));
    }
    Ok(())
}

/// 預覽取樣率必須在引擎接受的範圍（8000–384000 Hz）。
fn check_preview_rate(sample_rate: u32) -> Result<(), String> {
    if !(crate::eq::PREVIEW_MIN_RATE_HZ..=crate::eq::PREVIEW_MAX_RATE_HZ).contains(&sample_rate) {
        return Err(format!(
            "預覽取樣率需在 {}–{} Hz",
            crate::eq::PREVIEW_MIN_RATE_HZ,
            crate::eq::PREVIEW_MAX_RATE_HZ
        ));
    }
    Ok(())
}

/// 設定 20 段等化器增益（dB，-15 到 15），必須剛好 20 個值。本地檔與電台都會套用，即時生效不重開音源。
/// 停用段（中心頻率不低於 0.48 × 實際 EQ 取樣率）的值照樣保存，只是 DSP 不作用。
#[tauri::command]
pub fn player_set_eq(state: State<'_, PlayerState>, bands: Vec<f32>) -> Result<(), String> {
    check_eq_bands_len(&bands)?;
    send_cmd(state, PlayerCommand::SetEq { bands })
}

/// 前級增益（dB，-15 到 15）。乘在等化器之前；等化器關閉時一併略過。
#[tauri::command]
pub fn player_set_preamp(state: State<'_, PlayerState>, db: f32) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetPreamp { db })
}

/// 等化器總開關。關閉時各段與前級都不作用，推桿位置保留。
#[tauri::command]
pub fn player_set_eq_enabled(state: State<'_, PlayerState>, enabled: bool) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetEqEnabled { enabled })
}

/// 音效（速度、節奏、音高、低音、高音增強、人聲消除、合唱、鑲邊、回音、殘響）。即時生效。
/// 欄位用 camelCase（FxParams 有 rename_all）。速度/節奏/音高不作用於電台。
#[tauri::command]
pub fn player_set_fx(state: State<'_, PlayerState>, fx: crate::dsp::FxParams) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetFx { fx })
}

/// 依音訊執行緒相同的濾波器設計算出頻率響應曲線，畫面用來畫曲線。回傳 [Hz, dB]。
/// `bands` 必須剛好 20 個；`sampleRate` 應傳快照的 EQ 取樣率，需在 8000–384000，省略時沿用 44100。
#[tauri::command]
pub fn eq_response_cmd(bands: Vec<f32>, preamp: f32, enabled: bool, sample_rate: Option<u32>) -> Result<Vec<[f32; 2]>, String> {
    check_eq_bands_len(&bands)?;
    let sample_rate = sample_rate.unwrap_or(44100);
    check_preview_rate(sample_rate)?;
    let limit = crate::eq::GAIN_LIMIT_DB;
    let norm = |g: f32| if g.is_finite() { g.clamp(-limit, limit) } else { 0.0 };
    let mut params = crate::eq::EqParams { enabled, preamp_db: norm(preamp), ..Default::default() };
    for (i, g) in bands.into_iter().enumerate() {
        params.bands[i] = norm(g);
    }
    Ok(crate::eq::response_curve(&params, sample_rate, 160))
}

/// 列出本機輸出裝置。列不出就回錯誤，前端不要畫下拉。
#[tauri::command]
pub fn player_output_devices() -> Result<Vec<String>, String> {
    crate::player::output_device_names()
}

/// 切到指定輸出裝置，本地檔從目前位置繼續。切不動就回錯誤。
#[tauri::command]
pub(crate) async fn player_set_output(state: State<'_, PlayerState>, name: String) -> Result<(), String> {
    if !output_control::valid_name(&name, 256) { return Err(OutputError::invalid_device().message); }
    let name = name.trim().to_owned();
    let tx = output_sender(&state).map_err(|error| error.message)?;
    let result = output_transaction(tx, |reply| PlayerCommand::LegacyOutput { name, reply })
        .await.map_err(|error| error.message)?;
    if result.outcome != OutputOutcome::Applied {
        return Err(result.output.issue.unwrap_or_else(OutputError::engine).message);
    }
    Ok(())
}

fn output_sender(state: &PlayerState) -> Result<crossbeam_channel::Sender<PlayerCommand>, OutputError> {
    state.tx.lock().ok().and_then(|tx| tx.clone()).ok_or_else(OutputError::engine)
}

async fn output_transaction(
    tx: crossbeam_channel::Sender<PlayerCommand>,
    command: impl FnOnce(crossbeam_channel::Sender<Result<OutputReply, OutputError>>) -> PlayerCommand + Send + 'static,
) -> Result<OutputReply, OutputError> {
    static SWITCH: std::sync::Mutex<()> = std::sync::Mutex::new(());
    tauri::async_runtime::spawn_blocking(move || {
        let _turn = SWITCH.lock().map_err(|_| OutputError::engine())?;
        let (reply, rx) = crossbeam_channel::bounded(1);
        tx.send(command(reply)).map_err(|_| OutputError::engine())?;
        rx.recv().map_err(|_| OutputError::engine())?
    }).await.map_err(|_| OutputError::engine())?
}

#[tauri::command]
pub(crate) async fn player_output_options(state: State<'_, PlayerState>, include_asio_probe: Option<bool>) -> Result<OutputOptions, OutputError> {
    let tx = output_sender(&state)?;
    let (reply, rx) = crossbeam_channel::bounded(1);
    tx.send(PlayerCommand::OutputOptions { probe: include_asio_probe.unwrap_or(false), reply })
        .map_err(|_| OutputError::engine())?;
    tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(std::time::Duration::from_secs(12))
        .map_err(|error| match error {
            crossbeam_channel::RecvTimeoutError::Timeout => OutputError::timeout(),
            crossbeam_channel::RecvTimeoutError::Disconnected => OutputError::engine(),
        })?).await.map_err(|_| OutputError::engine())?
}

#[tauri::command]
pub(crate) async fn player_configure_output(state: State<'_, PlayerState>, mode: String, device_id: Option<String>) -> Result<OutputReply, OutputError> {
    let mode = OutputMode::parse(&mode)?;
    if device_id.as_deref().is_some_and(|id| !output_control::valid_id(id)) { return Err(OutputError::invalid_device()); }
    let tx = output_sender(&state)?;
    output_transaction(tx, move |reply| PlayerCommand::ConfigureOutput {
        mode, device_id, deadline: std::time::Instant::now() + std::time::Duration::from_secs(8), reply,
    }).await
}

/// 峰值正規化。只作用於本地檔案。
#[tauri::command]
#[deprecated(note = "改用 player_set_volume_normalization")]
pub fn player_set_normalize(state: State<'_, PlayerState>, enabled: bool) -> Result<(), String> {
    let mode = if enabled {
        crate::models::VolumeNormalization::Peak
    } else {
        crate::models::VolumeNormalization::Off
    };
    send_cmd(state, PlayerCommand::SetVolumeNormalization { mode, is_album_context: None })
}

/// 設定 ReplayGain 模式（off | track | album | auto）。
#[tauri::command]
pub fn player_set_replaygain_mode(state: State<'_, PlayerState>, mode: String) -> Result<(), String> {
    let rg_mode = match mode.as_str() {
        "off" => crate::models::ReplayGainMode::Off,
        "track" => crate::models::ReplayGainMode::Track,
        "album" => crate::models::ReplayGainMode::Album,
        "auto" => crate::models::ReplayGainMode::Auto,
        _ => return Err(format!("無效的 ReplayGain 模式: {}", mode)),
    };
    send_cmd(state, PlayerCommand::SetReplayGainMode { mode: rg_mode, is_album_context: None })
}

/// 設定音量正規化模式（replaygain | peak | off）。
#[tauri::command]
pub fn player_set_volume_normalization(state: State<'_, PlayerState>, mode: String) -> Result<(), String> {
    let vol_norm_mode = match mode.as_str() {
        "replaygain" => crate::models::VolumeNormalization::Replaygain,
        "peak" => crate::models::VolumeNormalization::Peak,
        "off" => crate::models::VolumeNormalization::Off,
        _ => return Err(format!("無效的音量正規化模式: {}", mode)),
    };
    send_cmd(state, PlayerCommand::SetVolumeNormalization { mode: vol_norm_mode, is_album_context: None })
}

/// 設定有 ReplayGain 檔案的前級。
#[tauri::command]
pub fn player_set_rg_preamp_has(state: State<'_, PlayerState>, db: f32) -> Result<(), String> {
    if !db.is_finite() || db < -20.0 || db > 20.0 {
        return Err(format!("前級值超出範圍 -20..+20 dB: {}", db));
    }
    send_cmd(state, PlayerCommand::SetRgPreampHas { db })
}

/// 設定無 ReplayGain 檔案的前級。
#[tauri::command]
pub fn player_set_rg_preamp_none(state: State<'_, PlayerState>, db: f32) -> Result<(), String> {
    if !db.is_finite() || db < -20.0 || db > 20.0 {
        return Err(format!("前級值超出範圍 -20..+20 dB: {}", db));
    }
    send_cmd(state, PlayerCommand::SetRgPreampNone { db })
}

/// 設定專輯播放上下文。
#[tauri::command]
pub fn player_set_album_context(state: State<'_, PlayerState>, is_album_context: bool) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetAlbumContext { is_album_context })
}

/// 交叉淡化毫秒數。0 為關閉。只作用於本地檔案。
#[tauri::command]
pub fn player_set_crossfade(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    ms: i64,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetCrossfade { ms })?;
    // 持久化（互斥：ms > 0 時 gap_ms = 0）
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "crossfade_ms", &ms.to_string()).map_err(|e| e.to_string())?;
    if ms > 0 {
        save_config_kv(&conn, "gap_ms", "0").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 播放使用者貼上的 HTTP 音訊串流。不是電台目錄。
#[tauri::command]
pub fn player_play_url(state: State<'_, PlayerState>, url: String) -> Result<(), String> {
    let trimmed = url.trim().to_string();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("只接受 http 或 https 串流網址".into());
    }
    send_cmd(state, PlayerCommand::PlayUrl { url: trimmed })
}

/// S7: 設定或取消「設為預設播放器」（HKCU 檔案關聯）。僅在使用者於設定頁面
/// 明確操作時呼叫，不會自動寫入登錄檔。
#[tauri::command]
pub fn player_set_default_player(enable: bool) -> Result<(), String> {
    crate::open_with::set_windows_association(enable)
}

/// 設定音量曲線：log | linear。持久化並即時生效。
#[tauri::command]
pub fn player_set_volume_curve(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    curve: String,
) -> Result<(), String> {
    let vol_curve = match curve.as_str() {
        "log" => crate::models::VolumeCurve::Log,
        "linear" => crate::models::VolumeCurve::Linear,
        _ => return Err(format!("無效的音量曲線: {}，僅接受 log 或 linear", curve)),
    };
    send_cmd(state, PlayerCommand::SetVolumeCurve { curve: vol_curve })?;
    // 持久化
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "volume_curve", &curve).map_err(|e| e.to_string())
}

/// 設定響度補償開關。持久化並即時生效。
#[tauri::command]
pub fn player_set_loudness_compensation(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    enabled: bool,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetLoudnessCompensation { enabled })?;
    // 持久化
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "loudness_compensation", &enabled.to_string()).map_err(|e| e.to_string())
}

/// 設定六項淡入淡出時間（ms，0 為關）。參數：playMs, pauseMs, resumeMs, stopMs, seekMs, switchMs（各 0–5000）。
#[tauri::command]
pub fn player_set_fade_settings(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    playMs: i64,
    pauseMs: i64,
    resumeMs: i64,
    stopMs: i64,
    seekMs: i64,
    switchMs: i64,
) -> Result<(), String> {
    // 參數邊界驗證
    for (name, val) in [("playMs", playMs), ("pauseMs", pauseMs), ("resumeMs", resumeMs), ("stopMs", stopMs), ("seekMs", seekMs), ("switchMs", switchMs)] {
        if !(0..=5000).contains(&val) {
            return Err(format!("{} 超出範圍 0–5000: {}", name, val));
        }
    }
    send_cmd(state, PlayerCommand::SetFadeSettings { play_ms: playMs, pause_ms: pauseMs, resume_ms: resumeMs, stop_ms: stopMs, seek_ms: seekMs, switch_ms: switchMs })?;
    // 持久化六個 key
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "fade_play_ms", &playMs.to_string()).map_err(|e| e.to_string())?;
    save_config_kv(&conn, "fade_pause_ms", &pauseMs.to_string()).map_err(|e| e.to_string())?;
    save_config_kv(&conn, "fade_resume_ms", &resumeMs.to_string()).map_err(|e| e.to_string())?;
    save_config_kv(&conn, "fade_stop_ms", &stopMs.to_string()).map_err(|e| e.to_string())?;
    save_config_kv(&conn, "fade_seek_ms", &seekMs.to_string()).map_err(|e| e.to_string())?;
    save_config_kv(&conn, "fade_switch_ms", &switchMs.to_string()).map_err(|e| e.to_string())?;
    Ok(())
}

/// 設定曲間停頓（ms，0 為關，1–10000）。ms > 0 時自動將 crossfade_ms 歸 0。
#[tauri::command]
pub fn player_set_gap_ms(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    ms: i64,
) -> Result<(), String> {
    if !(0..=10000).contains(&ms) {
        return Err(format!("gap_ms 超出範圍 0–10000: {}", ms));
    }
    send_cmd(state, PlayerCommand::SetGapMs { ms })?;
    // 持久化（互斥邏輯在命令 handler 內處理）
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "gap_ms", &ms.to_string()).map_err(|e| e.to_string())?;
    if ms > 0 {
        save_config_kv(&conn, "crossfade_ms", "0").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 設定去除靜音開關。
#[tauri::command]
pub fn player_set_silence_removal(
    state: State<'_, PlayerState>,
    db_state: State<'_, DbState>,
    enabled: bool,
) -> Result<(), String> {
    send_cmd(state, PlayerCommand::SetSilenceRemoval { enabled })?;
    // 持久化
    let conn = db_lock(&db_state);
    save_config_kv(&conn, "silence_removal", &enabled.to_string()).map_err(|e| e.to_string())
}

/// 曲庫分面：artist / album / genre / folder。
#[tauri::command]
pub fn library_facets_cmd(state: State<'_, DbState>, field: String) -> Result<Vec<crate::models::LibraryFacet>, String> {
    crate::extras::library_facets(&state, &field)
}

/// 依分面取出歌曲。
#[tauri::command]
pub fn songs_by_field_cmd(
    state: State<'_, DbState>,
    field: String,
    value: String,
    limit: i64,
    offset: i64,
    order_by: String,
    order_dir: String,
) -> Result<Vec<crate::models::Song>, String> {
    crate::extras::songs_by_field(&state, &field, &value, limit, offset, &order_by, &order_dir)
}

/// 最近播放。
#[tauri::command]
pub fn list_recent_cmd(state: State<'_, DbState>, limit: i64) -> Result<Vec<crate::models::Song>, String> {
    crate::extras::list_recent(&state, limit)
}

/// 讀取檔案標籤。
#[tauri::command]
pub fn read_tags_cmd(state: State<'_, DbState>, song_id: i64) -> Result<crate::models::TagEdit, String> {
    crate::extras::read_tags(&state, song_id)
}

/// 組標題用的封面縮圖（data URL）；沒有封面回傳 null。
#[tauri::command]
pub fn cover_thumb_cmd(state: State<'_, DbState>, song_id: i64) -> Result<Option<String>, String> {
    crate::extras::cover_thumb(&state, song_id)
}

/// 寫入檔案標籤並更新資料庫。
#[tauri::command(async)]
pub fn write_tags_cmd(state: State<'_, DbState>, edit: crate::models::TagEdit) -> Result<(), String> {
    crate::extras::write_tags(&state, &edit)
}

/// 這台電腦能不能轉檔。
#[tauri::command]
pub fn ffmpeg_available_cmd() -> bool {
    crate::tools::ffmpeg_available()
}

/// 轉檔。沒有 ffmpeg 就回錯誤，不回假路徑。
#[tauri::command]
pub fn convert_audio_cmd(state: State<'_, DbState>, request: crate::models::ConvertRequest) -> Result<String, String> {
    crate::extras::convert_audio(&state, &request)
}

#[tauri::command]
pub fn write_tags_batch_cmd(state: State<'_, DbState>, batch: crate::models::TagBatch) -> Result<crate::models::TagBatchResult, String> {
    crate::extras::write_tags_batch(&state, &batch)
}

#[tauri::command]
pub fn list_radio_cmd(state: State<'_, DbState>) -> Result<Vec<crate::models::RadioStation>, String> {
    crate::extras::list_radio(&state)
}

#[tauri::command]
pub fn save_radio_cmd(state: State<'_, DbState>, name: String, url: String) -> Result<i64, String> {
    crate::extras::save_radio(&state, &name, &url)
}

#[tauri::command]
pub fn rename_radio_cmd(state: State<'_, DbState>, id: i64, name: String) -> Result<(), String> {
    crate::extras::rename_radio(&state, id, &name)
}

#[tauri::command]
pub fn delete_radio_cmd(state: State<'_, DbState>, id: i64) -> Result<(), String> {
    crate::extras::delete_radio(&state, id)
}

#[tauri::command]
pub fn classify_drop_cmd(paths: Vec<String>) -> crate::models::DropPaths {
    crate::extras::classify_drop(&paths)
}

/// 在檔案總管顯示檔案。
#[tauri::command]
pub fn reveal_in_explorer_cmd(path: String) -> Result<(), String> {
    crate::extras::reveal_in_explorer(&path)
}

/// 開啟資料夾選擇器。沒有裝 dialog plugin，用系統對話框。
#[tauri::command]
pub fn browse_folder_cmd() -> Result<Option<String>, String> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.SelectedPath }",
        ])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("無法開啟資料夾選擇器: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let sanitized = sanitize_log(&err);
        return Err(format!("資料夾選擇器失敗: {sanitized}"));
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() { Ok(None) } else { Ok(Some(path)) }
}

/// 前端啟動後取走右鍵開啟的音檔路徑。
#[tauri::command]
pub fn take_opened_file_cmd(state: State<'_, crate::models::OpenedFile>) -> Result<Option<String>, String> {
    crate::open_with::log_line("CMD take_opened_file_cmd called");
    let mut slot = state.path.lock().map_err(|e| e.to_string())?;
    let result = slot.take();
    crate::open_with::log_line(&format!("CMD take_opened_file_cmd result={:?}", result));
    Ok(result)
}

/// 依路徑找曲庫裡的歌。沒有就回 null，前端仍會用檔名播放。
#[tauri::command]
pub fn song_by_path_cmd(state: State<'_, DbState>, path: String) -> Result<Option<crate::models::Song>, String> {
    crate::open_with::log_line(&format!("CMD song_by_path_cmd path={path}"));
    let result = crate::extras::song_by_path(&state, &path);
    let found = result.as_ref().ok().and_then(|s| s.as_ref()).is_some();
    crate::open_with::log_line(&format!("CMD song_by_path_cmd found={found}"));
    result
}

/// 把正在播放的歌名寫進 Windows 音量浮層。媒體鍵沒接上就回錯誤，畫面不畫開關。
#[tauri::command]
pub fn smtc_update_cmd(title: String, artist: String, playing: bool) -> Result<(), String> {
    crate::transport::update_smtc(&title, &artist, playing)
}

#[derive(Debug, Clone, Serialize)]
pub struct M3uImportResult {
    pub playlist_id: Option<i64>,
    pub name: String,
    pub matched: i64,
    pub missing: Vec<String>,
}

/// 選一份 UTF-8 m3u。取消就回 null，不報成功。
#[tauri::command]
pub fn pick_m3u_cmd() -> Result<Option<String>, String> {
    pick_dialog(
        "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = '播放清單 (*.m3u;*.m3u8)|*.m3u;*.m3u8'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }",
        "無法開啟檔案選擇器",
    )
}

/// 選匯出路徑。取消就回 null。
#[tauri::command]
pub fn pick_m3u_save_cmd(name: String) -> Result<Option<String>, String> {
    let safe = sanitize_filename(&name);
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.SaveFileDialog; $d.Filter = '播放清單 (*.m3u8)|*.m3u8'; $d.FileName = '{}'; if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}",
        safe.replace('\'', "")
    );
    pick_dialog(&script, "無法開啟儲存對話框")
}

fn pick_dialog(script: &str, fail: &str) -> Result<Option<String>, String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("{fail}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let sanitized = sanitize_log(&err);
        return Err(format!("{fail}: {sanitized}"));
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() { Ok(None) } else { Ok(Some(path)) }
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| match c {
        '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
        _ => c,
    }).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "歌單.m3u8".into() } else { format!("{cleaned}.m3u8") }
}

/// 匯入 UTF-8 m3u。對不到的路徑回傳，不建立空歌單。
#[tauri::command]
pub fn import_m3u_cmd(state: State<'_, DbState>, path: String) -> Result<M3uImportResult, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("讀不到清單: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "這份清單不是 UTF-8".to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let m3u_dir = std::path::Path::new(&path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let conn = db_lock(&state);
    let mut stmt = conn.prepare("SELECT id, path FROM songs").map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
    let mut by_path = std::collections::HashMap::<String, i64>::new();
    for row in rows.filter_map(Result::ok) {
        by_path.insert(normalize_path(&row.1), row.0);
    }
    drop(stmt);
    let mut matched: Vec<i64> = Vec::new();
    let mut missing = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let resolved = resolve_m3u_path(line, &m3u_dir);
        let key = normalize_path(&resolved);
        if let Some(id) = by_path.get(&key) {
            matched.push(*id);
        } else {
            missing.push(line.to_string());
        }
    }
    let name = std::path::Path::new(&path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("匯入的歌單")
        .to_string();
    if matched.is_empty() {
        return Ok(M3uImportResult { playlist_id: None, name, matched: 0, missing });
    }
    let playlist_id = create_playlist(&conn, &NewPlaylist { name: name.clone(), sort_order: 0, is_smart: Some(0) }).map_err(|e| e.to_string())?;
    for (idx, song_id) in matched.iter().enumerate() {
        add_song_to_playlist(&conn, &NewPlaylistItem {
            playlist_id,
            song_id: *song_id,
            position: idx as i32,
        }).map_err(|e| e.to_string())?;
    }
    Ok(M3uImportResult { playlist_id: Some(playlist_id), name, matched: matched.len() as i64, missing })
}

/// 把目前歌單寫成 #EXTM3U。路徑用資料庫原樣。
#[tauri::command]
pub fn export_m3u_cmd(state: State<'_, DbState>, playlist_id: i64, path: String) -> Result<(), String> {
    let conn = db_lock(&state);
    let items = list_playlist_items(&conn, playlist_id).map_err(|e| e.to_string())?;
    if items.is_empty() {
        return Err("這個歌單是空的，沒有寫出檔案".into());
    }
    let mut body = String::from("#EXTM3U\r\n");
    for item in items {
        let Some(song) = item.song else { continue; };
        let artist = song.artist.unwrap_or_default();
        let title = song.title.unwrap_or_else(|| song.path.clone());
        let label = if artist.is_empty() { title } else { format!("{artist} - {title}") };
        let secs = if song.duration_ms > 0 { song.duration_ms / 1000 } else { -1 };
        body.push_str(&format!("#EXTINF:{secs},{label}\r\n{}\r\n", song.path));
    }
    std::fs::write(&path, body).map_err(|e| format!("寫不進去: {e}"))
}

fn normalize_path(path: &str) -> String {
    path.replace('/', "\\").trim().to_lowercase()
}

fn resolve_m3u_path(line: &str, m3u_dir: &std::path::Path) -> String {
    let line = line.trim().trim_start_matches("file:///").replace("%20", " ");
    let path = std::path::Path::new(&line);
    if path.is_absolute() {
        line
    } else {
        m3u_dir.join(path).to_string_lossy().to_string()
    }
}

/// 有界讀取 LRC：超過 MAX_LRC_BYTES 或非 UTF-8 一律視為查無歌詞。
fn read_lrc_bounded<R: Read>(reader: R) -> Option<String> {
    let mut bytes = Vec::new();
    let read = reader
        .take(MAX_LRC_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if read as u64 > MAX_LRC_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_string())
}

/// 以同一次開檔的 handle 讀取同名 LRC；最終路徑與掃描根目錄都要通過本機界線檢查。
/// 任一步失敗都回 None（不寫快取），且不依路徑重開檔案。
fn read_sidecar_lrc(song_path: &str, roots: &[String]) -> Option<String> {
    let path = std::path::Path::new(song_path);
    let stem = path.file_stem()?.to_string_lossy();
    let lrc = path.with_file_name(format!("{stem}.lrc"));
    let file = crate::open_with::open_validated_file(&lrc).ok()?;
    let final_path = crate::open_with::get_final_path_from_handle(&file).ok()?;

    // 最終目標必須是本機固定／可移除磁碟，且位於可信掃描根目錄內。
    if !crate::open_with::is_local_fixed_or_removable_path(&final_path)
        || !final_path_within_roots(&final_path, roots)
    {
        return None;
    }

    read_lrc_bounded(file)
}

/// 解析 LRC；多時間標記會放大輸出，任一上限超出即拒絕整份歌詞。
pub fn parse_lrc(raw: &str) -> Option<Vec<crate::models::LyricLine>> {
    let mut lines = Vec::new();
    let mut text_bytes = 0usize;
    for raw_line in raw.lines() {
        let mut rest = raw_line;
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break; };
            let tag = &rest[1..end];
            if let Some(ms) = lrc_stamp(tag) {
                times.push(ms);
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
        if times.is_empty() { continue; }
        let text = rest.trim().to_string();
        for time_ms in times {
            if lines.len() >= MAX_LRC_LINES
                || text_bytes.saturating_add(text.len()) > MAX_LRC_TEXT_BYTES
            {
                return None;
            }
            lines.push(crate::models::LyricLine { time_ms, text: text.clone() });
            text_bytes += text.len();
        }
    }
    lines.sort_by_key(|line| line.time_ms);
    Some(lines)
}

/// 只保留 `[start_ms, end_ms)` 內的歌詞，並換算成曲內時間；
/// `end_ms == 0` 表示取到檔尾。一般歌曲傳入 0、0 時內容不變。
fn lyrics_window(
    lines: Vec<crate::models::LyricLine>,
    start_ms: i64,
    end_ms: i64,
) -> Vec<crate::models::LyricLine> {
    lines
        .into_iter()
        .filter_map(|mut line| {
            if line.time_ms < start_ms || (end_ms > 0 && line.time_ms >= end_ms) {
                return None;
            }
            line.time_ms -= start_ms;
            Some(line)
        })
        .collect()
}

fn lrc_stamp(tag: &str) -> Option<i64> {
    let mut parts = tag.split(':');
    let min: i64 = parts.next()?.parse().ok()?;
    let sec_part = parts.next()?;
    if parts.next().is_some() { return None; }
    let (sec, frac) = sec_part.split_once(['.', ':']).unwrap_or((sec_part, ""));
    let sec: i64 = sec.parse().ok()?;
    let frac_ms = if frac.is_empty() {
        0
    } else if frac.len() >= 3 {
        frac[..3].parse::<i64>().ok()?
    } else if frac.len() == 2 {
        frac.parse::<i64>().ok()? * 10
    } else {
        frac.parse::<i64>().ok()? * 100
    };
    Some(min * 60_000 + sec * 1000 + frac_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// player_set_eq／eq_response_cmd 的向量長度必須剛好 20。
    #[test]
    fn eq_bands_length_must_be_exactly_bands() {
        assert_eq!(crate::eq::BANDS, 20);
        assert!(check_eq_bands_len(&[0.0; 20]).is_ok());
        for n in [0usize, 10, 18, 19, 21] {
            assert!(check_eq_bands_len(&vec![0.0; n]).is_err(), "長度 {n} 應被拒絕");
        }
    }

    /// 預覽命令：長度 19／21、取樣率 7999／384001 回 Err；8000／384000 可用；省略取樣率沿用 44100；
    /// 非有限前級與增益不產生 NaN。
    #[test]
    fn eq_response_cmd_validates_and_normalizes() {
        let flat = vec![0.0f32; 20];
        assert!(eq_response_cmd(vec![0.0; 19], 0.0, true, Some(48000)).is_err());
        assert!(eq_response_cmd(vec![0.0; 21], 0.0, true, Some(48000)).is_err());
        assert!(eq_response_cmd(vec![0.0; 18], 0.0, true, None).is_err());
        assert!(eq_response_cmd(flat.clone(), 0.0, true, Some(7999)).is_err());
        assert!(eq_response_cmd(flat.clone(), 0.0, true, Some(384001)).is_err());
        assert!(eq_response_cmd(flat.clone(), 0.0, true, Some(0)).is_err());
        for rate in [8000u32, 384000] {
            let curve = eq_response_cmd(flat.clone(), 0.0, true, Some(rate)).unwrap();
            assert!(!curve.is_empty());
            assert!(curve.first().unwrap()[0] < curve.last().unwrap()[0], "rate={rate}: 曲線須遞增");
        }
        let default_rate = eq_response_cmd(flat.clone(), 0.0, true, None).unwrap();
        assert!((default_rate.last().unwrap()[0] - 21168.0).abs() < 0.5, "省略取樣率沿用 44100");

        let mut wild = vec![3.0f32; 20];
        wild[0] = f32::NAN;
        wild[1] = f32::INFINITY;
        wild[2] = 99.0;
        for preamp in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 99.0] {
            let curve = eq_response_cmd(wild.clone(), preamp, true, Some(48000)).unwrap();
            assert!(curve.iter().all(|p| p[0].is_finite() && p[1].is_finite()), "preamp={preamp} 不得產生非有限值");
        }
        // 前級非有限→0：平直曲線全為 0 dB；超界夾到 ±15
        let curve = eq_response_cmd(flat.clone(), f32::NAN, true, Some(48000)).unwrap();
        assert!(curve.iter().all(|p| p[1].abs() < 1e-6));
        let curve = eq_response_cmd(flat, 99.0, true, Some(48000)).unwrap();
        assert!(curve.iter().all(|p| (p[1] - 15.0).abs() < 1e-4));
    }

    /// 實體檔名本身含 # 時必須以最後一個 # 切分；不符的識別不得送出播放命令。
    #[test]
    fn virtual_track_path_uses_last_hash_and_rejects_mismatch() {
        let db_path = r"C:\music\album#1.flac";
        assert!(validate_virtual_track_path(&format!("{db_path}#3"), db_path).is_ok());

        let wrong = r"C:\music\album#2.flac#3";
        assert!(validate_virtual_track_path(wrong, db_path).is_err());

        assert!(validate_virtual_track_path(db_path, db_path).is_err());
        assert!(validate_virtual_track_path(&format!("{db_path}#"), db_path).is_err());
    }

    fn lyric(time_ms: i64, text: &str) -> crate::models::LyricLine {
        crate::models::LyricLine { time_ms, text: text.to_string() }
    }

    #[test]
    fn lyrics_window_uses_half_open_range_and_relative_time() {
        let lines = vec![
            lyric(1_000, "A"),
            lyric(5_000, "B"),
            lyric(9_000, "C"),
            lyric(12_000, "D"),
        ];

        let windowed = lyrics_window(lines.clone(), 3_000, 10_000);
        assert_eq!(
            windowed.iter().map(|l| l.time_ms).collect::<Vec<_>>(),
            vec![2_000, 6_000]
        );
        assert_eq!(windowed[0].text, "B");

        // end_ms = 0 取到檔尾。
        let tail = lyrics_window(lines, 3_000, 0);
        assert_eq!(
            tail.iter().map(|l| l.time_ms).collect::<Vec<_>>(),
            vec![2_000, 6_000, 9_000]
        );
    }

    #[test]
    fn read_lrc_bounded_rejects_oversized_input() {
        let exact = vec![b'a'; MAX_LRC_BYTES as usize];
        assert!(read_lrc_bounded(std::io::Cursor::new(exact)).is_some());

        let oversized = vec![b'a'; MAX_LRC_BYTES as usize + 1];
        assert!(read_lrc_bounded(std::io::Cursor::new(oversized)).is_none());
    }

    #[test]
    fn parse_lrc_rejects_amplified_line_or_text_limit() {
        // 200 個時間標記 × 51 行 = 10,200 行，超過 MAX_LRC_LINES。
        let stamps = (0..200)
            .map(|i| format!("[00:{:02}.00]", i % 60))
            .collect::<String>();
        let raw_lines = format!("{stamps}文字\n").repeat(51);
        assert!(parse_lrc(&raw_lines).is_none());

        // 200 個時間標記各複製 11 KB 文字，合計超過 MAX_LRC_TEXT_BYTES。
        let raw_text = format!("{stamps}{}\n", "字".repeat(11_000));
        assert!(parse_lrc(&raw_text).is_none());
    }

    #[test]
    fn final_path_within_roots_uses_component_boundary_and_rejects_devices() {
        let roots = vec![r"\\?\C:\Music".to_string()];
        assert!(final_path_within_roots(r"\\?\C:\Music\a.lrc", &roots));

        // 前綴字串相同但不同目錄，不得通過。
        assert!(!final_path_within_roots(r"\\?\C:\Music2\a.lrc", &roots));
        assert!(!final_path_within_roots(r"\\?\UNC\server\share\a.lrc", &roots));
        assert!(!final_path_within_roots(r"\\.\C:\Music\a.lrc", &roots));
        assert!(!final_path_within_roots(r"\\?\Volume{1234}\a.lrc", &roots));

        // DOS 形式根目錄／最終路徑會先統一成 \\?\ 形式再比對。
        let dos_roots = vec![r"C:\Music".to_string()];
        assert!(final_path_within_roots(r"C:\Music\a.lrc", &dos_roots));
    }

    #[test]
    fn writeback_decision_checks_snapshot_then_existing_lyrics() {
        let snapshot = LyricsSourceSnapshot {
            source_path: r"C:\Music\Album.flac".to_string(),
            start_ms: 1_000,
            end_ms: 5_000,
            lyrics_source: None,
            lyrics_empty: true,
        };
        let current = LyricsSourceCurrent {
            source_path: snapshot.source_path.clone(),
            start_ms: snapshot.start_ms,
            end_ms: snapshot.end_ms,
            lyrics: None,
        };
        assert!(matches!(
            decide_lyrics_writeback(&snapshot, &current),
            WritebackDecision::Write { offset_ms: 0 }
        ));

        // 有列但內容為空時寫入，偏移取重查到的最新值。
        let with_offset = LyricsSourceCurrent {
            lyrics: Some(Lyrics {
                song_id: 1,
                source: Some("file".into()),
                lines: vec![],
                offset_ms: 250,
            }),
            ..current.clone()
        };
        assert!(matches!(
            decide_lyrics_writeback(&snapshot, &with_offset),
            WritebackDecision::Write { offset_ms: 250 }
        ));

        // 邊界變更優先丟棄，不看歌詞列。
        let moved = LyricsSourceCurrent {
            start_ms: 2_000,
            ..with_offset.clone()
        };
        assert!(matches!(
            decide_lyrics_writeback(&snapshot, &moved),
            WritebackDecision::Discard
        ));

        // 貼上的歌詞不覆寫。
        let pasted = LyricsSourceCurrent {
            lyrics: Some(Lyrics {
                song_id: 1,
                source: Some("paste".into()),
                lines: vec![],
                offset_ms: 100,
            }),
            ..current.clone()
        };
        assert!(matches!(
            decide_lyrics_writeback(&snapshot, &pasted),
            WritebackDecision::KeepExisting(Some(_))
        ));

        // 已有非空歌詞也不覆寫。
        let filled = LyricsSourceCurrent {
            lyrics: Some(Lyrics {
                song_id: 1,
                source: Some("file".into()),
                lines: vec![lyric(0, "既有歌詞")],
                offset_ms: 100,
            }),
            ..current.clone()
        };
        assert!(matches!(
            decide_lyrics_writeback(&snapshot, &filled),
            WritebackDecision::KeepExisting(Some(_))
        ));
    }

    /// AC 真實素材：從 SONICLEDGER_AC_DIR 複製到暫存資料夾後再操作。
    fn ac_real_lrc_fixture() -> Option<tempfile::TempDir> {
        let Ok(value) = std::env::var("SONICLEDGER_AC_DIR") else {
            println!("略過：未設定 SONICLEDGER_AC_DIR");
            return None;
        };
        let source = PathBuf::from(value);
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
        Some(dir)
    }

    /// AC3 歌詞：整軌 LRC 依分軌起點換算，且不得帶入下一軌的歌詞。
    #[test]
    #[ignore = "需要 SONICLEDGER_AC_DIR 真實素材"]
    fn ac_real_lrc_shifted_to_track_time() {
        let Some(dir) = ac_real_lrc_fixture() else {
            return;
        };
        let album_path = dir.path().join("album.flac");
        let virtual_path = format!("{}#2", album_path.to_string_lossy().replace('/', "\\"));
        let roots = vec![dir.path().to_string_lossy().to_string()];

        let raw = read_sidecar_lrc(&virtual_path, &roots)
            .unwrap_or_else(|| panic!("應讀到同名 LRC：{virtual_path}"));
        assert!(raw.contains("第二首第一句"), "真實 LRC 應含第二軌歌詞");

        let lines = parse_lrc(&raw).expect("真實 LRC 應可解析");
        let windowed = lyrics_window(lines, 10_493, 20_000);
        let texts: Vec<&str> = windowed.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, vec!["第二首第一句", "第二首第二句"]);
        assert_eq!(windowed[0].time_ms, 2_007, "12.50s - 10.493s = 2.007s");
        assert_eq!(windowed[1].time_ms, 4_507, "15.00s - 10.493s = 4.507s");
        assert!(!texts.contains(&"第三首"), "第三軌歌詞不得出現在第二軌視窗");
    }
}
