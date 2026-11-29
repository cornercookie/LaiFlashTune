# P1-4 CUE整軌 Design v15 — Spec 設計審查複查請求

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案。**

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器。先讀 `AGENTS.md` 與 `Agents/`（business-logic.md、database.md）。

## 審查範圍（只讀這些）
- `planning/[#8]P1-4-CUE整軌/Design.md`（v15，審查對象）
- `planning/[#8]P1-4-CUE整軌/planning.md`
- `planning/[#8]P1-4-CUE整軌/Review.md`（上一輪 v12 Spec 複查紀錄）
- `AGENTS.md`、`Agents/`
- 核對證據時可讀：`src-tauri/src/db.rs`、`src-tauri/src/commands.rs`、`src-tauri/src/playback_pipeline.rs`、`src-tauri/src/next_track.rs`、`src/player/Shell.tsx`
- 程式基準為 commit `be94cf4`；工作區有未提交的 CUE 實作草稿，**不屬於本次審查對象**，引用現況請以 `git show be94cf4:<path>` 為準

## 本輪只審 Spec 階段
需求、產品原則、完成條件是否對得上 Planning，有沒有缺漏。不審 Code 可行性與 Security。

## v12 → v15 修正摘要（請判斷是否正確關閉，及有無引入新矛盾）
| 原阻擋 | 修正位置 | 核心修正 |
|---|---|---|
| v12-S1 檔尾 `end_ms=0` 與首軌 `start_ms=0` 被誤判為相鄰 | §4.4「曲間停頓優先順序」 | 相鄰三條件：同一實體檔虛擬曲目、目前軌 `end_ms > 0`、下一首 `start_ms == 目前 end_ms`；末軌循環回首軌套原停頓 |
| v12-S2 停頓啟動前取不到有效待播資料 | §4.4「待播身分」「停頓啟動前的相鄰判定」、§10 步驟 5/6、§12 next_track.rs | `set_next` 在交接鎖內先存待播身分、實體路徑、起訖點與 `req_gen` 才啟動背景準備；記憶體交接與串流首次進入 `WaitingForNext` 在啟動 `gap_remaining` 前以此判定；背景未就緒也能判定；重入不重啟停頓 |
| v12-S3 重掃改邊界時歌詞快取連動漏列 | §4.2「重掃邊界變更時的歌詞快取」、§4.5、§10 步驟 2、§12 db.rs | 同交易只把該 song_id 且 `source='file'` 的 `raw_lrc` 改成 `[]`，保留 `offset_ms`，`paste` 不動，失敗回滾 |
| （v14，非阻擋建議）整軌排除集合來源 | §4.3 步驟 4、`physical_files_from_cues(accepted_tracks)` | 只取已接受虛擬曲目的 `file_path` |

v15 只做文字整理（拆開黏句、修正文件狀態），宣稱設計內容不變——請一併確認此宣稱。

## 規則
- 已正確關閉的項目不要重提。若認為 Review.md 中的判定錯誤，必須附證據。
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`（或 planning.md 行號）；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後逐條寫 v12-S1、v12-S2、v12-S3 是否關閉。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
