唯讀靜態審查完成，未修改檔案、未執行建置或測試；作者端測試結果未獨立重跑。重點檔案審查前後雜湊一致。以下 `Design.md` 均指 `planning/[#8]P1-4-CUE整軌/Design.md` v25。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | `src-tauri/src/playback_pipeline.rs:1134–1162`；`src-tauri/src/player.rs:1468–1475` | **相鄰待播晚到仍有永久等待的競態（時序推測，未動態重現）。** 音訊端判定沒有 B 後，命令端才登記 B；此時狀態仍是 `Playing`，所以不預載、也不直接載入。音訊端接著排尾並進入等待，之後沒有可安裝項目。 | `Design.md:333` 要求晚到相鄰待播直接載入。`try_continue_adjacent()` 失敗與寫入 `WaitingForNext` 之間沒有同步；命令端只檢查一次狀態。`:903–909` 只能取槽，無法處理只有 `next_identity` 的 B。 | 將「來源已不能延續」的狀態與待播登記同步；音訊端封閉來源後，可靠通知命令端執行晚到載入，避免依單次狀態抽樣決定。 |
| 2 | 阻擋 | `src-tauri/src/player.rs:696–733`；`src-tauri/src/playback_pipeline.rs:2068–2071、2182–2189` | **去除開頭靜音後，來源游標沒有補上裁掉的時間。** 實際音訊已前進，CUE 終點判定卻仍從未裁切的起點計數，會延遲換身分、讀過分界；裁切後剩餘樣本不足目前分軌長度時，甚至先 EOF，無法延續到 B。 | `Design.md:267–270、349–354` 要求依實際來源位置截斷。`collect_pcm_limit()` 已裁切樣本，但 `set_source_position_ms(absolute_ms)` 未加 `leading_frames`；後續只累計保留下來的 frame。例：2 秒來源、A 終點 1.5 秒、裁掉前 0.7 秒，剩餘 1.3 秒，游標到不了 A 終點。 | 將裁切的來源 frame 偏移納入絕對游標；尾端裁切也要明確處理跨分軌終點／EOF 的交接。保留原始來源時間座標。 |
| 3 | 重要 | `src-tauri/src/playback_pipeline.rs:561–564、1179–1180、1261–1274、2101–2148` | **安裝 B 後，`sync_identity()` 會把新建、尚未輸入樣本的 B 重取樣器當成舊軌排尾，產生額外補零。** 此為靜態呼叫路徑推導，未量測實際斷點長度。 | `Design.md:343–345、481` 要求安裝後正常出聲並維持交接行為。安裝未同步 atomics，因此 B 第一個樣本觸發 `sync_identity()`；其中先 `flush_tail()`。本機 `rubato-0.16.2/src/lib.rs:148–166` 確認 `process_partial(None)` 會補零。`boundary_different_file_without_gap…` 在 `:4623–4627` 只檢查身分提交後 4,000 個樣本，可能仍全是 A 的尾端，沒有確認已聽到 B。 | 分開「安裝新管線」與「鏈自行換軌」的同步流程，避免再次排空新重取樣器；驗證必須涵蓋 B 真正開始出聲後的區段。 |
| 4 | 重要 | `src-tauri/src/playback_pipeline.rs:372–381、1018–1021、553、1224–1225` | **音訊回呼仍執行同步記錄與資源析構。** 離開交接鎖／槽鎖後直接 `drop`，並不等於交給回收執行緒；相鄰交接每次都寫檔。新增的截斷來源也會在回呼中析構舊串流。 | `Design.md:330` 明訂「來源交回收」，`:645` 也承認尚未完成。`open_with.rs:659–676` 的記錄包含檔案 I/O、輪替鎖；`audio_decode.rs:758–760` 的 FFmpeg 來源析構會呼叫 `CancelHandle::cancel()`，後者在 `playback_pipeline.rs:2613–2641` 包含等待。 | 將取出的 `PreparedTrack`、舊來源與記錄事件送往非音訊執行緒；擴充既有 `RecycleItem`，並避免佇列滿時退回同步析構。實際卡頓時間仍需量測。 |
| 5 | 重要 | `src/player/Shell.tsx:602–626、804–810、840–865` | **重送移出換歌分支後，手動載入可能復活舊待播。** A 留下待播 B，使用者手動載入 D；`playSong()` 沒有清除／重新計算 `nextRequestedRef`，且先把 `activeRef` 設為 D，輪詢因此不進換歌分支，卻會因載入造成的 epoch 變化重送 B。另有 `await` 完成後覆寫較新 pending 的交錯風險（後者為時序推測）。 | `Design.md:263、334–335` 要求保留佇列順序並重送有效待播。`:856` 等待期間沒有世代守衛，`:858–865` 隨後無條件寫回 captured pending 與 epoch；250 ms 非同步輪詢也未排除重疊執行。 | 將 pending 綁定目前載入身分／世代；手動載入時失效並重算。輪詢避免重疊，所有 `await` 後的寫回先核對世代與 pending 是否仍相同。 |
| 6 | 重要 | `src-tauri/src/cue.rs:333–343` | **時間換算可整數溢位，錯誤軌不會走拒絕流程。** 分鐘可解析成任意非負 `i64`，但乘法、加法沒有檢查。 | `Design.md:109–110` 要求時間錯誤隔離。`9223372036854775807:00:00` 能通過欄位檢查，`:341` 的乘法溢位；一般 release 設定下可繞回負值，仍以 `Ok(ms)` 回傳。 | 使用 `checked_mul`／`checked_add`，溢位回傳 `InvalidTimeFormat`，沿用既有單軌拒絕流程。 |
| 7 | 次要 | `src/player/nextResend.test.mjs:24–32、98–106` | **原始碼字串斷言不能證明分支位置或非同步行為。** 註解位置被當成換歌分支結束；即使重送仍在該分支內，也可能符合這些斷言。 | `Design.md:556、559、643` 的目標包含實際重送次數及 token 行為。測試沒有執行輪詢／`enqueueNext`，無法攔住第 5 項，也容易因註解或排版變更誤報。 | 以可控制 Promise 完成順序的行為測試驗證重送；字串斷言僅保留為輔助檢查。 |

1. **鎖序：** 指定兩把鎖未發現反向取得；`commit_current_identity`、`accept_completion` 都是 `fade_gate → slot`。未見新增的 `track_chain → fade_gate` 或 `fade_gate → track_resampler／eq_processor／playback_state`。`register_next` 目前 closure 的 atomic 取號不會形成鎖循環；它也包含字串配置，應保持短小。`OutputProxy` 的既有 `core_lock` 仍包住整段取樣。

2. **音訊阻塞：** 不完全符合設計，見第 4 項。`try_continue_adjacent` 各把鎖依序釋放；`set_rg_context` 本身是欄位更新，但同步寫檔、來源取消與大型配置釋放仍會阻塞回呼。

3. **延續交接：** 提交 B 時保留新待播 C、移除槽內重送 B 的配對規則成立。輸入緩衝跨界保留符合連續解碼；`process()` 每完整原生 frame 才推進位置，未見區塊級讀過界。`seq/token` 就地更新後能避免誤觸 `sync_identity`。但去除靜音破壞來源座標，見第 2 項；`norm_gain` 與靜音計數仍保留原來源值，並未重算成 B 的獨立結果。

4. **身分一致性：** Load／Prepare／SwitchLoad 都傳指定 seq/token；seek 優先取 `seek_identity`，發布三個身分欄位同取 `published_identity`。共用 atomic 計數器的跳號不會自行造成誤判，前端比較的是是否不同。仍有前端 pending 生命週期問題，見第 5 項。

5. **停頓：** `gap>0` 的記憶體 EOF 已禁止鏈自行接走，安裝後也使用比較後設定恢復播放。非相鄰串流缺安裝流程是設計明列的既有排除項。`gap==0` 的等待分支仍不消費晚到預載（`playback_pipeline.rs:881–909`），本次新增分軌終點也可落入此路徑；相鄰晚到另有第 1 項競態。

另已確認 `skipping_rejected_track` 可隔離被拒軌的標題／演出者、`finalize_track` 不把缺 INDEX 當零、原始檔採上限加一有界讀取，`end_ms` 依下一個有效軌計算。延續測試的逐樣本比較具有實質作用；重複組裝中繼資料與 RG 更新目前未另列純風格問題。

結論：不通過

