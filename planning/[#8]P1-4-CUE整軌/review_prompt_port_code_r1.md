# P1-4 CUE 整軌移植 — 實作審查 Code 階段（第 1 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**（可執行 `git diff`、`rg`、讀檔；不要建置或跑測試）。

## 背景
SonicLedger 的 P1-4 CUE 整軌功能原基於 `be94cf4`（v0.2.2）實作並審查通過，但從未合入 main。期間 origin/main 發布了 v0.2.3（`98d75c9`，重寫播放交接）。本次把 CUE 移植到 v0.2.3 架構。

- 設計：`planning/[#8]P1-4-CUE整軌/Design.md`，**以 v27 節為準**（檔尾版本變更摘要）。
- 移植分析：不在 repo 內，不要假設你讀過。
- 審查對象：工作目錄相對 `origin/main` 的差異（`git diff origin/main`）。
- 作者端已執行：`cargo test --release` 263 passed、0 failed、23 ignored；`node --test "src/player/*.test.mjs"` 5 passed。

## 移植契約（v27，重點）
1. **保留 v0.2.3 架構**：`lastManualLoadResult`、後端 token 配號、`playSeq`、`nextRequestResult`／`nextCapacityEpoch`、自然交接單一入口、來源配額與有界回收、camelCase 快照。不得出現 feat 舊機制：`loaded_token`、`reclaim_inflight`、`pending_preload`、`DeferredDrop` 工作者、snake_case 快照欄位。
2. **CUE 專屬行為**：虛擬曲目入庫與整軌隱藏、相對／絕對時間換算、CUE 終點以 `source_position_ms` 判定、同檔相鄰延續解碼（不重開來源、不加停頓、不重建重取樣器）、相鄰 SetNext 不預載但回執結案、晚到相鄰改直接載入、配對清除（自動交接只清相符的待播，load／prepare／seek 無條件清）、同 `(token, song_id)` 去重、CUE 不去除靜音、B3 路徑分離（虛擬識別含 `#曲號` 與實體路徑分開，seek 失敗 log `SEEK_LOAD_ERR`）。
3. **延續交接走 v0.2.3 交接入口**：配發新 `playSeq`、發 `nextRequestResult`、發布快照與播放事件。

## 請審查
- 正確性：CUE 行為是否符合上述契約；與 v0.2.3 交接機制的整合是否破壞原有行為（一般曲目交接、停頓、回執、配額）。
- 測試：新增測試是否真的驗證契約，還是只驗證內部狀態；有沒有該測但沒測的路徑。
- 可維護性：只在明顯會造成後續修改困難時才提。

## 規則與輸出
- 每條發現須有證據：程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
- 表後逐條回答：v0.2.3 的六項機制是否被保留、CUE 七項專屬行為是否到位、延續交接是否走 v0.2.3 入口。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
