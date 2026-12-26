#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod db;
mod models;
mod commands;
mod scanner;
mod audio_decode;
mod dsp;
mod eq;
mod player;
mod radio;
mod extras;
mod open_with;
#[cfg(windows)]
mod output_backend;
mod output_control;
#[cfg(windows)]
mod native_pcm;
mod transport;
mod tools;
mod next_track;
mod smart;
mod ratings;
mod hotkeys;
mod stats;
mod tagedit;
mod batchtag;
mod analysis;
mod cueedit;
mod rgcalc;
mod convert;
mod radiorec;
mod schedule;
mod spectrum;
mod midi;
mod id3edit;
mod safefs;
mod power;
mod playback_pipeline;
mod prefetch_stream;

use crate::commands::{
    add_music_folder_cmd, add_song_to_playlist_cmd, app_paths, create_playlist_cmd,
    delete_playlist_cmd, get_lyrics_cmd, get_song_cmd, get_songs, list_music_folders_cmd, list_playlist_items_cmd,
    list_playlists_cmd, load_config_cmd, record_history, remove_from_playlist_cmd,
    remove_music_folder_cmd, save_config_cmd, get_config_cmd, save_lyrics_cmd, scan_folders, search_songs_cmd,
    set_lyrics_offset_cmd, song_played, update_playlist_order_cmd, update_playlist_cmd,
    add_smart_rule_cmd, list_smart_rules_cmd, clear_smart_rules_cmd, smart_playlist_songs_cmd,
};
use crate::commands::{
    player_load, player_play, player_preload, player_prepare, player_next, player_pause, player_position,
    player_prev, player_seek, player_set_mode,            player_set_volume, player_stop, player_toggle,
            player_status, player_set_eq, player_set_preamp, player_set_eq_enabled, player_set_fx, eq_response_cmd, player_output_devices, player_set_output, player_set_normalize, player_set_crossfade, player_play_url,
            player_set_next, player_clear_next, player_set_volume_curve, player_set_loudness_compensation,
            player_set_fade_settings, player_set_gap_ms, player_set_silence_removal,
    library_facets_cmd, songs_by_field_cmd, list_recent_cmd,
    read_tags_cmd, write_tags_cmd, write_tags_batch_cmd, ffmpeg_available_cmd, convert_audio_cmd, reveal_in_explorer_cmd, browse_folder_cmd, take_opened_file_cmd, song_by_path_cmd, smtc_update_cmd,
    pick_m3u_cmd, pick_m3u_save_cmd, import_m3u_cmd, export_m3u_cmd,
    list_radio_cmd, save_radio_cmd, rename_radio_cmd, delete_radio_cmd, classify_drop_cmd,
    player_set_default_player,
};
use crate::db::{db_path, init_db};
use crate::models::{DbState, OpenedFile, PlayerState};
use crate::open_with::{audio_arg, log_deliver, log_forward_result, log_line, log_load_error, forward_to_running, start_listener};
use crate::player::start_player_thread_with_output;
use crate::tools::{ffmpeg_available as tools_ffmpeg_available};
use tauri::{Builder, Manager};

include!(concat!(env!("OUT_DIR"), "/commands_manifest.rs"));

fn main() {
    log_line("=== main start ===");
    log_line(&format!("Tauri 允許命令數: {}", ALLOWED_COMMAND_COUNT));
    // S7: 預設不寫入 HKCU 檔案關聯。僅在使用者於設定頁面明確點選「設為預設播放器」時註冊。
    // open_with::register_windows_association();
    let opened = open_with::audio_arg();
    log_line(&format!("audio_arg -> {:?}", opened));
    if let Some(path) = &opened {
        log_line(&format!("trying forward_to_running for {path}"));
        if open_with::forward_to_running(path) {
            log_line("forward_to_running returned true, exiting early");
            return;
        }
        log_line("forward_to_running returned false, continuing as first instance");
    }
    // 第一次啟動：建立 data/ 資料夾與資料庫（可攜式：執行檔旁的 data/）
    let _ = std::fs::create_dir_all(db_path().parent().unwrap());

    let db_conn = crate::db::open_connection(&db_path()).expect("無法開啟資料庫");
    init_db(&db_conn).expect("資料庫初始化失敗");

    // 載入設定（在音訊執行緒啟動前讀取，啟動後套用）
    let config = crate::db::load_config(&db_conn).unwrap_or_default();
    // P3-6：MIDI 音色檔只記路徑，第一次播 MIDI 時才讀。
    if let Ok(Some(sf)) = crate::db::get_config_value(&db_conn, crate::midi::SOUNDFONT_KEY) {
        if !sf.trim().is_empty() {
            crate::midi::set_soundfont(Some(std::path::PathBuf::from(sf.trim())));
        }
    }

    let output_pref = crate::db::load_audio_output_pref(&db_conn).ok().flatten().unwrap_or_default();
    let output_db = crate::db::open_connection(&db_path()).and_then(|conn| {
        conn.busy_timeout(std::time::Duration::ZERO)?;
        Ok(conn)
    }).ok();
    let (player_tx, status_handle) = start_player_thread_with_output(output_pref, output_db);

    // 套用音量曲線、響度補償、淡入淡出、曲間停頓、去除靜音設定到引擎
    let _ = player_tx.send(crate::models::PlayerCommand::SetVolumeCurve { curve: config.volume_curve });
    let _ = player_tx.send(crate::models::PlayerCommand::SetLoudnessCompensation { enabled: config.loudness_compensation });
    let _ = player_tx.send(crate::models::PlayerCommand::SetFadeSettings { 
        play_ms: config.fade_play_ms, 
        pause_ms: config.fade_pause_ms, 
        resume_ms: config.fade_resume_ms, 
        stop_ms: config.fade_stop_ms, 
        seek_ms: config.fade_seek_ms, 
        switch_ms: config.fade_switch_ms 
    });
    // gap_ms 與 crossfade_ms 互斥：啟動時以 app_config 為準，後寫者勝
    let mut gap_ms = config.gap_ms;
    let mut crossfade_ms = config.crossfade_ms;
    if crossfade_ms > 0 { gap_ms = 0; }
    else if gap_ms > 0 { crossfade_ms = 0; }
    let _ = player_tx.send(crate::models::PlayerCommand::SetGapMs { ms: gap_ms });
    let _ = player_tx.send(crate::models::PlayerCommand::SetCrossfade { ms: crossfade_ms });
    let _ = player_tx.send(crate::models::PlayerCommand::SetSilenceRemoval { enabled: config.silence_removal });

    Builder::default()
        .manage(DbState {
            conn: std::sync::Mutex::new(db_conn),
        })
        .manage(PlayerState {
            tx: std::sync::Mutex::new(Some(player_tx)),
            status: status_handle,
        })
        .manage(OpenedFile {
            path: std::sync::Mutex::new(opened),
        })
        .setup(|app| {
            open_with::start_listener(app.handle().clone());
            transport::install(app.handle());
            #[cfg(windows)]
            hotkeys::start(app.handle().clone());
            #[cfg(windows)]
            schedule::start(app.handle().clone(), db::db_path());
            Ok(())
        })
        .on_window_event(|window, event| {
            // JS 監聽 close-requested 後，Tauri 會先 prevent_close，只能靠 destroy() 收尾。
            // destroy 權限一旦漏掉，叉叉和系統匣「結束」都會沒反應。這裡在關閉請求後
            // 最多再等 3 秒，視窗還在就強制結束，避免程序關不掉。
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                // P3-3：正在錄的電台先寫好關檔（不轉檔，原檔保留）。
                radiorec::stop_for_exit();
                let app = window.app_handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    if app.get_webview_window("main").is_some() {
                        app.exit(0);
                    }
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
                    // 播放器
                    player_load,
                    player_prepare,
                    player_preload,
                    player_set_next,
                    player_clear_next,
                    player_play,
                    player_pause,
                    player_toggle,
                    player_stop,
                    player_next,
                    player_prev,
                    player_seek,
                    player_set_volume,
                    player_set_mode,
                    player_position,
                    player_status,
                    player_set_eq,
                    player_set_preamp,
                    player_set_eq_enabled,
                    player_set_fx,
                    eq_response_cmd,
                    player_output_devices,
                    player_set_output,
                    commands::player_output_options,
                    commands::player_configure_output,
                    player_set_normalize,
                    player_set_crossfade,
                    player_play_url,
                    player_set_volume_curve,
                    player_set_loudness_compensation,
                    player_set_fade_settings,
                    player_set_gap_ms,
                    player_set_silence_removal,
                    library_facets_cmd,
                    songs_by_field_cmd,
                    list_recent_cmd,
                    read_tags_cmd,
                    write_tags_cmd,
                    write_tags_batch_cmd,
                    ffmpeg_available_cmd,
                    convert_audio_cmd,
                    list_radio_cmd,
                    save_radio_cmd,
                    rename_radio_cmd,
                    delete_radio_cmd,
                    classify_drop_cmd,
                    player_set_default_player,
                    reveal_in_explorer_cmd,
                    browse_folder_cmd,
                    take_opened_file_cmd,
                    song_by_path_cmd,
                    smtc_update_cmd,
                    pick_m3u_cmd,
                    pick_m3u_save_cmd,
                    import_m3u_cmd,
                    export_m3u_cmd,
                    // 音樂庫與掃描
                    scan_folders,
                    get_songs,
                    search_songs_cmd,
                    get_song_cmd,
                    song_played,
                    record_history,
                    // 歌單
                    create_playlist_cmd,
                    list_playlists_cmd,
                    update_playlist_cmd,
                    delete_playlist_cmd,
                    add_song_to_playlist_cmd,
                    list_playlist_items_cmd,
                    remove_from_playlist_cmd,
                    update_playlist_order_cmd,
                    add_smart_rule_cmd,
                    list_smart_rules_cmd,
                    clear_smart_rules_cmd,
                    smart_playlist_songs_cmd,
                    // 歌詞
                    save_lyrics_cmd,
                    get_lyrics_cmd,
                    set_lyrics_offset_cmd,
                    // 資料夾與設定
                    add_music_folder_cmd,
                    list_music_folders_cmd,
                    remove_music_folder_cmd,
                    load_config_cmd,
                    save_config_cmd,
                    get_config_cmd,
                    // 路徑
                    app_paths,
                    commands::power_cancel_cmd,
                    commands::pick_external_encoder_cmd,
                    commands::pick_soundfont_cmd,
                    commands::midi_set_soundfont_cmd,
                    commands::midi_info_cmd,
                    commands::player_spectrum_cmd,
                    commands::player_spectrum_enable_cmd,
                    commands::system_suspend_cmd,
                    commands::schedule_delete_cmd,
                    commands::schedule_save_cmd,
                    commands::schedule_list_cmd,
                    commands::radio_record_status_cmd,
                    commands::radio_record_stop_cmd,
                    commands::radio_record_start_cmd,
                    commands::radio_resolve_cmd,
                    commands::shutdown_now_cmd,
                    commands::convert_cancel_cmd,
                    commands::convert_start_cmd,
                    commands::set_external_encoders_cmd,
                    commands::convert_info_cmd,
                    commands::replaygain_calc_cmd,
                    commands::cue_add_split_cmd,
                    commands::detect_bpm_cmd,
                    commands::batch_tag_apply_cmd,
                    commands::batch_tag_preview_cmd,
                    commands::pick_save_image_cmd,
                    commands::pick_image_cmd,
                    commands::export_cover_cmd,
                    commands::remove_cover_cmd,
                    commands::set_cover_cmd,
                    commands::library_stats_cmd,
                    commands::set_global_hotkeys_cmd,
                    commands::record_listen_cmd,
                    commands::set_rating_cmd,
                    commands::delete_bookmark_cmd,
                    commands::rename_bookmark_cmd,
                    commands::list_bookmarks_cmd,
                    commands::add_bookmark_cmd,
                    commands::save_smart_spec_cmd,
                    commands::get_smart_spec_cmd,
                    commands::remove_missing_from_playlist_cmd,
                    commands::similar_playlist_items_cmd,
                    commands::dedupe_playlist_cmd,
                    commands::set_playlist_locked_cmd,
                    commands::cover_thumb_cmd,
                ])
        .run(tauri::generate_context!())
        .expect("錯誤：無法啟動 Tauri 應用程式");
}

#[cfg(test)]
#[test]
fn sec4_output_commands_are_granted_only_in_main_by_tauri_authority() {
    use tauri::ipc::Origin;
    let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let csp = "default-src 'self'; script-src 'self'; connect-src 'self' http: https:; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:;";
    let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(config["app"]["security"]["csp"], csp);
    let capability: serde_json::Value = serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
    let commands = capability["commands"].as_array().unwrap();
    let permissions = capability["permissions"].as_array().unwrap();
    let authority = context.runtime_authority_mut();
    for cmd in ["player_output_options", "player_configure_output"] {
        assert!(commands.iter().any(|name| name == cmd));
        assert!(permissions.iter().any(|name| name == &format!("allow-{}", cmd.replace('_', "-"))));
        assert!(authority.resolve_access(cmd, "main", "main", &Origin::Local).is_some());
        assert!(authority.resolve_access(cmd, "other", "other", &Origin::Local).is_none());
    }
    assert!(permissions.iter().all(|permission| match permission.as_str() {
        Some(name) => !["dialog:", "fs:", "shell:", "notification:"].iter().any(|prefix| name.starts_with(prefix)),
        _ => false,
    }));
}
