# P1-4 CUE整軌 Design v8 — Code 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v8)

## 關鍵實作檔案
- `src-tauri/src/cue.rs`（新建）
- `src-tauri/src/db.rs`（Schema 遷移、upsert、查詢）
- `src-tauri/src/scanner.rs`（掃描整合）
- `src-tauri/src/playback_pipeline.rs`（PreparedTrack、TrackChainItem、PlaybackCore 擴充）
- `src-tauri/src/player.rs`（load_at、position_ms、duration_ms、publish、seek）
- `src/types.ts`（前端 Song 介面）

## 審查重點
1. cue.rs 解析器：編碼嘗試順序、錯誤處理、邊界格式容錯、路徑解析安全性
2. db.rs：ensure_song_columns 四欄、upsert_song 參數順序與 missing 保留、song_from_row 索引對齊、查詢 WHERE 條件與計數查詢同步排除
3. scanner.rs：CUE 檔收集時機、虛擬曲目建立邏輯、實體檔略過條件、diff_songs 相容性、missing 決定點
4. playback_pipeline.rs：file_path/cue_start_ms/cue_end_ms 在 TrackChain 交接時正確傳遞、source_position_ms 累計邏輯、串流安裝流程（deliver_stream_result 入槽前與安裝前雙重核對 req_gen）、邊界檢查在 next_playing 拉取前
5. player.rs：load_at 解析虛擬曲目 path、從 PlayerCommand 讀取 file_path/start_ms/end_ms 等完整中繼資料、相對轉絕對位置計算、position_ms/duration_ms 相對時間、seek 反向轉換
6. 執行緒安全：跨執行緒存取 cue_start_ms/end_ms/source_position_ms 是否有競態