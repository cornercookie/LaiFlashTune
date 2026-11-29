本輪僅審 v12–v17 的 T1–T5，程式證據均取自 `be94cf4`；未讀取工作區 CUE 程式草稿，未修改檔案或執行測試。下稱 D 為 `planning/[#8]P1-4-CUE整軌/Design.md`。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 重要 | D:330 | LRC 界線檢查與開檔分離，仍有檢查與使用間競態（TOCTOU）。**推測情境**：可修改音樂目錄的程序在檢查後替換 `.lrc` 或父目錄重解析點，使實際讀取目標越界；單靠靜態惡意 CUE 尚不足以證明可利用。 | 基準 `src-tauri/src/commands.rs:1017–1023` 以路徑直接 `fs::read`；`src-tauri/src/open_with.rs:171–197` 的驗證 handle 會關閉，`:226–256` 的 `open_validated_file` 也先驗證、再開檔，不能單靠呼叫它消除此空窗。 | 推導出**實際 `.lrc` 路徑**後先做本機路徑檢查；開檔後用該 handle 的最終路徑核對正規化掃描根目錄及本機磁碟，通過後只讀同一 handle，不再依路徑重開。可沿用 `open_with.rs:267–289` 的最終路徑工具；失敗維持 `Ok(None)`、不快取。[Windows API 說明](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getfinalpathnamebyhandlew) |
| 2 | 重要 | D:108、330 | CUE 解析限制不涵蓋 LRC；新增歌詞流程沿用無上限讀取及解析，惡意同名 LRC 可耗盡記憶體並長時間占用 DB 鎖。 | 基準 `src-tauri/src/commands.rs:400–422` 持 DB 鎖讀取、解析及快取；`:1021` 全檔讀入，`:1043–1044` 為每個時間標記複製歌詞文字，輸出還可能放大。 | 對已驗證 handle 使用 `take(MAX_LRC_BYTES + 1)` 有界讀取，超限拒絕；另外限制解析後行數及累計文字量，避免多時間標記放大。明定上限常數，超限不寫快取。[Rust 有界讀取](https://doc.rust-lang.org/std/io/trait.Read.html#method.take) |
| 3 | 次要 | D:182–185 | 全部轉小寫會合併不同檔案：在啟用大小寫敏感的目錄，CUE 只引用 `Album.flac`，首次掃描仍可能略過未引用的 `album.flac`。屬功能／曲庫完整性問題，未見越界讀檔。 | 基準 `src-tauri/src/scanner.rs:228–230、255–258` 保留原路徑；D:184 新增有損鍵轉換。Windows 支援每目錄大小寫敏感。[Microsoft 說明](https://learn.microsoft.com/en-us/windows/wsl/case-sensitivity) | 小寫鍵只作候選比對；排除前再核對檔案身分，例如同一磁碟及檔案 ID。無法確認為同一檔案時，保留一般音檔。 |

1. **T1：** 基準以 `file_stem()` 取音檔主檔名，再用 `with_file_name("{stem}.lrc")` 替換同目錄檔名（`src-tauri/src/commands.rs:1018–1021`）；依 D:180、330 的契約，`..`、越界絕對路徑及重解析點目標應遭拒，UNC／裝置路徑也須沿用本機驗證（`src-tauri/src/open_with.rs:103–159`）。但檢查應涵蓋衍生後的 LRC 本身，並採第 1 項的同 handle 驗證與讀取；基準沒有 LRC 大小上限。

2. **T2：** 新增 SQL 的變動值只有 `song_id=?1`，其餘為固定字面值，與基準參數化 upsert 一致（D:332；`src-tauri/src/db.rs:271–343`）。按 D:161–163 放入 `scanner.rs:301–306` 的同一交易並傳播錯誤，正常回滾後不會留下「新邊界／舊快取」半套狀態；但基準 `scanner.rs:234–240` 的交易外 missing 更新仍會保留，不能宣稱整次掃描全部回滾。[rusqlite 0.33 回滾語義](https://raw.githubusercontent.com/rusqlite/rusqlite/v0.33.0/src/transaction.rs)

3. **T3：** 會，條件及影響如第 3 項；這是功能問題。D:184 明確禁止此鍵取代 missing 的安全界線檢查，因此它本身沒有放寬 SEC1。

4. **T4：** 字串相等比較最壞為線性成本，不自行進行 I/O；交接鎖仍可能競爭，D:108 雖要求 CUE 欄位上限，卻不足以單獨證明「接上父目錄後的完整 `file_path`」具有明確上限，宜在鎖外建立並限制完整身分資料。D:270–272 的互不巢狀持鎖規則足以避免新增的交接鎖／槽鎖倒置，且基準在取槽前先釋放交接鎖（`src-tauri/src/playback_pipeline.rs:579–580、597–598、2215–2217`）；尚不能據設計文字保證整條管線無死結。

5. **T5：** 是，基準安裝分支仍從協調器取出 `PreparedTrack`（`src-tauri/src/playback_pipeline.rs:598–599、2215–2217`），準備入口使用 `open_validated_file`（`:2260–2268`）；D:203、267–281 又要求 DB 路徑重新驗證及世代核對。`next_identity.file_path` 在 D:284–288 僅供相鄰判斷，沒有被授權作為開檔來源；略過停頓不會自行繞過 SEC2。

**SEC1–SEC3：** SEC1 的既有掃描契約維持，但新增 LRC 路徑需補第 1 項才能充分保證實際讀取不越界；SEC2 的 DB 唯一路徑來源及重新驗證契約維持；SEC3 的批次／DB 來源衝突拒絕規則維持（D:102–105）。上述為設計判定，尚未驗證實作；有條件通過的條件為補齊第 1、2 項。

結論：有條件通過