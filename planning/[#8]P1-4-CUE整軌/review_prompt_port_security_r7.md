# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 7 輪，只核對 handle 複製失敗的處理）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r6.md`，殘留：`try_clone().ok()` 把複製失敗變成 `None`，背景工作仍會啟動。
- 本輪只判斷此項是否關閉。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正
- `player.rs:2453`：`validated_source_handle.try_clone().ok()` 改為 `Some(validated_source_handle.try_clone().map_err(|e| e.to_string())?)`，複製失敗立即返回。
- `playback_pipeline.rs:3609`：同樣改為 `Some(source_handle.try_clone().map_err(|e| e.to_string())?)`。

## 請核對
1. 兩處是否都在複製失敗時立即返回，不再建立缺少 handle 的背景工作。
2. 是否還有其他地方用 `try_clone().ok()` 或類似方式吞掉 handle 複製失敗。
3. 修正本身有無新錯誤。

## 輸出
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
表後寫此項是否關閉，並簡答上面 3 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
