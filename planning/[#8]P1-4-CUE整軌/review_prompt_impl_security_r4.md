# P1-4 CUE整軌 實作審查 — Security 階段（第 4 輮，只核對 ISE3#1–#4）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區相對 `be94cf4` 的差異（僅限 `src-tauri/src/scanner.rs`、`src-tauri/src/playback_pipeline.rs`、`src-tauri/src/player.rs`、`src-tauri/src/open_with.rs` 的安全相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_security_r3.md`
- **本輪只判斷 ISE3#1、ISE3#2、ISE3#3、ISE3#4 是否關閉，以及修正本身有無新的錯誤。** 不重審已關閉的 IS-SEC1#3、#5、ISE2#2、ISE2#3。
- 作者端已執行：`cargo test --release` 188 passed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| ISE3#1 重解析點祖先連結可能導向網路；驗證位置晚於既有 `canonicalize` | `open_with.rs` 新增 `validate_final_path_local`：對存在目標或最近存在祖先遞迴往上，每一層以 `FILE_FLAG_OPEN_REPARSE_POINT` 開 handle 取最終路徑查磁碟類型。`validate_resolved_local` 直接呼叫它，**不再呼叫 `path_within_roots`**；界線改用元件比對。 |
| ISE3#2 `SetMode` 取消待播未清 pending、待播身分、不遞增世代 | `player.rs` `SetMode` 先 `invalidate_next_for_new_identity`（遞增 `next_coord_gen`、清 `next_identity`/`next_track`/`pending_preload`）再呼叫協調器 `clear_next()`。`pending_preload_still_matches` 改比對協調器實際 `generation()` 而非引擎快取值。 |
| ISE3#3 滿載時先失效舊請求，再檢容量 | `set_next_with_reclaim_limit` 先 `invalidate_next_for_new_identity` 再檢 `reclaim_is_full`。 |
| ISE3#4 `pending_preload` 取消完整化 | 共同路徑（Load、Seek、Stop、ClearNext、新 SetNext）統一清 pending；Ignored 分支保留；tick 補發前核對身分與協調器實際世代。 |

## 請特別核對
1. `validate_final_path_local`：逐層開 handle（`FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`）是否完整覆蓋所有祖先層級；缺檔回退是否能處理中間層是重解析點的情況；界線檢查用元件比對（不 `canonicalize`）是否足夠。
2. `SetMode` 的 `cancel_next_for_mode_change`：協調器 `clear_next()` 回傳新世代並同步到引擎 `next_coord_gen`，是否能避免容量解除後 tick 復活已取消的 pending。
3. `pending_preload_still_matches` 改讀協調器實際世代：引擎快取 `next_coord_gen` 與協調器實際世代不同步時（例如取消路徑漏改快取），是否能阻擋舊 pending 復活。
4. 長檔背景開流 handle 生命週期（ISE2#2）與 `select_subprocess_path` 失敗即拒絕（ISE3#3）已在第 3 輮確認關閉，本輪不再重審。

## 保護規則核對
- scanner.rs 原 424–430 行重建虛擬 path 與 file_path：目前位於 431–437 行，內容未改動
- player.rs `ffmpeg_track_paths`、`seek_reload_path`、`SEEK_LOAD_ERR` log：目前位於 86–94、124–126、1218 行，內容未改動

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 ISE3#1–#4 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`