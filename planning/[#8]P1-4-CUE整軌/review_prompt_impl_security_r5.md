# P1-4 CUE整軌 實作審查 — Security 階段（第 5 輮，只核對 ISE4#1–#2）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區相對 `be94cf4` 的差異（僅限 `src-tauri/src/scanner.rs`、`src-tauri/src/open_with.rs` 的安全相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_security_r4.md`
- **本輪只判斷 ISE4#1、ISE4#2 是否關閉，以及修正本身有無新的錯誤。** 不重審已關閉的 ISE3#2、#3、#4、ISE2#2、ISE2#3、IS-SEC1#3、#5。
- 作者端已執行：`cargo test --release` 193 passed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| ISE4#1 `resolve_real_physical_path` 仍先 `exists/canonicalize` 才驗證 | `scanner.rs` 新增 `validate_declared_path_safety`：在任何 `read_dir`/`canonicalize`/`exists` 之前，對宣告路徑做 ① 字串檢查（UNC/裝置/ADS），② 元件前綴界線比對（不 `canonicalize`），③ **逐層以不跟隨 handle 取最終路徑並查磁碟類型**（含重解析點目標）。通過後才呼叫既有 `path_within_roots(..., true)` 做界線複核與 `read_dir`。 |
| ISE4#2 `validate_final_path_local` 只檢查連結本身，不驗證目標 | `open_with.rs` `validate_final_path_local` 改為：不再呼叫 `exists()`；每層直接以 `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` 開 handle → `GetFinalPathNameByHandleW` 取**最終路徑** → 以最終路徑的磁碟根目錄查 `GetDriveTypeW`。重解析點另讀目標（`std::fs::read_link`，不跟隨、不連網）驗證目標本身。任一層非本機固定/可移除即拒絕。`validate_local_path` 同步改用此邏輯。 |

## 請特別核對
1. `validate_declared_path_safety`：字串檢查、元件界線、重解析目標驗證是否完整覆蓋宣告路徑及其祖先；是否在 `read_dir` 之前完成；`raw_path_within_roots` 是否正確處理 `..`（保留為一般元件，由後續複核攔截）。
2. `validate_final_path_local`：每層以 `GetFinalPathNameByHandleW(VOLUME_NAME_DOS)` 取最終路徑並查磁碟類型，是否能處理 `\\?\C:\...` 形式；重解析點讀取目標（`read_link`）是否完整覆蓋；開不了 handle 時的停止條件是否合理（只有確認不存在的尾端才停止，已存在卻無法驗證的層一律拒絕）。
3. `local_drive_root` 對 `\\?\C:\...` 正規化後查 `GetDriveTypeW` 是否正確；`reject_remote_path_prefix` 是否仍需保留（已確認 `GetFinalPathNameByHandleW` 合法回傳 `\\?\C:\...` 會被其誤擋，已移除該調用）。

## 保護規則核對
- scanner.rs 原 424–430 行重建虛擬 path 與 file_path：目前位於 431–437 行，內容未改動
- player.rs `ffmpeg_track_paths`、`seek_reload_path`、`SEEK_LOAD_ERR` log：目前位於 86–94、124–126、1218 行，內容未改動

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 ISE4#1、ISE4#2 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`