# P1-4 CUE整軌 Design v21 — 設計複審第 2 輪（只核對 v20 第 1 輪發現是否關閉）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`git show`、`rg`、讀檔；不要 cargo build/test）。

## 範圍
- 對象：`planning/[#8]P1-4-CUE整軌/Design.md` v21 的 §4.4.1、§4.4.2、§9 新增風險列、§11 新增測試列、§12 `Shell.tsx` 列、末尾 v21 版本紀錄
- 上一輪：同資料夾 `review_result_design_v20.md`；`Review.md` 的「v20 設計複審 第 1 輪」
- 現況程式以**目前工作區**為準（已實作 v19 的版本）；既有缺陷宣稱另以 `git show be94cf4:<path>` 核對
- **本輪只判斷 DV20-S1、S2、C1–C5 是否正確關閉，以及 v21 的修改本身有沒有新的矛盾或不可行之處。** 已通過的章節與 Security 不要重審；若認為上一輪判定有誤須附證據。

## v20 → v21 修正摘要
| 原項目 | 修正位置 | 核心修正 |
|---|---|---|
| C1 串流延續後對外 song_id 為 0 | §4.4.1 第 3 點「對外身分來源」 | `get_current_song_id()`／發布快照優先取交接鎖內 `current_identity`（song_id、seq、token、起訖一起取樣），沒有才退回 `TrackChain` |
| C2 push_boundary 無消費端 | §4.4.1 第 3 點「進度與身分的時間點」 | 撤回「聲音到界才歸零」；身分在來源位置越過分界時切換，與 §4.4 來源位置超前的既有契約一致；不使用 push_boundary |
| C3 seek 後不重送待播 | §4.4.1 第 5 點 | load／prepare／seek 一律遞增 `next_clear_epoch`；`Shell.tsx` 重送檢查移到換歌分支外、每次輪詢檢查；只清協調器槽另寫封裝 |
| C4 TrackChain 拿不到 gap_ms | §4.4.2 第 1 點 | `TrackChain` 加「允許檔尾自動交接」政策，由 `PlaybackCore` 每次取樣前依 gap_ms 設定；gap>0 時檔尾回 None 交給上游等待流程；gap=0 不變 |
| C5 寫 Playing 與 Paused 競態 | §4.4.2 第 2 點 | `transition_waiting_to_playing()` 比較後設定：仍為 WaitingForNext 才改 Playing；Paused 保持；其他不覆寫 |
| 問答 1 seq 與 sync_identity | §4.4.1 第 2、3 點 | seq 用實際計數器（不沿用預載的 seq: 0）；就地改寫 seq/token 與 set_now_identity 在恢復取樣前完成，使 sync_identity 直接返回 |
| S1 風險過輕 | §4.4.1 第 6 點、§9 | 改寫為「可能停在等待、需手動切歌」 |
| S2 測試不足 | §11 | 以同來源連續解碼為對照逐樣本比較、分界非區塊對齊；串流案例驗證發布的 song_id；seek 重送、暫停競態各一列 |

## 請特別核對
1. C1：`AudioEngine` 在命令執行緒讀 `current_identity` 要取 `fade_gate` 鎖——與 `publish()` 其他取鎖的順序、以及音訊回呼持 `fade_gate` 的時間，是否有死結或長時間阻塞風險？
2. C4：`PlaybackCore` 設定政策的時點（每次從鏈取樣前）是否真的能在 `TrackChain::next()` 檔尾判斷前生效？`next_playing()` 取鏈樣本時持 `track_chain` 鎖的範圍是否允許這樣做？
3. C5：`transition_waiting_to_playing()` 與既有 `set_playback_state()` 共用同一把 `playback_state` 鎖，是否就足以避免 C5 的交錯？
4. C3：把重送檢查移出換歌分支後，會不會在換歌那一輪與 `enqueueNext` 重複送出 `player_set_next`？

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 S1、S2、C1–C5 是否關閉，並逐題簡答上面 4 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
