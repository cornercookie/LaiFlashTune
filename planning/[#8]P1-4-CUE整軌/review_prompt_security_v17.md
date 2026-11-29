# P1-4 CUE整軌 Design v17 — Security 設計審查請求

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案。**

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器，資料只寫在執行檔旁 `data/`，連網功能預設關閉。先讀 `AGENTS.md`、`Agents/permissions.md`、`Agents/system-architecture.md`（含架構圖與執行緒／子程序說明）。

## 審查對象與範圍
- `planning/[#8]P1-4-CUE整軌/Design.md`（v17）、同資料夾 `Review.md`、`planning.md`
- 程式基準 commit `be94cf4`，現況一律用 `git show be94cf4:<path>`；工作區未提交的 CUE 草稿不是審查對象。
- Security 曾於 v11 通過（SEC1 掃描目錄邊界、SEC2 播放路徑以 DB `file_path` 為唯一來源並重新驗證、SEC3 多份 CUE 來源衝突）。**本輪只審 v12–v17 新增或改動的設計**，以及它們是否削弱 SEC1–SEC3。

## v12–v17 新增的威脅面
| # | 項目 | Design.md 位置 |
|---|---|---|
| T1 | 虛擬曲目歌詞以 DB `file_path` 找同名 `.lrc` 並讀檔；界線檢查用 `list_music_folders` + 本任務新增的正規化檢查（消除 `..`、解析重解析點），在 `read_sidecar_lrc` 讀檔前執行；未通過回 `Ok(None)` 不寫快取 | §4.5 |
| T2 | 重掃改邊界時 `UPDATE lyrics SET raw_lrc='[]' WHERE song_id=?1 AND source='file'`，放在批次 upsert 交易內 | §4.2、§4.5 |
| T3 | 整軌排除集合用 `scan_path_key`（`/`→`\`、轉小寫）比對；此鍵只用於集合比對，不取代 missing 範圍檢查 | §4.3 步驟 4 |
| T4 | `FadeGate`（交接鎖）新增 `next_identity`／`current_identity`（含 `file_path` 字串）與 `gap_decided_for`；`SetNext`／`ClearNext` 先寫身分再呼叫協調器；鎖順序規則；音訊回呼 `PlaybackCore::next()` 內做相鄰判定 | §4.4 |
| T5 | Q6 相鄰判定略過曲間停頓：是否可能讓未驗證的實體路徑被開啟，或繞過 SEC2 的重新驗證 | §4.4 |

## 具體問題（請以 `be94cf4` 程式碼回答，附 `path:line`）
1. T1：基準 `read_sidecar_lrc`（`commands.rs`）怎麼由歌曲路徑推出 `.lrc` 路徑？以 `file_path` 改寫後，惡意 CUE 的 `FILE` 是否能讓 LRC 路徑跳出掃描資料夾（`..`、絕對路徑、UNC、裝置路徑、重解析點）？設計的檢查時點是否存在 TOCTOU 空窗，需不需要比照既有 `validate_local_path` 的做法？LRC 讀取有沒有大小上限？
2. T2：SQL 是否全程參數化？交易失敗回滾後有沒有殘留狀態？
3. T3：大小寫不敏感的鍵會不會讓「未被 CUE 引用的檔案」被誤排除（例如兩個只差大小寫的路徑），造成曲目被隱藏？這屬安全問題還是功能問題？
4. T4：在音訊回呼持交接鎖時做字串比較（`file_path` 相等）是否有阻塞或無界成本？`CueIdentity` 的字串是否有長度上限來源（CUE 解析欄位上限）？鎖順序規則是否足以避免死結？
5. T5：相鄰時直接走安裝分支，安裝的來源是否仍是經 SEC2 驗證過的 `PreparedTrack`？`next_identity` 只是判定用，會不會被當成開檔路徑？

## 規則
- 每條發現須有證據：Design.md 行號 + `be94cf4` 程式 `path:line`；無法核對者標「推測」。
- 給具體可落實的緩解，不要泛泛建議。
- 嚴重度：阻擋／重要／次要。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後逐題回答上述 5 個問題（一兩句即可），並說明 SEC1–SEC3 是否仍成立。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
