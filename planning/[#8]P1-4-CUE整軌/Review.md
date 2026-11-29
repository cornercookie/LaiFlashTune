# [#8]P1-4-CUE整軌 Review.md

> 設計審查與實作審查紀錄。依 AGENTS.md 流程：設計階段 Spec → Code → Security 三階段；實作階段同三階段。

---

## 設計審查（實作前）

### Spec 階段

| 編號 | 嚴重度 | 位置 | 問題 | 證據 | 建議 | 結論 |
|------|--------|------|------|------|------|------|
| SC1 | 阻塞 | R3 / §4.2 | `file_path` 沒有進入資料模型 | Design.md v1 只新增三欄，models.rs 缺 file_path | 補齊 file_path 欄位、遷移、讀寫契約 | **v2 已修正** |
| SC2 | 阻塞 | R4 / §4.3 | 略過實體檔入庫，無法隱藏已存在的整軌 | 既有 FLAC 掃描後再加 CUE，實體檔仍在曲庫 | 曲庫查詢加 `WHERE cue_path IS NULL` 排除 | **v2 已修正** |
| SC3 | 阻塞 | R5 / §4.3 | 缺檔虛擬曲目建立與 `missing` 寫入流程不完整 | 依賴走訪實體檔、upsert 固定寫 missing=0 | 解析 CUE 直接建立所有虛擬曲目；upsert 不覆蓋 missing | **v2 已修正** |
| SC4 | 阻塞 | R6 / §4.3 | 重新解析 CUE，不等於更新既有分軌 | diff_songs 在 mtime/size 相同時跳過更新 | 掃描階段以解析結果為準 upsert，既有更新、新增插入、舊標 missing | **v2 已修正** |
| SC5 | 阻塞 | R8 / §4.4 | 只定義時間相減，缺少 seek 的反向換算 | player_prepare 直接將 seek 值交給 load_at | 統一對外介面用相對時間、內部轉絕對位置 = start_ms + relative_ms | **v2 已修正** |
| SC6 | 阻塞 | R7 / §4.4 | 串流分軌沒有完整的預載與交接契約 | 僅說 TrackChain::take()，串流走背景開流另一路徑 | 補齊 CUE 邊界經過預載→背景開流→安裝→身分交接完整流程 | **v5 已修正** |
| SC7 | 阻塞 | R7–R8 / §4.4 | 輸出樣本計數不能直接代表實體檔時間 | played_out_frames 經 RateStage 變速、不等於來源位置 | 維護 source_position_ms（TrackResampler 輸入端已消費來源幀數）、不受變速影響 | **v6 已修正** |

### Code 階段

| 編號 | 嚴重度 | 位置 | 問題 | 證據 | 建議 | 結論 |
|------|--------|------|------|------|------|------|
| CC1 | 阻塞 | §4.4 | 跨執行緒完整中繼資料傳遞缺失 | command 查詢 DB、PreparedTrack 傳遞 | command 查 DB、全塞入 PrepareRequest→PreparedTrack、音訊執行緒不存 DB | **v8 已修正** |
| CC2 | 阻塞 | §4.4 | seek 雙重鎖與過期 current_path | 長檔分支取 track_chain 鎖再取 current_song_id | 先取資料釋放鎖、串流用 PreparedTrack 不依賴 current_path | **v6 已修正** |
| CC3 | 阻塞 | §4.4 | 終點判斷晚於管線實際寫入 | TrackResampler 區塊中判斷晚於下一分軌樣本入管 | 邊界檢查移至 next_playing 拉取前、停止拉取新來源 | **v7 已修正** |
| CC4 | 阻塞 | §4.4 | 串流交接缺乏原子同步 | deliver_stream_result 分開槽、OutputProxy 另鎖 | PendingStreamInstall 結構體、req_gen 啟動時捕獲、同一鎖雙重核對（入槽前與安裝前）、禁止重讀世代 | **v8 已修正** |
| CC5 | 阻塞 | §4.2/§4.3 | 曲庫排除條件漏歌手/專輯/曲風/資料夾視圖 | extras.rs 的 songs_by_field/library_facets 未加排除 | 所有查詢統一加 WHERE path NOT IN (SELECT file_path...) | **v6 已修正** |
| CC5 計數 | 非阻塞 | §4.2/§4.3 | 搜尋 total 計數未套用排除 | db.rs:452、db.rs:480 計數查詢缺排除 | 計數查詢同步套用 WHERE path NOT IN 排除條件 | **v7 已修正** |
| CC6 | 阻塞 | §4.1/§4.3 | CueSheet 缺 cue_path 導致無法寫入虛擬曲目 | CueSheet 只有 file_path，Map key 用實體路徑 | CueSheet 加 cue_path、Map value 直接保留、build_virtual_tracks 取用 | **v6 已修正** |

### Security 階段

| 編號 | 嚴重度 | 位置 | 問題 | 證據 | 建議 | 結論 |
|------|--------|------|------|------|------|------|
| SEC1 | 阻塞 | §4.3 | `validate_local_path` 不保證路徑在允許目錄內 | open_with.rs:103 僅檢查本機路徑、磁碟類型，無掃描根目錄比對 | 明定掃描資料夾前綴檢查，區分「合法但缺檔」與「安全驗證失敗」 | **v10 已修正** |
| SEC2 | 阻塞 | §4.4 | 播放路徑來源與重新驗證未定義 | player.rs:502 驗證傳入虛擬 path 而非 DB file_path | 以 DB file_path 為唯一來源；載入/預載/重新開流皆驗證實際開啟路徑 | **v9 已修正** |
| SEC3 | 阻塞 | §4.1/§4.3 | 多份 CUE 可覆寫同一實體檔同曲號 | parse_all_cues key 用實體路徑、UNIQUE key 用 path，無衝突處理 | 偵測重複來源與曲號，拒絕後來者、保留第一份、記錄錯誤 | **v11 已修正** |

---

## v12 設計獨立複查（實作前）

| 項目 | 紀錄 |
| --- | --- |
| 日期與輪次 | 2026-11-27，v12 第 1 次複查 |
| 審查者與方法 | AGY（Google Gemini `gemini-4-hydrogen-high`），工作 `review-mwxsbwtm-2a25f6b0`。使用者同意以隔離資料夾提供資料，審查者唯讀。作者核對原始證據並記錄結果 |
| 版本 | [Design.md](Design.md) v12，SHA-256 `4B2F8762C25B0C5B777D2D4C467739C603B3455F63E33158339914327942D1F3` |
| 審查範圍 | v12 修訂與直接影響，含掃描排除、Q6 曲間停頓、整軌歌詞與重掃快取、介面、驗收及圖表。AGY 讀取 v12、[Planning](planning.md)、#7 曲間停頓設計摘錄、專案規則與產品原則 |
| 核對限制 | AGY 使用隔離文件。作者核對 `be94cf4`、現有播放與歌詞程式及專案規則所支持的發現。未執行播放驗收、測試或建置 |

### Spec 階段

**結論：需修正。** AGY 提出三項阻塞。下表的使用者影響是由設計與程式推導的結果，待後續實作驗收。

| 編號 | 位置及依據 | 影響 | 最小修正 | 修正狀態 |
| --- | --- | --- | --- | --- |
| v12-S1（AGY B1） | [Design.md:242](Design.md#L242) 用起訖值相等判斷相鄰。`end_ms=0` 表示檔尾，首軌 `start_ms` 可為 0。[欄位定義](Design.md#L118) · [首軌起點](Design.md#L205) · [Q6 決策](Design.md#L366) | 啟用停頓且循環排入同檔首軌時，檔尾的 0 會和首軌起點 0 相等，最後一軌接首軌會被誤判為相鄰而省略停頓 | 相鄰判斷要求目前軌具有大於 0 的明確結束位置，再比對下一軌起點 | 已修（v13：相鄰條件加 `end_ms > 0`；v15 條列於 §4.4「曲間停頓優先順序」）。v15 複查：關閉 |
| v12-S2（AGY B2） | [Design.md:242](Design.md#L242) 要求依待播曲目判定停頓。[串流交接](Design.md#L252) 在背景開流完成後才交付安裝資料。現有 [playback_pipeline.rs:573](../../src-tauri/src/playback_pipeline.rs#L573) 進入 `WaitingForNext` 就可依 `gap_ms` 啟動停頓。對應 [AC2](Design.md#L379) 和 [Planning:21](planning.md#L21) | 背景尚未回報時，設計未交代停頓判斷如何取得目前有效的下一軌資料。沿用既有分支會插入已設定的停頓，即使前端排的是同檔相鄰分軌 | 補明待播身分與邊界何時可供音訊管線使用，以及 `SetNext`／`ClearNext` 更新後如何在啟動停頓前套用相鄰判斷。同步 §10 與 §12 的對應步驟 | 已修（v13：`set_next` 在交接鎖內先存待播身分與世代，停頓啟動前依此判定；v15 條列於 §4.4「待播身分」「停頓啟動前的相鄰判定」及 §10 步驟 5/6）。v15 複查：關閉 |
| v12-S3（AGY B3） | [Design.md:304](Design.md#L304) 要求重掃修改邊界時，同交易清除檔案歌詞快取並保留偏移與貼上歌詞。資料庫步驟與變更清單漏列。現有 `lyrics` 已有 `source`、`raw_lrc` 和 `offset_ms`，檔案載入與貼上使用 `file`、`paste`。[資料表](../../src-tauri/src/db.rs#L107) · [檔案來源](../../src-tauri/src/commands.rs#L458) · [貼上來源](../../src/player/Shell.tsx#L1605) · [步驟](Design.md#L415) · [變更清單](Design.md#L455) | 依實作清單執行會漏掉邊界更新與歌詞快取的連動，分軌時間改動後可能繼續顯示舊歌詞位置。清除作業若未依來源限定，會有刪除貼上歌詞的風險 | 在 §4.2、§10、§12 交代沿用既有 `lyrics.source`，於邊界更新交易中只清除同一歌曲 ID 的 `file` 快取內容並保留偏移，`paste` 原樣保留 | 已修（v13：§4.2／§10／§12 補邊界變更交易；v15 條列於 §4.2「重掃邊界變更時的歌詞快取」。已核對 `raw_lrc` 是 JSON 陣列（`be94cf4` db.rs:778），空歌詞會改讀檔案（`be94cf4` commands.rs:399-409））。v15 複查：關閉 |

#### AGY 非阻塞建議

| 位置 | 建議 | 狀態 |
| --- | --- | --- |
| [Design.md:173](Design.md#L173) · [Design.md:184](Design.md#L184) | 同步排除整軌的函式輸入，從已接受的虛擬曲目推導實體檔集合 | 已修（v14：`physical_files_from_cues(accepted_tracks)`） |
| [Design.md:173](Design.md#L173) | 補充合法缺檔的邊界檢查如何處理尚不存在的路徑部分 | 待確認 |
| [Design.md:302](Design.md#L302) · [Design.md:336](Design.md#L336) | 指明歌詞查詢使用的掃描目錄清單來源，以及拒絕讀取時的回傳行為 | 待確認 |
| [Design.md:382](Design.md#L382) · [Design.md:422](Design.md#L422) | 在專案驗證步驟列出 `AGENTS.md` 已要求的 `node --test "src/player/*.test.mjs"` | 待確認 |
| [Design.md:44](Design.md#L44) · [Design.md:428](Design.md#L428) | 對齊架構圖和案例表，反映一般音檔、已確認的停頓分支及重掃後的歌詞時間重算 | 待確認 |

### Code 階段

#### 第 1 輪（對象 v16，只審 v12–v16 改動）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-27 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 資料範圍 | Design.md v16、Review.md、planning.md、AGENTS.md、`Agents/`；程式證據一律 `git show be94cf4:<path>` |
| 提示／結果 | [review_prompt_code_v16.md](review_prompt_code_v16.md) · [review_result_code_v16.md](review_result_code_v16.md) |
| 結論 | **結論：有條件通過**。無阻擋，一項重要 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | C16#1 | 重要 | 待播身分同步的修改落點寫成 `next_track.rs`，但播放器實際用的是 `playback_pipeline.rs` 內的 `NextCoordinator` | `be94cf4`：`PlaybackCore` 持有 `playback_pipeline.rs:144/201` 的協調器，型別定義在 `:2051`；`player.rs:1293` `SetNext` 呼叫 `engine.core.next_coordinator().set_next`；`next_track.rs:311` 是另一個 `NextCoordinator`，repo 內無 `next_track::` 引用。成立 | 已修（v17：待播身分落在 `playback_pipeline.rs` 的 `NextCoordinator` 與 `FadeGate` 交接鎖；`next_track.rs` 改列不修改。使用者 2026-11-27 同意依建議處理） |

可行性問答要點（已核對 `be94cf4`，供修訂參考）：

| 題 | 審查者答覆 | 核對 |
| --- | --- | --- |
| Q1 停頓啟動位置與鎖 | 在 `PlaybackCore::next()` 持 `fade_gate` 時設 `gap_remaining`（`playback_pipeline.rs:570–573`），未持協調器槽鎖；建議把待播身分快照與 `req_gen` 放進 `PlaybackCore` 的交接狀態並明定鎖順序 | 成立 |
| Q2 略過停頓後淡入 | 基準沒有現成的「交接後淡入」分支；相鄰交界不建立淡入段即可，不要用 0 ms 淡段（仍會建新世代與完成通知） | 成立（推論，未逐行核對 368–386、625–640） |
| Q3 重入不重啟停頓 | `gap_remaining == 0` 時每次都會重新填入停頓（`:571–573`），需另存「此配對已判定」狀態，例如以目前身分加待播 `req_gen` 為鍵 | 成立 |
| Q4 交易與保留偏移 | 批次 upsert 已在同一交易（`scanner.rs:301–306`），`upsert_song` 不必改簽名；清快取用限定 `source='file'` 的 `UPDATE`；重載歌詞要沿用舊 `offset_ms`，不再寫 0（`commands.rs:420`） | 成立 |
| Q5 掃描資料夾來源 | `list_music_folders`（`db.rs:835`）可用；既有 `path_under_folders` 只比對字串前綴（`scanner.rs:993`），不處理 `..`／重解析點，LRC 界線檢查要共用本任務新增的正規化檢查 | 成立 |
| Q6 路徑鍵 | 走訪鍵是 `to_string_lossy()` 原字串（`scanner.rs:228–230`），已接受 `file_path` 要和走訪端共用同一個鍵轉換 | 成立 |
| Q7 相鄰欄位 | 記憶體路徑實際方法是 `TrackChain::take_next()`，會先清掉舊軌（`:1272–1277`），判定要放在清除之前；串流路徑需把目前軌快照加上 CUE 起訖 | 成立；Design.md 多處寫 `TrackChain::take()`，方法名也要更正 |

可行性問答 Q1–Q7 已依使用者同意寫入 v17 正文（§4.3 路徑鍵、§4.4 交接鎖／待播身分／停頓判定、§4.5 歌詞、§10、§12）。AGY 非阻擋建議第 1 項（驗證補 `node --test`）與第 2 項（歌詞掃描目錄來源、拒讀回傳）同於 v17 吸收；第 3 項（合法缺檔邊界、圖表對齊）使用者未選，維持不修。

**Code 階段判定**：無阻擋，有條件通過；重要項已於 v17 修正，進入 Security 階段（v17 一併送審）。

### v13–v15 修訂紀錄（待 Spec 複查）

| 版本 | 內容 | 審查狀態 |
| --- | --- | --- |
| v13 | 修正 v12-S1～S3 | v15 複查通過 |
| v14 | 整軌排除集合改由已接受分軌推導（AGY 非阻塞建議第 1 項） | v15 複查通過 |
| v15 | 只整理文字：拆開黏句、修正文件狀態，設計內容不變 | v15 複查通過 |
| v16 | 校正 S15#1 指出的證據行號 | 隨 Code 階段送審 |

#### 第 2 輪（對象 v15）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-27 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high`（本機設定的預設模型 `gpt-6.2-sol` 帳號不支援，改以 `-m` 指定） |
| 資料範圍 | Design.md v15、planning.md、Review.md、AGENTS.md、`Agents/`；證據核對讀 `be94cf4` 的 db.rs、commands.rs、playback_pipeline.rs、next_track.rs、Shell.tsx。使用者已授權以上 CLI 擔任審查者 |
| 提示／結果 | [review_prompt_spec_v15.md](review_prompt_spec_v15.md) · [review_result_spec_v15.md](review_result_spec_v15.md) |
| 結論 | **結論：通過**。v12-S1、S2、S3 皆關閉，v14 排除集合未見新 Spec 矛盾 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | S15#1 | 次要 | 歌詞快取的證據行號引用工作區，不是程式基準 `be94cf4` | `git show be94cf4` 核對：JSON 序列化在 `db.rs:778`，空歌詞改讀檔案在 `commands.rs:399-409`，成立 | 已修（v16：§4.2、§4.5 改引 `be94cf4` 行號） |
| 2 | 審查者附註 | — | v14 原文不在 Git 歷史，「v15 設計內容不變」無法獨立確認 | 成立；v15 的修改只以 patch diff 呈現於作者對話 | 不修（記錄限制） |

**下一步**：由獨立審查者複查 Spec，只核對 v12-S1～S3 是否關閉、v13–v15 有沒有帶進新矛盾。審查者不指定工具；把資料交給外部模型前，先取得使用者對資料範圍、接收方及用途的授權。AGY 其餘四項非阻塞建議維持待確認，交使用者決定。

### Security 階段

#### 第 1 輪（對象 v17，只審 v12–v17 改動）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-27 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 資料範圍 | Design.md v17、Review.md、planning.md、AGENTS.md、`Agents/permissions.md`、`Agents/system-architecture.md`；程式證據一律 `git show be94cf4:<path>` |
| 提示／結果 | [review_prompt_security_v17.md](review_prompt_security_v17.md) · [review_result_security_v17.md](review_result_security_v17.md) |
| 結論 | **結論：有條件通過**。無阻擋，兩項重要、一項次要。SEC2、SEC3 維持；SEC1 需補第 1 項才涵蓋 LRC 讀取 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | SE17#1 | 重要 | LRC 界線檢查和開檔分開，檢查後被替換檔案或重解析點就能讀到界外（TOCTOU，審查者標為推測情境） | `be94cf4` `commands.rs:1017-1023` 直接 `fs::read(lrc)`；`open_with.rs:226-262` 的 `open_validated_file` 會回傳持有的 handle，`:265-289` 有 `get_final_path_from_handle` 可用。成立 | 已修（v18：§4.5 LRC 開檔與界線檢查，同 handle 驗證後只讀該 handle） |
| 2 | SE17#2 | 重要 | LRC 讀取和解析沒有上限，持 DB 鎖時讀全檔；`parse_lrc` 每個時間標記都複製一次文字，會放大 | `be94cf4` `commands.rs:1021` 全檔讀入、`:1043-1044` `text.clone()` 逐標記複製；`get_lyrics_cmd` 在 `:400` 起持 `db_lock`。成立 | 已修（v18：§4.5 讀取與解析上限，鎖外讀檔） |
| 3 | SE17#3 | 次要 | `scan_path_key` 轉小寫：在設定成大小寫敏感的資料夾，CUE 只引用 `Album.flac`，也會把沒被引用的 `album.flac` 排除掉。屬功能問題，沒有越界讀檔 | Design.md §4.3 v17 的鍵轉換規則；`be94cf4` `scanner.rs:228-230` 保留原字串。成立 | 已修（v18：§4.3 路徑鍵不轉小寫，先解析磁碟真實檔名） |

問答要點：T2 SQL 只有 `song_id` 用參數，其餘是固定字面值，可回滾；但交易外的 missing 更新（`scanner.rs:234-240`）不在同一交易，不能說「整次掃描都會回滾」。T4 互不巢狀持鎖的規則足以避免交接鎖和槽鎖倒置；完整 `file_path` 長度建議在鎖外建立並限制。T5 安裝分支仍取經 `open_validated_file` 驗證的 `PreparedTrack`（`playback_pipeline.rs:2260-2268`），`next_identity.file_path` 只用來判定，不會繞過 SEC2。

使用者 2026-11-27 同意三項都修進 v18，Security 只複查這三項。

#### 第 2 輪（對象 v18，只核對 SE17#1–#3 與 v18 衍生問題）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-27 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_security_v18.md](review_prompt_security_v18.md) · [review_result_security_v18.md](review_result_security_v18.md) |
| 結論 | **結論：有條件通過**。無阻擋，兩項重要。SE17#1 部分關閉（待 SE18#1），SE17#2、SE17#3 關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | SE18#1 | 重要（推測情境） | LRC 最終路徑只做「在掃描根目錄內」的包含檢查，沒有規定最終目標和根目錄本身都必須是本機磁碟；根目錄若被換成指向網路分享的符號連結，包含檢查仍會通過 | `be94cf4` `open_with.rs:154-159` 只對輸入路徑查磁碟類型；`:112` 拒絕所有 `\\` 開頭字串，因此 `\\?\` 形式的最終路徑不能直接再交給 `validate_local_path`；`db.rs:835-844` 原樣回傳根目錄。成立 | 已修（v19：§4.5 第 3 步，最終目標與根目錄都檢查本機固定或可移除磁碟） |
| 2 | SE18#2 | 重要（推測） | 鎖外讀檔後重新取鎖時沒有重新檢查狀態；若讀檔期間使用者貼上歌詞、改偏移或重掃清快取，舊的檔案歌詞會被無條件寫回覆蓋 | `be94cf4` `commands.rs:389-395` `save_lyrics_cmd`、`:427-433` `set_lyrics_offset_cmd` 可在期間寫入；`db.rs:777-785` `save_lyrics` 先刪後插。審查者指出同步 command 預設在主執行緒執行，基準未必能重現此交錯。成立（條件性） | 已修（v19：§4.5 寫回前同鎖重查） |

問答要點：`FILE_SHARE_READ` 加上同一 handle 的最終路徑驗證，可消除原本重開檔的空窗；handle 路徑不要再 `canonicalize`，根目錄可以，兩側統一成 `\\?\C:\...` 形式後按 `Path` 元件比對。列目錄找真實檔名不需要固定上限，但列舉失敗要拒絕該引用並記錯，不能當成找不到而寫 `missing=1`。

使用者 2026-11-27 同意兩項都修進 v19，第 3 輪只複查這兩項；若第 3 輪仍只提重要項，交使用者決定是否結束設計審查。列目錄失敗的處理一併寫入 v19（§4.3 步驟 4 第 5 點）。

#### 第 3 輪（對象 v19，只核對 SE18#1、SE18#2）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-27 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_security_v19.md](review_prompt_security_v19.md) · [review_result_security_v19.md](review_result_security_v19.md) |
| 結論 | **結論：通過**。無新發現；SE17#1、SE18#1、SE18#2 關閉。審查者註明這是設計契約層級的判定，不代表實作或執行期驗證 |

---

## 實作審查（實作後）

實作紀錄：草稿（依 v11 的未提交實作）已備份到 repo 外 `../_backup/cue_draft_backup_v11/` 後捨棄，依 v19 重新實作。實作者為 OpenCode（第 1 階段先用 `nvidia/nvidia/nemotron-3-ultra-550b-a55b`，後續 `opencode/big-pickle`），主導者逐輪讀 diff、自行執行測試。實作審查前作者自測：`cargo test --release` 114 passed、`node --test "src/player/*.test.mjs"` 5 passed。

### Spec 階段

#### 第 1 輪（對象：工作區相對 `be94cf4` 的差異）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-28 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 資料範圍 | `git diff be94cf4 -- src-tauri src`、`src-tauri/src/cue.rs`、Design.md v19、planning.md、AGENTS.md、`Agents/` |
| 提示／結果 | [review_prompt_impl_spec_r1.md](review_prompt_impl_spec_r1.md) · [review_result_impl_spec_r1.md](review_result_impl_spec_r1.md) |
| 結論 | **結論：不通過**。阻擋 3、重要 6、次要 1 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IS1#1 | 阻擋 | 串流下一軌沒有安裝流程：`stream_install_ready` 被設定但無人消費，`install_stream_source`／`take_stream_meta` 沒有呼叫者 | `rg` 確認兩函式無呼叫者；`be94cf4` 的 `player.rs` 也沒有消費端，屬既有缺口。是否串流依**整個檔案**長度判定（`playback_pipeline.rs:2613`，>15 分鐘），整軌 rip 幾乎都是串流，因此直接影響 AC2。成立 | 已決定（v20 §4.4.1 延續解碼），待實作 |
| 2 | IS1#2 | 阻擋 | `FILE` 大小寫與磁碟不同時，虛擬 `path` 用宣告大小寫建立、`file_path` 用真實檔名，播放端嚴格比對而拒絕 | `cue.rs:355` 以宣告路徑組 `path`；`scanner.rs:424` 只改 `file_path`；`commands.rs:38` 字串比對。成立 | 已修（`scanner.rs:427-430` 以解析後真實路徑同時重建虛擬 `path` 與 `file_path`；測試斷言 `#` 前段＝`file_path`＝磁碟大小寫且通過 `validate_virtual_track_path`） |
| 3 | IS1#3 | 阻擋 | FFmpeg 分軌的軌快照以實體路徑當識別，seek 重建時 `load_at` 因缺 `#曲號` 被拒，錯誤被吞 | `player.rs:649-653` 傳 `file_path` 給 `prepare_ffmpeg_track`；`:884` `let _ = self.load_at(&snapshot.path, …)`。成立 | 已修（`ffmpeg_track_paths` 分開虛擬識別與實體開檔路徑；`restart_from` 用 `seek_reload_path`，失敗寫 `log_line` `SEEK_LOAD_ERR`；新增 `ffmpeg_cue_track_snapshot_keeps_virtual_identity_for_seek`） |
| 4 | IS1#4 | 重要 | 記憶體末軌（`end_ms=0`）實際 EOF 交接繞過 Q6 停頓 | 審查者引 `playback_pipeline.rs:930-938`、`:1569-1574`，待核對 | 已決定全修（v20），待實作 |
| 5 | IS1#5 | 重要 | 缺 `INDEX 01` 的軌靜默以 0 入庫；單軌時間格式錯誤讓整份 CUE 解析失敗 | 審查者引 `cue.rs:144-188`，待核對 | 已決定全修（v20），待實作 |
| 6 | IS1#6 | 重要 | CUE 原始檔先整份 `fs::read` 才檢查 1 MiB 上限，不是有界讀取 | 審查者引 `cue.rs:63-67`，待核對 | 已決定全修（v20），待實作 |
| 7 | IS1#7 | 重要 | 資料夾分類計數 `folder_facets` 沒有排除被隱藏的整軌列 | `extras.rs:93-106` `SELECT path FROM songs` 無排除條件。成立 | 已決定全修（v20），待實作 |
| 8 | IS1#8 | 重要 | 測試未完整對應 §11：GBK／Shift-JIS 只有 ASCII、缺 BOM、串流安裝只測旗標、無歌單重掃測試 | 審查者引 `cue.rs:477-503`、`db.rs:1226`，待核對 | 已決定全修（v20），待實作 |
| 9 | IS1#9 | 重要 | 末軌 prepare／seek 未依曲長限制上界（`track_duration_ms` 固定傳 0） | 審查者引 `models.rs:455`、`player.rs:512`，待核對 | 已決定全修（v20），待實作 |
| 10 | IS1#10 | 次要 | Design §12 變更清單漏列 Cargo.toml、Cargo.lock、audio_decode.rs、main.rs、open_with.rs | 成立 | 已修（Design v20 §12 補列） |

#### v20 設計複審 第 1 輪（只審 v20 改動，三階段合併送審）

使用者 2026-11-28 決定：IS1#1 改為「同檔相鄰分軌延續解碼」、IS1#4–#9 全修。Design.md 改為 v20 後送審。

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_design_v20.md](review_prompt_design_v20.md) · [review_result_design_v20.md](review_result_design_v20.md) |
| 結論 | Spec 有條件通過、**Code 不通過**、Security 通過 → **結論：不通過** |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | DV20-S1 | 重要 | 非相鄰串流下一軌的風險寫成「短暫斷點」太輕，實際可能一直停在等待 | 安裝方法無呼叫者、前端只依 `play_seq` 換歌。成立 | 已修（v21：§4.4.1 第 6 點、§9） |
| 2 | DV20-S2 | 重要 | 新測試無法判定「沒有重播或缺段」 | 成立 | 已修（v21：§11 改以連續解碼為對照、分界非區塊對齊） |
| 3 | DV20-C1 | 阻擋 | 串流軌延續後對外 `song_id` 仍為 0：`get_current_song_id()` 只讀 `TrackChain` | `player.rs:444-452`、`:395`。成立 | 已修（v21：§4.4.1 第 3 點「對外身分來源」） |
| 4 | DV20-C2 | 阻擋 | `push_boundary` 沒有消費端，做不到「聲音到界才歸零」 | `playback_pipeline.rs:520-526` 只追加。成立 | 已修（v21：撤回該承諾，與來源位置超前的既有契約一致） |
| 5 | DV20-C3 | 阻擋 | seek 後前端不會重送待播：epoch 重送包在換歌分支內；prepare 不遞增 epoch | `Shell.tsx` 約 794–855 行；`player.rs:557` 只在 load 遞增。成立 | 已修（v21：§4.4.1 第 5 點） |
| 6 | DV20-C4 | 重要 | `TrackChain::next()` 拿不到 `gap_ms` | `TrackChain` 欄位核對。成立 | 已修（v21：§4.4.2 第 1 點加自動交接政策） |
| 7 | DV20-C5 | 重要（推測） | 回呼端寫 `Playing` 可能覆蓋命令執行緒剛設的 `Paused` | 成立（未實測） | 已修（v21：§4.4.2 第 2 點比較後設定） |

#### v21 設計複審 第 2 輪（只核對第 1 輪發現）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_design_v21.md](review_prompt_design_v21.md) · [review_result_design_v21.md](review_result_design_v21.md) |
| 結論 | **結論：不通過**。阻擋 1（由 3 降為 1）、重要 2。S2、C2、C4、C5 關閉；S1、C1、C3 未完全關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | DV21-1 | 阻擋 | 對外身分優先取 `current_identity` 後，gap=0 的一般自動交接（`TrackChain` 檔尾直接接走 → `sync_identity()`）不會更新 `current_identity`，會發布舊歌曲 | `rg` 確認只有 `player.rs:540`（載入）與 `playback_pipeline.rs:298/304`（安裝／測試輔助）寫入；`sync_identity()` 內沒有任何 `current_identity`。成立。另：這也讓目前已實作的 Q6 判定在一般無縫交接後讀到舊身分，屬現有程式的潛在缺陷 | 已修（v22：§4.4.1 `commit_current_identity`） |
| 2 | DV21-2 | 重要 | 重送檢查移出換歌分支後，換歌輪 `enqueueNext` 已送出待播卻沒確認 epoch，同一輪會再送一次 | `Shell.tsx:750-754` `enqueueNext` 送出後只更新 pending、不更新 `nextClearEpochRef`。成立 | 已修（v22：§4.4.1 第 5 點） |
| 3 | DV21-3 | 重要 | §11「串流軌交接（背景開流→安裝→無縫）」測試列與「本期不做串流安裝」矛盾 | 成立 | 已修（v22：§11 改列） |

依專案規則（同一階段連續兩輪仍有阻擋即停止並交使用者），Code 設計複審暫停於 v21，交使用者決定。使用者 2026-11-28 選擇：修成 v22 後送第 3 輪，只核對這 3 項，通過才實作。

#### v22 設計複審 第 3 輪（只核對 DV21-1～3）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_design_v22.md](review_prompt_design_v22.md) · [review_result_design_v22.md](review_result_design_v22.md) |
| 結論 | **結論：有條件通過**。無阻擋。DV21-2、DV21-3 關閉；DV21-1 原缺口已補，剩 1 項重要 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | DV22-1 | 重要（推測） | `commit_current_identity` 無條件清 `next_identity`：取出 B 後、提交 B 前，命令執行緒寫入的新待播 C 可能被誤清 | `playback_pipeline.rs:1571-1573` 取走預載後釋放槽鎖，`:932-937` 之後才 `sync_identity()`；`player.rs:1375-1387` 可在其間寫入。屬並行時序推導，未動態重現 | 已修（v23：使用者 2026-11-29 選定「配對才清」，§4.4.1 第 3 點清除規則、§11 補測試列；待第 4 輪核對） |

B2、B3 修正後作者自測：`cargo test --release` 116 passed、`node --test` 5 passed（2026-11-28）；2026-11-29 接手時重跑，結果相同。IS1#1 做法與 IS1#4–#9 已於 2026-11-28 由使用者決定（見「v20 設計複審 第 1 輪」），依 Design v20–v23 實作。

需實機驗收（審查者列出）：AC1 真實 FLAC＋Big5 CUE 掃描；AC2 停頓 0／非 0、長整軌串流、接他檔、末軌回首軌；AC3 起點非零分軌的拖曳、歌詞點選、偏移、重啟恢復；AC4 歌單加入後改 CUE 重掃；AC6 release exe 內前端資產核對。

#### v23 設計複審 第 4 輪（只核對 DV22-1）

使用者 2026-11-29 選定 DV22-1 做法：自動交接配對 `(token, song_id)` 才清待播，load／prepare／seek 維持無條件清除；改 v23 後只送 DV22-1 複審，通過就實作。

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_design_v23.md](review_prompt_design_v23.md) · [review_result_design_v23.md](review_result_design_v23.md) |
| 結論 | **結論：有條件通過**。無阻擋。新待播 C 的誤清缺口已補，剩 1 項重要 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | DV23-1 | 重要（推測） | v23 寫「重送沿用同 token」與現況不符；重送 B 換新 token 會被當成新待播保留，且重送另啟的準備結果可能再入槽造成重播 | `Shell.tsx:840-849` 重送時 `requestedTokenRef + 1`，成立；`player.rs:1377-1389` 每次 SetNext 都登記並啟動準備；`playback_pipeline.rs:2516-2519` 完成即入槽。v23 前提錯誤，屬作者疏失 | 已修（v24：重送沿用 `pending.token`；SetNext／入槽／提交三處以同 `(token, song_id)` 去重，鎖序交接鎖 → 槽鎖；§11 補測試列） |

#### v24 設計複審 第 5 輪（只核對 DV23-1）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_design_v24.md](review_prompt_design_v24.md) · [review_result_design_v24.md](review_result_design_v24.md) |
| 結論 | **結論：有條件通過**。無阻擋。重要 2、次要 1。前端沿用 token 不影響換歌判定（`tokenSongRef` 只寫不讀、換歌依 `song_id`＋`play_seq`）；單曲循環再排同曲會配新 token，不受同身分忽略影響 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | DV24-1 | 重要（推測） | 槽內去重以待播配對成功為前提：重送 B 已入槽、C 已登記但尚未清槽時提交 B，配對失敗而留下 B | `player.rs:1377-1383` 登記身分與協調器操作分開，時序可成立。並行推導，未動態重現 | 已修（v25：提交時槽內同身分項目一律移除，保留真正的 C） |
| 2 | DV24-2 | 次要 | §4.4 舊規則「不在持交接鎖時取槽鎖」與 v24 巢狀順序互斥 | `Design.md` §4.4 鎖順序條目。成立 | 已修（v25：改為只允許 §4.4.1 列出的兩處短臨界區） |
| 3 | DV24-3 | 重要 | 槽鎖內呼叫 `log_line`（寫檔、取輪替鎖），巢狀後提交端可能持交接鎖等待 I/O | `playback_pipeline.rs:2463-2466、2502-2505` 持槽鎖呼叫 `log_line`。成立 | 已修（v25：臨界區不寫 log、不析構；`set_next`／`clear_next` 改釋放槽鎖後記錄） |

v24 起連續兩輪無阻擋，依使用者「通過就實作」的決定，v25 吸收上表後進入實作，DV24-1～3 於實作審查 Code 階段一併核對，不再另開設計複審。

#### 第 2 輪（對象：v25 實作，工作區相對 `be94cf4`）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-11-29 |
| 實作者 | OpenCode `opencode/big-pickle`（八批），主導者逐批讀 diff、自行重跑測試 |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_spec_r2.md](review_prompt_impl_spec_r2.md) · [review_result_impl_spec_r2.md](review_result_impl_spec_r2.md) |
| 作者端驗證 | `cargo test --release` 143 passed、`node --test` 6 passed、`tsc --noEmit` 通過、`npx tauri build` 成功且 exe 內含 `index-BzOLptGj.js` |
| 結論 | **結論：不通過**。阻擋 1、重要 4。IS1#2、#3、#4、#6、#7、#10 關閉；IS1#1 以 v20 替代方案關閉；IS1#5、#8、#9 部分關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IS2#1 | 阻擋 | 身分時長把 DB 分軌曲長當成整檔曲長傳給 `cue_duration_ms`，末軌（`end_ms=0`）被扣成 0，延續到末軌後進度條與 seek 上界失效 | `player.rs:559`、`:1405` 第三參數傳 `track_duration_ms`／`cue_duration_ms`，而 `models.rs` `cue_duration_ms` 第三參數語意是整檔曲長。成立（第五批之一實作錯置） | 已修（`models.rs` `cue_track_duration_ms`；`player.rs` 兩處改用；第 3 輪確認關閉） |
| 2 | IS2#2 | 重要 | 停頓安裝提交 `current_identity` 後未同步 `now_seq／now_token`，對外發布可能短暫混用 A 的序號與 B 的歌曲 ID | `install_next_track` 只呼叫 `commit_current_identity`，序號要等下次取樣經 `sync_identity` 才更新；`publish()` 分別讀 song_id 與 atomics。成立 | 已修（`published_identity()`，`publish()` 三者同源；第 3 輪部分關閉，餘項見 IS3#1／IS3#2） |
| 3 | IS2#3 | 重要 | 單軌時間錯誤後 `current_track=None`，該軌後續 TITLE／PERFORMER 被當成專輯層級欄位，污染其他軌 | `cue.rs:222-228` 設 None、`:191-208` 改寫 `sheet_title`／`sheet_performer`。成立 | 已修（`cue.rs` `skipping_rejected_track`；第 3 輪確認關閉） |
| 4 | IS2#4 | 重要 | 拖放未入庫音檔直接用 `resumeToken.current` 載入，未配發新 token | `Shell.tsx:1187-1188`。成立（第六批之二保留了原行為） | 已修（`Shell.tsx` `issueLoadToken()` 三處共用；第 3 輪確認關閉） |
| 5 | IS2#5 | 重要 | §11 多列只有部分覆蓋（晚到直接載入、load 身分一致、epoch 三入口、安裝後發布等缺呼叫路徑測試） | 審查者逐列對照表。成立；部分只能實機驗收 | 已修／部分轉實機驗收（補路徑測試；見 Design §15；第 3 輪部分關閉，餘項見 IS3#1／IS3#2） |

依專案規則（同一階段連續兩輪仍有阻擋即停止並交使用者），實作審查 Spec 暫停於第 2 輪，交使用者決定。2026-11-29 已提出建議（①～⑤ 全修、第 3 輪只核對這 5 項）；使用者未在時限內回覆，依使用者既定偏好（預設照建議進行）先交 OpenCode 修正，第 3 輪送審前可由使用者改變決定。修正後作者自測：`cargo test --release` 149 passed、`node --test` 6 passed、`tsc --noEmit` 通過。

#### 第 3 輪（只核對 IS2#1–#5）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_spec_r3.md](review_prompt_impl_spec_r3.md) · [review_result_impl_spec_r3.md](review_result_impl_spec_r3.md) |
| 結論 | **結論：不通過**（審查者判定），但**無阻擋**，重要 2。IS2#1、#3、#4 關閉；IS2#2、#5 部分關閉。另確認無其他曲長參數錯置、正式 SetNext 路徑 seq 一律非 0 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IS3#1 | 重要（時序推測） | 暫停中停頓安裝 B 後 seek，`restart_from` 讀舊 atomics，把 B 提交成 A 的序號／token | `player.rs` `restart_from` 讀 `now_seq()/now_token()`；暫停時 `next()` 不取樣、不經 `sync_identity`。成立 | 已修（`seek_identity()` 優先取 `current_identity`；測試 2 項；151 passed） |
| 2 | IS3#2 | 重要 | IS2#5 剩餘呼叫路徑缺口未在 §15 逐項交代 | 成立 | 已修（Design §15 新增「自動測試未涵蓋的呼叫路徑」表，逐項列驗證方式） |

第 3 輪已無阻擋；兩項重要已修。依使用者「照建議往下做」的偏好，Spec 階段到此結束，進入實作審查 Code 階段；IS3#1 的修正與 §15 表由 Code 階段一併核對。

### Code 階段

#### 第 1 輪（對象：v25 實作＋Spec 第 2、3 輪修正）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_code_r1.md](review_prompt_impl_code_r1.md) · [review_result_impl_code_r1.md](review_result_impl_code_r1.md) |
| 結論 | **結論：不通過**。阻擋 2、重要 4、次要 1。鎖序未見反向；身分三路徑一致；延續交接配對規則與逐樣本測試成立 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IC1#1 | 阻擋（時序推測） | 相鄰待播晚到只在 SetNext 當下抽樣狀態，音訊端隨後才進 WaitingForNext 時永久等待 | `player.rs` SetNext 分支只檢查一次 `playback_state()`；音訊端 `try_continue_adjacent` 失敗到寫 WaitingForNext 之間無同步。成立 | 已修（`take_late_adjacent_load` 每次 tick 檢查；失敗清待播＋遞增 epoch）；待第 2 輪核對 |
| 2 | IC1#2 | 阻擋 | 去除開頭靜音後來源游標未補裁掉的時間，CUE 終點判定錯位、可能先 EOF | `player.rs:696-733` `collect_pcm_limit` 裁切後 `set_source_position_ms(absolute_ms)` 未加偏移。成立 | 已修（`effective_silence_removal`：CUE 分軌不去除靜音，四路徑共用）；待第 2 輪核對 |
| 3 | IC1#3 | 重要 | 停頓安裝新管線後 `sync_identity` 再對新重取樣器排尾補零 | `install_next_track` 未同步 atomics → 首樣本觸發 `sync_identity` → `flush_tail()`；rubato `process_partial(None)` 補零。成立（`be94cf4` 既有路徑，本任務使用更頻繁） | 已修（`has_consumed_input`；零樣本 23016 → 0）；待第 2 輪核對 |
| 4 | IC1#4 | 重要 | 音訊回呼同步寫檔與析構（含 FFmpeg 來源 cancel 等待） | `commit_current_identity`、`try_continue_adjacent`、`install_next_track` 的 `set_stream_source(None)`。成立，與 Design §4.4.1 鎖規則不符 | 已修（`PlaybackCore.deferred` 回收佇列，命令迴圈 tick 排空）；待第 2 輪核對 |
| 5 | IC1#5 | 重要 | 重送移出換歌分支後，手動載入可能復活舊待播；`await` 後無條件寫回 | `Shell.tsx` `playSong` 未清 `nextRequestedRef`。成立 | 已修（手動載入清待播、`pollBusyRef`、`resendPendingIfNeeded` 核對後寫回）；待第 2 輪核對 |
| 6 | IC1#6 | 重要 | `parse_msf` 乘加溢位 | `cue.rs:333-343` 未用 checked 運算。成立 | 已修（checked 運算）；待第 2 輪核對 |
| 7 | IC1#7 | 次要 | 前端原始碼字串斷言無法證明行為 | 成立 | 已修（行為測試）；待第 2 輪核對 |

另：問答 5 指出 `gap_ms == 0` 的等待分支不消費晚到預載（`be94cf4` 既有），一併修正（v26 第 5 點）。修正後作者自測：`cargo test --release` 160 passed、`node --test` 6 passed、`tsc --noEmit` 通過。


#### 第 2 輪（只核對 IC1#1–#7）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_code_r2.md](review_prompt_impl_code_r2.md) · [review_result_impl_code_r2.md](review_result_impl_code_r2.md) |
| 結論 | **結論：不通過**。阻擋 1（`be94cf4` 既有前端缺陷）、重要 3。IC1#1、#2、#3、#4（原路徑）、#7、問答 5 關閉；IC1#5、#6 未關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IC2#1 | 阻擋 | 手動點播後從不排入下一首：`playSong()` 先設 `activeRef`，換歌分支要求 `song_id !== activeRef`，`enqueueNext` 只在該分支 | `Shell.tsx:605`、`:812-843`；`be94cf4` `Shell.tsx:596、797、825` 相同。成立，屬既有缺陷，但會讓手動點第 1 軌後 CUE 分界停住（AC2） | 已修（`manualLoadTokenRef`＋`shouldHandleTrackChange`）；第 3 輪部分關閉，餘項見 IC3#1／IC3#2 |
| 2 | IC2#2 | 重要（時序推測） | `enqueueNext()` await `playerSetNext(C)` 期間手動載入 D，返回後無條件寫回 C | `Shell.tsx:768-770`。成立 | 已修（`commitEnqueueIfCurrent` 世代核對）；第 3 輪部分關閉，餘項見 IC3#1／IC3#2 |
| 3 | IC2#3 | 重要 | `parse_msf` 毫秒換算超出 `i64` 範圍時浮點轉型飽和、仍回 Ok | `cue.rs:342-349`。成立 | 已修（整數 checked 換算）；第 3 輪確認關閉 |
| 4 | IC2#4 | 重要 | 命令執行緒同步析構 FFmpeg 來源，`cancel()` 最長可等 10＋30 秒，期間命令無法處理 | `player.rs:1148-1156`、`playback_pipeline.rs:2747-2775`。成立（未量測） | 已修（常駐回收工作者）；第 3 輪確認關閉 |

依專案規則（同一階段連續兩輪仍有阻擋即停止並交使用者），實作審查 Code 暫停於第 2 輪，交使用者決定。
2026-11-29 已提出建議（①～④ 全修；① 依程式註解 SP3 原意改由新 play_seq 觸發，手動點播也計入播放紀錄）；使用者未在時限內回覆，依既定偏好先交 OpenCode 修正，送第 3 輪前可由使用者改變決定。修正後作者自測：`cargo test --release` 162 passed、`node --test` 6 passed、`tsc --noEmit` 通過。


#### 第 3 輪（只核對 IC2#1–#4）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_code_r3.md](review_prompt_impl_code_r3.md) · [review_result_impl_code_r3.md](review_result_impl_code_r3.md) |
| 結論 | **結論：不通過**（審查者判定），**無阻擋**，重要 2。IC2#3、#4 關閉；IC2#1、#2 部分關閉。回收工作者無退出卡住或永久洩漏 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IC3#1 | 重要（時序推測） | 換歌分支在 `songPlayed`／`getLyrics` await 期間被手動點播搶先，`enqueueNext` 才取樣世代，仍替舊歌排下一首 | `Shell.tsx:845-858`、`nextResend.ts:89-96`。成立 | 已修（第 4 輪確認關閉） |
| 2 | IC3#2 | 重要 | 同曲重新載入失敗時快照仍帶新身分與手動 token，前端誤記播放並排下一首 | `player.rs` `load_at` 先提交身分再開檔，失敗不撤回。成立 | 已修（`loaded_token`；第 4 輪回歸見 IC4#1，已修） |


#### 第 4 輪（只核對 IC3#1–#2）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_code_r4.md](review_prompt_impl_code_r4.md) · [review_result_impl_code_r4.md](review_result_impl_code_r4.md) |
| 結論 | **結論：不通過**（審查者判定），**無阻擋**，重要 1。IC3#1 關閉；IC3#2 原問題已由 `loaded_token` 擋住，但新增的提前清除分支造成回歸。確認自動換歌不被世代誤擋、`loaded_token` 只在載入成功後設定 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | IC4#1 | 重要（時序推測） | 「快照有錯誤且 `loaded_token` 不符就清手動 token」會被舊錯誤快照誤觸發，成功重試漏掉換歌副作用 | `Shell.tsx:827-832`；舊錯誤要到下次成功安裝才清除。成立 | 已修（照審查者建議刪除該分支；失敗 token 因 `loaded_token` 不會等於它而不會誤觸發；補重試成功測試；`node --test` 6 passed、`tsc` 通過） |

IC3#1、#2 狀態：IC3#1 關閉；IC3#2 於 IC4#1 修正後關閉（依審查者所給修法）。Code 階段自第 3 輪起已無阻擋，最後一項重要依審查者建議修正，Code 階段到此結束，進入 Security 階段。

### Security 階段

#### 第 1 輪（對象：Code 階段結束時的實作）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r1.md](review_prompt_impl_security_r1.md) · [review_result_impl_security_r1.md](review_result_impl_security_r1.md) |
| 結論 | **不通過**：阻擋 1、重要 3、次要 1。播放路徑前綴比對、FFmpeg 參數、LRC 讀取、未新增 command／capability 確認無問題 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | ISE1#1 | 阻擋 | 大小寫解析在安全驗證前 `read_dir`＋逐一 `is_file()`，惡意 UNC `FILE` 會先觸發遠端列舉 | `scanner.rs:415、474-479` 早於 `:433` 驗證。成立 | 已修（字串前置拒絕＋界線＋本機驗證後才列舉，只對檔名相符者查屬性）；後續輪次再補強，見 ISE2#1～ISE5 |
| 2 | ISE1#2 | 重要（競態推測） | FFmpeg 預載改傳原始路徑，不再用 handle 最終路徑（`be94cf4` 有） | `playback_pipeline.rs:3214、3220`。成立，本任務回歸 | 已修（持有 handle 取最終路徑並確認本機）；第 2 輪部分關閉，見 ISE2#2 |
| 3 | ISE1#3 | 重要 | 99 軌上限在全部累積後才檢查 | `cue.rs`。成立 | 已修（第 100 個 TRACK 即整份拒絕、錯誤筆數受限）；第 2 輪確認關閉 |
| 4 | ISE1#4 | 重要 | 回收佇列 Track／Source 無上限 | `playback_pipeline.rs` `defer_*`、`player.rs` 無界 channel。成立（條件性） | 已修（`reclaim_inflight` 上限 4、`pending_preload`、tick 補發）；第 2 輪部分關閉，見 ISE2#3 |
| 5 | ISE1#5 | 次要 | 目錄列舉 `entries.flatten()` 吞掉逐項錯誤 | `scanner.rs:476`。成立 | 已修（逐筆 `Result`，任一錯誤拒絕該引用）；第 2 輪確認關閉 |

#### 第 2 輪（只核對 ISE1#1–#5）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r2.md](review_prompt_impl_security_r2.md) · [review_result_impl_security_r2.md](review_result_impl_security_r2.md) |
| 結論 | **不通過**：阻擋 1、重要 3。ISE1#3、#5 關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | ISE2#1 | 阻擋 | 重解析點導向網路：字串檢查擋不住本機目錄下的連結 | `scanner.rs` 大小寫解析。成立 | 已修（解析後以 handle 最終路徑驗證）；第 3 輪未關閉，見 ISE3#1 |
| 2 | ISE2#2 | 重要 | 最終路徑失敗退回原始路徑；長檔背景開流未持有 handle | `playback_pipeline.rs`、`player.rs`。成立 | 已修（失敗即拒絕、`PreparedTrack.file_handle`＋`OwnedHandleStream`）；第 3 輪確認關閉 |
| 3 | ISE2#3 | 重要 | 滿載的新 SetNext 沒有取消舊預載 | `player.rs`、`playback_pipeline.rs`。成立 | 已修（先失效舊請求再檢容量）；第 3 輪確認關閉 |
| 4 | ISE2#4 | 重要 | `pending_preload` 取消與 Ignored 語義不完整 | `player.rs`。成立 | 已修（共同取消路徑、Ignored 保留、補發前核對）；第 3 輪部分關閉，見 ISE3#2 |

#### 第 3 輪（只核對 ISE2#1–#4）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r3.md](review_prompt_impl_security_r3.md) · [review_result_impl_security_r3.md](review_result_impl_security_r3.md) |
| 結論 | **不通過**：阻擋 1、重要 1。ISE2#2、#3 關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | ISE3#1 | 阻擋 | 本機驗證只查葉節點重解析屬性，祖先連結可能導向網路；且位置晚於 `path_within_roots` 的 `exists/canonicalize` | `open_with.rs:225-226`、`scanner.rs`。成立 | 已修（逐層 handle 驗證、不經 `path_within_roots`）；第 4 輪未關閉，見 ISE4#1、#2 |
| 2 | ISE3#2 | 重要 | `SetMode` 取消待播未清 pending、身分、世代 | `player.rs`。成立 | 已修（`cancel_next_for_mode_change`；補發比對協調器實際世代）；第 4 輪確認關閉 |

#### 第 4 輪（只核對 ISE3#1–#2 及 ISE2#3、#4 補強）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r4.md](review_prompt_impl_security_r4.md) · [review_result_impl_security_r4.md](review_result_impl_security_r4.md) |
| 結論 | **不通過**：阻擋 2。ISE3#2 及 pending 取消相關項關閉 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | ISE4#1 | 阻擋 | 驗證仍晚於會跟隨連結的 `exists/canonicalize` | `scanner.rs:415、426`、`open_with.rs:157、291`。成立 | 已修（`validate_declared_path_safety` 置於列舉前；移除 `exists()`，由磁碟根逐層向下）；第 5 輪未完全關閉，見 ISE5#1 |
| 2 | ISE4#2 | 阻擋 | 以 `OPEN_REPARSE_POINT` 開啟只驗到連結本身，未驗目標 | `open_with.rs:178-220`。成立 | 已修（`validate_reparse_target` 讀目標並驗證）；第 5 輪未完全關閉，見 ISE5#2 |

#### 第 5 輪（只核對 ISE4#1–#2）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r5.md](review_prompt_impl_security_r5.md) · [review_result_impl_security_r5.md](review_result_impl_security_r5.md) |
| 結論 | **不通過**：阻擋 2 |

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| 1 | ISE5#1 | 阻擋 | 重解析目標的祖先未逐層驗證 | `open_with.rs:264-279`。成立 | 已修（`validate_local_components`，目標同樣從根逐層驗證，共用深度上限 8）；第 6 輪確認關閉 |
| 2 | ISE5#2 | 阻擋 | 無法驗證時仍回傳成功（非 `NotFound` 錯誤、`read_link` 錯誤被吞） | `open_with.rs:207-212、264-265`。成立 | 已修（只有 `NotFound` 視為缺檔；確認是重解析點卻讀不到目標即拒絕）；第 6 輪確認關閉 |

#### 第 6 輪（只核對 ISE5#1–#2）

| 項目 | 紀錄 |
| --- | --- |
| 審查者與工具 | Codex CLI 0.163.0，`codex exec -m gpt-6.1-sol --sandbox read-only -c model_reasoning_effort=high` |
| 提示／結果 | [review_prompt_impl_security_r6.md](review_prompt_impl_security_r6.md) · [review_result_impl_security_r6.md](review_result_impl_security_r6.md) |
| 結論 | **通過**，無發現。審查者註明為靜態核對，未實測 Windows ACL 與實際連網 |

流程備註：Security 第 1–5 輪各有阻擋，依 AGENTS.md「阻擋問題修完才進下一階段」逐輪修正重送，至第 6 輪通過。（先前此處誤記「連續兩輪有阻擋須停下」為 AGENTS 規則，AGENTS.md 並無此條，已更正。）


## 修正追蹤表

| 來源 | 原編號 | 修正動作 | Design.md 對應位置 | 狀態 |
|------|--------|----------|-------------------|------|
| Spec v1 | SC1 | 補齊 file_path 欄位、模型、遷移、查詢 | §2 R3、§4.2、§12 db.rs/models.rs | 已修正 |
| Spec v1 | SC2 | 曲庫查詢加 WHERE cue_path IS NULL | §2 R4、§4.2 查詢、§12 db.rs | 已修正 |
| Spec v1 | SC3 | 解析 CUE 直接建立虛擬曲目、upsert 不覆蓋 missing | §2 R5、§4.3 掃描流程、§12 scanner.rs | 已修正 |
| Spec v1 | SC4 | 掃描階段以解析結果為準 upsert、增減軌差異處理 | §2 R6、§4.3 重掃相容、§12 scanner.rs | 已修正 |
| Spec v1 | SC5 | 統一對外介面用相對時間、內部轉絕對 | §2 R8、§4.4 Seek/載入時間基準、§12 player.rs | 已修正 |
| Spec v1 | SC6 | 串流軌完整交接流程：預載→背景開流→安裝→身分交接 | §4.4 串流軌完整交接流程、§12 playback_pipeline.rs | 已修正 |
| Spec v1 | SC7 | 維護 source_position_ms（TrackResampler 輸入端已消費來源幀數）、不受變速影響 | §4.4 來源位置定義、§12 playback_pipeline.rs/player.rs | 已修正 |
| Code v6 | CC1 | 跨執行緒完整中繼資料傳遞：command 查 DB、PreparedTrack 全塞入 | §2 R3、§4.4 載入虛擬曲目、§12 commands.rs/playback_pipeline.rs | 已修正 |
| Code v6 | CC2 | seek 雙重鎖修正：先取資料釋放鎖、串流用 PreparedTrack | §4.4 Seek 雙重鎖問題修正、§12 player.rs | 已修正 |
| Code v6 | CC3 | 終點提前檢查：TrackResampler::process 內層讀取前檢查 | §4.4 播放結束判定提前檢查、§12 playback_pipeline.rs | 已修正 |
| Code v6 | CC4 | 串流交接原子同步：PendingStreamInstall 結構體、同一鎖 | §4.4 串流軌交接原子同步、§12 playback_pipeline.rs | 已修正 |
| Code v6 | CC5 | 曲庫全視圖排除實體檔：所有查詢統一 WHERE path NOT IN | §4.2/§4.3 曲庫查詢、§12 db.rs/extras.rs | 已修正 |
| Code v6 | CC6 | CueSheet 保留 cue_path、Map value 直接保留 | §4.1 CueSheet 加 cue_path、§4.3 掃描流程 | 已修正 |
| Code v7 | CC1 | 統一 command 查 DB→PrepareRequest→PreparedTrack 資料鏈、移除 load_at 查 DB | §4.4 載入虛擬曲目、§12 commands.rs/playback_pipeline.rs/models.rs | 已修正 |
| Code v7 | CC3 | 邊界檢查移至 next_playing 拉取前、TrackResampler 僅累計 source_position_ms | §4.4 播放結束判定提前檢查、§12 playback_pipeline.rs | 已修正 |
| Code v7 | CC4 | 串流交接 req_gen 啟動時捕獲、同一鎖核對/安裝/提交、禁止完成時重讀世代 | §4.4 串流軌交接原子同步、§12 playback_pipeline.rs/next_track.rs | 已修正 |
| Code v7 | CC5 計數 | 搜尋 total 計數同步套用排除條件 | §4.2/§4.3 曲庫查詢、§12 db.rs | 已修正 |
| Code v8 | CC1 | PlayerCommand::{Load,Prepare,SetNext} 全路徑攜帶完整中繼、commands.rs 確定修改 | §4.4 載入虛擬曲目、§12 commands.rs/models.rs/playback_pipeline.rs | 已修正 |
| Code v8 | CC4 | deliver_stream_result 雙重核對（入槽前與安裝前）、禁止過期結果覆蓋 | §4.4 串流軌交接原子同步、§12 playback_pipeline.rs/next_track.rs | 已修正 |
| Code v8 | 文字同步 | TrackResampler::process 內層邊界檢查 → next_playing 拉取前檢查 | §4.4 播放結束判定、§12 步驟清單/變更清單 | 已修正 |
| Security v10 | SEC1 | 掃描目錄邊界檢查加入正規化（消除 `..`、解析重解析點）、區分合法缺檔與安全驗證失敗 | §4.3 掃描整合、§12 scanner.rs | 已修正 |
| Security v9 | SEC2 | 播放路徑以 DB file_path 為唯一來源、全路徑重新驗證 | §4.4 載入虛擬曲目、§12 commands.rs/player.rs | 已修正 |
| Security v11 | SEC3 | 每個虛擬曲目保留所屬 CueSheet 的 `cue_path`、不可統一取第一份；掃描流程型別與 `cue_path` 賦值同步修正 | §4.1 CUE 解析器、§4.3 掃描整合、§12 cue.rs/scanner.rs | 已修正 |

---

## 審查指令模板（供獨立審查者使用，不限工具）

### 設計審查 Spec 階段（v2）

```
# P1-4 CUE整軌 Design v2 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v2)

## v1→v2 修正摘要
| 原阻塞 | 修正位置 | 核心修正 |
|--------|----------|----------|
| SC1：file_path 缺失 | §2 R3、§4.2、§12 | 新增 file_path 欄位、模型、遷移、查詢 |
| SC2：實體檔未隱藏 | §2 R4、§4.2 | 曲庫查詢加 WHERE cue_path IS NULL |
| SC3：缺檔建立、missing 被清除 | §2 R5、§4.3 | 解析直接建立虛擬曲目、upsert 不覆蓋 missing |
| SC4：重掃不更新 | §2 R6、§4.3 | 掃描階段以解析結果為準 upsert、增減軌差異處理 |
| SC5：seek 反向換算缺失 | §2 R8、§4.4 | 統一對外介面用相對時間、內部轉絕對 |
| SC6：串流交接不完整 | §4.4 串流軌完整交接流程 | 預載→背景開流→安裝→身分交接完整流程 |
| SC7：輸出樣本≠來源位置 | §4.4 來源位置追蹤 | 維護 source_position_ms、不受 RateStage 影響 |

## 審查重點
確認上述 7 項阻塞是否在設計契約層級關閉。重點核對：
1. file_path 是否完整串聯（DB→模型→掃描→播放）
2. 曲庫查詢排除條件是否正確且不影響 get_song 單筆查詢
3. missing 欄位語義是否一致（掃描決定、upsert 保留、重掃同步）
4. 相對/絕對時間轉換在 load_at/prepare/seek/position_ms/lyrics 全鏈路一致
5. 串流軌交接的 gen 核對、舊來源截斷、緩衝處理
6. source_position_ms 在 TrackResampler/DspSource/OutputProxy 傳遞正確性
```

### 設計審查 Code 階段（v6）

```
# P1-4 CUE整軌 Design v6 — Code 設計審查請求

## 背景
同 Spec 階段。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v6)

## 關鍵實作檔案
- `src-tauri/src/cue.rs`（新建）
- `src-tauri/src/db.rs`（Schema 遷移、upsert、查詢）
- `src-tauri/src/scanner.rs`（掃描整合）
- `src-tauri/src/playback_pipeline.rs`（PreparedTrack、TrackChainItem、PlaybackCore 擴充）
- `src-tauri/src/player.rs`（load_at、position_ms、duration_ms、publish、seek）
- `src/types.ts`（前端 Song 介面）

## 審查重點
1. cue.rs 解析器：編碼嘗試順序、錯誤處理、邊界格式容錯、路徑解析安全性
2. db.rs：ensure_song_columns 四欄、upsert_song 參數順序與 missing 保留、song_from_row 索引對齊、查詢 WHERE 條件
3. scanner.rs：CUE 檔收集時機、虛擬曲目建立邏輯、實體檔略過條件、diff_songs 相容性、missing 決定點
4. playback_pipeline.rs：file_path/cue_start_ms/cue_end_ms 在 TrackChain 交接時正確傳遞、source_position_ms 累計邏輯、串流安裝流程
5. player.rs：load_at 解析虛擬曲目 path、從 DB 讀取 file_path/start_ms/end_ms、相對轉絕對位置計算、position_ms/duration_ms 相對時間、seek 反向轉換
6. 執行緒安全：跨執行緒存取 cue_start_ms/end_ms/source_position_ms 是否有競態
```

### 設計審查 Security 階段（v6）

```
# P1-4 CUE整軌 Design v6 — Security 設計審查請求

## 背景
同 Spec 階段。

## 威脅面
1. CUE 檔路徑遍歷：`FILE` 指向相對路徑可能跳出掃描資料夾
2. 惡意 CUE 內容：超大檔案、深層巢狀、編碼炸彈
3. 虛擬曲目 path 注入：`實體檔#track_index` 是否可能被竄改
4. 重掃時 id 穩定性：是否有路徑讓既有記錄被刪除重建

## 審查重點
1. cue.rs：路徑解析時是否使用 `validate_local_path` 驗證實體檔在允許目錄內
2. scanner.rs：CUE 解析錯誤是否記錄但不阻塞整體掃描
3. db.rs：虛擬曲目 path UNIQUE 約束、upsert 不會因 path 衝突改寫錯誤記錄
4. player.rs：load_at 從虛擬曲目 path 解析實體檔時是否再次驗證路徑
```

---

## 設計審查總結（截至 v11）

**設計審查三階段結論：**

| 階段 | 版本 | 結論 | 備註 |
|------|------|------|------|
| Spec | v2 | 通過 | SC1–SC7 全部關閉 |
| Code | v8 | 通過 | CC1–CC6 全部關閉，**設計契約層級通過** |
| Security | v11 | **通過** | SEC1–SEC3 全部關閉，SEC3 來源歸屬矛盾修正、**設計契約層級通過** |

**截至 v11 的判定**：Spec、Code、Security 三階段皆通過。v12 的判定見上方獨立複查紀錄。

## 設計審查總結（截至 v19）

| 階段 | 版本 | 審查者 | 結論 | 備註 |
|------|------|--------|------|------|
| Spec | v15 | Codex `gpt-6.1-sol` | 通過 | v12-S1～S3 關閉；次要 S15#1 於 v16 修正 |
| Code | v16 | Codex `gpt-6.1-sol` | 有條件通過 | 無阻擋；重要 C16#1 與可行性問答 Q1–Q7 於 v17 吸收 |
| Security | v17 → v19 | Codex `gpt-6.1-sol` | 通過（第 3 輪） | SE17#1–#3、SE18#1–#2 全數關閉 |

**判定**：設計審查三階段皆完成，Design.md v19 可作為實作依據。仍待使用者決定的：AGY 非阻擋建議第 3 項（合法缺檔邊界、圖表對齊），使用者已選不修。
