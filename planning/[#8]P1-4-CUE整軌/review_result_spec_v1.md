**Spec 結論：需修正。** R1–R8 已涵蓋 Planning 的八項預期行為，AC1–AC6 也都有對照；但以下 7 項阻塞使設計尚不能保證驗收結果。

1. **SC1｜R3：`file_path` 沒有進入資料模型。**  
   [Design.md:152](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:152) 要求 `file_path = physical_path`，但 §4.2 的遷移與模型只新增 `cue_path/start_ms/end_ms`；現有 [models.rs:8](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/models.rs:8) 也沒有 `file_path`。這不符合 Planning「另存 file_path」的要求。最小修正：補齊實體路徑的儲存、舊資料處理、讀寫與播放使用契約；僅修正副檔名不足以讓虛擬路徑開檔。

2. **SC2｜R4／AC1：略過實體檔入庫，無法隱藏已存在的整軌。**  
   [Design.md:150](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:150) 只寫「略過實體檔」。若使用者先掃描 FLAC，之後才加入 CUE，原本整軌列仍存在；[db.rs:430](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:430) 的曲庫查詢也沒有排除它。結果可能顯示 N 首分軌加一首整軌。最小修正：明定既有整軌列的保留及曲庫排除方式，不能只處理首次入庫。

3. **SC3｜R5：缺檔虛擬曲目的建立與 `missing` 寫入流程不完整。**  
   [Design.md:149](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:149) 在「走訪音檔時」建立分軌，卻又要求不存在的實體檔建立分軌；文件沒有交代獨立建立缺檔分軌的步驟。另現有 [db.rs:298](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:298) 的 upsert 固定寫 `missing=0`，INSERT 亦同。最小修正：由解析成功的 CUE 建立分軌集合，明定缺檔列如何寫入，避免被 upsert 清回可播放狀態。

4. **SC4｜R6／AC4：重新解析 CUE，不等於更新既有分軌。**  
   [Design.md:289](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:289) 仍保留「檢查 CUE mtime；或強制重解析」兩種做法。現有 [db.rs:405](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:405) 在音檔 mtime、size 相同時跳過更新。因此只重解析、仍沿用該更新條件，修改 TITLE／INDEX 後資料仍可能不變。最小修正：選定更新策略，明定解析結果如何進入 upsert，以及新增／移除曲號的差異處理。AC4 也應核對標題與邊界確實更新，不能只檢查 id 沒變。

5. **SC5｜R8／AC3：只定義時間相減，缺少 seek 的反向換算。**  
   [Design.md:191](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:191) 定義顯示位置扣除 `start_ms`，但未定義拖曳、歌詞點選與 `player_prepare` 的輸入時間基準。現有 [player.rs:829](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:829) 直接將 seek 值交給 `load_at`。例如分軌起於 300 秒，拖到分軌第 10 秒應解碼實體檔第 310 秒。最小修正：統一規定輸入為曲內相對時間、解碼前加起點，並交代範圍限制及歌詞偏移的套用順序。

6. **SC6｜R7／AC2：串流分軌沒有完整的預載與交接契約。**  
   [Design.md:186](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:186) 將交接概括成 `TrackChain::take()`，但現有 [playback_pipeline.rs:1374](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:1374) 明確區分：只有記憶體軌進入 TrackChain。串流背景開流另走 [player.rs:1341](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:1341)，目前也沒有使用下一分軌起點。最小修正：補齊 CUE 邊界經過預載請求、背景開流、串流安裝與身分交接的流程，明定舊來源截斷及緩衝處理；僅新增兩個欄位不足以證明無縫。

7. **SC7｜R7–R8／AC2–AC3：輸出樣本計數不能直接代表實體檔時間。**  
   [Design.md:288](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:288) 要以 `played_out_frames` 統一判定 `cue_end_ms`，但該計數在 [playback_pipeline.rs:558](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:558) 累計 DSP 輸出樣本，前面包含速度／節奏處理。直接換算會在變速時偏離來源時間；載入、seek、交接後也必須納入正確起點。最小修正：明確區分來源位置、曲內位置與輸出時間，讓記憶體及串流都依同一來源邊界結束。

`實體檔#TRACK編號` 配合現有 UPDATE-first upsert，**在實體路徑及 TRACK 編號不變時**可以保留 id。這不代表重新編號後仍能追蹤同一段音樂；Design 應說清楚 id 穩定的適用範圍。

本次為唯讀 Spec 審查，未修改檔案、未執行播放或建置測試，未進行 Code／Security 階段。審查前後 Design 的 SHA-256 相同。