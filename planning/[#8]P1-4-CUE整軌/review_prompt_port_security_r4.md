# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 4 輪，只核對 #1 殘留的 handle 生命週期）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r3.md`，殘留：ffprobe 逾時時呼叫端先返回並釋放 handle，supervisor 可能尚未 spawn。
- 本輪只判斷此項是否關閉。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正
- `audio_decode.rs` 新增 `ffprobe_run_with_handle` 與 `ffprobe_json_with_handle`：已驗證的 `File` handle 被移入 supervisor 執行緒，在 `ffprobe_capture`（內含 `spawn`）返回後才 `drop`。呼叫端逾時返回時，handle 仍由 supervisor 持有。
- `scanner.rs` 的 `ffprobe_meta_limited` 改呼叫 `ffprobe_json_with_handle`，把 handle 移入，不再在呼叫端 drop。

## 請核對
1. 逾時路徑下 handle 是否仍由 supervisor 持有到 spawn 完成。
2. 是否還有其他地方把已驗證 handle 在子程序啟動前釋放。
3. 修正本身有無新錯誤。

## 輸出
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
表後寫此項是否關閉，並簡答上面 3 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
