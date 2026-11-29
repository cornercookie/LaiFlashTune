# P1-4 CUE整軌 實作審查 — Spec 階段（第 3 輪，只核對 IS2#1–#5）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔；不要 cargo build/test、npm）。

## 範圍
- 對象：目前工作區（相對 `be94cf4` 的差異，加上未追蹤的 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_impl_spec_r2.md`；`Review.md`「實作審查 Spec 第 2 輪」
- **本輪只判斷 IS2#1–#5 是否關閉，以及這次修正本身有無新的矛盾。** 已關閉項目與 Code／Security 不要重審。
- 作者端已執行（請以程式碼核對）：`cargo test --release` 149 passed、`node --test` 6 passed、`tsc --noEmit` 通過。

## 修正摘要
| 原項目 | 修正 |
|---|---|
| IS2#1 末軌曲長被重複扣起點 | `models.rs` 新增 `cue_track_duration_ms(start, end, track_duration_ms)`；`player.rs` `load_at` 與 `SetNext` 建身分改用它；測試 `cue_track_duration_ms_uses_track_duration_for_last_track` 與延續到末軌的測試 |
| IS2#2 停頓安裝後對外序號與歌曲 ID 混用 | `PlaybackCore::published_identity()` 交接鎖內一次取 `(song_id, seq, token)`；`publish()` 非電台且有目前身分時三者都用它；不改 `sync_identity` 流程；測試 `gap_install_published_identity_uses_committed_track`、`gap_install_while_paused_published_identity_is_consistent` |
| IS2#3 錯誤軌後續欄位污染專輯欄位 | `cue.rs` `skipping_rejected_track` 狀態，略過到下一個 TRACK；測試 `test_parse_cue_rejected_track_does_not_pollute_global_fields` |
| IS2#4 拖放未配發新 token | `Shell.tsx` `issueLoadToken()` 共用於 `playSong`、`open()`、拖放 ghost 分支；`nextResend.test.mjs` 原始碼檢查 |
| IS2#5 §11 部分覆蓋 | 補上列測試與 `player.rs` `adjacent_direct_load_args` 參數組裝測試；其餘只能實機驗的列入實機驗收（見 `Design.md` §15） |

## 請特別核對
1. 是否還有其他呼叫把「分軌曲長」當「整檔曲長」傳入 `cue_duration_ms`（`rg "cue_duration_ms\("`）
2. `publish()` 改用 `current_identity` 後，電台、未載入、seek（`restart_from` 沿用原 seq）、延續交接等情境的 `play_seq` 是否仍正確；前端換歌判斷（`Shell.tsx` 依 `song_id` 與 `play_seq`）會不會被誤觸發或漏觸發
3. `PreparedTrack.seq` 是否在 SetNext 路徑一律非 0（作者回報 `next_track.rs` 的 `prepare_in_memory` 為 0，但該檔未被播放器使用，請確認）

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。
- markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）
- 表後逐條寫 IS2#1–#5 是否關閉，並簡答上面 3 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
