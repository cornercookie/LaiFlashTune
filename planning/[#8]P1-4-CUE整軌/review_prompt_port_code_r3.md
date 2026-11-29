# P1-4 CUE 整軌移植 — 實作審查 Code 階段（第 3 輪，只核對第 2 輪殘留的 2 項）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**（可 `git diff`、`rg`、讀檔；不要建置或跑測試）。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_code_r2.md`。#1、#2、#3 已關閉。本輪只判斷 #4、#5 是否關閉，以及修正本身有無新錯誤。
- 對象：工作目錄相對 `origin/main` 的差異。
- 作者端已執行：`cargo test --release` 270 passed、0 failed；`cargo build --release`（非測試組態）通過。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| #4 正式組態無法編譯 | `playback_pipeline.rs` 延續交接呼叫 `run_handoff_guard_probe()` 的位置已加 `#[cfg(test)]`，與方法定義一致 |
| #5 `FallbackRejected` 吞掉明確拒絕 | `precheck_tag_budget` 改回傳 `TagBudget::{Over, Unreadable}` 列舉。`Over`（標籤超標）映射 `LoftyMetaError::HardRejected`：保留錯誤、排除該實體檔的所有虛擬曲目、實體檔加入排除集合。`Unreadable`（讀取失敗）映射 `SoftFailure`：走 ffprobe 後備，失敗以空中繼資料繼續。嵌入封面與原生 bounded reader 的 `Rejected` 同樣走 `HardRejected`。不再用字串比對理由 |

## 請特別核對
1. #4：非測試組態是否還有呼叫只在 `#[cfg(test)]` 下存在的方法。
2. #5：`Over` 與 `Unreadable` 的分類是否與一般掃描的拒絕界線一致（一般掃描對兩者都拒絕，CUE 只對 `Over` 拒絕、`Unreadable` 後備——這是刻意的，因為 CUE 的假檔與截斷檔應可後備；請判斷這個差異是否合理，不合理就列為發現）。

## 規則與輸出
- 每條發現須有證據：`path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
- 表後逐條寫 #4、#5 是否關閉，並簡答上面 2 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
