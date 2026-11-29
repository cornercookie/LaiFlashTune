**Spec 結論：需修正。七項原阻塞中，SC1、SC4 可在設計契約層級關閉；SC2、SC3、SC5、SC6、SC7 尚未關閉。**

| 原編號 | 複查結果 |
|---|---|
| SC1 | 已補 `file_path` 的遷移、模型、讀寫、掃描賦值與播放傳遞。 |
| SC2 | 排除條件反向，會隱藏虛擬曲目。 |
| SC3 | 已補獨立建立缺檔分軌，但 missing 的入庫及恢復流程仍不完整。 |
| SC4 | 已明定以解析結果更新、新增及標記移除軌；實體路徑與 TRACK 編號不變時保留 id。 |
| SC5 | 相對時間規則已補，但 `load_at` 呼叫與驗收仍使用絕對起點。 |
| SC6 | 已補背景開流步驟，尚缺完整世代、緩衝及身分交接契約。 |
| SC7 | 來源位置仍有互相衝突的定義。 |

以下五項均為**阻塞**：

1. **SC2｜查詢條件排除了應顯示的分軌。**  
   [Design.md:145](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:145) 指定 `WHERE cue_path IS NULL`，但第 156 行明定虛擬曲目填入 `cue_path`，因此所有分軌都會被排除；既有實體列預設為 NULL，反而留下。另第 28 行將 `get_song` 納入過濾，與第 145 行「仍可查單筆」矛盾。這違反 Planning 第 18、25 行。  
   **最小修正：** 以「實體列的 path 是否被虛擬列 file_path 引用」判斷隱藏，保留虛擬列；統一明定 `get_song(id)` 不套曲庫隱藏條件。

2. **SC3｜「保留 missing」尚未形成完整寫入契約。**  
   [Design.md:142](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:142) 只規定 UPDATE 不更新 missing；第 161、165 行說由掃描決定，卻未交代新列如何寫入及既有列如何恢復為 0。現有 [NewSong](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/models.rs:43) 沒有 missing，且 [INSERT](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:341) 固定寫 0；現有掃描的 missing 更新又發生在 upsert 之前。只照目前明列修改，首次缺檔列仍可能寫成 0，恢復的列則可能一直保留 1。  
   **最小修正：** 明定掃描算出的狀態如何持久化，例如 upsert 取得列後，在同一交易依實體檔存在性寫入 0／1；移除軌維持 1。

3. **SC5｜`load_at` 的輸入時間仍有兩套契約。**  
   [Design.md:196](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:196) 規定 `load_at` 內部加上 `cue_start_ms`，但第 31、46、363 行仍要求 `load_at(start_ms)`。依字面實作會重複加起點，無法同時滿足「從分軌起點播放」及「初始位置為 0」。  
   **最小修正：** 初次載入統一傳相對時間 0，恢復／seek 傳相對位置；只有解碼器收到起點加相對時間。同步更正流程圖與測試列，並將歌詞高亮與點選共用的時間式寫清楚，例如整軌歌詞時間加偏移、減分軌起點。

4. **SC6｜列出開流與安裝，仍不足以定義無縫交接。**  
   [Design.md:205](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:205) 的五步流程沒有明定：gen 在請求時捕捉還是完成時讀取、過期結果如何拒絕、舊來源在哪一層截斷、有效尾端緩衝如何排空，以及何時切換 song_id／seq／token／位置基準。現有 [player.rs:1432](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:1432) 是完成時讀取 gen；[install_stream_source](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:522) 也只是取出待播來源，不會完成身分與管線安裝。  
   **影響：** 舊請求可能被當成新世代接受；直接換來源或清緩衝可能截尾、重播邊界或留下錯誤歌曲身分。  
   **最小修正：** 補明請求世代綁定與失效規則，以及「截斷來源→排出有效尾端→安裝來源及處理狀態→提交歌曲身分」的順序。

5. **SC7｜來源位置仍混用解碼進度與輸出進度。**  
   [Design.md:234](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:234) 一方面定義為「解碼器回報位置」，另一方面要求 OutputProxy 每輸出一幀按原生取樣率更新；第 318 行更仍指定 `played_out_frames`。但 [OutputProxy](C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:1854) 輸出的是裝置格式緩衝，不能按原生取樣率換算；解碼預讀位置也不等於目前輸出所對應的位置。  
   **影響：** 變速、重取樣或預讀時，可能提早截斷分軌或錯報進度。  
   **最小修正：** 分開定義「來源截斷游標」與「目前輸出對應的來源位置」，明定跨重取樣、RateStage、輸出緩衝的對應方式及載入／seek／交接重設值，刪除第 318 行的舊算法。

本次僅複查七項原阻塞及直接相關程式，未修改任何檔案、未執行播放或建置測試，未進入 Code／Security 階段。Design 審查前後 SHA-256 相同。

