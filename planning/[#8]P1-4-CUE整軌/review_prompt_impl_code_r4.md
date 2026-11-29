# P1-4 CUE整軌 實作審查 — Code 階段（第 4 輪，只核對 IC3#1–#2）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區（`src/player/Shell.tsx`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`、`src/types.ts`、`src-tauri/src/player.rs`、`src-tauri/src/models.rs` 的相關改動）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_code_r3.md`
- **本輪只判斷 IC3#1、IC3#2 是否關閉，以及修正本身有無新的錯誤。** 不要重審其他項目與 Security。
- 作者端已執行：`cargo test --release` 162 passed、`node --test` 6 passed、`tsc --noEmit` 通過。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| IC3#1 換歌分支 await 期間被手動點播搶先 | 換歌分支第一個 await 前取 `gen = resumeToken.current`；`songPlayed`、`getLyrics` 後核對；`enqueueNext(found, s, gen)` 進入時、`playerClearNext` 後、`commitEnqueueIfCurrent({ generation: gen })` 送出前與返回後核對 |
| IC3#2 同曲重新載入失敗被當成成功換歌 | `EngineSnapshot.loaded_token`（SwitchLoad／Load／Prepare／晚到相鄰載入成功時設定）；`shouldHandleTrackChange` 手動條件要求 `loadedToken === manualLoadToken`；快照有錯誤且 `loaded_token` 不符時清手動 token |

## 請特別核對
1. 自動換歌（非手動）是否因 `gen` 核對被誤擋；`resumeToken` 只在手動載入入口改變這個前提是否成立
2. `loaded_token` 在 Load 走淡出換歌（`FadeTarget::SwitchLoad`）時的時序：`Load` 命令分支與 `SwitchLoad` 完成分支是否都正確設定、會不會先設成功再失敗
3. 「快照有錯誤就清手動 token」會不會因為舊的錯誤字串尚未清除，而把一次正在進行、之後會成功的載入的手動 token 提前清掉

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 IC3#1、IC3#2 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
