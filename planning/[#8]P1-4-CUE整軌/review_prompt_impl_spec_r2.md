# P1-4 CUE整軌 實作審查 — Spec 階段（第 2 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可以執行唯讀的 `git diff`、`git show`、`rg`、讀檔；不要執行會寫檔的指令，例如 cargo build/test、npm）。

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器。先讀 `AGENTS.md`、`Agents/business-logic.md`、`Agents/database.md`。

## 審查對象
- 實作：工作區相對於 commit `be94cf4` 的差異（`git diff be94cf4 -- src-tauri src`，加上未追蹤的新檔 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）。工作區另有其他 session 搬移的舊腳本與 `planning/[#3]…/reviews/`、`scripts/archive/`，**不屬於本任務**，忽略。
- 依據：`planning/[#8]P1-4-CUE整軌/planning.md`（Acceptance Criteria）與 `Design.md` v25（特別是 v20–v25 新增的 §4.1 資源限制與單軌錯誤、§4.4.1 延續交接與第 3 點身分提交／去重規則、§4.4.2 停頓缺陷、§11 測試案例表、§15 工作區現況）。
- 上一輪：`review_result_impl_spec_r1.md` 與 `Review.md`「實作審查 Spec 第 1 輪」IS1#1–#10。
- 作者端已執行（供參考，請自行以程式碼核對）：`cargo test --release` 143 passed、`node --test "src/player/*.test.mjs"` 6 passed、`npx tsc --noEmit` 通過。

## 本階段只審 Spec
1. IS1#1–#10 是否都已依 Design v20–v25 的做法落實（逐條附 `path:line`），B2／B3 是否仍在
2. Design v22–v25 新增規則是否都有程式與測試：`commit_current_identity` Consumed／Cancel、槽與入槽同身分去重、SetNext 同身分忽略、相鄰不預載、相鄰待播晚到改直接載入、`load_at` 身分 token 與 `now_token` 一致、前端重送沿用 token 與 token 全程遞增、load／prepare／seek 一律遞增 epoch
3. §11 每一列是否有對應測試；列出只能實機驗收的項目
4. Design §12 變更檔案清單與實際差異是否一致（`src/player/nextResend.ts` 為新增檔，看 §12 是否需補列）
5. 有沒有做了 Design 沒寫的行為

## 規則
- 每條發現須有證據：Design.md／planning.md 行號 + 程式 `path:line`；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後逐條寫 IS1#1–#10 是否關閉，再列「需實機驗收的項目」清單。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
