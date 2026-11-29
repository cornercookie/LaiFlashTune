# P1-4 CUE整軌 Design v16 — Code 設計審查請求

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案。**

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器。先讀 `AGENTS.md` 與 `Agents/`（system-architecture.md、business-logic.md、database.md）。
Code 階段在設計期要審的是：做法在**現有程式與套件**上是否可行。

## 審查對象與範圍
- `planning/[#8]P1-4-CUE整軌/Design.md`（v16）、同資料夾 `Review.md`、`planning.md`
- 程式基準為 commit `be94cf4`。**現況一律用 `git show be94cf4:<path>` 讀取**；工作區有未提交的 CUE 實作草稿，不是審查對象，不要以它為證據。
- Code 階段曾於 v8 通過（CC1–CC6，見 Review.md）。**本輪只審 v12–v16 新增或改動的設計**，不要重審已通過的 v8 內容，除非新改動與其矛盾。

## v12–v16 改動（本輪審查重點）
| 項目 | Design.md 位置 |
|---|---|
| Q6：同一整軌相鄰分軌跳過曲間停頓（三條件，含 `end_ms > 0`） | §4.4「曲間停頓優先順序」 |
| `set_next` 在交接鎖內先保存待播身分、實體路徑、起訖點、`req_gen`，再啟動背景準備；替換／清除時同步 | §4.4「待播身分」、§10 步驟 5/6、§12 next_track.rs |
| 記憶體交接與串流首次進入 `WaitingForNext`，在啟動 `gap_remaining` 前於同一鎖內判定相鄰；相鄰則略過停頓與停頓後淡入；重入不重啟停頓 | §4.4「停頓啟動前的相鄰判定」 |
| 重掃改分軌邊界時，同交易把該 song_id 且 `source='file'` 的 `raw_lrc` 改為 `[]`，保留 `offset_ms`，`paste` 不動 | §4.2「重掃邊界變更時的歌詞快取」、§4.5 |
| 虛擬曲目歌詞以 `file_path` 找同名 LRC、核對掃描路徑界線、轉曲內時間並以虛擬曲目 ID 快取 | §4.5 |
| 整軌排除集合由已接受虛擬曲目推導 `physical_files_from_cues(accepted_tracks)`，路徑鍵與音檔走訪一致 | §4.3 步驟 4、函式簽名 |

## 具體可行性問題（請以 `be94cf4` 程式碼回答，附 `path:line`）
1. `playback_pipeline.rs` 啟動 `gap_remaining` 的位置（約 567–573 行附近）在哪個結構、持有哪把鎖？設計要求「同一鎖內」讀取目前曲目與有效待播身分——待播身分若存在 `next_track.rs` 的 `NextCoordinator`，音訊路徑能否不阻塞、不違反既有鎖順序地讀到？若不可行，給替代（例如把待播身分快照放進 `PlaybackCore` 同一把鎖）。
2. 「略過停頓後淡入」在 P1-3 的 `FadeGate`／淡段機制上是否有明確可掛的分支？跳過停頓會不會讓 `FadeGate` 世代或完成通知殘留？
3. 「重入不重啟停頓」：現有 `WaitingForNext` 狀態下 `next()` 重入的行為為何？設計需要哪個旗標才能保證只判定一次？
4. 掃描寫入是否已在單一交易內（`scanner.rs`／`db.rs` 的 upsert 路徑）？在同交易更新 `lyrics` 是否可行、需要改哪個函式簽名？`save_lyrics` 先 DELETE 再 INSERT 的寫法與「保留 offset_ms」是否衝突？
5. `get_lyrics_cmd` 取得掃描資料夾清單的來源是否存在（`music_folders` 表／函式）？LRC 路徑界線檢查可否重用掃描端的檢查函式？
6. `physical_files_from_cues` 的路徑鍵：掃描走訪時用來比對的鍵是什麼格式（大小寫、分隔符、正規化）？設計的「與音檔走訪一致」能否落實？
7. 相鄰判定所需欄位（同實體檔、`end_ms`、`start_ms`）在記憶體交接路徑（`TrackChain::take()`）與串流路徑上是否都拿得到？

## 規則
- 每條發現須有證據：Design.md 行號 + `be94cf4` 程式 `path:line`；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。不可行時請提出替代做法。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後逐題回答上述 7 個可行性問題（一兩句即可）。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
