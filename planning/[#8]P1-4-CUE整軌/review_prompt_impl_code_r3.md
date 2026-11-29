# P1-4 CUE整軌 實作審查 — Code 階段（第 3 輪，只核對 IC2#1–#4）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區（相對 `be94cf4` 的差異，加上未追蹤 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_code_r2.md`；`Review.md`「實作審查 Code 第 2 輪」；Design v26 §4.4.3 第 8、9 點
- **本輪只判斷 IC2#1–#4 是否關閉，以及這些修正本身有無新的錯誤。** 其他已審項目與 Security 不要重審。
- 作者端已執行（請以程式碼核對）：`cargo test --release` 162 passed、`node --test` 6 passed、`tsc --noEmit` 通過。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| IC2#1 手動點播後不排下一首 | `manualLoadTokenRef`（playSong、open、拖放三處設定；session 還原不設）；`nextResend.ts` `shouldHandleTrackChange()`：自動（song_id 改變）或手動（now_token 等於手動 token）且 play_seq 為新值才進換歌分支；進入時清手動 token |
| IC2#2 enqueueNext await 後寫回過期待播 | `commitEnqueueIfCurrent()` 以 `resumeToken.current` 當載入世代，await 前後不同即不寫回 |
| IC2#3 毫秒換算飽和 | `parse_msf` 改 `checked_mul(1000)→checked_add(37)→checked_div(75)` |
| IC2#4 命令執行緒同步析構 FFmpeg 來源 | `player.rs` 常駐 `spawn_deferred_drop_worker`（無界 mpsc），命令迴圈只送 `Deferred::Track/Source`，log 仍在命令端寫 |

## 請特別核對
1. 手動點播的同曲情境：載入完成前輪詢看到舊 `now_token`、載入失敗、連點兩首、點播的是目前正在播的同一首（相同 song_id）時，`shouldHandleTrackChange` 與 `manualLoadTokenRef` 會不會漏觸發、重複觸發（重複記播放／重複 enqueueNext）
2. 以 `resumeToken.current` 當世代是否涵蓋所有會讓待播失效的事件（session 還原的 `playerPrepare` 是否也改 resumeToken）
3. 回收工作者：程式結束時是否會卡住（join／channel 關閉）、sender 在 `AudioEngine` 重建時是否洩漏執行緒

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 IC2#1–#4 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
