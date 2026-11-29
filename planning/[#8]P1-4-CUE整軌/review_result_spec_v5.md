**Spec 結論：需修正。SC6 可關閉；SC7 尚未關閉。**

1. **SC6｜已修正。**  
   [Design.md:226](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:226)–232 已明定：停止接受新來源資料 → 舊 `TrackResampler.flush_tail()` → `track_out` 送舊 `RateStage`（`flush=false`）→ 空輸入 `flush=true` 排至 `dsp_out` → 清空與重建。就本次指定的排尾順序契約，可關閉。

2. **SC7｜阻塞：其他現行段落仍保留不等價定義。**  
   [Design.md:240](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:240)–244 已正確限定為 TrackResampler 輸入端已消費的完整來源幀數，排除解碼預讀，且 OutputProxy 不參與計算。但：
   - [Design.md:216](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:216) 仍定義為「解碼器實際讀取到的實體檔毫秒位置」，下一行直接用於結束判定。
   - [Design.md:349](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:349) 仍要求以「`source_position_ms`（解碼器位置）」比對邊界。

   **失效情境：** 解碼預讀已跨過分軌終點，但有效樣本尚未被 TrackResampler 消費；若依上述舊定義實作，可能提前截斷，違反 [planning.md:21](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/planning.md:21) 的播放邊界與無縫接續要求。現有 [audio_decode.rs:440](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/audio_decode.rs:440) 先保存解碼區塊，再於第 471–477 行逐樣本交付，支持兩種位置並不等價。

   **最小修正：** 將第 216、349 行同步改為第 240 行的來源幀消費定義，移除「目前輸出對應」「解碼器位置」的舊稱。

本次僅複查 SC6、SC7 與直接相關內容；未修改檔案、未執行播放或建置，未進入 Code／Security 階段。Design 審查前後 SHA-256 相同。