# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 3 輪，只核對 #1 殘留）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r2.md`。#2、#3、#4、#5 已關閉。本輪只判斷 #1 是否關閉。
- 對象：工作目錄相對 `origin/main` 的差異。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正
`scanner.rs` 的 `ffprobe_meta_limited` 改為：先 `open_validated_file` 開檔驗證、`get_final_path_from_handle` 取最終路徑，再把最終路徑傳給 `ffprobe_json`；handle 持有到呼叫返回（ffprobe 子程序在該呼叫內啟動並完成）；驗證或取路徑失敗以 `?` 拒絕，不退回原始路徑。

## 請核對
1. 掃描後備是否還有直接把原始路徑傳給 ffprobe／ffmpeg 的地方。
2. handle 是否持有到子程序啟動完成（注意 `ffprobe_json` 內部是同步等待子程序結束才返回，所以 drop 在呼叫之後即滿足）。
3. 修正本身有無新的錯誤。

## 輸出
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
表後寫 #1 是否關閉，並簡答上面 3 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
