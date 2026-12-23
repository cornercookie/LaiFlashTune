# [#14] P2-3 書籤：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#14] P2-3；`planning.md`；`planning/P2-library-playlists/Design.md` 第 3 項 |
| 基準 | `main@40c4582` |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：在目前播放位置加書籤；側欄「書籤」檢視點一下就從書籤位置開始播；可以改名、刪除；歌曲標成缺檔時書籤保留，歌曲真的刪除時一起刪掉。
- 範圍：`db.rs`（`bookmarks` 表與 CRUD、`delete_song` 一併刪）、`models.rs`（`Bookmark`）、`commands.rs`（4 個 command）、`src/player/Bookmarks.tsx`、`Shell.tsx`。
- 快捷鍵：本項只提供 `addBookmarkHere`（Shell 內的函式，已用 ref 包好）；綁定按鍵在 P2-6 做，因為 P2-6 依賴本項（P2 預審 #5）。

## 2. 圖

```mermaid
sequenceDiagram
  participant U as 使用者
  participant FE as Shell.tsx
  participant DB as SQLite
  participant AE as AudioEngine
  U->>FE: 右鍵「在目前位置加書籤」或頁尾書籤鍵
  FE->>DB: add_bookmark_cmd(songId, positionRef)
  DB-->>FE: id（標籤預設「曲名 h:mm:ss」）
  U->>FE: 書籤檢視點一下
  FE->>DB: get_song_cmd(song_id)
  FE->>AE: player_prepare(path, id, position_ms, token)
  FE->>AE: player_play
  Note over FE,AE: 不用 player_load＋seek：load 會立刻從頭播，先漏出聲音（business-logic.md）
```

## 3. 現況（`40c4582`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 從指定位置播放 | 工作階段恢復用 `player_prepare(path, id, positionMs, token)` 停在位置不出聲（`Shell.tsx` 啟動流程）；引擎 `Prepare` 是 `LocalLoadAction::Prepare`，載入中按 Play 會改寫播放意圖（`player.rs:3862–3878`） | prepare 之後馬上 play 就會從那個位置開始 |
| 刪除歌曲 | `db::delete_song` 手動刪歌詞、播放歷史、歌單項目 | 一併刪書籤；表上另有 `ON DELETE CASCADE` |
| 缺檔 | `missing=1` 只標記，不刪列 | 書籤自然保留 |

## 4. 做法與實作步驟

1. `db.rs`：`init_db` 加 `bookmarks(id, song_id, position_ms, label, created_at)`、`idx_bookmarks_song`；`add_bookmark`（歌曲不存在就拒絕；位置夾到 ≥ 0；標籤去空白、最多 200 字，空白時用「曲名 位置」）、`list_bookmarks`（附曲名、歌手、路徑、缺檔、長度，新的在上）、`rename_bookmark`、`delete_bookmark`；`delete_song` 一併刪書籤。
2. command：`add_bookmark_cmd`、`list_bookmarks_cmd`、`rename_bookmark_cmd`、`delete_bookmark_cmd`，登錄到 `build.rs`、capability、`main.rs`。
3. 前端：側欄「書籤」；`BookmarksView` 列出位置、標籤、曲名歌手，缺檔的劃線且不能點；改名、刪除。`Shell` 的 `playAt(song, ms)` 用 `manualPrepareAndPlay`（跟 `manualLoad` 同一套 token 與待確認機制）；右鍵選單只在對正在播放的那一首按右鍵時出現「在目前位置（mm:ss）加書籤」；頁尾多一個書籤鍵；電台不能加。

## 5. 資料變更

- 新表 `bookmarks`、索引 `idx_bookmarks_song`。

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 在 2 小時錄音的 1:23:45 加書籤，關掉重開後點書籤，從 1:23:45 開始播 | `p23_bookmark_lifecycle_missing_keeps_delete_removes`：寫入、關閉連線、重開資料庫讀回位置 5,025,000ms 與預設標籤「兩小時錄音 1:23:45」。從該位置播放走既有的 `player_prepare` 路徑（工作階段恢復同一條）；在 Windows 上實際點書籤聽到 1:23:45 要使用者確認 |
| AC2 | 歌曲標成缺檔時書籤保留 | 同一測試：`mark_missing_songs` 後仍在，`missing = 1` |
| AC3 | 歌曲刪除時一起刪掉書籤 | 同一測試：`delete_song` 後表是空的 |
| AC4 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

## 7. 風險

- 加書籤用的是前端 250ms 輪詢到的位置，最多差約 0.25 秒。
- 從書籤播放時，播放清單只放那一首（跟右鍵開啟檔案一樣），下一首依播放模式處理。
