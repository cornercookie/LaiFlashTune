本輪只審 v12–v16 變更及直接影響；程式證據全部取自 `git show be94cf4:<path>`。未使用工作區實作草稿，未修改任何檔案，未執行測試或建置。以下程式路徑均相對於 `src-tauri/src/`。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 重要 | `Design.md:267、278、478` | 新增的待播身分同步指向 `next_track.rs`，但播放器實際使用另一份協調器。只修改清單指定的模組，音訊路徑不會取得新資料。 | **設計：**第 478 行指定修改 `next_track.rs`，同步有效待播配對。**基準：**`PlaybackCore` 使用同檔案的 `NextCoordinator`（`playback_pipeline.rs:144、201、2051`）；`SetNext` 呼叫此實例（`player.rs:1291–1295`）。`next_track.rs:311` 是另一個型別，基準中沒有 `next_track::` 呼叫。 | 將本輪待播身分同步的修改落點改為 `playback_pipeline.rs` 的實際協調器及 `PlaybackCore`，同步 §10／§12；明定保存身分、世代與停頓判定所共用的交接狀態鎖。 |

1. **`gap_remaining` 的結構與鎖：**啟動位置在 `PlaybackCore::next()`，直接持有 `fade_gate`，經正式輸出路徑呼叫時外層另持有 `core_lock`（`playback_pipeline.rs:546、570–573、1849、1866`）；此時並未持有目前曲目或協調器槽的鎖。不能直接從 `next_track.rs` 那個實例取得資料；可將待播身分快照及 `req_gen` 放入 `PlaybackCore` 共用的交接狀態，明定與 `core_lock`、`FadeGate` 的鎖順序，背景準備放在鎖外；額外呼叫協調器的 `Mutex::lock()` 並不能保證不等待（實際槽鎖見 `playback_pipeline.rs:2215–2217`）。

2. **略過停頓後淡入：**基準沒有已完成、可直接掛接的「自然交接後淡入」分支：停頓耗盡目前只嘗試安裝／發布 ready（`playback_pipeline.rs:577–609`），`FadeTarget::StreamInstalled` 也只恢復播放狀態（`player.rs:1035–1039`）。`Design.md:279` 可實作為相鄰交界不建立淡入段；不要用零毫秒淡段代替略過，因為它仍會建立新世代並產生完成通知（`playback_pipeline.rs:368–386、625–640`），也不要一律清除使用者其他操作的淡段。

3. **重入不重啟停頓：**目前每次 `WaitingForNext` 下的 `next()` 都檢查 `gap_remaining == 0`，所以耗盡後若仍在等待，下一次就重新填入停頓長度（`playback_pipeline.rs:567–594`）。要落實 `Design.md:281`，需另存「此配對已判定」狀態，例如以目前播放身分及待播 `req_gen` 為鍵的 `gap_decided_for`；剩餘量為零不能同時代表「尚未開始」與「已完成／略過」，配對替換時才重新判定。

4. **交易與保留偏移：**批次 upsert 已在同一交易內（`scanner.rs:301–306`），但前面的 missing 更新在交易外（`scanner.rs:234–240`）；本輪邊界與歌詞更新可一起放入既有 upsert 交易，`upsert_song(&Connection, &NewSong)` **不必改簽名**，現有呼叫已傳入 `&tx`（`db.rs:268`）。清快取應直接執行限定 `song_id`、`source='file'` 的 `UPDATE raw_lrc='[]'`；`save_lyrics` 的 DELETE／INSERT 本身不妨礙保留偏移，但重載端必須保留舊值並傳回，取代目前的 `offset_ms: 0`（`db.rs:777–785`、`commands.rs:401–422`；對應 `Design.md:159–164、323`）。

5. **掃描資料夾來源與界線檢查：**來源存在：`music_folders` 表及 `list_music_folders(&Connection)`，且 `commands.rs` 已匯入該函式（`db.rs:122–125、835–844`；`commands.rs:1–5`）。基準的 `scanner::path_under_folders` 是私有字串前綴檢查，只統一大小寫與分隔符，沒有解析 `..`／重解析點（`scanner.rs:993–1001`），不能原樣滿足 `Design.md:180、321`；可共用本任務預定新增的正規化界線檢查，並在 `read_sidecar_lrc` 真正讀檔前驗證 LRC 路徑（`commands.rs:1017–1021`）。

6. **整軌排除集合的路徑鍵：**掃描比對鍵目前是走訪所得 `PathBuf` 的 `to_string_lossy().to_string()`，保留路徑字串的大小寫與形式，沒有額外 canonicalize 或統一分隔符（`scanner.rs:190–196、228–230、257–258`）；不要與 missing 範圍檢查的正規化混為一談。`Design.md:183、192` 可以落實，但必須讓已接受 `file_path` 與音檔走訪端共用同一鍵轉換；只正規化 CUE 端會造成集合比對漏失。

7. **兩條交接路徑的相鄰欄位：**基準尚無 CUE 起訖欄位，但 `Design.md:207–227` 已規劃擴充 `PreparedTrack`、`TrackChainItem`，記憶體路徑可在替換舊軌前取得兩側資料；實際方法是 `TrackChain::take_next()`，它會先清掉舊軌，因此判定不能放在清除之後（`playback_pipeline.rs:1272–1280、1353–1355`）。串流基準的目前身分主要是原子欄位，`StreamMeta` 也沒有 CUE 起訖（`playback_pipeline.rs:161–166`、`models.rs:428–436`）；依既定擴充保存目前軌快照，再搭配準備前寫入的待播身分，即可在背景音源未就緒時判定。

結論：有條件通過