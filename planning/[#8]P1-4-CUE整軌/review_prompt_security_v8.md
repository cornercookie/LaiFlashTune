# P1-4 CUE整軌 Design v8 — Security 設計審查請求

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