# 業務邏輯

改行為之前先讀對應章節。每一條都是使用者確認過、或修過 bug 才定下來的規則。

## 播放與播放模式

```mermaid
sequenceDiagram
  participant U as 使用者
  participant FE as Shell.tsx
  participant AE as AudioEngine
  U->>FE: 點兩下一首歌
  FE->>AE: player_load(path, songId)（會開始播）
  FE->>AE: player_play（保險）、player_set_volume(音量)
  FE->>AE: 依模式決定是否 player_preload(下一首)
  loop 每 250ms
    FE->>AE: player_status
    AE-->>FE: position、duration、ended、error…
  end
  AE-->>FE: ended = true（Sink 播空了）
  alt 順序模式
    FE-->>U: 停住，不接下一首
  else 單曲循環
    FE->>AE: 重新播同一首
  else 全部循環／隨機
    FE->>AE: player_load(下一首)
  end
```

- 四種模式：**順序**（這首播完就停）、**全部循環**、**隨機**、**單曲循環**。模式按鈕旁要顯示文字，而且順序與全部循環的圖示和顏色要不同。
- 手動按下一首永遠會換歌；單曲循環只在自然播完時重播同一首。
- 前端依播放模式、佇列與「播完停止」決定待播曲。自然換曲只安裝同一播放世代已準備好的候選。明確無待播時，曲終轉為停止。
- `player_load` 會開始播；要停在某個位置但不出聲，用 `player_prepare`。從書籤播放（P2-3）是 `player_prepare` 到書籤位置再 `player_play`，不用 load 加 seek。先載入再暫停會漏出一點聲音。
- `player_load` 之後要直接呼叫 `playerSetVolume(音量)`，不能用 `muted ? 0 : 音量`，否則剛開始播的聲音會被歸零。
- 15 分鐘以上或長度不明的檔案使用串流播放。峰值正規化需有完整的 PCM 峰值資料。
- 本機記憶體軌與串流軌皆可交叉淡化。自然換曲時，播放模式須已選出並準備好下一首。曲間停頓、電台及同檔相鄰 CUE 分軌沿用各自的交接方式。下一首身分在第一個混音幀發布，原生格式與 DSP 在淡化末端接手。淡化期間的曲內進度使用下一首的來源游標。
- symphonia 0.5 不會修剪 AAC 開頭的 2112 個 priming 樣本（約 44ms），這是固定的，不是 seek 的 bug。

## 評分（P2-4）

- 手動評分 0–5 星存 `rating`，永遠優先；自動評分另存 `auto_rating`，只依「聽完」與「略過」次數計算（公式在 `ratings.rs` 開頭）。
- 略過：手動換歌（`manualLoad`／`manualPrepareAndPlay`）時播不到 30%。聽完：新的 `play_seq` 出現而上一首沒被手動換掉，或順序模式播到最後。判斷在 `listen.ts`，同一次播放只記一次；暫停、拖進度條、電台都不算。
- 寫回檔案標籤預設關，只寫手動評分：ID3v2 寫 POPM、Vorbis 寫 `RATING`；其他格式與 CUE 分軌逐一列為失敗，資料庫照樣改。

## 工作階段（重新開啟時接回進度）

- 存在 `app_config.session`。只在暫停、切歌、關閉時寫入，位置最多每 5 秒寫一次；不在 250ms 輪詢時寫。
- 啟動時停在上次的歌曲與位置，**不自動播放**。不存電台，也不自動重連電台。
- 曲庫裡已經不存在的 id（歌曲或佇列）直接丟掉，不報錯。
- 右鍵開啟與工作階段恢復同時發生時，以右鍵開啟的檔案為準：恢復流程的 token 要在任何 `await` 之前取樣（`openWithRestore.ts` 的 `sessionRestoreActions`）。

## 右鍵開啟與拖放

```mermaid
sequenceDiagram
  participant W as Windows
  participant N as 新程序
  participant R as 執行中的實例
  participant FE as Shell.tsx
  W->>N: sonicledger.exe "C:\a.flac"
  N->>N: audio_arg() 從 argv 找出音訊路徑
  alt 已經有實例在跑
    N->>R: TCP 127.0.0.1:47321 傳送路徑
    N-->>W: 結束
    R->>FE: open-file 事件
  else 第一個實例
    N->>N: 路徑存入 OpenedFile
    FE->>N: take_opened_file_cmd（啟動時與每 400ms）
  end
  FE->>FE: songByPath（包在 try/catch 裡）
  alt 在曲庫裡
    FE->>FE: playSong
  else 不在曲庫裡
    FE->>FE: 用原始路徑建一首臨時歌曲（ghost）並播放
  end
```

- 支援的副檔名以 `open_with.rs` 的清單為準，而且必須跟實際能解碼的格式一致（目前不一致，P0-2 會處理）。
- 開了視窗卻沒有出聲時，先看 `data/open-with.log`：沒有 argv 是檔案關聯的問題；有 `LOAD_ERR` 是解碼失敗；出現在 `LOAD_OK` 之後的 `CMD player_prepare`，代表工作階段恢復把剛開的歌換掉了。
- 拖放用 `classify_drop_cmd` 分類：一個檔案就直接播；資料夾就加入曲庫並掃描；拖進歌單頁籤的多個檔案就加入那個歌單，而且不換目前播放的歌。

## 曲庫與搜尋

- 缺檔標成 `missing=1`，不刪除列；掃描一個資料夾時，不能標記資料夾以外的歌。
- 音軌號與碟號存正整數或 NULL，不存 0。專輯檢視依碟號、音軌號、歌名排序；最近播放依播放時間排序。這兩個都不套用曲庫的排序鍵。
- 搜尋：每個詞都要符合（AND）。3 個字以上用 FTS5 trigram `MATCH`（任意位置的子字串、不分大小寫）；1–2 個字改用 `LIKE`。比對範圍是曲名、歌手、專輯、去空白的拼音、拼音首字母。搜尋結果要套用到清單上，不能只存在本機狀態裡。
- 歌曲清單必須虛擬捲動，10 萬首也不能一次畫成 DOM。
- 封面路徑是檔案系統路徑，要用 Tauri 的 file-src 轉換才能顯示。

## 掃描與標籤限制（SE7）

- 已支援的格式使用同一已驗證檔案 handle 掃描。每個文字欄位最多 4 KiB，每檔接受的 UTF-8 鍵和值合計最多 16 KiB，包含接受的重複項與 ReplayGain。超過預算的項目略過，已接受的欄位照常入庫。
- 受限掃描在配置前略過封面及二進位標籤，`cover_path` 維持 `None`。已選用受限解析後若容器範圍無效，回報 `Rejected`。
- 取樣率驗證 8000–384000 Hz、聲道 1–8，超出視為無效（含 0 值）；不使用 `.filter(|v| *v > 0)` 過濾零值，先檢查 0 值再檢查範圍，非法值拒絕入庫並記 `ScanError`。
- ffprobe 後備讀取的標籤進入共同處理前，套用相同 4 KB／16 KB 預算。
- 掃描結果契約：`ScanResult::Song(NewSong, Vec<ScanError>)` 正常入庫、`ScanResult::Rejected(Vec<ScanError>)` 拒絕入庫但錯誤仍彙整、`ScanResult::Skipped` 檔案系統層級跳過；單一檔案錯誤不導致整個掃描失敗。

## 歌單

- 頁籤就是工作區：開歌單會釘一個頁籤，關頁籤不會刪歌單；「全部歌曲」永遠在。開著的頁籤存在 `playlist_tabs`。
- 側欄不放刪除按鈕；「全部歌曲」「最近播放」是檢視，不能刪。
- 排序寫入用 `playlist_items.id`，不是 `song_id`。同一首可以在歌單出現多次，選取、移除、拖曳都用每一列的 `item_id`（`listView.ts` 的 `rowKey`）。
- 分組（P2-1）：組順序是組內第一首出現的順序，組內維持原順序；播放、Enter、Shift 範圍選取都照分組後的順序。拖曳只在不分組、或依專輯分組的同一組內可以；依專輯分組拖曳後寫回的是畫面上的順序。佇列只有不分組時能拖。各歌單的顯示設定存 `playlist_view:<id>`，其他清單用 `playlist_view:default`。
- 鎖定（P2-2）：`locked=1` 的歌單不能加入、移除、排序、去重、移除缺檔；後端在每個改內容的 command 先檢查（`db::ensure_unlocked`），前端也把對應的入口藏起來。改名、刪除不受影響。移除重複只刪同一個檔案的第二筆以後；「同曲名＋歌手＋長度差 2 秒內」只列出讓使用者勾，不自動刪。移除缺檔只動歌單，不動曲庫。
- 智慧歌單依規則重算，不存項目，不能拖曳或移除項目。規則（P2-5）存在 `playlists.smart_json`：全部或任一符合、欄位白名單（`smart.rs` 的 `FIELDS`，前端 `smartSpec.ts` 同一份）、運算子依型別、排序與上限、資料夾前綴。不接受自由 SQL，值一律綁定。上限套在分頁之前。舊歌單只有 `smart_playlist_rules` 的，讀取時換算成新規格，排序沿用舊規則。
- m3u：只處理 UTF-8 的 `.m3u` 與 `.m3u8`。相對路徑以 m3u 所在的資料夾展開。對不到的行逐一列出，不能默默丟掉。

## 等化器與音效

本節於 2026-12-06 更新 #10 的頻率表、停用規則與預覽行為。

- 20 個中心頻率（Hz）為 31、43、63、87、125、175、250、350、500、700、1000、1400、2000、2800、4000、5600、8000、11200、16000、22000。各段與前級都是 ±15 dB，關閉總開關時一併停止作用。
- 只有中心頻率嚴格小於等化器取樣率 0.48 倍的頻段會作用。22 kHz 在 44.1 kHz 停用，在 48／96 kHz 可調。停用時保留增益，套用預設或整體歸零仍會更新全部 20 段。
- `design_gains` 用 20×20 矩陣補償頻段互相干擾。前端依 `eqSampleRateHz` 判定停用段，並把同一取樣率交給 `eq_response_cmd` 計算曲線。快照取樣率缺失或超出 8000–384000 Hz 時，面板暫以 48 kHz 顯示。畫面等同率的曲線回傳才顯示線條與峰值。
- 十種音效：速度、節奏、音高、低音、高音增強、人聲消除、合唱、鑲邊、回音、殘響。全部關閉時輸出要跟輸入逐樣本相同。速度、節奏、音高不作用於電台。
- 改參數時不重開音源（不能每拖一下推桿就 `restart_from`）。
- 預設 `{ name, bands, preamp?, bind? }`。種子是本播放器自己調的曲線，只在沒有同名預設時補上；使用者可以覆寫、刪除。
- 自動套用的比對順序：綁定這首檔案 → 綁定這張專輯 → 綁定這個曲風 → 依曲風的內建建議 → 回退預設。每首歌只在換到它時套用一次，之後使用者手動調整不會被蓋回去。
- 情境建議會一次替換等化器、前級與音效；音效從預設值開始覆寫，不保留上一個情境的設定。

## CUE 整軌分軌（P1-4）

- **虛擬曲目**：一個被 CUE 引用的實體檔（FLAC/APE/WAV）會拆出多首虛擬曲目，每首有獨立的 `song_id`，`path` 為 `實體檔#曲號`，`file_path` 指向實體檔。`cue_path` 記錄所屬 CUE 檔路徑，`start_ms`/`end_ms` 定義在實體檔內的播放區間（`end_ms=0` 表檔尾）。
- **曲庫顯示**：被 CUE 引用的整軌本身（`path` 等於某虛擬曲目的 `file_path`）不出現在曲庫清單、搜尋、歌手/專輯/曲風/資料夾視圖、facet 統計中。`get_song(id)` 單筆查詢不套用此過濾，可直接存取。
- **掃描**：`scanner.rs` 解析 CUE（UTF-8/BOM/Big5/GBK/Shift-JIS），建立所有虛擬曲目；同一實體檔被多份 CUE 引用時，首份勝出，後來者記 `ScanError` 略過。缺 `INDEX 01` 或時間格式錯誤的單軌被拒絕（記 `track_errors`），其餘軌正常入庫。重掃以解析結果為準 upsert，既有虛擬曲目更新、新增插入、不再被引用的舊虛擬曲目標 `missing=1`。實體檔 mtime/size 相同時仍以解析結果為準更新。
- **播放**：載入虛擬曲目時，command 查 `songs` 取 `file_path`、`start_ms`、`end_ms` 傳給 `load_at`，引擎以相對時間 seek 到起點播放。`duration_ms` 回傳 `end_ms - start_ms`（`end_ms=0` 以實體檔長度為準）。
- **無縫交接**：同檔相鄰分軌（目前軌 `end_ms` 等於下一軌 `start_ms` 且 `end_ms > 0`）在交接時不加停頓、不建淡入段、不重建重取樣器，直接延續解碼。停頓（`gap_ms`）僅在非相鄰或跨檔時套用。引擎維護 `source_position_ms`（TrackResampler 輸入端已消費來源幀數），不受變速影響，進度條與 seek 正確對應歌曲時間。
- **歌詞**：重掃修改虛擬曲目邊界（`start_ms`/`end_ms`）時，同交易只清除同一 `song_id` 的 `source='file'` 歌詞快取內容並保留 `offset_ms`，`paste` 原樣保留。
- **驗收**：見任務 Design.md 第 8 節（AC1–AC6）。

## 工具

- **批次標籤**：只改歌手、專輯、曲風、年份，不在同一批裡改曲名或音軌號。失敗的檔案逐一列出，不能用「整批成功」帶過。
- **轉檔**：本機有 ffmpeg 才執行，沒有就明說。mp3 顯示 128／192／320 kbps 選項，flac、wav、ogg 不顯示位元率。不顯示假的進度條。
- **電台**：只收使用者貼的 http/https 網址，不內建電台目錄，也不猜 ICY 資訊；ICY 的 stream title 持續顯示。電台用 ffmpeg 轉成 PCM 播放，沒有 ffmpeg 就明說。

## 視窗與系統整合

- 音訊輸出模式在設定頁選擇，頁尾只切同模式的裝置。共享裝置列舉沿用螢幕音訊過濾及系統預設例外，獨佔列出通過格式探測的端點。顯示選用與實際路線，切換先排空，再從確認位置接續。電台沿用現行來源並由呈現的節目幀更新進度。
- 系統匣的「結束」會關閉視窗，讓關閉時的寫入照常執行。不搶全域的 `MediaPlayPause`（媒體鍵交給 SMTC）。設定裡不放媒體鍵開關。
- 快捷鍵（P2-6）：本機表與全域表存在 `hotkeys`。Space、Alt+←／→ 是可改的預設；Enter、Delete、Ctrl+F 固定。全域用 Win32 `RegisterHotKey`（`hotkeys.rs`，專用執行緒），要有 Ctrl／Alt／Win（F 鍵除外），不接受媒體鍵，預設全部不綁；「顯示或隱藏視窗」在 Rust 端直接處理，其他動作發 `hotkey` 事件給前端。
- 迷你模式：同一個視窗縮成 480×200 並置頂；還原時回到 1200×800，最小尺寸 900×600。
- 睡眠計時：N 分鐘後暫停，或這首播完就停；只在視窗開著時有效。
- 版面從 900×600 最小尺寸起都要能用：頁尾分兩列；清單依自己量到的寬度藏欄：文字欄會縮，空間不夠時先依優先序藏固定寬度的欄，最後才藏文字欄，歌名永遠保留，所以不會出現水平捲軸（`listView.ts` 的 `layoutColumns`）。
