# P1-4 CUE整軌 Design v20 — 設計複審（Spec → Code → Security，只審 v20 改動）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀的 `git diff`、`git show`、`rg`、讀檔；不要 cargo build/test）。

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。先讀 `AGENTS.md`、`Agents/system-architecture.md`、`Agents/business-logic.md`。
Design.md v19 已通過三階段設計審查並已實作（工作區相對 `be94cf4` 的差異即為實作）。實作審查 Spec 第 1 輪不通過（見同資料夾 `Review.md`「實作審查 → Spec 階段 → 第 1 輪」與 `review_result_impl_spec_r1.md`）。v20 依使用者決定改寫做法。

## 審查範圍（只審這些，其他已通過章節不要重審，除非 v20 改動與其矛盾）
`planning/[#8]P1-4-CUE整軌/Design.md` v20 的：
- §4.4「到界後」那一條的修改
- **§4.4.1 同檔相鄰分軌：延續解碼交接**（IS1#1）
- **§4.4.2 停頓路徑的兩個既有缺陷**（IS1#4）
- §4.1「有界讀取」「單軌錯誤」兩條（IS1#5、#6）
- §4.x `folder_facets` 排除（IS1#7）、時間基準的末軌 clamp（IS1#9）
- §9 新增的風險列、§11 新增的測試列、§12 新增的檔案列、末尾 v20 版本紀錄

## 現況程式（以**目前工作區**為準，也就是已實作的版本；涉及「既有缺陷」的宣稱請另用 `git show be94cf4:<path>` 核對）
- `src-tauri/src/playback_pipeline.rs`：`PlaybackCore::next()`（WaitingForNext 分支）、`next_playing()`（「3.5 分軌終點檢查」）、`sync_identity()`、`install_next_track()`、`install_next_for_boundary()`、`decide_cue_gap()`、`TrackChain::next()`／`take_next()`、`TrackResampler`、`TrackSnapshot`、`NextCoordinator`
- `src-tauri/src/player.rs`：`SetNext`／`ClearNext` 處理、`load_at`、`restart_from`、`audio_loop` 中設定 `PlaybackState::Playing` 的位置
- `src-tauri/src/models.rs`：`CueIdentity`、`FadeGate`、`PlayerCommand`
- `src-tauri/src/cue.rs`、`src-tauri/src/extras.rs`
- `src/player/Shell.tsx` 約 785–860 行（以 `play_seq` 變動觸發換歌）

## 各階段要回答
**Spec**：v20 是否完整解決 IS1#1、#4–#10，是否符合 Planning AC2（依序播放沒有斷點）與 Q6；§4.4.2 擴及一般歌曲的停頓行為是否與 P1-3 停頓設計原意一致；§11 新測試是否足以判定。
**Code**（可行性，附 `path:line`）：
1. 延續交接「就地更新目前軌中繼資料」在記憶體軌（`TrackChain` 目前項目）與串流軌（串流中繼、`TrackResampler.current_track`）是否都有可寫的落點？`sync_identity()` 以 `cur.seq/token` 與 `now_seq/now_token` 比對決定是否交接——就地改寫 seq/token 後，會不會被 `sync_identity()` 誤判成一般交接而 flush／重建 RateStage？設計需不需要寫明繞過方式？
2. 身分發布與 `push_boundary` 用在「來源連續、無尾端排空」的情境，進度歸零點是否正確（`boundary_in_48k`／輸出端邊界）？
3. §4.4.1 第 4 點 SetNext 相鄰時不預載：`player.rs` 在命令執行緒能否安全讀到 `current_identity`（鎖順序）？與前端 `next_clear_epoch` 重送機制是否衝突？
4. §4.4.2 第 1 點改 `TrackChain::next()` 檔尾行為：`TrackChain` 內部拿得到 `gap_ms` 嗎？還是應在 `next_playing()` 的上游 `None` 分支處理？會不會影響既有無縫交接測試（`test_playback_core_seamless_handoff` 等，gap_ms=0）？
5. §4.4.2 第 2 點在 `next()` 內設 `Playing`：與命令執行緒的 `set_playback_state` 是否有競態？`Paused` 期間會不會被誤設成 `Playing`？
6. 單軌錯誤隔離、`take(上限+1)`、`folder_facets`、末軌 clamp 由命令攜帶 `duration_ms`：在現有程式上是否可行
**Security**：延續交接不重開檔，是否仍滿足 SEC2（實際開啟路徑經驗證）——延續期間換成新軌的 `file_path` 是否可能與實際讀取的檔案不一致？`next_identity` 的 `path`／`file_path` 來源是否仍只來自 DB（命令攜帶）？有界讀取與錯誤隔離有無新增風險。

## 規則與輸出
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。嚴重度：阻擋／重要／次要。不可行時提出替代做法。
- 依序輸出三個 markdown 表（Spec、Code、Security），欄位：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`；每表後一行該階段結論（通過／有條件通過／不通過）。
- Code 表後逐題簡答上面 6 題。
- 最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`（取三階段最差者）
