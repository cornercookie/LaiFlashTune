# P1-4 CUE整軌 實作審查 — Spec 階段（第 1 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可以執行唯讀的 `git diff`、`git show`、`rg`、讀檔；不要執行會寫檔的指令，例如 cargo build/test）。

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器。先讀 `AGENTS.md`、`Agents/business-logic.md`、`Agents/database.md`。

## 審查對象
- 實作：工作區相對於 commit `be94cf4` 的差異（`git diff be94cf4 -- src-tauri src`，加上未追蹤的新檔 `src-tauri/src/cue.rs`）。工作區另有其他 session 搬移的舊腳本與 `planning/[#3]…/reviews/`、`scripts/archive/`，**不屬於本任務**，忽略。
- 依據：`planning/[#8]P1-4-CUE整軌/planning.md`（Acceptance Criteria）與 `Design.md` v19（R1–R8、§4、Q1–Q6、§8 AC 對照、§11 測試案例表）。
- 作者端已執行（供參考，請自行以程式碼核對，不要只信）：`cargo test --release` 114 passed、`node --test "src/player/*.test.mjs"` 5 passed。

## 本階段只審 Spec
實作是否完整落實 Planning 與 Design 的需求與完成條件，有沒有缺漏或做了 Design 沒有的行為。重點：
1. R1–R8 逐條：是否都有對應程式與測試（附 `path:line`）
2. Q3（end_ms=0 播到檔尾）、Q4（重掃 id 不變、移除軌 missing=1）、Q5（共用封面）、Q6（相鄰分軌無停頓、其他切歌照停頓）是否落實
3. §11 測試案例表的每一列是否有對應測試；哪些只能靠實機驗收（AC1–AC4 的實際掃描／播放／拖曳／歌單），請列出作者還必須手動驗證的項目
4. Design §12 變更檔案清單與實際差異是否一致（例如 `next_track.rs` 應不修改）
5. 前端 `src/types.ts`、`src/player/Shell.tsx` 是否與後端相對時間契約一致

## 規則
- 每條發現須有證據：Design.md／planning.md 行號 + 程式 `path:line`；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後列「需實機驗收的項目」清單。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
