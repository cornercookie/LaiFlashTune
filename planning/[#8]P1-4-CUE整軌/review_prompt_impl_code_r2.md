# P1-4 CUE整軌 實作審查 — Code 階段（第 2 輪，只核對 IC1#1–#7）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔、讀 `%USERPROFILE%\.cargo\registry\src\`；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區（相對 `be94cf4` 的差異，加上未追蹤 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_code_r1.md`；`Review.md`「實作審查 Code 第 1 輪」；Design v26 §4.4.3
- **本輪只判斷 IC1#1–#7（與問答 5 的 gap=0 等待分支）是否關閉，以及這些修正本身有無新的錯誤、死鎖或音訊執行緒阻塞。** 其他已審項目與 Security 不要重審。
- 作者端已執行（請以程式碼核對）：`cargo test --release` 160 passed、`node --test` 6 passed、`tsc --noEmit` 通過。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| IC1#1 相鄰待播晚到競態 | `FadeGate.next_is_adjacent_no_preload`；`PlaybackCore::take_late_adjacent_load()`；`player.rs` 命令迴圈每次 tick 檢查並 `load_at`，失敗時清 `next_identity`＋遞增 epoch；移除 SetNext 單次抽樣 |
| IC1#2 去除靜音破壞來源座標 | `effective_silence_removal(requested, is_cue)`：CUE 分軌一律不裁；四個準備路徑共用 |
| IC1#3 安裝後對新重取樣器排尾補零 | `TrackResampler::has_consumed_input()`；`sync_identity` 在未消費輸入時略過排尾／邊界／舊 RateStage 排空；測試量得零樣本 23016 → 0 |
| IC1#4 音訊執行緒寫檔與析構 | `PlaybackCore.deferred`（`Deferred::{Track, Source, Log}`，log 上限 256）；音訊路徑 `defer_*`；`TrackResampler.pending_logs`；命令迴圈 tick 開頭 `drain_deferred()` |
| IC1#5 前端舊待播復活／await 後覆寫 | 三個手動載入入口清 `nextRequestedRef`；`pollBusyRef` 防重疊；`resendPendingIfNeeded()` await 後核對 pending 才確認 epoch |
| IC1#6 `parse_msf` 溢位 | `checked_mul`／`checked_add` → `InvalidTimeFormat` |
| IC1#7 前端字串斷言 | `nextResend.test.mjs` 以假依賴與可控 Promise 做行為測試 |
| 問答 5 gap=0 等待分支不消費晚到預載 | `next()` 的 WaitingForNext 分支把 `take_next()` 移出 gap 判斷 |

## 請特別核對
1. `take_late_adjacent_load()` 先讀 `playback_state` 再取交接鎖、再看 `has_next()`：三步之間的競態會不會造成重複載入、或與音訊端同時安裝；`next_is_adjacent_no_preload` 是否在所有改寫 `next_identity` 的地方同步（`set_next_identity`、`clear_next_identity`、`commit_current_identity`、`register_next`）
2. 回收佇列：音訊端 `defer_*` 是否都在交接鎖／槽鎖／`track_resampler` 鎖之外呼叫；`defer_log` 的 O(n) 計數是否可接受；Track／Source 無上限是否可能無限累積；命令迴圈在 `recv_timeout(80ms)` 前排空，命令執行緒 drop FFmpeg 來源會不會卡住命令處理
3. `has_consumed_input()` 判斷是否會在「一般無縫交接（TrackChain 自行接走）」時誤判而漏掉舊軌尾端
4. gap=0 等待分支改動後，`gap>0` 停頓倒數中是否會提前安裝
5. 另一個問題（請判斷是否屬實並評估對本任務 AC2 的影響，不必提修法）：`Shell.tsx` 的 `playSong()` 在載入前先設 `activeRef.current = song.id`，而換歌分支條件含 `s.song_id !== activeRef.current`，`enqueueNext` 只在換歌分支內呼叫——手動點播一首歌之後，是否永遠不會排入下一首？`be94cf4` 是否已是如此？

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 IC1#1–#7 是否關閉，並簡答上面 5 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
