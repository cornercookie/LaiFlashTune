**Security 設計審查：需修正。** 發現 3 項阻塞；以下為設計契約缺漏，尚非已驗證的執行期漏洞。

1. **SEC1｜BLOCKER：`validate_local_path` 不保證路徑位於允許目錄內。**  
   [Design.md:154](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:154>) 將驗證結果解讀成「存在／不存在」，但現有 [open_with.rs:103](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/open_with.rs:103>) 只檢查本機路徑、磁碟類型、部分重解析點與存在性，**沒有掃描根目錄比對**。因此 `FILE "..\其他資料夾\album.flac"` 即使通過驗證，仍可能越界；網路路徑遭拒也不能當成普通缺檔入庫。  
   **最小修正：** 明定允許根目錄及解析後的範圍檢查，區分「合法但缺檔」與「安全驗證失敗」；後者拒絕該引用並記錄錯誤。

2. **SEC2｜BLOCKER：播放時的路徑來源與重新驗證對象未定義。**  
   [Design.md:172](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:172>) 同時描述由 DB 取得 `file_path`，以及拆分傳入的虛擬 `path`。但未規定兩者不一致時如何處理，也未要求驗證最後實際開啟的實體路徑。現有 [player.rs:502](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/player.rs:502>) 驗證的是原始 `path`，不能直接視為新流程已有防護。  
   **最小修正：** CUE 曲目以 `song_id` 查得的 DB 資料為來源，明定不一致輸入的拒絕方式；載入、Prepare、預載及重新開流皆驗證實際開啟的 `file_path`，不可僅驗證含 `#曲號` 的識別字串。

3. **SEC3｜BLOCKER：相同實體檔的多份 CUE 可競爭覆寫同一曲目。**  
   [Design.md:89](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:89>) 用實體路徑作為 `HashMap` key，[Design.md:147](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:147>) 再以「實體路徑＋曲號」產生 UNIQUE key，沒有來源衝突處理。現有 [db.rs:299](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:299>) 只按 `path` 更新。第二份 CUE 指向同檔同曲號時，可能改寫既有標題、邊界與來源；**id 保留仍可能讓歌單指向被替換的內容**。  
   **最小修正：** 在建立 Map／upsert 前偵測重複來源及曲號，拒絕衝突更新並保留既有列，不以覆寫或刪除重建解決。

另有兩項待補強：

- **惡意內容的資源限制未描述。** 設計沒有 CUE 原始大小、解碼後文字、欄位與曲目數的處理預算；新建虛擬曲目的流程也未明定沿用既有標籤限制。應補上有界讀取與超限拒絕方式；具體門檻待決，不自行新增數值。目前沒有證據可宣稱存在遞迴巢狀或編碼炸彈漏洞。
- **解析錯誤隔離已有部分契約。** [Design.md:26](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:26>) 已要求解碼失敗跳過並記錄，但一般語法、讀檔及安全拒絕如何彙整至掃描錯誤仍未交代；「盡量解析可用部分」不能讓未驗證的部分結果進入 upsert。

指定範圍內，**未發現重掃必須刪除重建既有列的設計路徑**：目前 upsert 採 UPDATE 後 INSERT，設計要求移除的軌標記 `missing=1`。這不消除 SEC3 的內容覆寫風險。

`cue.rs` 尚未建立；未執行測試或建置，未修改任何檔案或 `Review.md`。Design 前後 SHA-256 一致。環境未找到 `codex` CLI，本次由 Codex 直接唯讀審查，未執行巢狀 `codex exec`。