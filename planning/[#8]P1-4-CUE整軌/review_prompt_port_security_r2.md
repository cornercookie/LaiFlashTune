# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 2 輪，只核對第 1 輪的 5 項）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**（可 `git diff`、`rg`、讀檔；不要建置或跑測試）。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r1.md`，5 項（#1 阻擋，#2、#3、#5 重要，#4 次要）。
- **本輪只判斷這 5 項是否關閉，以及修正本身有無新的錯誤。** 不重審已通過的面向。
- 對象：工作目錄相對 `origin/main` 的差異。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| #1 手動載入／seek／掃描後備未用已驗證 handle 的最終路徑 | `player.rs` 新增 `open_source_handle_for_decode`：`open_validated_file` 開檔、`get_final_path_from_handle` 取最終路徑；Symphonia 用同一 handle，FFmpeg／ffprobe 用最終路徑並持有 handle 到啟動完成；失敗直接拒絕；虛擬識別另存為 `identity_path` |
| #2 大小寫候選在驗證前 `is_file()` | `scanner.rs` `resolve_real_physical_path`：每個候選先 `validate_local_path` 逐層驗證，再查 `is_file()`；驗證失敗的候選跳過 |
| #3 CUE ffprobe 後備繞過標籤預算 | 新增 `ffprobe_meta_limited`，共用 4 KiB／16 KiB 預算（`limited_tag` 同等邏輯）；超限欄位捨棄並記錄 `ScanError`；CUE 與一般掃描的 ffprobe 後備都改用它 |
| #4 `mask_local_path` 只遮第一條路徑 | 改為遮蔽字串中所有 Windows／Unix 使用者路徑匹配 |
| #5 轉檔白名單在 `-i` 之後 | `extras.rs`：先 `open_validated_file` 驗證輸入並持有 handle；參數改為 `-nostdin -y -protocol_whitelist file,pipe -i <final_path>`；`stdin(Stdio::null())`；結束後 drop handle |

## 請特別核對
1. #1：手動載入、seek、掃描後備三條路徑是否都用已驗證 handle 的最終路徑；失敗是否都拒絕而不退回原始路徑；虛擬識別是否不被覆蓋。
2. #3：`ffprobe_meta_limited` 的預算是否與一般掃描的 `limited_tag` 一致（單欄 4 KiB、總計 16 KiB）；超限是否記錄錯誤而不是靜默截斷。
3. #5：白名單是否在 `-i` 之前；輸入路徑是否來自 handle 最終路徑。

## 規則與輸出
- 每條發現須有證據：`path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
- 表後逐條寫 #1–#5 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
