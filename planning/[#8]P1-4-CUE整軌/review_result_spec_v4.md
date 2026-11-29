**Spec 結論：需修正。SC6、SC7 均已有部分修正，但仍不能關閉。**

1. **SC6｜阻塞：交接仍可能丟失有效尾音。**  
   [Design.md:222](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:222) 已補 `req_gen`、世代核對、過期失效、替換／取消規則與 `seq/token` 提交。但第 226–228 行只 flush **RateStage**，接著「清空 `track_out`」並重建 **TrackResampler**，仍未處理後者尚未送入 RateStage 的有效尾端。現有 [playback_pipeline.rs:1510](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:1510) 明確以 `flush_tail()` 處理不足一個區塊的來源資料與重取樣延遲。  
   **失效情境：** CUE 邊界落在重取樣區塊中間，直接重建會丟失最後一段音訊，違反 Planning 第 21、26 行的無縫接續要求。  
   **最小修正：** 明定先停止接受邊界外的來源資料，將 TrackResampler 尾端及 `track_out` 有效資料送經舊 RateStage，再 flush 至 `dsp_out`；完成後才清空與重建。

2. **SC7｜阻塞：動態位置仍有兩個不等價的定義。**  
   [Design.md:236](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:236) 寫「解碼器實際讀取位置」「每次解碼回報」，第 238 行則寫 TrackResampler「已消費的來源幀數」。現有 [audio_decode.rs:438](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/audio_decode.rs:438) 先保存整批解碼結果，再於第 471–477 行逐樣本交付，兩種位置並不相同。  
   **失效情境：** 解碼區塊跨過 `cue_end_ms`，但其有效樣本尚未被 TrackResampler 消費；若採解碼位置判定，會提前截斷。第 241 行允許畫面進度超前，無法消除這個截斷判準矛盾。  
   **最小修正：** 將 `source_position_ms` 唯一定義為「起始絕對位置＋TrackResampler 輸入端實際消費的完整來源幀數／原生取樣率」，刪除或分離解碼預讀位置。靜態邊界、OutputProxy 不累計、重設值與舊算法移除已明列，不再列為缺漏。

本次僅複查 SC6、SC7 及直接相關來源；未修改檔案、未執行播放或建置，未進入 Code／Security 階段。Design 審查前後 SHA-256 相同。