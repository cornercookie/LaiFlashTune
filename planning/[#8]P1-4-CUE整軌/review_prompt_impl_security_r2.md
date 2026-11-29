# P1-4 CUE整軌 實作審查 — Security 階段（第 2 輪，只核對 IS-SEC1#1–#5）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區相對 `be94cf4` 的差異（僅限 `src-tauri/src/scanner.rs`、`src-tauri/src/cue.rs`、`src-tauri/src/playback_pipeline.rs`、`src-tauri/src/player.rs` 的安全相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_security_r1.md`
- **本輪只判斷 IS-SEC1#1–#5 是否關閉，以及修正本身有無新的錯誤。** 不重審已確認無問題的面向（播放路徑前綴、FFmpeg 參數注入、LRC、capability/command）。
- 作者端已執行：`cargo test --release` 171 passed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| ISE1#1 驗證前列舉 CUE 目錄 | `resolve_real_physical_path` 簽名改收 `folders` 與注入的 `ReadDirEntriesFn`；任何檔案系統存取前：① 字串檢查拒絕 UNC／裝置命名空間／替代資料流，② `path_within_roots(dir, folders)`，③ 目錄或最近存在祖先通過 `validate_local_path`，才列舉；只對檔名相符者呼叫 `is_file()` |
| ISE1#2 FFmpeg 用原始路徑 | `prepare_track` → `open_validated_file` 持有 handle → `get_final_path_from_handle` → `is_local_fixed_or_removable_path` → `prepare_with_ffmpeg_final(final_path)`；識別欄位仍用 DB 值 |
| ISE1#3 99 軌上限太晚 | 解析遇第 `MAX_TRACKS+1` 個 TRACK 立即 `Err(TooManyTracks)`；`track_errors` 也限 `MAX_TRACKS` 筆 |
| ISE1#4 回收佇列無上限 | `PlaybackCore.reclaim_inflight: Arc<AtomicUsize>`、`MAX_RECLAIM_INFLIGHT=4`；`defer_*` 先加計數；工作者 drop 後減；`set_next_with_reclaim_limit` 滿載時 log、保存 pending_preload、不啟動準備；命令迴圈 tick 條件解除補發；音訊端不阻塞 |
| ISE1#5 目錄列舉錯誤被忽略 | `resolve_real_physical_path` 收注入的 `ReadDirEntriesFn` 回 `Vec<Result<DirEntry>>`；逐筆檢查 `Result`，任一錯誤即回 `Err` 轉 `ScanError` 拒絕該引用 |

## 請特別核對
1. `reject_non_local_declared_path` 是否會誤拒合法 Windows 相對路徑（`.\x.flac`、`..\x.flac`、`x.flac`）；`path_within_roots` 是否在已拒絕 UNC/裝置後才 canonicalize（若會 canonicalize，網路路徑已在第 1 步被擋，安全）
2. `get_final_path_from_handle` 取得的最終路徑可能含 `\\?\` 前綴；`is_local_fixed_or_removable_path` 是否能正確處理；handle 確實保留到 ffprobe／FFmpeg 完成
3. `pending_preload`：SetNext 連續兩次、ClearNext 之間、相鄰軌延續（不經 set_next）是否會殘留、洩漏、誤送；`ClearNext` 是否清掉
4. `ReclaimInflight`：`defer_track`→工作者 drop 先減、送出失敗原地 drop 也減，是否會出現暫態 +1/-1 竞爭導致 usize 下溢（已用 `AcqRel`、先加後送，請核對）；佇列已滿、工作者慢、tick 仍在補發時的邊界

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 IS-SEC1#1–#5 是否關閉，並簡答上面 4 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`

## 保護規則核對
- scanner.rs 約 424–431 行「以解析後真實檔名同時重建虛擬 path 與 file_path」未被改動
- player.rs `ffmpeg_track_paths`、`seek_reload_path`、`restart_from` 的 `SEEK_LOAD_ERR` log 未被改動