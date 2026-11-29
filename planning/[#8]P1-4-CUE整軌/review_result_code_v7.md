**Code 設計複查結論：需修正。CC1、CC4 尚未完全關閉；CC3 與 CC5 計數項目已在設計契約層級修正。**

1. **CC1｜阻塞：中繼資料傳遞仍漏掉 `PlayerCommand` 與 SetNext 入口。**  
   [Design.md:174](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:174>) 指定 command 查 DB 後直接塞入 `PrepareRequest`，但現有跨執行緒入口是 [PlayerCommand:455](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/models.rs:455>)；`Load／Prepare／SetNext` 都沒有分軌欄位。實際的 [SetNext 處理:1290](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:1290>) 才呼叫協調器建立準備請求。v7 未明訂這一段的擴充，查 DB 的敘述也只列 Load／Prepare。  
   **影響：** 依修改清單實作，下一分軌仍可能在背景解碼前拿不到實體路徑及起訖位置。  
   **最小修正：** 明列 `commands.rs 查 DB → PlayerCommand::{Load, Prepare, SetNext} 攜帶完整資料 → load_at／PrepareRequest → PreparedTrack`；將 [commands.rs「可能修改」:423](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:423>) 改為確定修改。

2. **CC4｜阻塞：交付時未核對世代，舊結果仍可能覆蓋新結果。**  
   [Design.md:234](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:234>) 只要求在鎖內存入結果，到安裝時才核對 `req_gen`。現有 [deliver_stream_result:527](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:527>) 正是直接覆寫待安裝槽。  
   **失效情境（依契約推導）：** A 開流較慢 → SetNext 改成 B → B 完成並入槽 → A 晚到覆蓋 B → 安裝時丟棄過期 A；此時有效的 B 已遺失，無法正常接續。共同鎖只能避免同時寫入，不能避免這種先後覆寫。  
   **最小修正：** `deliver_stream_result` 在同一鎖內，**先核對 `req_gen == stream_gen`，通過才替換槽位**；過期結果直接丟棄，不動既有有效結果。保留安裝時的第二次核對。

**非阻塞文字殘留：** [Design.md:379](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:379>)、[Design.md:419](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:419>) 仍寫「`TrackResampler::process` 內層邊界檢查」，應同步為 §4.4 已修正的 `next_playing` 拉取前檢查。

本次為唯讀設計複查，未修改檔案；Design 前後 SHA-256 一致。`cue.rs` 尚未建立，解析容錯、SQL 參數／索引對齊及執行期競態仍待實作驗證；未執行測試、播放、建置或完整 Security 審查。環境未找到 `codex` CLI，由本次 Codex 直接審查，未執行指定的巢狀 `codex exec`。