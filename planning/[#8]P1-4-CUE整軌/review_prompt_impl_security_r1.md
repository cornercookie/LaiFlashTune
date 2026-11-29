# P1-4 CUE整軌 實作審查 — Security 階段（第 1 輪）

你是獨立的唯讀審查者。**全程只讀，不得修改 repo 任何檔案**（可執行唯讀 `git diff`、`rg`、讀檔、讀 `%USERPROFILE%\.cargo\registry\src\`；不要 cargo build/test、npm）。

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜式 Windows 音樂播放器，資料只寫在 exe 旁 `data/`，連網功能預設關閉。先讀 `AGENTS.md`、`Agents/permissions.md`、`Agents/system-architecture.md`。

## 審查對象
- 實作：工作區相對 `be94cf4` 的差異（`git diff be94cf4 -- src-tauri src`，加上未追蹤 `src-tauri/src/cue.rs`、`src/player/nextResend.ts`、`src/player/nextResend.test.mjs`）。其他 session 的舊腳本搬移、`planning/[#3]…/reviews/`、`scripts/archive/` 忽略。
- 依據：`planning/[#8]P1-4-CUE整軌/Design.md` v26（§4.1 解析資源限制、§4.2 歌詞快取、§4.3 掃描界線與大小寫解析、LRC 讀取 SE17／SE18 規則、§4.4.3）；設計階段 Security 審查 v17–v19 結論見 `Review.md`。

## 本階段只審 Security
威脅面：
1. **CUE 檔讀取**：`cue.rs` `parse_cue_file` 的 `File::open`＋`take(MAX_RAW_FILE_SIZE + 1)`、解碼後文字／欄位／曲目數上限、單軌錯誤隔離；惡意 CUE（極長行、大量 TRACK、`FILE` 指向 `..`、絕對路徑、UNC、裝置路徑 `\\.\`、替代資料流 `file:stream`、保留名稱 `CON`）
2. **掃描界線**：`scanner.rs` 對 CUE `FILE` 目標的驗證（`validate_local_path`、`path_within_roots`、重解析點、大小寫解析的目錄列舉）；缺檔標 `missing=1` 時的父目錄驗證；被引用整軌排除集合
3. **播放路徑**：`commands.rs` `playback_data_for_song_conn`／`validate_virtual_track_path`：前端傳入的虛擬 path 與 DB `file_path` 比對，能否被前端構造成開啟掃描界線外的檔案；`player.rs` `resolve_playback_path`、`ffmpeg_track_paths`
4. **子程序參數**：FFmpeg 分軌開流（`audio_decode.rs` `FfmpegStream::new_with_seek` 等）帶入的起點時間與路徑參數是否可被注入選項（例如以 `-` 開頭的檔名、`-protocol_whitelist` 仍在）
5. **LRC 讀取**：`commands.rs` `read_sidecar_lrc` 同 handle 驗證、本機磁碟限制、`MAX_LRC_*` 上限與 `parse_lrc` 輸出上限
6. **資源耗盡**：新增的回收佇列（`Deferred`，Track／Source 無上限、log 256 上限）、常駐回收工作者、命令迴圈每 tick 的 `take_late_adjacent_load`；前端輪詢
7. **log 內容**：新增 `log_line`／`defer_log` 是否寫入未清洗的使用者可控字串（CUE 標題、路徑）造成日誌注入或無限成長
8. Tauri capability／新增 command：本任務是否新增 command 或改了 `capabilities/default.json`、`build.rs`；若有，三處註冊是否一致

## 規則
- 每條發現須有證據：Design.md 行號 + 程式 `path:line`；無法核對者標「推測」。
- 嚴重度：阻擋／重要／次要。給具體緩解方式，不要泛用建議。

## 輸出格式
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`
表後逐項簡答 1–8。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`
