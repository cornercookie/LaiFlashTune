# P1-4 CUE整軌 Design v24 — 設計複審第 5 輪（只核對 DV23-1）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `rg`、讀檔；不要 cargo build/test）。

## 範圍
- 對象：`planning/[#8]P1-4-CUE整軌/Design.md` v24；上一輪結果 `review_result_design_v23.md`；`Review.md`「v23 設計複審 第 4 輪」
- 現況程式以**目前工作區**為準（v22–v24 的改動尚未實作）
- **本輪只判斷 DV23-1 是否關閉，以及 v24 這幾處修改本身有沒有新的矛盾、死鎖或不可行。** 其他項目與 Security 不要重審。

## v23 → v24 修正摘要
| 原項目 | 修正位置 | 核心修正 |
|---|---|---|
| DV23-1 重送 B 換新 token、重送的準備結果可能再入槽重播 | §4.4.1 第 3 點「同一待播的重送不得造成重播」；第 5 點「前端重送」；§11「同一待播重送不重播」；版本摘要 v24 | 前端 epoch 重送沿用 `pending.token`；`SetNext` 與 `current_identity` 同 `(token, song_id)` 時整個忽略；`poll_completion` 入槽前持交接鎖核對同身分即丟棄；`commit_current_identity` 配對清除時持交接鎖再取槽鎖丟棄同身分項目；鎖序交接鎖 → 槽鎖 |

## 請特別核對
1. 鎖序：`fade_gate`（交接鎖）→ `NextCoordinator.slot` 是否與現有所有取鎖路徑一致？有沒有任何路徑持槽鎖再取 `fade_gate`，或持 `fade_gate` 時做會阻塞的事（`poll_completion` 目前在命令執行緒 `player.rs` 約 1441 行）？
2. 前端改沿用 token 後，`tokenSongRef`、`requestedTokenRef`、換歌判定（依 `now_token`／`play_seq`）有沒有因為 token 不再遞增而誤判（`src/player/Shell.tsx` 約 600–860 行）？
3. 「SetNext 同身分忽略」會不會擋掉合法情況，例如單曲循環時把目前這首再排一次（前端此時會用新 token 嗎？見 `enqueueNext` 與 `src/player/nextTrack.ts`）？

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後寫 DV23-1 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
