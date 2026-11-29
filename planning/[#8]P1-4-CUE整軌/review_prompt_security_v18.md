# P1-4 CUE整軌 Design v18 — Security 設計審查複查請求（第 2 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案。**

## 範圍
- 對象：`planning/[#8]P1-4-CUE整軌/Design.md`（v18）；上一輪紀錄見同資料夾 `Review.md` 的「Security 階段 第 1 輪」與 `review_result_security_v17.md`
- 程式基準 `be94cf4`，現況一律 `git show be94cf4:<path>`；工作區未提交的 CUE 草稿不是審查對象
- **本輪只核對 SE17#1–#3 是否正確關閉，以及 v18 修改有沒有帶進新的安全問題或矛盾。** 已關閉的項目不要重提；若認為 Review.md 的判定有誤，須附證據。

## v17 → v18 修正摘要
| 原項目 | 修正位置 | 核心修正 |
|---|---|---|
| SE17#1 LRC 檢查與開檔分離（TOCTOU） | §4.5「LRC 開檔與界線檢查」 | 推出 LRC 路徑 → `open_validated_file` 開檔取得 handle → `get_final_path_from_handle` 取最終路徑，正規化後按路徑元件核對 `list_music_folders` 根目錄 → 只從同一 handle 讀取 → 任一步失敗回 `Ok(None)` 不快取；一般歌曲與虛擬曲目共用 |
| SE17#2 LRC 無上限、持 DB 鎖讀檔 | §4.5「LRC 讀取與解析上限」、§11、§12 | `MAX_LRC_BYTES` 512 KiB 以 `take(MAX+1)` 讀；`parse_lrc` 累計 `MAX_LRC_LINES` 10,000、`MAX_LRC_TEXT_BYTES` 2 MiB，超限拒絕整份；`get_lyrics_cmd` 鎖內查資料 → 釋放 → 鎖外讀檔解析 → 重新取鎖寫快取 |
| SE17#3 小寫鍵誤排除 | §4.3 步驟 4「路徑鍵」 | 不轉小寫；先列目錄找真實檔名（完全相同優先 → 唯一不分大小寫相符 → 多個相符則拒絕引用記 `ScanError`）；`scan_path_key` 只換分隔符；中間資料夾大小寫不符時整軌以一般音檔出現（安全失敗方向） |

## 請特別核對
1. `open_validated_file` 以 `FILE_SHARE_READ` 開檔（`open_with.rs:226-262`），最終路徑取自同一 handle：此組合是否真的消除 SE17#1 的空窗？`get_final_path_from_handle` 回傳 `\\?\` 前綴路徑時，與掃描根目錄的正規化比對有沒有需要在設計寫明的細節？
2. 鎖外讀檔後重新取鎖寫快取：讀檔期間若同曲的快取被別的操作（例如重掃清快取、使用者貼上歌詞）改掉，回寫會不會覆蓋 `paste` 歌詞或寫回過期內容？
3. 列目錄找真實檔名：目錄項目數量是否需要上限；是否引入新的路徑越界或 TOCTOU。

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + `be94cf4` 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
- 表後逐條寫 SE17#1、#2、#3 是否關閉，並逐題回答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
