# 使用者權限

SonicLedger 是單機、單一使用者的桌面程式：**沒有帳號、角色、登入**。這份「權限」寫的是程式本身用到哪些系統權限、Tauri 允許前端做什麼，以及哪些輸入來自信任範圍之外。

```mermaid
flowchart LR
  subgraph Trust["信任範圍：目前登入的 Windows 使用者"]
    FE["前端（WebView2）"] -- "invoke（只限已註冊的 command）" --> BE["Rust 後端"]
    BE --> Data["data/ 讀寫"]
    BE --> HKCU["HKCU\\Software\\Classes 寫入"]
    BE --> Proc["子程序：ffmpeg、powershell、reg、explorer"]
  end
  Local["同機其他程序"] -- "TCP 127.0.0.1:47321（未驗證）" --> BE
  Files["使用者的音樂檔、.cue、.lrc、m3u"] -- "內容不可信" --> BE
  Net["電台串流"] -- "內容不可信" --> Proc
```

## 程式需要的權限

| 項目 | 權限層級 | 說明 |
|---|---|---|
| 讀寫 `data/` | 一般使用者 | 位置是執行檔旁邊。放在唯讀的位置（例如 Program Files）會失敗，這是可攜式設計本來的限制 |
| 讀音樂資料夾 | 一般使用者 | 只讀，不刪改音樂檔；標籤編輯除外 |
| 寫標籤 | 一般使用者 | 只在使用者按下儲存時才寫，失敗的檔案逐一列出。評分寫回檔案（P2-4）預設關，打開後只在手動評分時寫 |
| 檔案關聯 | 一般使用者（HKCU） | 每次啟動都寫，不寫 HKLM，不需要系統管理員 |
| 本機連接埠 47321 | 一般使用者 | 只綁 127.0.0.1，用來轉交右鍵開啟的路徑 |
| 子程序 | 一般使用者 | 都用 `Command::new` 加參數陣列，不經過 shell 字串 |
| 網路 | 一般使用者 | 電台連線交給系統 curl，再將串流由管道交給 FFmpeg 解碼 |

目前**沒有任何功能需要系統管理員權限**。之後的規劃裡，可能需要提升權限或額外授權的項目（CD 抓軌、讓電腦從睡眠中被叫醒的工作排程器、獨佔輸出），在動手前都要先做小實驗，並寫進那個任務的 Design.md 與 Review.md（Security 節）。

## Tauri capability

- `src-tauri/capabilities/default.json`：`core:default` 加上視窗相關的權限（大小、最小化、最大化、隱藏、顯示、關閉、`allow-destroy`、置頂、全螢幕）。少了 `core:window:allow-destroy`，叉叉與系統匣的「結束」都會沒反應。
- 自訂 command：只要 `src-tauri/build.rs` 沒有用 `AppManifest::commands` 宣告，`invoke_handler` 註冊的 command 預設所有視窗都能呼叫（[Tauri 官方文件](https://v2.tauri.app/security/capabilities/)）。**一旦用 `AppManifest::commands` 宣告**，就要在 capability 裡列出每一個自訂 command，否則沒列到的會被拒絕（曲庫會變成空的）。單純加 plugin 不會擋掉自訂 command，但 plugin 本身的 API 要在 capability 裡加上對應的權限，並在 `main.rs` 用 `.plugin(...)` 註冊。
- `tauri.conf.json` 列了 dialog、fs、shell、notification，但 `Cargo.toml` 與 `package.json` 都沒有對應的 plugin，不能呼叫。選檔案和資料夾都走 PowerShell 對話框。
- `tauri.conf.json` 的 CSP 以 `default-src 'self'`、`script-src 'self'` 限制資源及指令碼來源。現有例外依該檔宣告。

### P1-5 音訊輸出

- `player_output_options`、`player_configure_output` 只授權 `main` 視窗，對應 `main.rs`、`build.rs` 及 `capabilities/default.json` 的 `permissions` 與 `commands`。
- IPC 只接受模式白名單及程序內不透明裝置代碼。原生參照只用於本機音訊 API 與專用偏好。產品輸出日誌只保留固定事件、錯誤、驗證過的代碼及格式數值。
- `asio` 另版建置需要已核准的本機 SDK 及 SHA-256 核對。預設版無 SDK 及 ASIO 驅動依賴。另版仍需驅動與呈現驗收。

### P1-2 新增的 command 與權限

| command | capability 權限（`capabilities/default.json`） | `build.rs` COMMANDS | 備註 |
|---|---|---|---|
| `player_set_volume_curve` | `allow-player-set-volume-curve` | 已加入 | 切換音量曲線 log/linear，持久化 `volume_curve` |
| `player_set_loudness_compensation` | `allow-player-set-loudness-compensation` | 已加入 | 開關響度補償，持久化 `loudness_compensation` |

兩個權限皆已加入 `capabilities/default.json` 的 `permissions` 陣列與 `commands` 清單中，並對應 `build.rs` 的 `COMMANDS` 常數宣告，符合 Tauri v2 capability 機制（宣告後必須在 capability 列出）。

### P2 新增的 command

| command | 備註 |
|---|---|
| `set_playlist_locked_cmd`、`dedupe_playlist_cmd`、`similar_playlist_items_cmd`、`remove_missing_from_playlist_cmd` | 只動 `playlists`／`playlist_items`，參數是 id；改內容的先檢查鎖定 |
| `get_smart_spec_cmd`、`save_smart_spec_cmd` | 規格經 `smart::validate` 驗證後才寫入；欄名只來自白名單 |
| `add_bookmark_cmd`、`list_bookmarks_cmd`、`rename_bookmark_cmd`、`delete_bookmark_cmd` | 只動 `bookmarks`；標籤去空白、最多 200 字 |
| `set_rating_cmd`、`record_listen_cmd` | 評分 0–5 或 null；`kind` 只接受 skip／complete；寫檔只在 `rating_write_tags` 開著時 |
| `set_global_hotkeys_cmd` | 動作白名單；按鍵解析後才交給 `RegisterHotKey`；不接受媒體鍵與沒有 Ctrl／Alt／Win 的一般按鍵（避免攔截其他程式的打字）。不需要系統管理員權限 |
| `library_stats_cmd` | 只讀 |
| `set_cover_cmd`、`remove_cover_cmd` | 寫入使用者選的那首歌的檔案；CUE 分軌、WMA、50 MB 以上（加封面）拒絕 |
| `batch_tag_preview_cmd` | 只讀（讀選到的歌的檔案標籤） |
| `batch_tag_apply_cmd` | 改名／搬移只在曲庫資料夾內、不覆蓋；寫標籤同 `write_tags_cmd` |
| `detect_bpm_cmd` | 只讀（解碼一段音訊） |
| `cue_add_split_cmd` | 在歌的資料夾寫 .cue；改既有 .cue 前先備份成 .cue.bak |
| `replaygain_calc_cmd` | write=false 只讀；write=true 寫 ReplayGain 標籤與資料庫四個欄位，CUE 分軌不寫 |
| `convert_info_cmd` | 只讀 |
| `set_external_encoders_cmd` | 存外部編碼器（完整路徑 .exe＋含 %input%／%output% 的參數）；通用設定不能改這個 key |
| `convert_start_cmd` | 執行 ffmpeg（只允許 file、pipe）與使用者設定的外部編碼器；只寫到選的輸出資料夾、不覆蓋 |
| `convert_cancel_cmd` | 停掉自己啟動的轉檔程序、刪掉沒做完的輸出檔 |
| `shutdown_now_cmd` | `shutdown /s /t 0`；前端倒數 60 秒可取消後才呼叫，預設不勾 |
| `radio_resolve_cmd` | 系統 curl 下載播放清單（≤ 64 KB，只允許 http／https） |
| `radio_record_start_cmd`、`radio_record_stop_cmd` | 在使用者選的資料夾建新錄音檔（不覆蓋）；錄完可選擇用 ffmpeg 轉檔 |
| `radio_record_status_cmd` | 只讀 |
| `schedule_list_cmd` | 只讀 |
| `schedule_save_cmd`、`schedule_delete_cmd` | 寫 `scheduled_tasks`；動作只能從固定清單選 |
| `system_suspend_cmd` | `SetSuspendState` 讓電腦睡眠或休眠；只由使用者建立的排程任務觸發 |
| `player_spectrum_enable_cmd`、`player_spectrum_cmd` | 只讀播放中的樣本 |
| `midi_info_cmd` | 只讀 |
| `midi_set_soundfont_cmd` | 讀使用者選的 .sf2（本機、完整路徑、≤ 1 GB）檢查格式，存進保留設定鍵 `midi_soundfont`；通用設定不能改這個 key |
| `pick_soundfont_cmd` | 開 Windows 檔案對話框，只回路徑 |
| `export_cover_cmd` | 寫到使用者選的路徑，不覆蓋既有檔案 |
| `pick_image_cmd`、`pick_save_image_cmd` | 開 Windows 檔案對話框，只回路徑 |
| `cover_thumb_cmd` | 讀 `songs.cover_path`（資料庫裡的路徑），再用 `validate_local_path` 驗一次是本機檔案，超過 16 MiB 不讀；回傳 64px JPEG 的 data URL。CSP 的 `img-src` 已允許 `data:`，不開 asset protocol |

## 不可信的輸入與現有防護

| 來源 | 風險 | 現有防護 | 尚未處理 |
|---|---|---|---|
| 47321 埠收到的路徑 | 同機的任何程序都能叫播放器開一個路徑；`read_to_string` 沒有長度上限；每次連線的內容都寫進 `data/open-with.log`（實測已經 7 MB，而且沒有輪替） | 只綁 127.0.0.1；讀取逾時 3 秒 | **不檢查副檔名**（`open_with.rs` `start_listener` 收到非空的一行就轉交）；沒有驗證來源；沒有長度上限；log 沒有輪替 |
| 電台網址 | 協定跳轉、網址出現在記錄 | 初始與轉址僅接受 HTTP／HTTPS，最多五次轉址。保留內網電台，診斷內容遮蔽網址 | — |
| m3u、.lrc、標籤文字 | 路徑穿越、超長字串 | m3u 路徑只用來比對曲庫，不直接開檔 | — |
| 轉檔輸出路徑 | 覆蓋既有檔案 | 由使用者指定資料夾 | 批次轉檔（P3-2）要檢查撞名與覆蓋 |
| 搜尋字串 | SQL 注入 | 參數化查詢；`LIKE` 跳脫 `% _ \`；`MATCH` 的詞加引號 | — |
| 智慧歌單規則 | SQL 注入 | 欄位、運算子、排序欄白名單；值依型別驗證後綁定；`LIKE` 跳脫（`smart.rs`） | — |
