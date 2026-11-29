# P1-4 CUE整軌 實作審查 — Security 階段（第 3 輪，只核對 ISE2#1–#3）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區相對 `be94cf4` 的差異（僅限 `src-tauri/src/scanner.rs`、`src-tauri/src/playback_pipeline.rs`、`src-tauri/src/player.rs`、`src-tauri/src/open_with.rs` 的安全相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_security_r2.md`
- **本輪只判斷 ISE2#1、ISE2#2、ISE2#3 是否關閉，以及修正本身有無新的錯誤。** 不重審已關閉的 IS-SEC1#3、#5。
- 作者端已執行：`cargo test --release` 179 passed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| ISE2#1 重解析點指向網路 | `resolve_cue_tracks`：解析出 `resolved_path` 後、重建識別與 `validate_physical_file` 前，呼叫 `validate_resolved_local(resolved_path, folders)`；內部以 `validate_local_path` 對實際存在的目標取 handle、取最終路徑、查磁碟類型，重解析點導向網路即拒絕。缺檔退回最近存在祖先，保留 missing=1。 |
| ISE2#2 長檔背景開流不持有 handle | `playback_pipeline.rs` `PreparedTrack` 新增 `file_handle: Option<Arc<std::fs::File>>`；`prepare_track` 與 ffmpeg 分支都先持有 handle、取最終路徑、本機性檢查、再以 handle 開 ffprobe；symphonia 失敗轉 ffmpeg 也沿用同一 handle。`player.rs` 新增 `OwnedHandleStream` 讓 handle 涵蓋串流 iterator 全程；長檔背景預載 `prepare_ffmpeg_track` 改為開檔、取最終路徑、本機性檢查、傳入 `prepare_with_ffmpeg_final(final_path)`，並以 handle 建構 `FfmpegStream`（`audio_decode.rs` 構造簽名未改，handle 生命週期在外層維持）。 |
| ISE2#3 `pending_preload` 取消不完整 | `player.rs`：`invalidate_next_for_new_identity` 先使舊請求與槽失效（遞增 `next_coord_gen`、清 `next_identity`/`next_track`/`pending_preload`），**再**檢查回收容量。`cancel_pending_preload` 為取消待播的共同路徑（Load、Seek、Stop、ClearNext、新 SetNext 皆呼叫）。Ignored 分支保留既有 `pending_preload`。tick 補發前 `pending_preload_still_matches` 再核對身分與世代。 |

## 請特別核對
1. `validate_resolved_local`：缺檔時退回祖先目錄驗證，是否會把「上層目錄被重解析點導向網路」的情況漏掉；`validate_local_path` 對 handle 取最終路徑再查類型，是否能處理 `\\?\` 前綴且不需列舉目錄。
2. 長檔背景預載：`OwnedHandleStream` 確實保有 handle 到迭代器結束；`FfmpegStream` 用從 handle 取得的最終路徑，子程序啟動後 handle 是否仍存活（需確認 `PreparedTrack.file_handle` 被音訊執行緒移動並保留到 `FfmpegStream` 構造完成）。
3. `pending_preload`：連續 SetNext、ClearNext、Ignored 分支、tick 補發、相鄰軌延續（不經 set_next）是否還有殘留、洩漏、誤送；`coord_gen` 遞增是否在清槽之前（先失效、再檢容量）。

## 保護規則核對
- scanner.rs 原 424–430 行重建虛擬 path 與 file_path：目前位於 431–437 行，內容未改動
- player.rs `ffmpeg_track_paths`、`seek_reload_path`、`SEEK_LOAD_ERR` log：目前位於 86–94、124–126、1204 行，內容未改動

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 ISE2#1–#3 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`