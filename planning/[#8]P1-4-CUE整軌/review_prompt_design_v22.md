# P1-4 CUE整軌 Design v22 — 設計複審第 3 輪（只核對 DV21-1～3）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`git show`、`rg`、讀檔；不要 cargo build/test）。

## 範圍
- 對象：`planning/[#8]P1-4-CUE整軌/Design.md` v22；上一輪結果 `review_result_design_v21.md`；`Review.md`「v21 設計複審 第 2 輪」
- 現況程式以**目前工作區**為準
- **本輪只判斷 DV21-1、DV21-2、DV21-3 是否正確關閉，以及這三處 v22 修改本身有沒有新的矛盾或不可行。** 其他項目（S2、C2、C4、C5 已於上一輪關閉）與 Security 不要重審。

## v21 → v22 修正摘要
| 原項目 | 修正位置 | 核心修正 |
|---|---|---|
| DV21-1 gap=0 一般自動交接後 `current_identity` 未更新，對外發布舊歌 | §4.4.1 第 3 點「所有換軌路徑統一提交目前身分」 | 新增 `commit_current_identity(item)`（交接鎖內寫入，清已消費的 `next_identity`、`gap_decided_for`）；load／prepare、`install_next_track()`、`sync_identity()`、延續交接四條路徑都呼叫，與 `set_now_identity` 同一次處理完成；一般歌曲 `is_cue=false` 也提交 |
| DV21-2 換歌輪重複送 `player_set_next` | §4.4.1 第 5 點「避免同一輪重送」 | `enqueueNext` 送出成功後把 `nextClearEpochRef` 設為本輪快照的 `next_clear_epoch`；重送檢查放在 `enqueueNext` 之後；同曲 seek 不經 `enqueueNext` 仍會重送 |
| DV21-3 串流安裝測試列與範圍矛盾 | §11 | 改為同檔相鄰延續交接測試；補「一般無縫交接後目前身分」測試列 |

## 請特別核對
1. `sync_identity()` 目前在哪些鎖之內／之外執行（`playback_pipeline.rs` 約 990–1123 行），在其中取 `fade_gate` 寫 `current_identity` 是否會與既有取鎖順序衝突（例如 `next()` 持 `fade_gate` 時呼叫到會再取 `track_chain` 的路徑）？
2. `commit_current_identity` 清掉 `next_identity`：在 gap=0 一般交接時，前端緊接著會依新 `play_seq` 送新的待播——有沒有「交接當下的舊 `next_identity` 其實就是剛接上的這一軌、清掉是正確的」以外的情況會誤清？
3. `Shell.tsx` 的 `enqueueNext` 在送出前若 `return`（找不到下一首等），epoch 不確認——這時同輪重送會不會送出不該送的待播？

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 DV21-1、DV21-2、DV21-3 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
