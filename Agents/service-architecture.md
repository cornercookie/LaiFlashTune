# 服務架構與前後端歸屬

沒有伺服器；「服務」指 exe 內的模組。原則：**畫面狀態與流程決策在前端，資料、檔案、音訊與外部程序在後端**。前端不直接碰檔案系統，一律透過 command。

```mermaid
flowchart TB
  subgraph FE["前端 src/"]
    Shell["player/Shell.tsx<br/>主畫面、播放流程、模式判斷、工作階段"]
    Table["player/TrackTable.tsx<br/>虛擬捲動清單（組標題列＋曲目列）"]
    View["player/listView.ts · ViewSettings.tsx<br/>分組、欄位、顯示設定"]
    Tools["player/Tools.tsx<br/>音效面板、電台、標籤、轉檔、設定"]
    Logic["player/eq.ts · fx.ts · session.ts · openWithRestore.ts<br/>純函式（有 node 測試）"]
    API["lib/api.ts<br/>所有 invoke 的唯一出口"]
  end
  subgraph BE["後端 src-tauri/src/"]
    Cmd["commands.rs<br/>Tauri command 入口"]
    Player["player.rs<br/>AudioEngine"]
    Dsp["dsp.rs · eq.rs<br/>音效與等化器"]
    Dec["audio_decode.rs<br/>symphonia"]
    Db["db.rs<br/>SQLite、搜尋索引"]
    Smart["smart.rs<br/>智慧歌單規格與查詢"]
    More["ratings.rs · stats.rs · hotkeys.rs<br/>評分、統計、全域快捷鍵（P2）"]
    Scanner["scanner.rs<br/>掃描、標籤、封面"]
    Extras["extras.rs<br/>曲庫檢視、標籤寫入、轉檔、電台書籤"]
    OW["open_with.rs<br/>檔案關聯、單一實例"]
    Tr["transport.rs<br/>系統匣、SMTC"]
  end
  Shell --> API
  Tools --> API
  Shell --> Logic
  Shell --> View
  API --> Cmd
  Cmd --> Player --> Dsp
  Player --> Dec
  Cmd --> Db
  Cmd --> Smart --> Db
  Cmd --> More
  Cmd --> Scanner --> Db
  Cmd --> Extras --> Db
  OW -. open-file .-> Shell
  Tr -. transport .-> Shell
```

## 功能歸屬

本節於 2026-12-07 更新 #11 的交叉淡化責任。

| 功能 | 前端負責 | 後端負責 |
|---|---|---|
| 播放控制 | 依播放模式決定下一首、要不要預載；手動上一首／下一首；畫面時鐘（讀 `player_status`） | 解碼、輸出、seek、音量與結束偵測。自然交叉淡化由 `TrackChain` 處理，首個混音幀更新播放身分，淡化末端切回下一首原生格式。`player_next` 與 `player_prev` 是空操作 |
| 工作階段 | 組出 `session` JSON、決定寫入時機（暫停、切歌、關閉、每 5 秒一次位置） | `save_config_cmd` 存進 `app_config` |
| 等化器與音效 | 面板、預設、情境、自動套用的比對（`fx.ts` `pickAutoPreset`）、曲風建議。用快照的 `eqSampleRateHz` 判定停用推桿並請求同率曲線 | `EqShared` 參數、濾波器設計（`design_gains`）、`DspSource`、`player_status` 發布等化器實際取樣率、`eq_response_cmd` 依指定取樣率算頻率響應 |
| 曲庫 | 檢視切換、排序鍵、搜尋框、虛擬捲動 | 掃描、標籤與封面縮圖、缺檔標記、搜尋（FTS5）、facet 統計 |
| 歌單 | 頁籤、拖曳排序、多選、右鍵選單、分組與顯示設定（`listView.ts`，每列以 `item_id` 區分） | CRUD、排序寫入（用 `playlist_items.id`）、智慧歌單規則與查詢、m3u 匯入匯出 |
| 歌詞 | 目前句計算（加上偏移）、貼上 LRC | 讀資料庫、同資料夾的 `.lrc`、解析、偏移儲存 |
| 標籤／轉檔 | 表單、批次欄位限制的畫面 | lofty 寫入、批次結果逐一回報、ffmpeg 轉檔 |
| 電台 | 書籤畫面、貼上網址 | `radio_stations` CRUD、ffmpeg 串流、ICY 標題 |
| 檔案關聯與拖放 | 收到 `open-file` 事件或輪詢 `take_opened_file_cmd` 後播放；拖放後依分類處理 | HKCU 關聯、argv 解析、單一實例轉交、`classify_drop_cmd` |
| 系統整合 | 收到 `transport` 事件後執行動作；`smtc_update_cmd` 更新曲名 | 系統匣選單、SMTC |
| 迷你模式、睡眠計時 | 全在前端（視窗 API、計時器），只在視窗開著時有效 | — |
| CUE 整軌分軌 | 顯示虛擬曲目清單、處理手動點播排下一首、歌詞偏移與點選、工作階段恢復虛擬曲目 | `cue.rs` 解析、掃描建立虛擬曲目、`commands.rs` 查 DB 組裝 `PrepareRequest`、`player.rs` `load_at` 以相對時間 seek、`playback_pipeline.rs` 同檔相鄰延續解碼、無停頓交接、歌詞快取同步清除 |

## 介面約定

- `Shell` 共用同一份音訊輸出狀態給頁尾和設定頁。`lib/api.ts` 將既有播放快照欄位轉成介面使用的命名，新 `output` 合約維持 camelCase。裝置列舉、切換確認、偏好讀寫與音訊資源管理在 Rust。

- 前端只透過 `src/lib/api.ts` 呼叫 command，不在元件裡直接 `invoke`。
- command 參數用 camelCase；`FxParams` 這類巢狀結構在 Rust 端加 `#[serde(rename_all = "camelCase")]`，並在 `fx.ts` 寫一份相同的型別與範圍。
- 前端要同步維護一份資料的地方：`eq.ts` 的 `EQ_HZ` ↔ `eq.rs` 的 `EQ_HZ`；`fx.ts` 的 `Fx` ↔ `dsp.rs` 的 `FxParams`。改一邊就要改另一邊。
- 事件：`open-file`（路徑）、`transport`（toggle / prev / next）、掃描進度（`onScanProgress`）。

## 已知的死碼

`src/components/`（LyricsPanel、PlayerBar、PlaylistPanel、SearchBar、Settings、SongList、SongRow）是舊版介面，`App.tsx` 只匯出 `player/Shell`，沒有任何地方引用它們。新功能不要接到這裡；要清掉時另開任務。
