# P1-4 CUE整軌 實作審查 — Code 階段（第 1 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔、讀 `%USERPROFILE%\.cargo\registry\src\` 下的 crate 原始碼；不要 cargo build/test、npm）。

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器。先讀 `AGENTS.md`、`Agents/system-architecture.md`、`Agents/business-logic.md`。

## 審查對象
- 實作：工作區相對 `be94cf4` 的差異（`git diff be94cf4 -- src-tauri src`，加上未追蹤 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）。工作區另有其他 session 的舊腳本搬移與 `planning/[#3]…/reviews/`、`scripts/archive/`，忽略。
- 依據：`planning/[#8]P1-4-CUE整軌/Design.md` v25（§4.1、§4.4、§4.4.1、§4.4.2、§11、§15）；Spec 階段紀錄見 `Review.md`「實作審查 Spec 第 1–3 輪」。
- 作者端已執行（請以程式碼核對）：`cargo test --release` 151 passed、`node --test "src/player/*.test.mjs"` 6 passed、`tsc --noEmit` 通過。

## 本階段只審 Code：正確性、並行與鎖、測試品質、可維護性
請特別核對：
1. **鎖序**：`fade_gate`（交接鎖）→ `NextCoordinator.slot`（槽鎖）是唯一允許的巢狀（`commit_current_identity` Consumed、`accept_completion`）。全專案有沒有反向（持槽鎖取 fade_gate）或其他新的巢狀（例如持 `track_chain` 時取 fade_gate、持 fade_gate 時取 `track_resampler`／`eq_processor`／`playback_state`）？`register_next` 在持 fade_gate 時呼叫 closure 取 `seq_counter`（atomic），有無問題？
2. **音訊執行緒阻塞**：`PlaybackCore::next()`／`next_playing()` 路徑上新增的 `log_line`（寫檔）、`commit_current_identity` 在音訊執行緒 drop 取出的 `PreparedTrack`（可能是大 `Vec<f32>` 或持有 ffmpeg 子程序的串流來源）、`try_continue_adjacent` 內多次取鎖與 `set_rg_context`。Design §4.4.1「鎖規則」要求取出項目交回收、臨界區不做 I/O——實作是否符合？若不符，影響多大、建議怎麼改（`player.rs` 已有 `RecycleItem` 回收機制可參考）？
3. **延續交接正確性**（`try_continue_adjacent`、`retarget_metadata`）：判定與提交之間釋放交接鎖，命令執行緒插入新待播 C 時是否正確；`TrackResampler` 輸入緩衝跨分界的樣本是否正確歸屬（`cue_boundary_reached` 以 `source_position_ms` 判斷，是否有讀過界）；`norm_gain`、`leading/trailing_silence_samples`（去除靜音開啟時）在延續後是否仍正確；`sync_identity` 是否可能因 seq/token 比對而在延續後被誤觸發
4. **身分一致性**：`load_at` 指定 seq/token、`restart_from` 用 `seek_identity`、`publish()` 用 `published_identity`、`SwitchLoad`／`Load`／`Prepare` 三路徑，有沒有遺漏某處仍用舊的 atomics 或引擎計數器 token；`seq_counter` 現在同時被 load 與 SetNext 取號，前端以 `play_seq` 變化判斷換歌，有無因跳號或重複而誤判
5. **停頓路徑**（`allow_eof_handoff`、`transition_waiting_to_playing`、`adjacent_needs_direct_load`）：gap>0 時 `TrackChain` 不前進，記憶體與串流各自的 EOF／分軌終點流程是否會卡在 `WaitingForNext`；`WaitingForNext` 分支 `gap_ms == 0` 時有無既有卡住路徑因本次改動變嚴重
6. **CUE 解析**（`cue.rs`）：`skipping_rejected_track`、`finalize_track`、`take(上限+1)` 的邊界與錯誤訊息；`end_ms` 以有效軌計算
7. **前端**（`Shell.tsx`、`nextResend.ts`）：`issueLoadToken`、重送移出換歌分支後的非同步交錯（輪詢 250 ms、`await` 期間狀態變化）、`requestedTokenRef` 改為 null 後其他讀取點
8. **測試品質**：新增測試是否真能在修正前失敗、是否有過度依賴時序或過寬容差；`nextResend.test.mjs` 原始碼字串斷言的脆弱度
9. 可維護性：重複程式（多處 `CuePlaybackInfo` 組裝、RG context 更新複製貼上）、命名、註解與 Design 是否一致

## 規則
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。
- 審查者說法會被作者以原始碼核對，請只寫能指出具體程式位置的問題。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後簡答上面 1–5 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
