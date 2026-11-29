# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 1 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**（可 `git diff`、`rg`、讀檔；不要建置或跑測試）。

## 背景
P1-4 CUE 整軌從 `be94cf4`（v0.2.2）移植到 `origin/main`（v0.2.3，`c872a96`）。CUE 原實作的 Security 審查已於 2026-11-29 通過（第 6 輪，見 `planning/[#8]P1-4-CUE整軌/review_result_impl_security_r6.md`），但那是基於舊架構。本次移植後，播放與掃描路徑都接上 v0.2.3 的新機制，需要重審。

- 設計：`planning/[#8]P1-4-CUE整軌/Design.md` v27。
- 審查對象：工作目錄相對 `origin/main` 的差異（`git diff origin/main`）。
- 作者端已執行：`cargo test --release` 270 passed；`cargo build --release` 通過。Code 審查第 3 輪通過。

## 請審查（八面向）
1. **路徑驗證**：CUE 宣告路徑（`FILE` 指令）是否在任何 `read_dir`／`canonicalize`／`exists` 之前完成字串拒絕（UNC、裝置命名空間、ADS）、元件前綴界線、逐層本機驗證。重解析點目標是否也逐層驗證，深度上限是否有循環保護。
2. **開檔 handle**：FFmpeg／解碼是否用已驗證 handle 的最終路徑，失敗是否拒絕而不是退回原始路徑。虛擬識別（含 `#曲號`）是否不會被最終路徑覆蓋。
3. **子程序參數**：所有 ffmpeg／ffprobe 呼叫是否都有 `-protocol_whitelist file,pipe`（或更嚴）、`-nostdin`，以及 `creation_flags(0x0800_0000)`。參數是否都來自已驗證的路徑，沒有把使用者輸入直接拼進命令列。
4. **LRC 讀取**：是否以 `open_validated_file` 開檔、同一 handle 的最終路徑核對掃描資料夾、有界讀取（512 KiB／10,000 行／2 MiB）、最終目標與根目錄都是本機固定或可移除磁碟。
5. **資源上限**：CUE 解析的 99 軌上限、標籤預算、回收佇列是否仍受 v0.2.3 的來源配額與有界回收約束，沒有新的無界佇列。
6. **錯誤輸出**：CUE 錯誤的 path 與 reason 是否都套用 `mask_local_path`，不會把完整本機路徑寫進 log 或回傳給前端。
7. **拒絕界線一致性**：CUE 掃描路徑是否會把一般掃描會拒絕的檔案（嵌入封面、標籤超標、原生解析拒絕）放行進曲庫。
8. **capability**：是否新增了 Tauri command 或 capability。若有，列出名稱與權限範圍。

## 規則與輸出
- 每條發現須有證據：`path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
- 表後逐面向簡答（各一兩句）。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
