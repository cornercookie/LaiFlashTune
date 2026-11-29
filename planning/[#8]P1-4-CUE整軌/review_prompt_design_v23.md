# P1-4 CUE整軌 Design v23 — 設計複審第 4 輪（只核對 DV22-1）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `rg`、讀檔；不要 cargo build/test）。

## 範圍
- 對象：`planning/[#8]P1-4-CUE整軌/Design.md` v23；上一輪結果 `review_result_design_v22.md`；`Review.md`「v22 設計複審 第 3 輪」
- 現況程式以**目前工作區**為準（v22／v23 的 `commit_current_identity` 尚未實作）
- **本輪只判斷 DV22-1 是否正確關閉，以及 v23 這處修改本身有沒有新的矛盾或不可行。** DV21-1～3 已關閉，其他項目與 Security 不要重審。

## v22 → v23 修正摘要
| 原項目 | 修正位置 | 核心修正 |
|---|---|---|
| DV22-1 `commit_current_identity` 無條件清 `next_identity`，取出 B 後、提交 B 前寫入的新待播 C 可能被誤清 | §4.4.1 第 3 點「所有換軌路徑統一提交目前身分」下的「待播身分的清除規則」；§11 新測試列「交接途中排入的新待播不被誤清」；版本摘要 v23 | 自動交接（`install_next_track`、`sync_identity`、延續交接）只在 `next_identity` 的 `(token, song_id)` 與已消費項目相同時，才清 `next_identity` 與 `gap_decided_for`；不同則兩者保留，舊判定鍵與新配對不符而自然重新判定。比對與清除在提交 `current_identity` 的同一次交接鎖內。load／prepare／seek 維持無條件清除並遞增 epoch |

## 請特別核對
1. `(token, song_id)` 是否足以辨識「已消費項目」？token 來源見 `src/player/Shell.tsx`（`resumeToken`、`requestedTokenRef`、重送沿用同 token）與 `player.rs` 的 `SetNext`。有沒有不同待播共用同一組 `(token, song_id)`，或同一待播換了 token 的情況，導致誤清或漏清？
2. 保留舊 `gap_decided_for`（鍵為 (舊目前軌, C)）而不清，與 `decide_cue_gap`／`apply_gap_decision`（`playback_pipeline.rs` 約 640–700 行）的「換待播才重新判定、不相鄰沿用已在進行的停頓」語義配合時，會不會在提交 B 後錯誤沿用或跳過停頓？
3. 漏清的後果：若配對失敗而保留了其實已被消費的待播，後續會不會把同一首再接一次（重播）？比對 `install_next_track`、`take_next()` 與協調器槽的狀態說明。

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後寫 DV22-1 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
