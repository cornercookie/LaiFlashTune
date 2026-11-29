**Code 設計複查結論：需修正，剩餘 3 項阻塞：CC1、CC3、CC4。** CC2、CC6 已在設計契約層級關閉；CC5 的分類查詢已補齊，另有計數一致性的非阻塞項目。

1. **CC1｜阻塞：資料傳遞路徑仍未接完整。**  
   [Design.md:172](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:172>) 同時保留「`load_at` 內查 DB」及「command 查 DB、音訊執行緒不存取 DB」，責任仍矛盾。新增 `PreparedTrack` 欄位也沒有涵蓋前段請求：現有 [PlayerCommand:455](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/models.rs:455>)、[PrepareRequest:2066](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:2066>) 均未攜帶分軌邊界，`PreparedTrack` 則是背景準備後的產物。依目前修改清單，載入與預載仍可能在解碼前拿不到起點。  
   **最小修正：** 統一為 command 查詢，明列 `Load／Prepare／SetNext → PrepareRequest／load_at → PreparedTrack` 的資料傳遞；將 `commands.rs` 改為確定修改，移除 `load_at` 查 DB 的舊敘述。

2. **CC3｜阻塞：提前檢查指定在沒有來源讀取權的位置。**  
   [Design.md:220](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:220>) 指定在 `TrackResampler::process`「讀取下一個完整來源幀之前」檢查，但現有 [process:1585](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:1585>) 只接收已讀出的單一 `f32`。真正拉取來源在 [next_playing:696](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:696>)；且 `process` 回傳 `None` 目前表示累積中，呼叫端會繼續拉取，不能代表分軌結束。  
   **最小修正：** 將邊界檢查放在 `next_playing` 拉取來源之前，或採用有界來源迭代器；明訂到界如何進入排尾及換軌流程，避免繼續讀取或停留在累積迴圈。

3. **CC4｜阻塞：共同鎖仍無法排除被重新標記世代的舊結果。**  
   [Design.md:224](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:224>) 已補共同臨界區，但未指定背景工作必須保留啟動時的世代。現有 [player.rs:1432](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:1432>) 是**開流完成後**才讀取 `core.stream_gen()`。若開流期間發生 `ClearNext／SetNext`，沿用此路徑的舊結果會取得新世代，即使在同一鎖內核對也可能被接受。  
   **最小修正：** 背景開流前擷取請求世代，原值隨結果傳回；交付與安裝均在共同鎖內核對，禁止完成時重新取得世代。

**非阻塞｜CC5 計數餘項：** 設計已補 `songs_by_field／library_facets`，但搜尋 `total` 尚未明列。現有 [db.rs:452](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:452>)、[db.rs:480](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:480>) 分別計算空查詢與關鍵字查詢總數；應與結果清單套用相同排除條件，否則會出現清單已隱藏整軌、總數仍包含整軌的情況。

本次為唯讀設計審查；`cue.rs` 尚未建立，解析容錯、實際 SQL 參數順序與執行期競態尚不能驗證。未執行測試、播放、建置或完整 Security 審查；未修改檔案及 `Review.md`，Design 前後 SHA-256 一致。環境未找到 `codex` CLI，因此未執行專案指定的巢狀 `codex exec`，由本次 Codex 直接審查。