# 系統架構

```mermaid
flowchart LR
  subgraph Win["Windows（使用者權限）"]
    subgraph App["sonicledger.exe"]
      UI["WebView2<br/>React 前端"]
      Core["Tauri 主執行緒<br/>commands / 事件"]
      Audio["音訊執行緒<br/>AudioEngine"]
      Scan["掃描（rayon 平行）"]
      Listen["單一實例監聽<br/>127.0.0.1:47321"]
      Tray["系統匣 / SMTC"]
    end
    DB[("data/app.db<br/>SQLite")]
    Files["音樂檔、.lrc、data/covers"]
    FF["ffmpeg.exe（PATH）"]
    PS["powershell（檔案對話框）"]
    Reg["HKCU 檔案關聯"]
    Dev["音訊輸出裝置<br/>WASAPI 共享"]
  end
  Net["電台串流 URL"]

  UI -- invoke / 250ms 輪詢 player_status --> Core
  Core -- PlayerCommand（mpsc） --> Audio
  Audio -- EngineSnapshot（Mutex） --> Core
  Core -- Mutex<Connection> --> DB
  Scan --> DB
  Scan --> Files
  Audio --> Files
  Audio -- rodio / cpal --> Dev
  Audio -- 電台 --> FF
  FF --> Net
  Core -- 轉檔 --> FF
  Core --> PS
  Core --> Reg
  Listen -- open-file 事件 --> UI
  Tray -- transport 事件 --> UI
```

## 啟動順序（`src-tauri/src/main.rs`）

1. 寫入 HKCU 檔案關聯（`open_with::register_windows_association`，每次啟動都寫，exe 搬家後會自己更新）。
2. 解析 argv 裡的音訊路徑。如果已經有一個實例在跑，就把路徑透過 `127.0.0.1:47321` 轉交給它，然後自己結束。
3. 建立 `data/`、開啟 `data/app.db`，執行 `init_db`（缺欄才 `ALTER`，搜尋索引不符就重建）。
4. 啟動音訊執行緒 `start_player_thread`。
5. 建立 Tauri app，掛上 `DbState`、`PlayerState`、`OpenedFile`，在 `setup` 啟動單一實例監聽、系統匣與 SMTC。
6. 關閉視窗時，前端 `onCloseRequested` 先寫入工作階段，再呼叫 `destroy()`。Rust 端有 3 秒的看門狗，視窗還在就強制 `exit(0)`。

## 執行緒與溝通

| 元件 | 執行緒 | 溝通方式 |
|---|---|---|
| React UI | WebView2 | `invoke`、`listen` |
| commands | Tauri 執行緒池 | `DbState.conn: Mutex<Connection>` 一條連線 |
| AudioEngine | 專屬執行緒，以 80ms `recv_timeout` 輪詢 | `PlayerCommand`（mpsc）進；`EngineSnapshot`（`Arc<Mutex>`）出 |
| DspSource | cpal 輸出回呼（rodio 拉取） | 讀 `EqShared` 的版本號；寫 `played` 計數器（AtomicU64） |
| 本機音訊準備 | 背景工作負責直接載入、Seek 與待播 | 目前軌、待播及回收共用三份來源配額。自然交接使用預建的重取樣與速率處理狀態 |
| 電台解碼 | 背景工作管理 curl 與 FFmpeg 子程序 | curl 經管道傳輸 HTTP／HTTPS 串流，FFmpeg 輸出 PCM。切台或停止時取消與回收子程序 |
| 單一實例監聽 | 背景執行緒 | TCP 收路徑 → 發 `open-file` 事件 |
| 系統匣 / SMTC | Tauri / souvlaki | 發 `transport` 事件（toggle / prev / next） |
| 全域快捷鍵（P2-6） | 專屬執行緒 `global-hotkeys`，跑 Win32 訊息迴圈 | `set_global_hotkeys_cmd` 以 `PostThreadMessageW` 通知重新註冊；`WM_HOTKEY` 發 `hotkey` 事件（動作名稱），顯示／隱藏視窗直接處理 |

`player_position` 固定回傳 0；播放位置只看 `player_status`。

## 音訊管線

本節於 2026-12-07 更新 #11 的交叉淡化、來源前瞻與裝置接手。

```mermaid
flowchart LR
  F["本機記憶體軌"] --> TC["TrackChain<br/>本機來源與交叉淡化"]
  TC --> TR["TrackResampler<br/>重取樣到 48kHz 立體聲"]
  S["PreparedStream<br/>本機串流軌"] --> TC
  R["電台 URL"] --> FF["ffmpeg → PCM 48kHz 立體聲<br/>（電台略過 RateStage）"]
  FF --> DSP
  TR --> DSP
  subgraph DSP["DSP（48kHz 立體聲）"]
    direction LR
    EQ[EQ（每聲道獨立）] --> RT[速度／節奏／音高<br/>（RateStage，電台略過）] --> FX[音效：低音、高音增強、人聲消除、合唱、鑲邊、回音、殘響] --> NL[正規化] --> CL[限幅]
  end
  DSP --> DC[依協商取樣率轉換] --> Q[有界 SPSC 幀佇列]
  N[合格原生 PCM] --> Q
  Q --> OUT[WASAPI 共享／獨佔事件串流]
```

- 本機記憶體軌與串流軌共用 `TrackResampler`，輸出 48 kHz 立體聲到 DSP。`TrackChain` 在自然換曲時以 A 的原生取樣率混音，串流 A 以單一有界尾端環保留前瞻。重疊第一幀發布 B 的身分，重疊結束排空 A 的重取樣與 DSP 後，以 B 的原生格式及有效幀位置接手。
- 淡化換曲沿用已開啟的 WASAPI 獨佔格式、裝置轉換相位與佇列。來源暫缺時，裝置轉換器保留已讀節目幀，等資料可用後續播。分軌前瞻遵守 CUE 終點及當次來源起點。
- `RateStage`（速度/節奏/音高）於軌載入/切換時建立；電台串流 `allow_rate=false` 略過 RateStage，直接走 EQ → 音效 → 正規化 → 限幅。
- 命令執行緒轉交命令，生產工作者持有解碼及處理鏈。WASAPI 裝置工作者消費完整幀，透過裝置時計回報呈現水位，不取得播放核心鎖。`EqShared` 參數仍依版本即時套用。
- 檔案進度以曲內來源位置及呈現水位更新，電台只累計已確認的節目幀。獨佔暫停、停止、播畢或等待下一首時釋放端點。`EngineSnapshot.output` 發布選用及實際路線、格式、狀態與修訂序號。
- `player_status` 的 `eqSampleRateHz` 取自運作中的等化器。本機一般路徑為 48 kHz，電台讀自身的 44.1 kHz 處理器，原生獨佔路徑脫離一般處理鏈後使用核心等化器的當前取樣率。本機軌仍有效時，非致命播放警示不清除該欄位。沒有有效等化器路徑時發布 `null`。

## Symphonia 解碼限制（SE7）

- 配置前封包上限預檢 `precheck_packet_budget(path)`：在 `SymStream::open()` 之前執行，讀取檔案標頭遍歷所有音軌與片段的宣告封包大小（MP4 解析 stsz box；其他格式無法可靠遍歷時回傳 Ok，fail-open，依賴 `refill()` 第二層防護）；若任何封包宣告大小超過 256 KB，不呼叫 `open()`，回傳錯誤。
- `refill()` 第二層防護順序：取得封包 → 檢查 `packet.buf().len() > 256 KB`（超過即 `finished = true` 回傳 `false`）→ 音軌篩選 → `decoder.decode()`；大小檢查在音軌篩選之前，覆蓋所有音軌與後續片段。
- 四個 `SymStream::open` 入口（`player.rs:405`、`playback_pipeline.rs:1586`、`next_track.rs:92,298`）均先呼叫 `precheck_packet_budget(path)`，超標則拒絕不呼叫 `open()`。
- 解碼錯誤 `decode_errors` 欄位跨封包累計（`refill()` 迴圈內），超過 10 次即 `finished = true` 回傳 `false`；錯誤與成功封包交錯時仍繼續累計，不歸零。


## CUE 整軌分軌（P1-4）

| command | 註冊位置 | 權限（capabilities/default.json） | 職責 |
|---|---|---|---|
| `player_load`（複用既有） | `main.rs` invoke handler、`build.rs` COMMANDS 陣列 | 既有 | 載入虛擬曲目：查 `songs` 取 `file_path`、`start_ms`、`end_ms` 組裝 `PrepareRequest`，傳給 `load_at`；虛擬曲目 `path` 格式 `實體檔#曲號`，前端依此區分。 |
| `player_prepare`（複用既有） | 同上 | 既有 | 準備虛擬曲目：同 `player_load` 但不自動播放，供工作階段恢復使用。 |

**新增檔案與模組**：
- `src-tauri/src/cue.rs`：CUE 解析器，支援 UTF-8/BOM/Big5/GBK/Shift-JIS，有界讀取、單軌錯誤隔離、99 軌上限、編碼嘗試順序。
- `scanner.rs`：CUE 掃描整合，解析結果直接 upsert 虛擬曲目，實體檔略過、建立排除集合、大小寫解析、缺檔 `missing=1`、重掃 diff 同步。
- `playback_pipeline.rs`：`TrackChainItem` 新增 `cue_start_ms`/`cue_end_ms`/`file_path`/`cue_duration_ms`，`TrackChain` 支援同檔相鄰延續解碼（`try_continue_adjacent`），無停頓交接、不重建重取樣器、維護 `source_position_ms`。
- `player.rs`：`load_at` 接受 `CueIdentity`（含 `file_path`/`start_ms`/`end_ms`/`cue_duration_ms`/RG 四欄），相對時間 seek、FFmpeg 分軌 `ffmpeg_track_paths` 分離虛擬識別與實體路徑、延續交接 `retarget_current_metadata`。

**音訊管線擴充**：
- `TrackChainItem` 的 `cue_start_ms`/`cue_end_ms` 定義虛擬曲目在實體檔內的播放區間；`end_ms=0` 表檔尾。
- 同檔相鄰分軌（`end_ms > 0` 且等於下一軌 `start_ms`）交接時：不加停頓、不建淡入段、不重建 `RateStage`，直接延續解碼；`source_position_ms` 由 TrackResampler 累計，不受變速影響，進度條與 seek 正確對應歌曲時間。
- 停頓（`gap_ms`）僅在非相鄰或跨檔時套用。

**資料庫遷移**：`ensure_song_columns` 新增 `cue_path`、`start_ms`、`end_ms`、`file_path` 四欄；`upsert_song` 參數順序同步；`song_from_row` 索引對齊；曲庫查詢統一加 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)` 排除被 CUE 引用的整軌；`get_song(id)` 單筆查詢不套用排除。

**歌詞快取同步**：重掃修改虛擬曲目邊界（`start_ms`/`end_ms`）時，同交易只清除同一 `song_id` 的 `source='file'` 歌詞快取內容並保留 `offset_ms`，`paste` 原樣保留。

**安全性**：
- CUE `FILE` 路徑字串先檢查（UNC/裝置命名空間/替代資料流），再元件前綴界線比對（不 `canonicalize`），再逐層以不跟隨 handle 取最終路徑查磁碟類型，重解析點目標同樣驗證；任一層非本機固定/可移除即拒絕。
- FFmpeg 分軌開流持有 handle 到子程序啟動，用 `GetFinalPathNameByHandleW` 取最終路徑，`\\?\C:\...` 形式正確處理。
- 回收佇列 `reclaim_inflight` 上限 4，滿載時暫停新預載、tick 補發，音訊執行緒不阻塞。

**驗收條件**：見任務 Design.md 第 8 節（AC1–AC6）。

## 外部相依

| 相依 | 用途 | 找不到時 |
|---|---|---|
| ffmpeg（PATH） | 電台、轉檔 | 明確顯示需要 ffmpeg，不假裝在播或已轉完 |
| PowerShell | 資料夾與檔案對話框（`FolderBrowserDialog`、`OpenFileDialog`） | 回傳錯誤 |
| `reg` | HKCU 檔案關聯 | 寫入失敗只記 log |
| WebView2 | 介面 | Windows 10 1803 以上內建 |

## Tauri command 註冊（P1-2 新增）

| command | 註冊位置 | 權限（capabilities/default.json） | 職責 |
|---|---|---|---|
| `player_set_volume_curve` | `main.rs` invoke handler、`build.rs` COMMANDS 陣列 | `allow-player-set-volume-curve` | 切換音量曲線：`"log"`（對數，預設，滑桿 0–100% 對應 −60 dB 到 0 dB）或 `"linear"`（線性）。寫入 `EqShared.volume_curve`、持久化 `app_config.volume_curve`、重算 `volume_gain` 並送 `sink.set_volume()`。 |
| `player_set_loudness_compensation` | `main.rs` invoke handler、`build.rs` COMMANDS 陣列 | `allow-player-set-loudness-compensation` | 開關響度補償（預設關）。開啟時依當前音量在 DSP 鏈（本機與電台皆套用）加低頻/高頻擱架增益，最高約 +10 dB（150 Hz）與 +6 dB（6 kHz）；100% 時補償歸零。寫入 `EqShared.loudness_enabled`、`loudness_bass_db`、`loudness_treble_db`，bump 版本號讓兩路徑濾波器刷新，持久化 `app_config.loudness_compensation`。 |
