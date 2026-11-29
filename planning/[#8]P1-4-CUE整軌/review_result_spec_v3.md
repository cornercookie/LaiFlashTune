**Spec 結論：需修正。5 項均已有局部修正，但尚不能在整份設計契約層級關閉。** SC2、SC3 主要剩下新舊文字衝突；SC5、SC6、SC7 仍影響載入、交接或進度的核心行為。

1. **SC2｜阻塞：詳細設計已修正，驗收與實作清單仍指定反向條件。**  
   [Design.md:149](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:149) 的 `path NOT IN (...)` 能排除被引用的實體列、保留虛擬列；第 151 行也明定 `get_song(id)` 不過濾。但 [第 385 行](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:385)與第 405 行仍要求 `WHERE cue_path IS NULL`，照此實作會隱藏分軌、留下整軌，違反 Planning 第 18、25 行。  
   **最小修正：** 將這兩處統一為第 149 行的條件；保留單筆查詢例外。

2. **SC3｜阻塞：寫入契約已補齊，但仍有「不覆蓋 missing」的相反指示。**  
   [Design.md:145](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:145) 與第 169–174 行已涵蓋 INSERT、UPDATE、重掃寫入 0／1，以及移除軌標為 1。但 [第 29 行](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:29)及第 405 行仍要求 upsert「不覆蓋 missing」。若採保留舊值的解讀，缺檔恢復後仍可能維持 1。  
   **最小修正：** 統一寫成「掃描決定 missing，upsert 在同一交易將該值寫入 INSERT／UPDATE」，刪除現行設計中的保留舊值指示。

3. **SC5｜阻塞：相對時間契約與載入範例仍矛盾。**  
   [Design.md:203](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:203) 已規定呼叫端傳相對時間、解碼器才加起點；但第 31、46 行與 [測試第 388 行](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:388)仍指定 `load_at(start_ms)`。例如分軌起點為 60 秒，依這些範例傳入後再加起點，就會從 120 秒開始，無法滿足初始位置為 0。  
   **最小修正：** 初次載入範例及流程圖統一傳相對時間 `0`；恢復與 seek 傳相對位置，只有解碼入口換算為絕對位置。

4. **SC6｜阻塞：已補世代核對與交接順序，但清緩衝會丟尾音，失效及身分契約仍不完整。**  
   [Design.md:222](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:222) 已捕捉 `req_gen`、核對 `meta.gen`，但第 226 行先「清空 `dsp_out`、`track_out`」，再 flush RateStage；已進入這兩個佇列的有效尾音無法由 flush 補回。現有 [管線第 660 行](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:660)確實會保留並依序輸出這些資料。第 229 行的身分提交也未包含原阻塞要求的 `seq/token`。  
   此外，僅捕捉當前 `stream_gen`，尚未定義重新 `set_next`／取消時如何使已開流的舊請求失效；同一目前曲目下的新舊請求可能持有相同值。  
   **最小修正：** 截止舊來源後保留並排出有效緩衝，補齊 TrackResampler 尾端處理、`seq/token` 與位置基準的提交時點，以及替換／取消請求的世代失效規則。

5. **SC7｜阻塞：拆出靜態邊界，仍未區分來源消費位置與輸出位置。**  
   [Design.md:234](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:234) 已定義靜態結束邊界、輸入端累計與重設值；但 `source_position_ms` 同時被定義為「解碼器實際讀取位置」及 TrackResampler「已消費來源幀數」，並直接用於畫面進度。這兩者與目前輸出位置仍不等價：現有 [OutputProxy:1854](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:1854)會先拉取整批資料，轉換後才逐樣本輸出。來源已到分軌末端時，尾音可能仍在管線中，進度與歌曲身分便可能提前切換。另 [第 343 行](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:343)仍保留明令刪除的 `played_out_frames` 判定。  
   **最小修正：** 明定來源截斷使用哪個消費游標，畫面進度如何對應尚未排出的重取樣、RateStage 與輸出緩衝；分別定義載入／seek／交接重設時點，刪除第 343 行舊算法。

本次僅複查指定 5 項及直接相關來源，未修改檔案、未執行播放或建置測試，未進入 Code／Security 階段。Design 審查前後 SHA-256 相同。