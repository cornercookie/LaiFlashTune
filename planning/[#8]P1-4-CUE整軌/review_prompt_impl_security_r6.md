# P1-4 CUE整軌 實作審查 — Security 階段（第 6 輮，只核對 ISE5#1–#2）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區相對 `be94cf4` 的差異（僅限 `src-tauri/src/open_with.rs`、`src-tauri/src/scanner.rs` 的安全相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_security_r5.md`
- **本輪只判斷 ISE5#1、ISE5#2 是否關閉，以及修正本身有無新的錯誤。** 不重審已關閉的 ISE4#1、#2、ISE3#2、#3、#4、ISE2#2、ISE2#3、IS-SEC1#3、#5。
- 作者端已執行：`cargo test --release` 199 passed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| ISE5#1 重解析目標的祖先未逐層驗證 | `open_with.rs` 新增 `validate_local_components`：從磁碟根逐層向下驗證每一層（不跟隨 handle 取最終路徑查磁碟類型）。`validate_final_path_local` 與 `validate_reparse_target` 都委派給它。`validate_reparse_target` 讀到目標後，交由 `validate_local_components(&absolute, depth+1)` **逐層驗證目標祖先**（含目標自己遇到的重解析點），完成前不對整條目標做 `read_link`/`metadata`。深度上限 8 共用。 |
| ISE5#2 無法驗證仍回傳成功 | `validate_final_path_local`：`symlink_metadata` 錯誤時，**只有 `ErrorKind::NotFound`** 視為缺檔尾端；權限不足等其餘錯誤回傳 `Err` 拒絕。`validate_reparse_target`：`read_link` 失敗時，以 `reparse_point_flag`（`symlink_metadata` 的 `FILE_ATTRIBUTE_REPARSE_POINT`）確認是重解析點才 `Err` 拒絕；普通檔案視為鏈結結束。新增 `is_missing_symlink_metadata_error`、`reparse_point_flag`。 |

## 請特別核對
1. `validate_local_components`：從磁碟根逐層向下驗證，是否完整覆蓋原路徑及重解析目標的所有祖先；`Component` 迭代是否正確處理 `\\?\` 前綴與根目錄。
2. `ErrorKind::NotFound` 判定：Windows 上 `symlink_metadata` 對不存在路徑回傳 `NotFound` 是否可靠；權限不足是否會被正確拒絕而非誤判為缺檔。
3. `reparse_point_flag`：以 `FILE_ATTRIBUTE_REPARSE_POINT` 區分重解析點與普通檔案，是否可靠；讀不到屬性時回傳 `Err` 是否合理。
4. 共用深度限制 8：重解析鏈結環狀或過深時是否會被正確拒絕。

## 保護規則核對
- scanner.rs 原 424–430 行重建虛擬 path 與 file_path：目前位於 431–437 行，內容未改動
- player.rs `ffmpeg_track_paths`、`seek_reload_path`、`SEEK_LOAD_ERR` log：目前位於 86–94、124–126、1218 行，內容未改動

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 ISE5#1、ISE5#2 是否關閉，並簡答上面 4 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`