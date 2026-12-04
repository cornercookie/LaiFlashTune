# [#8]P1-4-CUE整軌 Design.md

> 支援以曲目索引檔（CUE）將單一整軌音檔呈現為多首虛擬曲目。每首虛擬曲目有自己的歌曲 ID 與播放區間，共用原始音檔。設計與實作紀錄合併於本文件，獨立審查紀錄見 [Review.md](Review.md)。

---

## 1. 文件資訊表

| 項目 | 內容 |
|------|------|
| 任務編號 | [#8]P1-4-CUE整軌 |
| 對應 Planning | [本任務規劃](planning.md)的預期行為與驗收條件 |
| 設計依據 | [P1 播放品質設計](../P1-playback-quality/Design.md#4-cue-整軌)第 4 項。依賴前期的無縫排入（P0-3） |
| 程式基準 | `be94cf4`（P1-3）。提交版將整軌顯示為單首。現有 CUE 工作區變更列於第 15 節 |
| 版本／狀態 | v27。移植至 v0.2.3 完成。實作審查 Code 第 3 輪通過、Security 第 7 輪通過。cargo test 272 passed、node 5 passed、cargo build --release 通過。AC1–AC4 實機驗收由使用者執行 |
| 建立時間 | 2026-11-26 |
| 更新時間 | 2026-11-29 |

---

## 2. 需求對照表

R1–R8 是本任務八項預期行為的對照編號。「現況」以提交版為準，工作區進度另見第 15 節。第 8 節的 AC1–AC6 對應 Planning 的六項驗收條件。

| 編號 | Planning 原文 | 現況 (`path:line`) | 設計決策 |
|------|---------------|-------------------|----------|
| R1 | 解析 FILE、TRACK、INDEX 01、TITLE、PERFORMER、REM GENRE/DATE | 提交版從音檔清單掃描（`scanner.rs:168`），無 CUE 解析器 | `cue.rs` 解析音檔路徑、曲號、起點、曲名、演出者、曲風及年份，輸出含曲目清單的 CUE 資料 |
| R2 | 編碼依序試 UTF-8（含 BOM）、Big5、GBK、Shift-JIS | 同上 | `cue.rs` 內部實作編碼嘗試順序，失敗則跳過該檔案並記錄錯誤 |
| R3 | `songs` 加 `cue_path`、`start_ms`、`end_ms`；一個實體檔對應多首虛擬曲目，path 用 `實體檔#曲號` 維持 UNIQUE，另存 `file_path` 指向實體檔 | `db.rs:56-83` 的 `songs` 表尚未包含四欄 | `db.rs:241` 的 `ensure_song_columns` 補四欄，`NewSong` 和 `Song` 同步更新 |
| R4 | 被 CUE 引用的整軌本身不出現在曲庫 | 掃描會把所有音檔入庫 | 掃描階段建立 CUE 參照的實體檔集合；曲庫查詢（`list_songs`/`search_songs`）以 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)` 排除被虛擬曲目引用的實體檔；`get_song(id)` 單筆查詢**不套用**此過濾；既有資料遷移時同步標記 |
| R5 | 資料夾裡有 .cue 就先解析；實體檔不見時，那幾首標成 `missing=1` | `scanner.rs:165-328` `scan_music_folders` | 解析 CUE 直接產生所有虛擬曲目（不依賴走訪實體檔）；實體檔存在性由 `validate_local_path` 判定，缺檔時 `missing=1`；**掃描決定 missing，upsert 在同一交易將該值寫入 INSERT／UPDATE** |
| R6 | CUE 改了要能重新掃描，但不能讓曲目 id 換掉（歌單、播放次數都靠 id） | `db.rs:268-373` `upsert_song` 以 `path` 做 UNIQUE key | 虛擬曲目 `path = "實體檔路徑#track_index"` 固定；掃描階段**先解析 CUE、再以解析結果為準 upsert**；`diff_songs` 比對時以此 path 為準；CUE 內容變更（增減軌、改標題/邊界）直接反映到 upsert 參數 |
| R7 | `load_at` 從 start_ms 開始，播到 end_ms 就算這首結束；同一個檔案的下一軌用無縫排入（P0-3）接上 | `player.rs:500` 的 `load_at` 支援起播位置，`playback_pipeline.rs:1207` 的 `TrackChain` 支援無縫接續 | 曲內時間 0 對應整軌的 `start_ms`。`PlaybackCore` 以來源位置比對結束邊界，再接上已預載的下一軌。串流軌經背景開流後安裝 |
| R8 | 進度條與歌詞以分軌內的時間顯示 | `EngineSnapshot.position_ms` 回傳絕對播放位置 | 統一規定：**對外介面（seek、prepare、progress、lyrics）皆用曲內相對時間**；`load_at`/`player_prepare` 接收相對時間，內部轉換為絕對 `position_ms = start_ms + relative_ms` 再解碼；`position_ms()` 回傳 `source_position_ms - start_ms`；歌詞同步同理 |

---

## 3. 架構變更圖

### CUE 從掃描到播放流程

```mermaid
flowchart TD
  S["收集掃描資料夾中的音檔與 CUE"] --> Q{"有 CUE 檔？"}
  Q -->|無| N["一般音檔照常入庫"]
  Q -->|有| P["依序解碼 CUE 並驗證實體路徑"]
  P -->|解析或安全驗證未通過| F["記錄錯誤並繼續掃描其他檔案"]
  P -->|合法音檔路徑| V["依實體路徑與曲號更新或建立虛擬曲目"]
  V -->|檔案不存在| M["標記缺檔，保留歌曲 ID"]
  V -->|檔案存在| K["曲庫顯示虛擬曲目，隱藏整軌"]
  K -->|選取歌曲| L["從分軌起點播放，回傳曲內時間"]
  L -->|到達分軌終點| X["依播放佇列無縫接續已預載的同檔相鄰下一軌"]
```

### 資料模型關係

```mermaid
erDiagram
  SONGS ||--o{ PLAYLIST_ITEMS : "以 song_id 引用"
  SONGS {
    i64 id PK
    string path UK "實體檔#track_index"
    string file_path "實體檔路徑"
    string cue_path "對應 .cue 路徑"
    i64 start_ms
    i64 end_ms
    i32 track_number
    i32 disc_number
    i32 missing
  }
  PLAYLIST_ITEMS {
    i64 song_id FK "歌曲 ID"
  }
```

一般曲目與虛擬曲目共用 `songs` 表。多首虛擬曲目可以有相同 `file_path`，各自保有供歌單引用的 `id`。

---

## 4. 詳細設計

**曲庫查詢全面排除實體檔（CC5）：**
- `list_songs`、`search_songs`、`get_songs`（分頁）、`search_songs_cmd`、**`songs_by_field`（歌手/專輯/曲風/資料夾檢視）、`library_facets`（分類計數）** 皆加入：
  ```sql
  WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)
  ```
- `get_song(id)` 單筆查詢**不套用**此過濾
- `extras.rs` 的 `songs_by_field`、`library_facets` 同步加入排除條件，並共用 `SONG_COLS` / `song_from_row`；`library_facets("folder")` 實際走 `folder_facets`，它的 `SELECT path FROM songs` 也要加同一排除條件（v20，IS1#7）

### 4.1 CUE 解析和來源辨識

依 UTF-8（含位元組順序記號，BOM）、Big5、GBK、Shift-JIS 順序解碼。`FILE` 指向實體檔，`TRACK` 指定曲號，`INDEX 01` 標記曲目起點。已建立的來源衝突規則對應歷史審查項目 CC6 與 SEC3。

```rust
pub struct CueSheet {
    pub file_path: String,     // FILE 指向的實體檔（相對/絕對路徑）
    pub cue_path: String,      // 來源 .cue 檔路徑
    pub tracks: Vec<CueTrack>,
}
```
- `parse_all_cues` 回傳 `HashMap<String, Vec<CueSheet>>`（key = 實體檔絕對路徑），value 為該檔案的所有 CueSheet（含來源 `.cue` 路徑）
- **來源衝突檢查（SEC3）**：
  1. **同一掃描批次內**：同一實體檔若有多份 CUE 且出現相同 `track.index`，**拒絕後來者**，保留第一份解析結果；記錄 `ScanError` 但不阻塞整體掃描
  2. **與 DB 既有列衝突**：upsert 前先查詢 DB 既有列的 `cue_path`；若既有 `cue_path` 不同於待寫入 `cue_path`，**拒絕更新**、保留既有列（`song_id`、`cue_path`、標題、邊界皆不變）；僅同來源（`cue_path` 相同）才允許更新標題、邊界與 `missing`；記錄 `ScanError`
- `build_virtual_tracks`：每個虛擬曲目從**其所屬 CueSheet** 取得 `cue_path`，**不可統一取第一份 CueSheet**

**CUE 解析資源限制與錯誤隔離：**
- **有界讀取**：`parse_cue_file` 限制原始檔案大小上限、解碼後文字總長、欄位長度、曲目數上限；超限直接拒絕該檔案並記錄 `ScanError`。原始檔以 `File::open` 後 `take(上限 + 1)` 讀取，讀到超過上限即拒絕，不得先整份讀入再比較（v20，IS1#6）
- **單軌錯誤（v20，IS1#5）**：某一軌缺 `INDEX 01`，或該軌 `INDEX 01` 時間格式錯誤，只拒絕那一軌並記 `ScanError`（含 `.cue` 路徑與曲號），同一份 CUE 的其他有效軌照常建立；不得把缺 `INDEX 01` 當成 0。只有檔案層級錯誤（編碼全失敗、超限、沒有 `FILE`、沒有任何有效軌）才拒絕整份
- **解析錯誤隔離**：編碼失敗、語法錯誤、安全驗證失敗、資源超限，**各 CUE 檔案獨立記錯、跳過不入庫**，不阻塞整體掃描；「盡量解析可用部分」僅指同一 CUE 內單軌錯誤不影響同 CUE 其他軌，**不得讓未驗證的部分結果進入 upsert**

### 4.2 資料庫變更 (`db.rs`)

**新增欄位（`ensure_song_columns`）：**
```rust
("file_path", "TEXT"),            // 虛擬曲目對應的實體檔路徑
("cue_path", "TEXT"),             // 來源 .cue 檔路徑
("start_ms", "INTEGER DEFAULT 0"),  // 虛擬曲目起始毫秒
("end_ms", "INTEGER DEFAULT 0"),    // 虛擬曲目結束毫秒（0 表檔案結尾）
```

**模型同步（`models.rs`）：**
```rust
// Song
pub file_path: Option<String>,   // 實體檔路徑（虛擬曲目才有值）
pub cue_path: Option<String>,
pub start_ms: i64,
pub end_ms: i64,
pub missing: i32,                // 0=存在、1=缺檔

// NewSong
pub file_path: Option<String>,
pub cue_path: Option<String>,
pub start_ms: i64,
pub end_ms: i64,
pub missing: i32,                // 掃描階段根據實體檔存在性決定
```

**`song_from_row` 讀取新增欄位（`db.rs:546-579`）：**
```rust
file_path: row.get(30)?,
cue_path: row.get(31)?,
start_ms: row.get(32)?,
end_ms: row.get(33)?,
missing: row.get::<_, Option<i32>>(34)?.unwrap_or(0),
```

**`upsert_song` 寫入新增欄位（`db.rs:268-373`）：** 在 UPDATE/INSERT 參數中加入對應值。**同一交易內：取得既有列 → 依實體檔存在性寫入 `missing`（0/1）；INSERT 亦同**。不單獨在 UPDATE 時保留，而是每次 upsert 依當前狀態寫入。

**查詢 `list_songs`、`search_songs` 的 SELECT 皆補上五欄，並加入：**
```sql
WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)
```
**排除被虛擬曲目引用的實體檔**；`get_song(id)` 單筆查詢**不套用**此過濾。

**計數一致性（CC5 修正）：** `search_songs` 的 `total` 計數查詢（現有 [db.rs:452](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:452>)、[db.rs:480](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:480>)）同樣套用 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)`，確保清單已隱藏整軌、總數亦不包含整軌。

**`diff_songs` 比對時**：以虛擬曲目 `path` 為準；既有記錄 UPDATE 時 `missing` 同樣依當前實體檔存在性寫入。

**重掃邊界變更時的歌詞快取（v12-S3）：** 沿用既有 `lyrics` 表的 `source`、`raw_lrc`、`offset_ms`（[db.rs:107](../../src-tauri/src/db.rs#L107)）。`raw_lrc` 存放歌詞行的 JSON 陣列（`be94cf4` 的 `db.rs:778` `save_lyrics`）。
- 重掃同一虛擬曲目時，寫入前比較新舊 `start_ms` 與 `end_ms`。
- 有變更時，在更新該曲目的同一交易內，只把該 `song_id` 且 `source = 'file'` 那一列的 `raw_lrc` 改成空陣列 `[]`，保留 `offset_ms`。
- `source = 'paste'` 的歌詞不動。
- 任一步失敗即回滾整筆交易。
- 清空後，`get_lyrics_cmd` 遇到空歌詞行會改讀檔案歌詞（`be94cf4` 的 `commands.rs:399-409`），依新邊界重算。

### 4.3 掃描整合 (`scanner.rs`)

**流程修改（`scan_music_folders`）：**

1. **第一階段收集檔案時**：同步收集所有 `.cue` 檔路徑
2. **解析所有 CUE**。掃描批次逐檔呼叫 `cue::parse_cue_file()`，將成功結果依實體檔絕對路徑彙整成 `HashMap<String, Vec<CueSheet>>`，同時累積各檔錯誤。每個 `CueSheet` 保留自身來源路徑。
3. **建立虛擬曲目集合**：對每個 CUE，依解析結果產生所有 `NewSong`（虛擬曲目），**不依賴走訪實體檔**
   - 虛擬曲目 `path = format!("{}#{}", physical_path, track.index)`
   - `file_path = physical_path`
   - `cue_path = 該 track 所屬 CueSheet.cue_path`
   - `start_ms = track.start_ms`
   - `end_ms = track.end_ms.unwrap_or(0)`
   - `track_number = Some(track.index as i32)`
   - 其餘中繼資料：優先用 CUE 的 TITLE/PERFORMER/GENRE/DATE，缺失才回落到檔案標籤
   - **實體檔存在性與安全驗證**。以 `validate_local_path` 檢查本機路徑，並在正規化解析路徑與重解析點後，按路徑元件核對是否位於允許的掃描資料夾內。合法且存在時寫入 `missing=0`，合法但缺檔時寫入 `missing=1`。網路路徑、越界或無法通過安全驗證的引用記錄 `ScanError`，略過該引用。掃描整軌排除清單使用通過檢查且已接受的引用。
4. **走訪音檔時**：
   - 若該檔案在 CUE 實體檔集合中 → **略過實體檔**，不入庫（虛擬曲目已在第 3 步建立）
   - 排除集合只取自步驟 3 已接受虛擬曲目的 `file_path`；若整份 CUE 均遭拒絕，該音檔照常掃描
   - **路徑鍵（C16 Q6；SE17#3 修正）**：基準走訪鍵是 `PathBuf::to_string_lossy()` 原字串（`be94cf4` `scanner.rs:228-230`），CUE 端的 `FILE` 由 `.cue` 所在目錄接上檔名，寫法和磁碟上的實際大小寫可能不同。**不轉小寫**，改為先找出磁碟上的真實檔名：
     1. 列出 `FILE` 所在目錄的項目，找檔名與 `FILE` 末段相同者。有大小寫完全相同的項目就用它
     2. 沒有完全相同、但不分大小寫恰好只有一個相符時，用該項目的真實檔名
     3. 不分大小寫有多個相符而沒有完全相同者時，視為來源不明確：該引用記 `ScanError` 並拒絕，整軌照一般音檔掃描
     4. 都找不到時依 §4.3 步驟 3 記為合法缺檔（`missing=1`）
     5. 列目錄本身失敗（權限、I/O 錯誤）時拒絕該引用並記 `ScanError`，不得當成找不到而寫 `missing=1`。名稱比對只用來找真實檔名，選出的路徑仍須通過 §4.3 步驟 3 的安全驗證
   - 新增共用函式 `scan_path_key(&Path) -> String`，只把 `/` 換成反斜線 `\`，**不改大小寫**。排除集合（以解析後的真實路徑建立）與音檔走訪比對都只用這個函式取鍵。`FILE` 中間的資料夾段若與磁碟大小寫不同，鍵會對不上，結果是整軌另外以一般音檔出現在曲庫；這是安全的失敗方向，不會誤藏其他檔案
   - 此鍵只用於集合比對，不取代 missing 範圍檢查使用的正規化界線檢查
   - 否則 → 照常入庫單一音檔（`missing = 0`）
5. **批次寫入**：單一交易內 upsert 所有虛擬曲目與一般音檔；每次 upsert 依實體檔存在性寫入 `missing`（0/1）
6. **重新掃描相容**：`diff_songs` 以虛擬曲目 `path` 比對；既有記錄 UPDATE 時 `missing` 同樣依當前實體檔存在性寫入；CUE 內容變更（增減軌、改標題/邊界）直接反映到 upsert 參數，既有 path 更新、新增 path 插入、舊 path（不在解析結果中）標 `missing=1`

**新增函式：**
```rust
fn parse_all_cues(cue_files: &[PathBuf]) -> HashMap<String, Vec<CueSheet>>
fn build_virtual_tracks(cue_sheets: &HashMap<String, Vec<CueSheet>>, folders: &[String]) -> Vec<NewSong>
fn physical_files_from_cues(accepted_tracks: &[NewSong]) -> HashSet<String>
```

### 4.4 播放邏輯 (`player.rs` + `playback_pipeline.rs`)

**載入虛擬曲目（CC1 修正 + SEC2）：**
- 前端呼叫 `player_load` / `player_prepare` / `player_set_next` 時傳入虛擬曲目 `song_id`
- `commands.rs`（確定修改）：在 `PlayerCommand::{Load, Prepare, SetNext}` 處理時查詢 DB，取得 `file_path`、`cue_path`、`cue_start_ms`、`cue_end_ms`、`track_number`、`disc_number`、`format`、`sample_rate`、`channels`、`replaygain_*` 等完整播放中繼資料，**塞入對應的 `PlayerCommand` 變體** 傳給背景執行緒
- `load_at(path, song_id, position_ms, play, rg)` 中的 `path` 為虛擬曲目 path（`實體檔#track_index`）
- `player.rs:526-532` 解析副檔名時，需從虛擬曲目 path 解析出實體檔副檔名（**以最後一個 `#` 分割，取後段作為 track_index，前段為實體檔路徑**，避免實體檔路徑本身含 `#`）
- **路徑來源與重新驗證（SEC2）**：CUE 曲目**以 `song_id` 查得的 DB `file_path` 為唯一來源**；拆分傳入的虛擬 `path` 取得的實體路徑若與 DB `file_path` 不一致，**拒絕載入並記錄錯誤**；載入、Prepare、預載及重新開流皆呼叫 `validate_local_path(DB_file_path)` 重新驗證實際開啟的實體路徑，不可僅驗證含 `#曲號` 的識別字串
- `PrepareRequest`（`be94cf4` `playback_pipeline.rs:2066`）新增上述分軌邊界與中繼欄位，**並由 `PlayerCommand` 直接填充**
- `load_at` / `prepare_track` **不再查 DB**，直接使用 `PlayerCommand` → `PrepareRequest` 傳遞的資料建構 `PreparedTrack`
- **跨執行緒傳遞**：command 查 DB → `PlayerCommand` 全塞入 → `PrepareRequest` → 背景執行緒 `prepare_track` 讀取 → `PreparedTrack` 產出 → 音訊執行緒接收；音訊執行緒**完全不存取 DB**

**`PreparedTrack` 新增欄位（`playback_pipeline.rs`）：**
```rust
pub struct PreparedTrack {
    // ...既有欄位...
    pub file_path: String,       // 實體檔路徑
    pub cue_path: String,        // 來源 .cue 檔路徑
    pub cue_start_ms: i64,       // 曲目起點，首軌可以是 0。由 CUE 來源判定曲目型態
    pub cue_end_ms: i64,         // 0 表播到檔案結尾
    pub track_number: Option<i32>,
    pub disc_number: Option<i32>,
    pub format: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
    pub replaygain_album_peak: Option<f32>,
}
```

**`TrackChainItem` 同步新增上述欄位。**

**Seek 雙重鎖問題修正（CC2）：**
- `restart_from` / `player_seek` 處理分軌邊界時，**先在鎖內取出所需資料（實體路徑、分軌起點/終點、歌曲身分），釋放鎖後再執行 `restart_from` 重建來源**
- 長檔串流分軌：seek 時直接使用 `PreparedTrack` 中的 `file_path`、`cue_start_ms`、`cue_end_ms`，**不依賴 `current_path`**（可能過期），避免雙重鎖與過期資料

**時間基準契約（關鍵，修正 SC5）：**
- **對外介面統一用曲內相對時間**：
  - `player_load`：不傳位置，隱含相對時間 0
  - `player_prepare(relative_ms)`：傳入相對時間
  - `player_seek(relative_ms)`：傳入相對時間
  - 前端進度條、歌詞同步：皆為相對時間
- **內部轉換**：解碼器接收**絕對解碼位置 = `cue_start_ms + relative_ms`**
  - `load_at` / `player_prepare` 內部計算：`absolute_ms = cue_start_ms + relative_ms.clamp(0, track_duration)`。`track_duration` 由命令攜帶：`cue_end_ms > 0` 時為 `cue_end_ms − cue_start_ms`，`cue_end_ms = 0`（末軌）時取 DB 的 `duration_ms`（掃描時已算成「檔案總長 − start_ms」）；都未知（0）時只限制下界（v20，IS1#9）
  - 傳給 `SymStream::open` / `FfmpegStream::open` 的 `position_ms` 為絕對位置
- **無「雙重加起點」**：呼叫端（前端、恢復邏輯）只傳相對時間；只有解碼器開啟時加上 `cue_start_ms`

**播放結束判定（`PlaybackCore::next()` / `OutputProxy::next()`）：**
- 維護 **來源截斷游標**（`source_truncation_cursor_ms`）：當前軌在來源檔案中的結束位置（`cue_end_ms`，0 表檔案結尾），用於觸發軌結束
- 維護 **來源位置**（`source_position_ms`）：TrackResampler 輸入端已消費的完整來源幀數換算毫秒
- 當目前軌有 `cue_end_ms > 0` 且 `source_position_ms >= cue_end_ms` → 視為軌結束
- 觸發 `TrackChain::take_next()`（`be94cf4` `playback_pipeline.rs:1272`）取下一軌（已由協調器預載）。`take_next()` 會先清掉舊軌，需要舊軌資料的判定都要在呼叫前完成
- 同一實體檔的下一虛擬曲目：協調器 `set_next` 時傳入相同 `file_path`、下一軌的 `cue_start_ms`/`cue_end_ms`
- **曲間停頓優先順序（Q6 已確認；v12-S1）**：自然播到分軌終點時，以下條件全部成立才算「相鄰分軌」，該交界直接接續，不插入曲間停頓：
  1. 前端選定的下一首同為虛擬曲目，且指向同一實體音檔
  2. 目前軌有明確終點（`end_ms > 0`）
  3. 下一首的 `start_ms` 等於目前軌的 `end_ms`
- 其他切歌沿用 P1-3 的停頓規則。判斷以前端選定的待播曲目為準，保留使用者的佇列順序與播放模式。
- 末軌以 `end_ms = 0` 表示檔尾，不符合條件 2；循環回首軌時套用原停頓設定。

**播放結束判定提前檢查（CC3 修正）：**
- **邊界檢查位置**：在 `PlaybackCore::next_playing()` **拉取來源之前**檢查 `source_position_ms >= cue_end_ms`
- `next_playing` 是實際從來源迭代器取樣的地方（現有 [next_playing:696](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/playback_pipeline.rs:696>)），`TrackResampler::process` 僅接收已讀出的單一 `f32`，不具備來源讀取權
- 到界後：**先依 §4.4.1 判斷是否為同檔相鄰分軌；是就改走「延續解碼交接」，不停止拉取。否則：停止拉取新來源資料 → 呼叫 `TrackResampler.flush_tail()` 排出重取樣尾端 → 將尾端送入 `RateStage` → 以空輸入 `flush=true` 排空 `RateStage` 殘餘 → 觸發 `TrackChain::take_next()`**
- **不再讀取界外資料**，避免下一分軌樣本混入管線導致重播
- `TrackResampler::process` 內層**不再負責邊界判定**，僅累計 `source_position_ms`（每消費一個 native frame 累計 1）

**串流軌交接原子同步（CC4 修正）：**
- `PendingStreamInstall` 結構體（含 `source`、`meta`、`req_gen`）在同一個 `Mutex` 保護下操作。這把鎖就是 `PlaybackCore.fade_gate: Arc<Mutex<FadeGate>>`（`be94cf4` `playback_pipeline.rs:152`），基準的 `FadeGate`（`models.rs:440-451`）已把 `pending_stream_meta`、`stream_gen`、`gap_remaining` 放在同一把鎖下，本任務新增的待播身分與停頓判定也放在這裡，下文稱「交接鎖」
- **背景開流前**：`set_next` 捕捉當前 `stream_gen` 作為 `req_gen`，**此值固定隨 `PrepareRequest` 傳給背景執行緒**，不得在開流完成後重新讀取
- **待播身分（v12-S2；C16#1 修正落點）**：播放器實際使用的協調器是 `playback_pipeline.rs` 內的 `NextCoordinator`（`be94cf4` `:2051`，由 `PlaybackCore` 在 `:144`/`:201` 持有，`player.rs:1293` 的 `SetNext` 透過 `engine.core.next_coordinator().set_next(...)` 呼叫）。`next_track.rs:311` 的同名型別在 repo 中沒有被引用，本任務不修改它
  - `FadeGate` 新增 `next_identity: Option<CueIdentity>` 與 `current_identity: Option<CueIdentity>`；`CueIdentity` 含 `song_id`、`token`、`file_path`、`cue_start_ms`、`cue_end_ms`、`is_cue`
  - `PlaybackCore` 新增 `set_next_identity(identity)` 與 `clear_next_identity()`，只在交接鎖內寫入，寫完立即釋放
  - `player.rs` 的 `SetNext` 處理順序：先呼叫 `set_next_identity`（釋放交接鎖）→ 再呼叫 `next_coordinator().set_next(...)` 啟動背景準備 → `set_next_token`。`ClearNext` 同理先 `clear_next_identity` 再 `clear_next`
  - **鎖順序**：不在持有協調器槽鎖時取交接鎖；持有交接鎖時取協調器槽鎖只限 §4.4.1「鎖規則」列出的兩處短臨界區（v25，DV24-2；`be94cf4` `:2215-2217` 原本完全不巢狀）；背景準備全程在鎖外
  - `current_identity` 在載入（`load_at`）、記憶體軌安裝（`install_next_track`，`be94cf4` `:331`）及串流安裝提交身分時更新，且**在 `take_next()` 清除舊軌前**完成相鄰判定，判定時讀的是舊軌的 `current_identity`
- 背景開流：`SymStream::open(file, cue_start_ms)` 從分軌起點開流
- 開流完成 → `deliver_stream_result` 在**同一鎖內**：
  1. **先核對 `req_gen == stream_gen`，通過才替換 `PendingStreamInstall` 槽位**；過期結果直接丟棄，不動既有有效結果
  2. 存入 `PendingStreamInstall`（含 `req_gen`、`cue_start_ms`/`cue_end_ms`）
- `poll_completion` / `OutputProxy::next()` 中的核對與安裝，**在同一個臨界區內**完成：
  1. 取出 `PendingStreamInstall`，**二次核對 `install.req_gen == stream_gen`**
  2. 核對通過 → **排出 TrackResampler 與 track_out 有效尾端** → **截斷舊來源** → **安裝新來源** → **提交歌曲身分**（`stream_song_id`、`stream_duration_ms`、`stream_seek_origin_ms`、`seq`、`token`）→ **遞增 `stream_gen`**
  3. 核對失敗（`req_gen != stream_gen`）→ 直接丟棄 `source`，不安裝
- `SetNext`/`ClearNext` 亦在同一鎖內遞增 `stream_gen`，使舊請求自動失效
- **停頓啟動前的相鄰判定（v12-S2）**：
  - 位置：`PlaybackCore::next()` 在 `WaitingForNext` 且 `gap_ms > 0`、設定 `gap_remaining` 之前（`be94cf4` `playback_pipeline.rs:567-573`）。此處已持有交接鎖，直接讀 `current_identity` 與 `next_identity` 套用 Q6 三條件，不另取其他鎖
  - **判定只做一次（C16 Q3）**：基準在 `gap_remaining == 0` 時每次都會重新填入停頓（`:571-573`），剩餘量 0 無法區分「還沒開始」和「已完成／已略過」。`FadeGate` 新增 `gap_decided_for: Option<(u64, u64)>`，鍵為（目前軌 `token`，待播 `token`）。鍵相同就沿用上次結果，不重新填入停頓；鍵不同才重新判定
  - **相鄰**：不設定 `gap_remaining`，直接走與停頓耗盡相同的安裝分支（`:577-609`）。此交界不建立淡入段；**不得用 0 ms 淡段代替略過**，因為那仍會分配新的 `fade_gen` 並產生完成通知；也不清除使用者其他操作建立的淡段
  - **不相鄰**：照 P1-3 設定 `gap_remaining`
  - 判定只用交接鎖內的待播身分，背景安裝尚未就緒也能判定
  - 待播被換掉時，`gap_decided_for` 的鍵不再相符而重新判定：新配對相鄰就停止剩餘停頓直接交接；不相鄰就沿用已在進行的停頓，不從頭重來
  - `gap_ms == 0` 時本來就沒有停頓，不需要判定
- `cue_start_ms`/`cue_end_ms`/`source_position_ms`/`stream_song_id`/`stream_duration_ms`/`stream_seek_origin_ms`/`seq`/`token` **作為同一快照**一致取樣，避免交接前後資料混用
- **禁止**：背景工作完成時重新呼叫 `core.stream_gen()` 取得新世代；必須攜帶啟動時捕獲的 `req_gen`

#### 4.4.1 同檔相鄰分軌：延續解碼交接（v20，IS1#1）

**問題**：整軌 rip 多半超過 15 分鐘，是否串流依**整個檔案**長度判定（`playback_pipeline.rs` 準備流程 `is_long = file_duration_ms > 15 分鐘`），所以整軌分軌幾乎都是串流軌。而「預先準備好的串流下一軌」沒有安裝流程：`stream_install_ready` 被設定但沒有消費端，`install_stream_source`／`take_stream_meta` 沒有呼叫者，`be94cf4` 也是如此（實作審查 IS1#1，已以 `rg` 核對）。照原做法，同檔相鄰分軌在交界會停住，只能靠前端重新載入，聽得到斷點。

**做法（使用者 2026-11-28 選定）**：同一個實體檔的相鄰分軌，在分界**不停止、不重開檔、不重建來源**，沿用同一個解碼器與 TrackResampler／RateStage／EQ 狀態繼續讀，只在分界切換歌曲身分與起訖。記憶體軌與串流軌共用此做法。

1. **判定時機與條件**：`next_playing()` 到達分軌終點（`cue_boundary_reached()`）時，在交接鎖內以 `current_identity`／`next_identity` 套用 Q6 三條件（同實體檔、目前軌 `cue_end_ms > 0`、下一軌 `cue_start_ms == 目前軌 cue_end_ms`）。成立即為「延續交接」，與 `gap_ms` 設定無關（Q6：相鄰分軌一律無縫）。
2. **`next_identity` 必須帶足延續所需資料**：`CueIdentity` 增加 `seq`、虛擬 `path`（含 `#曲號`）、`duration_ms`、ReplayGain 四欄。`seq` 取自引擎實際的序號計數器（與 `load_at` 相同來源），**不得沿用一般預載目前傳入的 `seq: 0`**；一般預載路徑也改用同一計數器（v21，C 問答 1）。`SetNext` 由命令攜帶其餘值寫入。
3. **延續交接的動作**（同一次持交接鎖內決定並提交，鎖外不得再讀身分）：
   - 不呼叫 `flush_tail()`、不排空 RateStage、不 `take_next()`、不重建 TrackResampler／RateStage；來源迭代器照常往下讀
   - 就地更新目前軌中繼資料：記憶體軌改 `TrackChain.tracks` 的目前項目；串流軌改 `TrackResampler.current_track`。兩者都用**只改中繼資料**的新方法，**不得呼叫會清緩衝的 `TrackResampler::set_track()`**。欄位：`path`、`song_id`、`seq`、`token`、`cue_start_ms`、`cue_end_ms`、`duration_ms`、ReplayGain；`TrackSnapshot`（seek 用）因此指向新軌。實體 `file_path` 保持目前來源的值不變（相鄰條件已要求兩者相等）
   - **不變量（v21，C 問答 1）**：就地改寫 `seq`／`token` 與 `set_now_identity(seq, token)` 必須在恢復取樣前、同一次處理中完成，使 `sync_identity()` 比對到相同的 `seq`／`token` 而直接返回，不會被誤判成一般交接去排尾與重建 RateStage
   - ReplayGain：以新軌的四欄呼叫 `set_rg_context`（與一般無縫交接相同）
   - `current_identity = next_identity`，`next_identity = None`，`gap_decided_for = None`
   - `source_position_ms` 不重設（來源是連續的）；`position_ms() = source_position_ms − 新 cue_start_ms` 自然從 0 起算
   - **進度與身分的時間點（v21，C2）**：身分在**來源位置**越過分界時切換，與 §4.4「來源位置定義」既有契約一致——`source_position_ms` 可能比聽到的聲音超前管線緩衝的長度，進度條歸零與換歌會比聲音實際到界早這段時間。v20「聲音實際到界才歸零」的寫法撤回；不使用 `push_boundary` 紀錄做延後發布（目前沒有消費端）
   - **對外身分來源（v21，C1）**：`player_status` 的 `song_id`（`AudioEngine::get_current_song_id()`）與發布快照改為優先取交接鎖內的 `current_identity`（`song_id`、`seq`、`token`、起訖一起取樣）；沒有 `current_identity` 時才退回 `TrackChain` 目前項目。這樣串流軌（`TrackChain` 為空）延續交接後，前端也能收到非零的新 `song_id` 與新 `play_seq`
   - **所有換軌路徑統一提交目前身分（v22，DV21-1）**：新增 `PlaybackCore::commit_current_identity(item)`，在交接鎖內由新目前軌的資料（`song_id`、`seq`、`token`、虛擬 `path`、`file_path`、起訖、`is_cue`）寫入 `current_identity`。以下每條路徑都必須呼叫，且與 `set_now_identity(seq, token)` 在同一次處理中完成：
     1. `load_at`／prepare（取代目前 `player.rs` 直接 `set_current_identity` 的寫法）
     2. `install_next_track()`（停頓或分軌終點的安裝）
     3. `sync_identity()`：gap=0 時 `TrackChain` 檔尾直接接走、或任何一般無縫交接，在發布新 `seq`／`token` 時同步提交（目前 `sync_identity()` 完全沒有更新 `current_identity`，已以 `rg` 核對）
     4. §4.4.1 延續交接
   - **待播身分的清除規則（v23，DV22-1，使用者 2026-11-29 選定）**：自動交接（上列 2–4）取出待播後到提交前，交接鎖已釋放，命令執行緒可能已寫入較新的待播 C。因此只有當 `next_identity` 的 `(token, song_id)` 與這次被消費、提交為目前軌的項目相同時，才清 `next_identity` 與 `gap_decided_for`；不相同就兩者都保留（舊判定鍵是 (舊目前軌, C)，提交後與 (新目前軌, C) 不符，下次會自然重新判定）。比對與清除都在提交 `current_identity` 的同一次交接鎖內完成。主動取消路徑（上列 1 的 load_at／prepare，以及 seek）不用配對，維持無條件清除 `next_identity`、`gap_decided_for` 並遞增 `next_clear_epoch`（見第 5 點）
   - **同一待播的重送不得造成重播（v24 DV23-1；v25 DV24-1～3）**：前端 epoch 重送改為沿用原待播的 token（見第 5 點），因此重送的 B 與原 B 的 `(token, song_id)` 相同，屬於已消費項目。為避免重送另外啟動的準備結果再次入槽而重播，加三道核對：
     1. `SetNext` 若 `(token, song_id)` 等於 `current_identity`（該曲已在播放），整個命令忽略並記 log：不寫 `next_identity`、不呼叫 `next_coordinator().set_next(...)`
     2. 命令執行緒 `poll_completion` 入槽時，在持交接鎖下核對結果的 `(token, song_id)`；等於 `current_identity` 就丟棄不入槽
     3. 自動交接提交 B 時（上列 2–4），**不論 `next_identity` 是否配對成功**，都持交接鎖再取協調器槽鎖，槽內若是與 B 同一 `(token, song_id)` 的項目就取出；槽內是其他項目（真正的 C）則保留（v25，DV24-1：涵蓋「重送 B 已入槽、C 已登記但尚未清槽」的時序）
   - **目前身分的 token 與對外 `now_token` 一致（v25 實作前核對補充）**：`load_at` 目前以引擎自己的計數器產生 token 寫入 `current_identity`（`player.rs` 約 537–549 行），但 Load／Prepare／SwitchLoad 處理完又以前端傳入的 token 覆寫 `now_token`（約 1111、1147、1169 行），seek（`restart_from`）則還原舊 seq／token。兩者不一致會讓「同 `(token, song_id)`」比對失準。`load_at` 改為接收呼叫端指定的 seq／token（Load／Prepare／SwitchLoad 傳前端 token；seek 傳原本的 seq／token），`commit_current_identity` 與 `set_now_identity` 用同一組值
   - **鎖規則（v25，DV24-2、DV24-3）**：上列 2、3 是唯一允許的巢狀取鎖，順序固定「交接鎖 → 協調器槽鎖」，不得反向；臨界區內只做比較、入槽或 `take()`，不寫 log、不析構來源、不做 I/O。取出的項目與要寫的 log 都在兩鎖釋放後處理（來源交回收）。為此 `NextCoordinator::set_next`／`clear_next` 現有「持槽鎖呼叫 `log_line`」的寫法（`playback_pipeline.rs` 約 2463–2466、2502–2505 行；`log_line` 會寫檔並取輪替鎖，`open_with.rs` 約 659–676 行）一併改為先 `take()` 出舊項目、釋放槽鎖後再記錄。背景準備仍全程在鎖外
   - 一般歌曲（非 CUE）同樣提交，`is_cue = false`、起訖為 0，使 Q6 判定與對外 `song_id` 永遠反映真正的目前軌
4. **SetNext 時就判定相鄰則不預載**：`player.rs` 處理 `SetNext` 時，若新的待播與 `current_identity` 符合 Q6，只寫 `next_identity`，**不呼叫** `next_coordinator().set_next(...)`，避免為同一個檔案再開一個解碼器或 ffmpeg 程序。若此時協調器已有舊的預載，照 `ClearNext` 清除。
5. **退路**：到界時若相鄰條件不成立，而協調器也沒有預載，就走一般交接路徑（進入 `WaitingForNext`）；不得延續讀到不屬於任何已知分軌的區段。**相鄰待播晚到（v25 實作核對補充）**：到界時還沒有 `next_identity`（例如 seek 到分軌最後幾百毫秒，前端重送還沒到），會照一般路徑排尾並進入 `WaitingForNext`，此時來源已排空、不能再延續；之後才到的相鄰 `SetNext` 依第 4 點不預載，會一直停住。因此 `SetNext` 判定為相鄰時，若播放狀態已是 `WaitingForNext`，改由命令執行緒以該待播的 seq／token 直接 `load_at(B, 曲內 0, play)`（重新開檔，交界可能有短暫斷點），不再等延續。`load_at`／prepare／seek 一律清除 `next_identity` 與 `gap_decided_for`，並**一律遞增 `next_clear_epoch`**（目前 prepare 不遞增，要補）。
   - **前端重送（v21，C3）**：`src/player/Shell.tsx` 狀態輪詢裡「`next_clear_epoch` 改變且仍有已要求的待播 → 重送 `player_set_next`」這段，目前包在「`song_id` 與 `play_seq` 都改變」的換歌分支內（約 794–855 行），同一首歌 seek 後不會重送。改為放在換歌分支**之外**，每次輪詢都檢查；重送內容與換歌分支一致（沿用 `nextRequestedRef`）。換歌分支內原本的檢查移除，避免重送兩次。**重送沿用原待播的 token（`pending.token`），不再遞增 `requestedTokenRef`**（v24，DV23-1）：重送是同一個待播要求，token 相同才能讓引擎辨識為已消費項目；目前 `Shell.tsx` 約 840–849 行重送時遞增 token，要改。**token 必須在整個工作階段內單調遞增、不回頭**（v25 實作前核對補充）：目前清空待播分支把 `requestedTokenRef` 設為 0（約 738 行），下一次排入會從 1 重新開始，可能與先前 `playSong` 用過的 `resumeToken` 相同；配合「同 `(token, song_id)` 忽略」規則，單曲循環時會被誤擋。改為新排入的 token 取「目前已發出過的最大 token（含 `resumeToken`）＋1」，清空待播只把「已要求」狀態清掉，不重設計數
   - **避免同一輪重送（v22，DV21-2）**：`enqueueNext` 送出 `player_set_next` 成功後，把 `nextClearEpochRef` 更新成**本輪快照的** `next_clear_epoch`（清空待播的分支原本就會更新，送出分支目前沒有）。輪詢中的重送檢查放在 `enqueueNext` 之後，因此換歌那一輪已經重新排入時，epoch 已確認、不會再送；同一首歌 seek（沒有換歌、沒有呼叫 `enqueueNext`）時，epoch 仍不同，照樣重送
   - 只清舊預載時，不得直接套用整個 `ClearNext` 處理（它會清掉剛寫入的新 `next_identity` 並遞增 epoch）；另寫只清協調器槽的封裝
6. **非相鄰的串流下一軌**（例如接另一個長檔）仍沒有安裝流程，維持 `be94cf4` 的既有行為，不屬本任務範圍，列於 §9 風險。依程式判讀，此情況可能**持續停在等待狀態、需要使用者手動切歌**，不是短暫斷點（v21，S1）。§11「串流軌交接」測試列只涵蓋同檔相鄰的延續交接。

#### 4.4.3 實作審查 Code 第 1 輪後的補充決定（v26，2026-11-29）

1. **相鄰待播晚到改為命令執行緒每次 tick 檢查**（IC1#1）：v25 只在 `SetNext` 當下抽樣一次狀態，若音訊端在登記之後才進入 `WaitingForNext` 會永久等待。改為命令迴圈每次 tick 檢查「狀態為 `WaitingForNext`、有 `next_identity`、其登記結果為相鄰不預載、槽內沒有可安裝項目」，成立即以該身分直接 `load_at`（曲內 0、play）。`CueIdentity` 需帶 `cue_path` 才能組出完整 `CuePlaybackInfo`。
2. **去除靜音不套用於 CUE 分軌**（IC1#2）：記憶體軌從分軌起點解碼到檔尾，去除靜音會裁掉來源開頭、讓來源位置與分軌邊界錯位，且在同檔相鄰分軌間插入或裁掉時間，違反 Q6「相鄰分軌一律無縫」。因此 `is_cue` 的曲目不做 `trim_silence`（開頭、結尾都不裁），一般歌曲維持 P1-3 行為。
3. **停頓安裝後不得再對新管線排尾**（IC1#3）：`install_next_track` 建立全新 TrackResampler 後，第一個樣本觸發 `sync_identity()` 會再 `flush_tail()` 補零。`sync_identity()` 在目前重取樣器尚未消費任何輸入時，略過排尾、邊界提交與舊 RateStage 排空，其餘身分與 DSP 更新照常。
4. **音訊執行緒不做同步析構與寫檔**（IC1#4）：音訊端取出的 `PreparedTrack`、被截斷的舊串流來源與要寫的 log，一律放進 `PlaybackCore` 的回收佇列，由命令執行緒 tick 取出後析構／寫入；佇列有上限，滿時丟棄最舊的 log 訊息（不丟棄來源，來源改為延後到下一次 tick）。
5. **`gap_ms == 0` 的等待分支也消費晚到的預載**（IC1 問答 5）：`WaitingForNext` 時無論 gap 設定，槽內有可安裝項目就安裝並以比較後設定轉回 `Playing`。
6. **CUE 時間換算溢位視為格式錯誤**（IC1#6），走單軌拒絕流程。
8. **手動點播後排入下一首**（IC2#1，`be94cf4` 既有缺陷）：換歌分支除了「歌曲 ID 改變」，也接受「`now_token` 等於剛手動載入的 token 且 `play_seq` 為新值」，讓手動點播與自動換歌走同一組副作用（記播放、載入歌詞、排入下一首），符合 `playSong` 註解 SP3「副作用改在新 play_seq 出現時統一處理」的原意；session 還原（prepare）不觸發。`enqueueNext` await 後核對載入世代再寫回（IC2#2）。
9. **毫秒換算範圍**（IC2#3）與**回收不阻塞命令執行緒**（IC2#4）：`parse_msf` 全程整數 checked 運算；`Deferred::Track／Source` 交常駐回收工作者析構，命令執行緒只寫 log。
7. **前端待播生命週期**（IC1#5）：手動載入（`playSong`、開啟檔案、拖放）一律清掉 `nextRequestedRef`，不得重送舊待播；輪詢以旗標避免重疊執行；重送 `await` 完成後先核對 pending 仍是同一筆再寫回。重送步驟抽成可注入依賴的函式，以行為測試驗證（IC1#7）。

#### 4.4.2 停頓路徑的兩個既有缺陷（v20，IS1#4，依程式判讀）

延續交接處理不到的交界（不同實體檔、末軌 `end_ms = 0` 回首軌、一般歌曲）仍走停頓。核對 `be94cf4` 與目前程式，停頓路徑有兩個缺陷，IS1#4 的修正會用到它們，因此一併修正：

1. **下一軌已預載時，檔尾直接接走、略過停頓**：`TrackChain::next()` 在目前軌樣本耗盡時直接從協調器 `take_next()`，不看 `gap_ms`；`TrackChain` 本身也拿不到 `gap_ms`（欄位只有 tracks、index、finished、coordinator）。修正（v21，C4）：`TrackChain` 新增「允許檔尾自動交接」政策欄位，由 `PlaybackCore` 在每次從鏈取樣前依目前 `gap_ms` 設定（`gap_ms == 0` 允許、`> 0` 不允許）。不允許時，檔尾讓鏈回 `None`，由 `next_playing()` 既有的上游 `None` 分支排尾並進入 `WaitingForNext`，再由停頓流程判定（相鄰才略過停頓；末軌 `end_ms = 0` 永遠不相鄰）。`gap_ms == 0` 維持原本直接接走，既有無縫交接測試不受影響。此修正同時適用一般歌曲，符合 P1-3 停頓設計原意。
2. **停頓結束安裝記憶體軌後，狀態停在 `WaitingForNext`，持續輸出靜音**：`next()` 的 `WaitingForNext` 分支呼叫 `install_next_track()` 後，沒有任何地方把狀態設回 `Playing`（`player.rs` 只在 Load／Play／Toggle／SwitchLoad／StreamInstalled 設定），而前端換歌以 `play_seq` 變動為唯一觸發（`Shell.tsx` 約 793 行），`play_seq` 只在 `Playing` 路徑發布。修正：記憶體軌安裝成功後，以**比較後設定**轉換狀態——鎖住 `playback_state`，只有仍為 `WaitingForNext` 時才改成 `Playing`；若期間已被命令執行緒改成 `Paused`，保持 `Paused`（恢復播放時從新軌開始）；若是 `Finished` 或其他狀態，不覆寫（v21，C5）。新增 `PlaybackCore::transition_waiting_to_playing() -> bool` 封裝此操作，不得用無條件的 `set_playback_state`。安裝本身沿用協調器世代，`take_next()` 取到的必須是目前世代的預載；Load／Seek 期間由各自命令重建來源。串流安裝不在此列（見 §4.4.1 第 6 點）。
3. 兩項都要有先失敗、修正後通過的測試（從 `Playing` 自然播到檔尾，不得手動切狀態）。

**來源位置定義（修正 SC7）：**
- **`source_truncation_cursor_ms`**（靜態）：分軌在來源檔的結束邊界（`cue_end_ms`，0=檔案結尾），用於觸發軌結束判定
- **`source_position_ms`**（動態，唯一定義）：TrackResampler 輸入端已消費的完整來源幀數換算毫秒（`起始絕對位置 + 已消費來源幀數 / 原生取樣率 * 1000`）
  - **不包含**解碼器預讀/緩衝區位置、`SymStream`/`FfmpegStream` 解碼預讀位置
  - **TrackResampler 輸入端**：以原生取樣率累計已消費的完整來源幀數（每輸入一個 native frame 累計 1）
  - **OutputProxy** 不累計、不參與此計算
  - 載入、seek、交接時：`source_position_ms = cue_start_ms`（或 seek 目標絕對位置）
- **畫面進度對應**：`position_ms() = source_position_ms - cue_start_ms`；注意 `source_position_ms` 可能比目前聽到的聲音超前（含 `TrackResampler`、`RateStage`、`DSP`、`DeviceConverter`、`Sink` 緩衝），此為預期行為
- **刪除舊算法**：移除 `played_out_frames` 作為軌結束判定依據

**位置計算（`AudioEngine::position_ms`）：**
```rust
// 虛擬曲目：回傳相對位置 = 來源位置 - cue_start_ms
if cue_start_ms > 0 {
    (source_position_ms - cue_start_ms).max(0)
} else {
    source_position_ms
}
```

**時長回傳（`AudioEngine::get_current_duration` / `publish`）：**
```rust
// 虛擬曲目：duration = cue_end_ms - cue_start_ms（cue_end_ms=0 時退回檔案總長 - cue_start_ms）
if cue_end_ms > 0 {
    cue_end_ms - cue_start_ms
} else if cue_start_ms > 0 {
    file_total_duration - cue_start_ms
} else {
    file_total_duration
}
```

### 4.5 歌詞同步

帶時間標記的歌詞檔（LRC，副檔名 `.lrc`）可跟隨整軌音檔存放。現有 `get_lyrics_cmd` 先查歌曲 ID 已儲存的歌詞，再用 `Song.path` 找同名檔案。虛擬曲目的 `path` 帶有 `#曲號`，因此須以 `file_path` 找整軌歌詞。後端歌詞查詢（`be94cf4` 的 `commands.rs:399`） · [前端同步與跳轉](../../src/player/Shell.tsx#L1238)

**v12 設計做法**。沿用歌曲 ID 查詢及資料庫優先順序。查無有效歌詞快取且沒有使用者貼上的歌詞時，後端以 `file_path` 尋找同名 LRC（一般歌曲沿用 `path`），經下方的檢查與有界讀取後才解析。取分軌起點起至終點前的歌詞行，終點為 0 時取到檔尾。後端以「整軌歌詞時間減分軌起點」轉為曲內時間後回傳，並以虛擬曲目 ID 快取轉換後的歌詞。已存的曲內歌詞直接回傳。`Shell.tsx` 以回傳時間加原有歌詞偏移量比對播放位置，點選歌詞時送出曲內跳轉位置。

**LRC 開檔與界線檢查（SE17#1）**：`read_sidecar_lrc` 改為以下順序，一般歌曲與虛擬曲目共用同一個函式：
1. 由音檔路徑推出 LRC 路徑（沿用基準的 `file_stem()` + `with_file_name("{stem}.lrc")`，`be94cf4` `commands.rs:1018-1020`）
2. 以 `open_validated_file(&lrc)` 開檔（`be94cf4` `open_with.rs:226-262`，內含 `validate_local_path`，拒絕 UNC、網路磁碟與裝置路徑），取得持有的 handle
3. 以 `get_final_path_from_handle(&file)`（`open_with.rs:265-289`）取得**這個 handle 實際指向**的最終路徑，依序檢查（SE18#1）：
   - **最終目標必須是本機磁碟**：最終路徑為 `\\?\UNC\...`、裝置命名空間（`\\.\`、`\\?\` 後接非磁碟代號）一律拒絕；取出磁碟代號根目錄（如 `C:\`）以 `GetDriveTypeW` 檢查，只接受固定磁碟或可移除磁碟（`DRIVE_FIXED`、`DRIVE_REMOVABLE`，與 `be94cf4` `open_with.rs:154-159` 同一規則）。不得把 `\\?\` 形式的最終路徑再交給 `validate_local_path`，因為它會拒絕所有 `\\` 開頭的字串（`open_with.rs:112`）
   - **掃描根目錄也必須是本機磁碟**：`list_music_folders`（`be94cf4` `db.rs:835`）的每個根目錄先 `canonicalize`，對結果做同樣的本機目標檢查；不通過的根目錄不列入允許清單
   - **包含檢查**：handle 最終路徑不再 `canonicalize`，只做表示格式整理；兩側統一成 `\\?\C:\...` 形式，以 `Path` 元件逐段比對，不用基準只比對字串開頭的 `path_under_folders`（`scanner.rs:993`）
4. 通過後**只從同一個 handle 讀取**，不再依路徑重開
5. 任一步失敗都視同查無歌詞，回傳 `Ok(None)`，不寫入快取

**LRC 讀取與解析上限（SE17#2）**：
- 常數 `MAX_LRC_BYTES = 512 KiB`：以 `file.take(MAX_LRC_BYTES + 1)` 讀取，讀到超過上限即拒絕
- 常數 `MAX_LRC_LINES = 10_000`、`MAX_LRC_TEXT_BYTES = 2 MiB`：`parse_lrc` 在每次為時間標記複製文字時累計輸出行數與文字位元組（基準 `commands.rs:1043-1044` 每個標記都 `text.clone()`），任一項超過即停止並拒絕整份歌詞
- 超限一律視同查無歌詞，回傳 `Ok(None)`，不寫入快取
- **不持 DB 鎖讀檔**：`get_lyrics_cmd` 先在鎖內查快取與歌曲資料，記下快照（`file_path` 或 `path`、`start_ms`、`end_ms`、目前歌詞列的 `source` 與內容是否為空），取得掃描資料夾清單後釋放鎖；在鎖外開檔、讀取、解析與轉換時間（基準 `commands.rs:400` 起全程持 `db_lock`）
- **寫回前在同一鎖內重查（SE18#2）**：重新取鎖後、寫入前，再讀一次該歌曲與歌詞列，依序判斷：
  1. 歌曲的來源路徑或 `start_ms`／`end_ms` 和快照不同 → 丟棄這次結果，不寫入，回傳 `Ok(None)`（下次查詢依新資料重算）
  2. 歌詞列已是 `source = 'paste'`，或已有非空的歌詞內容 → 不覆寫，直接回傳資料庫裡目前的歌詞
  3. 其他情況才寫入，`offset_ms` 取**這次重查到的最新值**（沒有歌詞列時為 0），不用快照裡的舊值
  - 重查與寫入在同一次持鎖內完成，中間不釋放

同一虛擬曲目的起點或終點因重掃而變更時，在更新曲目資料的同一交易清空該曲目的檔案歌詞快取內容，保留歌詞偏移量（規則見 §4.2）。下次查詢依新邊界重算。使用者貼上的曲內歌詞保留原資料。再次載入檔案歌詞時，先讀出該列既有 `offset_ms`，以它寫回並回傳；基準在這裡固定寫 0（`be94cf4` `commands.rs:420`），要改掉。清快取用限定條件的 `UPDATE lyrics SET raw_lrc = '[]' WHERE song_id = ?1 AND source = 'file'`，放在既有批次 upsert 交易內（`be94cf4` `scanner.rs:301-306`），`upsert_song(&Connection, &NewSong)` 簽名不變。

### 4.6 前端變更

**`src/types.ts` 的歌曲資料欄位**
```typescript
file_path?: string | null;
cue_path?: string | null;
start_ms: number;
end_ms: number;
```

**播放器狀態顯示：** 進度條、`position_ms`、`duration_ms` 皆以虛擬曲目相對時間呈現。

**歌單加入虛擬曲目：** 無特殊處理，虛擬曲目有獨立 `song_id`，加入歌單即存該 `song_id`。

**Seek 行為：** `player_seek(relative_ms)` 傳入相對時間，引擎內部轉為絕對位置解碼。

---

## 5. 程序間通訊（IPC）指令契約

React 前端透過 `src/lib/api.ts` 呼叫既有 Tauri 指令，Rust 後端查詢或排入播放命令，再透過 `player_status` 回報播放狀態。Tauri 指令的前端參數使用 camelCase，巢狀歌曲欄位沿用 Rust 欄位名。

| 指令 | 既有呼叫參數 | CUE 處理結果 |
|------|------|------|
| `player_load` | `songId`、`path`、`token` | 以虛擬曲目 ID 解析實際音檔，從曲內時間 0 起播 |
| `player_prepare` | `songId`、`path`、`positionMs`、`token` | 以曲內時間準備音源 |
| `player_set_next` | `songId`、`path`、`token` | 排入待播曲目的實體路徑、分軌邊界及播放資訊 |
| `player_seek` | `positionMs` | 跳至目前曲目的曲內時間 |
| `player_status` | 無 | 回傳目前歌曲 ID、曲內位置及曲長 |
| `get_songs`／`search_songs_cmd`／`get_song_cmd` | 分頁為 `limit`、`offset`、`orderBy`、`orderDir`，搜尋為 `query`、`limit`，單筆查詢為 `id` | 歌曲資料補上 `file_path`、`cue_path`、`start_ms`、`end_ms` |
| `get_lyrics_cmd` | `songId` | 回傳曲內時間的歌詞。查無可用歌詞時沿用空值回傳 |

播放命令沿用既有錯誤回報通道。虛擬曲目識別與資料庫實體路徑不符，或實際開啟路徑未通過檢查時，拒絕開流。一般歌曲的來源路徑欄位可為空，兩個區間欄位預設為 0。

### 5.1 身分驗證、權限與傳輸

本功能在目前登入的 Windows 使用者權限下執行，沿用 Tauri 已註冊指令，沒有應用程式帳號或角色。後端讀取本機掃描目錄內通過檢查的媒體和歌詞，歌曲資料及歌詞快取寫入執行檔旁的 `data/app.db`。這段流程使用本機通訊及檔案存取，沒有網路傳輸，因此沒有網路傳輸加密協定。[專案權限](../../Agents/permissions.md) · [資料庫架構](../../Agents/database.md)

---

## 6. 前端狀態與 UI 變更

| 元件 | 變更 | CSS 規則 |
|------|------|----------|
| 曲目列表 | 顯示虛擬曲目；整軌實體檔不顯示 | 無新增 |
| 進度條 | `position_ms`、`duration_ms` 已為相對時間 | 使用 `var(--accent)` 等 CSS 變數 |
| 當前播放資訊 | 顯示虛擬曲目標題/歌手 | 同上 |
| 歌詞面板 | 使用後端回傳的曲內歌詞時間，沿用偏移與點選跳轉 | 同上 |

---

## 7. 設計決策

| 編號 | 事項 | 決定 | 理由 |
|------|------|------|------|
| Q1 | CUE 檔編碼偵測失敗時，是否要嘗試 `chardet` 自動偵測？ | 依 Planning 列出的順序嘗試四種編碼，失敗時走掃描錯誤流程 | Planning 指定編碼順序 |
| Q2 | `REM GENRE/DATE` 套用範圍 | 沿用 v11 設計的全軌套用 | 個軌 `TITLE/PERFORMER` 供個別曲目使用 |
| Q3 | 虛擬曲目 `end_ms` 為 0 時，播放到檔案結尾還是下一軌 `start_ms`？ | **播放到檔案結尾** | 最後一軌無下一軌參考；`end_ms=0` 表「到檔案結尾」 |
| Q4 | 重新掃描時，CUE 內容變更導致軌數量增減，如何處理既有 `song_id`？ | **現有 path 更新、新增 path 插入、舊 path 標 missing=1** | 保持 id 穩定；歌單引用不斷 |
| Q5 | 封面圖：虛擬曲目共用整軌封面，還是各自讀取？ | **共用整軌封面** | CUE 無獨立封面機制；整軌封面為專輯封面 |
| Q6 | 使用者已設定曲間停頓時，同一整軌相鄰兩軌的切換優先套用哪一項？ | **已確認**。相鄰分軌保持無縫，其他切歌套用停頓 | 使用者於 2026-11-27 回覆「相鄰分軌保持無縫，其他切歌套用停頓（建議）」。對應 R7、AC2 |

## 非本期範圍

合併多首歌並產生 CUE、轉檔及標籤工具屬 P3，依本任務 Planning 的補充說明處理。

---

## 8. 驗收條件對照

| AC 編號 | Planning 條件 | 設計對應 | 測試方式 |
|---------|---------------|----------|----------|
| AC1 | 整軌 FLAC 搭配 Big5 CUE，掃描出 N 首且曲名正確 | R1–R5 | 使用含 N 軌且曲名已知的 Big5 CUE 掃描，核對曲名、曲數與分軌邊界，曲庫只顯示虛擬曲目 |
| AC2 | 依序播放沒有斷點 | R7、Q6 | 使用相鄰兩軌交界原本連續的整軌音檔，以曲間停頓為 0 及非 0 各播放一次，確認相鄰分軌均無額外間隔、重播或缺段。再接至另一實體音檔，核對已設定的停頓仍會生效 |
| AC3 | 拖進度條與歌詞正常 | R8 | 播放起點非零的分軌，拖至有已知時間標記的歌詞行，確認實際音訊位置為「分軌起點加拖曳位置」，歌詞反白對應曲內位置 |
| AC4 | 加進歌單、重新掃描後，歌單內容還在 | R6 | 將分軌加入歌單，修改 CUE 曲名並重掃，核對歌單仍指向相同 `song_id` 且顯示更新後的曲名 |
| AC5 | Rust 測試全過 | 專案驗證 | 在專案根目錄執行 `cargo test --release --manifest-path src-tauri/Cargo.toml`；另依 AGENTS.md 完成定義執行 `node --test "src/player/*.test.mjs"`（glob 加引號） |
| AC6 | 打包成功 | 專案驗證 | 在專案根目錄執行 `npx tauri build`，依 `AGENTS.md` 核對發行版執行檔與前端資產 |

---

## 9. 風險對策表

| 風險 | 可能性 | 影響 | 對策 |
|------|--------|------|------|
| CUE 解析器對邊界格式（非標準 INDEX、多 FILE）不支援 | 中 | 部分 CUE 無法正確分軌 | 先支援標準格式；邊界案例記錄 Issue 留待 P3 |
| 實體檔路徑在 CUE 中為相對路徑，掃描資料夾層級不同時找不到檔案 | 中 | 虛擬曲目 `missing=1` | 解析時將相對路徑相對於 CUE 所在目錄解析為絕對路徑 |
| 非相鄰的串流下一軌沒有安裝流程（`be94cf4` 既有缺口，§4.4.1 第 6 點） | 中 | 長檔接另一個長檔時，依程式判讀可能停在等待狀態，需要使用者手動切歌 | 本任務不處理；同檔相鄰分軌改走延續解碼交接，不受影響。另開任務補串流安裝 |
| 長檔（>15min）串流模式下 `cue_end_ms` 判定邏輯與記憶體軌不同 | 高 | 串流軌可能無法在正確位置結束 | 統一以 `source_position_ms`（TrackResampler 輸入端已消費來源幀數）比對 `cue_end_ms`，不分記憶體/串流 |
| 整軌音檔修改時間與大小維持原值 | 中 | 增量掃描略過只改過 CUE 的虛擬曲目 | 每次掃描先重新解析 CUE，依有效的虛擬曲目識別更新歌曲列 |

---

## 10. 實作順序建議

```mermaid
flowchart TD
  A[建立 cue.rs 解析器] --> B[db.rs 補四欄並同步歌曲模型]
  B --> C[scanner.rs 整合 CUE 解析與虛擬曲目建立]
  C --> D[playback_pipeline.rs PreparedTrack/TrackChainItem 新增 cue_start_ms/end_ms]
  D --> E[player.rs load_at 處理虛擬曲目路徑與位置計算]
  E --> F[AudioEngine position_ms/duration_ms 相對時間計算]
  F --> G[同步歌曲欄位並接通曲內歌詞]
  G --> H[整合測試：Big5 CUE 掃描、播放、歌單、重掃]
  H --> I[單元測試補強]
```

**具體步驟清單：**

1. [ ] `src-tauri/src/cue.rs` 新建：CUE 解析器（含 `cue_path`）、編碼嘗試、單元測試
2. [ ] `db.rs`：`ensure_song_columns` 加四欄、`song_from_row` 讀取、`upsert_song` 寫入、查詢 SELECT 加欄位與 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)`；邊界變更時同交易依 §4.2 清空檔案歌詞快取
3. [ ] `models.rs`：更新 `Song`、`NewSong` 與 `PlayerCommand` 的播放資料
4. [ ] `scanner.rs`：`scan_music_folders` 收集 `.cue`、解析（含 `cue_path`）、建立虛擬曲目、略過實體檔、missing 決定邏輯；由已接受分軌建立整軌排除集合
5. [ ] `models.rs` + `playback_pipeline.rs`：`FadeGate` 新增 `next_identity`、`current_identity`、`gap_decided_for`；`PlaybackCore` 新增 `set_next_identity`／`clear_next_identity`；`PreparedTrack`、`TrackChainItem` 新增完整欄位；`next_playing` 拉取前邊界檢查；`PendingStreamInstall` 原子同步結構體與安裝流程；`next()` 在設定 `gap_remaining` 前依 §4.4 判斷相鄰（只判定一次、相鄰不建立淡入段）
6. [ ] `player.rs`：`load_at` 完整中繼資料傳遞、seek 釋放鎖後重建、`position_ms`/`duration_ms` 相對時間、publish 同步；`SetNext`／`ClearNext` 先寫入或清除待播身分，再呼叫協調器（§4.4 順序與鎖規則）
7. [ ] `commands.rs`、`src/types.ts` 與 `src/player/Shell.tsx`：串接虛擬曲目、整軌歌詞讀取與曲內顯示
8. [ ] `extras.rs`：`songs_by_field`、`library_facets` 加入排除條件
9. [ ] 測試：`cargo test --release --manifest-path src-tauri/Cargo.toml`、`node --test "src/player/*.test.mjs"`、`npx tauri build`

---

## 11. 測試案例表

| 測試案例 | 對應 AC | 類型 | 驗證重點 |
|----------|---------|------|----------|
| CUE 解析：UTF-8/BOM/Big5/GBK/Shift-JIS 四種編碼 | AC1 | 單元 | 各編碼正確解碼中文/日文標題 |
| CUE 解析：標準 FILE/TRACK/INDEX 01/TITLE/PERFORMER/REM | AC1 | 單元 | 正確產生 `CueTrack` 陣列、start_ms 計算正確 |
| CUE 解析：缺 INDEX 01、非標準格式 | AC1 | 單元 | 記錄錯誤、盡量解析可用部分 |
| 掃描：有 CUE 資料夾只入庫虛擬曲目，實體檔略過 | AC1 | 整合 | `songs` 表無實體檔 path、有 N 筆虛擬曲目 |
| 掃描：實體檔不存在 → virtual tracks missing=1 | AC1 | 整合 | `missing=1`、路徑正確 |
| 掃描：先有 FLAC 再加 CUE → 實體檔從曲庫隱藏 | AC1 | 整合 | `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)` 排除實體檔、只顯示虛擬曲目 |
| 重掃：修改 CUE 內容（增/減/改軌），既有 song_id 不變 | AC4 | 整合 | `song_id` 穩定、歌單引用有效、標題/邊界更新 |
| 重掃：移除 CUE 軌 → 舊虛擬曲目 missing=1 | AC4 | 整合 | 不在解析結果中的 path 標 missing=1 |
| 播放：虛擬曲目 `load_at(relative=0)` 從正確位置開始 | AC2 | 整合 | `position_ms` 初始為 0、音訊從 start_ms 開始 |
| 播放：到達 `cue_end_ms` 觸發軌結束，無縫接下一軌 | AC2 | 整合 | 無靜音、無爆音、下一軌從其 start_ms 開始 |
| 播放：同檔案多軌連續播放（記憶體軌/串流軌混合） | AC2 | 整合 | TrackChain 正確交接、協調器預載運作 |
| 播放：串流軌的同檔相鄰分軌（延續解碼交接） | AC2 | 單元 | 不開新來源、不安裝 `pending_stream_source`；驗證內容同 §4.4.1 的串流延續測試列（v22，DV21-3：本期不處理非相鄰串流安裝，不設該驗收） |
| 進度條：顯示相對時間（0 到 cue_end_ms-cue_start_ms） | AC3 | 整合 | 前端進度條範圍、拖曳對應相對位置 |
| Seek：拖曳相對時間 → 引擎解碼絕對位置 = start_ms + relative_ms | AC3 | 整合 | 邊界 clamp、正確解碼位置 |
| 歌詞：依實體檔載入整軌 LRC 並轉成分軌時間 | AC3 | 整合 | 歌詞高亮及點選跳轉使用同一份曲內時間 |
| 歌詞：LRC 超過 `MAX_LRC_BYTES`，或解析後超過行數／文字量上限 | AC3 | 單元 | 回傳 `None`、不寫快取 |
| 歌詞：LRC 最終路徑在掃描資料夾外（例如重解析點指向外部），或最終目標／根目錄不是本機固定、可移除磁碟 | AC3 | 單元 | 回傳 `None`、不讀取內容 |
| 歌詞：鎖外讀檔期間另有貼上歌詞、改偏移或重掃改邊界 | AC3 | 單元 | 不覆蓋貼上歌詞；邊界變更時丟棄結果；寫入時用最新偏移 |
| 掃描：CUE 的 `FILE` 大小寫與磁碟不同、同資料夾另有只差大小寫的音檔 | AC1 | 單元 | 只排除真正被引用的檔案；多個相符且無完全相同時拒絕該引用 |
| 歌單：虛擬曲目加入歌單、重掃後歌單項目仍在 | AC4 | 整合 | `playlist_items.song_id` 未變、歌曲可播放 |
| 來源位置追蹤：變速播放時 source_position_ms 不受 RateStage 影響 | AC2 | 整合 | `source_position_ms` 依原生取樣率累計、正確觸發 cue_end_ms |
| 延續交接（記憶體軌）：同檔相鄰兩軌，`gap_ms` 為 0 與 100 各一次 | AC2 | 單元 | 以「同一來源不切軌、連續解碼」的輸出為對照，交界前後輸出逐樣本一致（長度與順序相同，容許浮點誤差），證明沒有重播或缺段；分界放在**非區塊對齊**的位置；另驗證 `play_seq`／`song_id` 切換、`position_ms` 歸零、協調器未被呼叫（v21，S2） |
| 延續交接（串流軌）：長檔來源的同檔相鄰兩軌 | AC2 | 單元 | 同上的對照比較；來源迭代器未重開；`TrackChain` 為空時 `AudioEngine` 發布的 `song_id` 為新軌（v21，C1） |
| seek 後待播重送 | AC3 | 前端單元或整合 | 同一首歌 seek 使 `next_clear_epoch` 遞增時，前端重送 `player_set_next`；換歌那一輪 `enqueueNext` 已送出時不再重送（v21 C3、v22 DV21-2） |
| 一般無縫交接後的目前身分 | AC2 | 單元 | gap=0 檔尾直接接走後，`current_identity` 與對外 `song_id` 都是新軌；接著判定 Q6 用的是新軌身分（v22，DV21-1） |
| 交接途中排入的新待播不被誤清 | AC2 | 單元 | 自動交接取出 B 後、提交 B 前呼叫 `set_next_identity(C)`；提交後 `current_identity` 為 B、`next_identity` 仍為 C，下次判定以 (B, C) 重新判定。對照：待播仍為 B 時提交後清空；load／prepare／seek 無條件清空（v23，DV22-1） |
| 同一待播重送不重播 | AC2 | 單元＋前端單元 | 前端 epoch 重送的 token 等於原待播 token；引擎在 B 已是目前軌時收到同 `(token, song_id)` 的 `SetNext` 不寫身分、不啟動準備；同 `(token, song_id)` 的準備結果不入槽；提交 B 時槽內同身分項目被丟棄（含 `next_identity` 已換成 C 的情況）；槽內真正的 C 與不同 token 的新待播不受影響（v24 DV23-1、v25 DV24-1） |
| 停頓安裝與暫停競態 | AC2 | 單元 | 安裝前狀態被改成 `Paused` 時，安裝後仍為 `Paused`（v21，C5） |
| SetNext 相鄰時不預載；非相鄰時照常預載 | AC2 | 單元 | 相鄰時協調器槽為空、`next_identity` 有值 |
| 延續交接後 seek | AC3 | 單元 | `TrackSnapshot` 指向新軌，seek 以新軌起點換算 |
| 停頓：下一軌已預載、`gap_ms > 0`、從 `Playing` 自然播到檔尾 | AC2 | 單元 | 插入停頓後新軌開始出聲、狀態回到 `Playing`（修正前應失敗） |
| CUE：缺 `INDEX 01`、單軌時間格式錯誤 | AC1 | 單元 | 只拒絕該軌並有 `ScanError`，其他軌照常 |
| CUE：原始檔超限的有界讀取；GBK／Shift-JIS 中日文標題、UTF-8 BOM | AC1 | 單元 | 非 ASCII 標題正確解碼；超限拒絕 |
| 資料夾分類計數排除整軌 | AC1 | 單元 | 先有整軌再加 CUE，`folder` 分類計數不含整軌列 |
| 末軌 prepare／seek 上界 | AC3 | 單元 | `end_ms = 0` 時超過曲長的位置被限制在曲長 |
| 歌單加入虛擬曲目後重掃（增減改軌） | AC4 | 整合（記憶體 DB） | `playlist_items.song_id` 不變、移除軌只標 missing |

---

## 12. 變更檔案清單

| 檔案 | 變更類型 | 說明 |
|------|----------|------|
| `src-tauri/src/cue.rs` | 新建 | CUE 解析器（含 `cue_path`）、編碼嘗試、單元測試 |
| `src-tauri/src/db.rs` | 修改 | `ensure_song_columns` 加四欄、`song_from_row`、`upsert_song`（掃描決定 missing，同一交易寫入 INSERT/UPDATE）、查詢 SELECT 加欄位與 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)`，同交易清空邊界已變更曲目的 file 歌詞內容並保留偏移 |
| `src-tauri/src/models.rs` | 修改 | `Song`、`NewSong`、`PlayerCommand` 補分軌與播放資料；`FadeGate` 新增 `next_identity`、`current_identity`、`gap_decided_for`，新增 `CueIdentity` |
| `src-tauri/src/scanner.rs` | 修改 | `scan_music_folders` 收集 `.cue`、解析（含 `cue_path`）、建立虛擬曲目、略過實體檔、missing 決定邏輯 |
| `src-tauri/src/playback_pipeline.rs` | 修改 | `PreparedTrack`、`TrackChainItem` 新增完整欄位；`next_playing` 拉取前邊界檢查；`PendingStreamInstall` 原子同步結構體與安裝流程；檔內 `NextCoordinator`／`PrepareRequest` 攜帶實體路徑與分軌邊界；`PlaybackCore` 新增待播身分寫入／清除，`next()` 在停頓前套用 Q6 |
| `src-tauri/src/next_track.rs` | 不修改 | 檔內同名 `NextCoordinator` 未被播放器引用（C16#1） |
| `src-tauri/src/player.rs` | 修改 | `load_at` 完整中繼資料傳遞、seek 釋放鎖後重建、`position_ms`/`duration_ms` 相對時間、`publish` 同步 |
| `src/types.ts` | 修改 | `Song` 介面補四欄 |
| `src/player/nextResend.ts`、`src/player/nextResend.test.mjs` | 新建 | 待播 token 配發（全程遞增）與 epoch 重送判斷的純函式及測試（v24 DV23-1、v25） |
| `src/player/Shell.tsx` | 修改 | `next_clear_epoch` 重送檢查移到換歌分支外（v21，C3）； 核對恢復、換軌、歌詞高亮與跳轉均使用曲內時間 |
| `src-tauri/src/extras.rs` | 修改 | `songs_by_field`、`library_facets`（含 `folder_facets`）加入排除條件 |
| `src-tauri/Cargo.toml`、`Cargo.lock` | 修改 | 加入 `encoding_rs`（CUE 編碼） |
| `src-tauri/src/main.rs` | 修改 | 註冊 `mod cue;` |
| `src-tauri/src/audio_decode.rs` | 修改 | `FfmpegStream::new_with_seek` 支援從分軌起點開流 |
| `src-tauri/src/open_with.rs` | 修改 | `path_within_roots`（掃描界線）、本機固定／可移除磁碟檢查、非 Windows 的 `get_final_path_from_handle` 替身 |
| `src-tauri/src/commands.rs` | 修改 | `PlayerCommand::{Load, Prepare, SetNext}` 攜帶分軌資料，歌詞查詢以實體檔定位 LRC 並轉成曲內時間；`read_sidecar_lrc` 改為同 handle 驗證與有界讀取，`parse_lrc` 加輸出上限，`get_lyrics_cmd` 在鎖外讀檔 |

---

## 13. 回寫 Agents/ 文件規劃

| Agents 檔案 | 更新內容 |
|-------------|----------|
| `Agents/database.md` | 新增 `songs` 表四欄說明、虛擬曲目 path 規則、CUE 相關索引、曲庫查詢排除條件、歌詞快取失效與保留規則 |
| `Agents/business-logic.md` | 新增 CUE 掃描規則、虛擬曲目播放行為、重掃 id 穩定性、相對/絕對時間轉換、串流交接流程 |
| `Agents/service-architecture.md` | 新增 `cue.rs` 模組、掃描/播放流程圖更新 |

---

## 14. 審查記錄區

### 設計審查（實作前）

| 階段 | 版本 | 結論 | 修正追蹤 |
|------|------|------|----------|
| Spec | v1–v6 | 歷史審查已通過 | SC1–SC7 陸續修正，v6 複查關閉 SC7 |
| Code | v6 → v8 | **通過**（CC1–CC6 已修正） | Design.md v8 關閉 CC1、CC3、CC4、CC5，v8 關閉 CC1/CC4 殘留、commands.rs 確定修改、文字同步，**設計契約層級通過** |
| Security | v11 | **通過** | Design.md v11 關閉 SEC3 來源歸屬矛盾、每軌保留所屬 cue_path、**設計契約層級通過** |
| Spec | v12 → v15 | **通過** | v12-S1～S3 已關閉（Codex `gpt-6.1-sol` 複查）。v16 校正次要的行號證據。紀錄見 Review.md |
| Code | v16 | 有條件通過 | 無阻擋；C16#1（重要）與可行性問答已於 v17 吸收 |
| Security | v17 | 有條件通過 | 無阻擋；SE17#1、#2（重要）與 #3（次要）已於 v18 修正 |
| Security | v18 | 有條件通過 | 無阻擋；SE17#2、#3 關閉，SE17#1 部分關閉；SE18#1、#2（重要）已於 v19 修正 |
| Security | v19 | **通過** | SE17#1、SE18#1、SE18#2 關閉，無新發現 |

### 實作審查（實作後）

| 階段 | 版本 | 結論 | 修正追蹤 |
|------|------|------|----------|
| Spec | - | 待審查 | 待實作與驗收證據 |
| Code | - | 待審查 | 待實作與驗收證據 |
| Security | - | 待審查 | 待實作與驗收證據 |

## 15. 工作區現況與實際驗證

2026-11-29 依 v25 完成實作（OpenCode `opencode/big-pickle` 分八批實作，主導者逐批讀 diff 並自行重跑測試）。對應：IS1#5、#6、#8（CUE 解析與編碼測試）→ `cue.rs`；IS1#7 → `extras.rs` `folder_facets`；IS1#9 → `CuePlaybackInfo.track_duration_ms` 與 `PlayerCommand` 的 `cue_duration_ms`；§4.4.2 → `TrackChain.allow_eof_handoff`、`transition_waiting_to_playing`；§4.4.1 第 3 點 → `commit_current_identity`（Consumed／Cancel）、`register_next`、`accept_completion`、`clear_slot_and_pending`；§4.4.1 延續交接 → `try_continue_adjacent`、`retarget_metadata`；相鄰待播晚到 → `adjacent_needs_direct_load`；前端 → `src/player/nextResend.ts` 與 `Shell.tsx` 重送／token 配發；歌單重掃 → `scanner.rs` `test_playlist_survives_cue_rescan_add_remove_modify`。

實際驗證（2026-11-29）：`cargo test --release --manifest-path src-tauri/Cargo.toml` 143 passed；`node --test "src/player/*.test.mjs"` 6 passed；`npx tsc --noEmit` 通過；`npx tauri build` 成功，exe 內含 `index-BzOLptGj.js`。實作審查 Spec 第 2 輪後修 IS2#1–#5，重測 149 passed／6 passed；Spec 第 3 輪後修 IS3#1（seek 取目前身分），重測 151 passed（exe 待審查結束後重建）。B2（`scanner.rs` 以磁碟真實檔名重建 path 與 file_path）與 B3（`ffmpeg_track_paths`／`seek_reload_path`、`SEEK_LOAD_ERR`）未變動。

**自動測試未涵蓋、需實機或後續整合驗證的呼叫路徑**（實作審查 Spec 第 2、3 輪 IS2#5、IS3#2 指出）：

| 路徑 | 目前證據 | 驗證方式 |
|---|---|---|
| 相鄰待播晚到 → 命令執行緒實際 `load_at` 並出聲 | `adjacent_needs_direct_load`、`adjacent_direct_load_args` 單元測試 | 實機：分軌最後 0.3 秒內 seek，確認自動接下一軌、無停住 |
| Load／Prepare／seek 三入口實際遞增 `next_clear_epoch`、前端隨即重送 | `load_at` 單一實作（靜態）、`nextResend.test.mjs` 純函式與原始碼斷言 | 實機：播放中 seek，`data/` log 出現 `CMD set_next ... ignored same identity` 或重新排入；下一軌正常 |
| `AudioEngine::publish()` 實際快照（song_id／play_seq／now_token 同源） | `published_identity()` 單元測試 | 實機：停頓 > 0 時自然換軌、換軌時暫停再恢復，畫面曲名與歌詞即時切換 |
| 暫停中安裝後 seek 保留身分 | `seek_identity` 單元測試 | 實機：停頓中按暫停、拖曳進度，再播放，曲名不回跳 |
| 延續交接後 seek 實際解碼位置 | 快照指向新軌的測試 | 實機：延續到下一分軌後拖曳，聽到的位置與進度一致 |
| 前端重送實際呼叫次數（同輪不重送） | 原始碼結構斷言 | 實機：換歌時 `data/` log 每輪只有一次 `CMD set_next` |

尚未完成：實機驗收 AC1–AC4（真實 FLAC＋Big5 CUE 掃描、停頓 0／非 0、長整軌串流、拖曳／歌詞／重啟恢復、歌單重掃）需使用者操作；非相鄰的串流下一軌仍無安裝流程（§4.4.1 第 6 點，既有風險）；音訊執行緒在提交時移除的槽內項目目前直接析構，未交回收執行緒（交實作審查 Code 階段判斷）。

---

## 版本變更摘要

- **v1 (2026-11-26)**：初版設計，涵蓋 CUE 解析、資料庫擴充、掃描整合、播放邏輯、前端同步
- **v2 (2026-11-26)**：修正 Spec 審查 7 項阻塞（SC1–SC7）：補齊 file_path 欄位、曲庫查詢排除實體檔、missing 不被 upsert 清除、CUE 重掃更新策略、相對/絕對時間基準統一、串流軌完整交接流程、來源位置追蹤區分輸出時間
- **v3 (2026-11-26)**：修正文件內部新舊文字衝突（SC2、SC3、SC5）：統一查詢條件、missing 寫入契約、相對時間契約與流程圖/測試案例一致性
- **v4 (2026-11-26)**：修正 SC6、SC7 核心行為契約：串流交接順序（排尾→截斷→安裝→提交身分含 seq/token）、請求失效規則、來源位置定義拆解（source_truncation_cursor_ms 靜態邊界 vs source_position_ms 動態解碼位置）、畫面進度與管線緩衡關係、刪除 played_out_frames
- **v5 (2026-11-26)**：修正 SC7 文件內部舊定義殘留（播放結束判定、風險表同步）
- **v6 (2026-11-26)**：修正 Code 審查 6 項阻塞（CC1–CC6）：跨執行緒完整中繼資料傳遞、seek 雙重鎖修正、終點提前檢查、串流交接原子同步、曲庫全視圖排除實體檔、CueSheet 保留 cue_path
- **v7 (2026-11-26)**：修正 Code 複查 3 項阻塞（CC1、CC3、CC4）與 1 項非阻塞（CC5）：統一 command 查 DB→PrepareRequest→PreparedTrack 資料鏈、邊界檢查移至 next_playing 拉取前、串流交接 req_gen 啟動時捕獲禁止重讀、搜尋 total 計數同步套用排除條件
- **v8 (2026-11-26)**：修正 Code 複查 2 項殘留阻塞（CC1、CC4）：PlayerCommand::{Load,Prepare,SetNext} 全路徑攜帶完整中繼、deliver_stream_result 雙重核對（入槽前與安裝前）禁止過期結果覆蓋、commands.rs 確定修改、文字殘留同步（TrackResampler→next_playing）
- **v9 (2026-11-26)**：修正 Security 審查 3 項阻塞（SEC1–SEC3）：掃描目錄邊界檢查、播放路徑來源驗證與重新驗證、多 CUE 來源衝突檢查；補充解析資源限制與錯誤隔離契約
- **v10 (2026-11-26)**：修正 Security 複查 2 項殘留阻塞（SEC1、SEC3）：目錄前綴檢查加入正規化（消除 `..`、解析重解析點）、多 CUE 衝突檢查納入 DB 既有 `cue_path` 核對拒絕不同來源覆寫
- **v11 (2026-11-26)**：修正 Security 複查 1 項殘留阻塞（SEC3）：每個虛擬曲目保留所屬 CueSheet 的 `cue_path`，不可統一取第一份；掃描流程型別與 `cue_path` 賦值同步修正
- **v12 (2026-11-27)** 更新文件版本與程式基準，校正掃描及資料模型圖，補上整軌歌詞載入與曲內時間契約、驗收步驟及工作區現況，記錄使用者確認的曲間停頓優先順序。
- **v13 (2026-11-27)** 修正檔尾判定、停頓啟動前的待播身分交接，以及重掃時的歌詞快取交易。
- **v14 (2026-11-27)** 掃描整軌排除集合改由已接受的分軌推導。
- **v15 (2026-11-27)**：整理 v13–v14 的修訂文字，把黏在一起的段落拆成條列（§4.2 歌詞快取、§4.3 掃描步驟 4、§4.4 停頓判定與待播身分、§10 步驟 2/4/5/6），並修正文件狀態。設計內容不變
- **v16 (2026-11-27)**：吸收 Spec v15 複查次要發現 S15#1，歌詞快取與歌詞查詢的證據行號改引 `be94cf4`（`db.rs:778`、`commands.rs:399-409`）
- **v17 (2026-11-27)**：吸收 Code v16 複查 C16#1（待播身分改落在 `playback_pipeline.rs` 的 `NextCoordinator` 與 `FadeGate` 交接鎖，`next_track.rs` 不修改）及可行性問答 Q1–Q7（鎖順序、`gap_decided_for` 只判定一次、相鄰不建立淡入段、`take_next()` 前判定、共用 `scan_path_key`、歌詞重載沿用 `offset_ms`、LRC 界線檢查與 `list_music_folders`）；方法名 `take()` 更正為 `take_next()`；驗證補 `node --test`
- **v18 (2026-11-27)**：吸收 Security v17 審查 SE17#1（LRC 以 `open_validated_file` 開檔、以同一 handle 的最終路徑核對掃描資料夾後只讀該 handle）、SE17#2（`MAX_LRC_BYTES` 512 KiB、`MAX_LRC_LINES` 10,000、`MAX_LRC_TEXT_BYTES` 2 MiB，鎖外讀檔）、SE17#3（`scan_path_key` 不轉小寫，改為先解析磁碟真實檔名，多個大小寫相符時拒絕引用）；測試案例表補三項
- **v19 (2026-11-27)**：吸收 Security v18 複查 SE18#1（LRC 最終目標與掃描根目錄都必須是本機固定或可移除磁碟，拒絕 UNC 與裝置命名空間，`\\?\` 形式不再交給 `validate_local_path`）、SE18#2（寫回前同鎖重查：來源或邊界變更就丟棄、已有貼上或非空歌詞就不覆寫、偏移取最新值）；列目錄失敗改為拒絕引用；測試案例表補一項、改一項
- **v20 (2026-11-28)**：實作審查 Spec 第 1 輪後修訂。依使用者決定新增 §4.4.1「同檔相鄰分軌延續解碼交接」（IS1#1：不停止、不重開檔，只切身分與起訖；SetNext 相鄰時不預載；非相鄰串流下一軌列為既有風險）；新增 §4.4.2 修正停頓路徑兩個既有缺陷（檔尾已預載時略過停頓、停頓安裝後停在 WaitingForNext；IS1#4）；§4.1 有界讀取改 `take(上限+1)`（IS1#6）與單軌錯誤隔離（IS1#5）；`folder_facets` 排除整軌（IS1#7）；末軌 clamp 用 DB `duration_ms`（IS1#9）；§11 補測試列（IS1#8）；§12 補列配套變更檔（IS1#10）
- **v21 (2026-11-28)**：吸收 v20 設計複審：C1 對外 `song_id`／發布快照優先取 `current_identity`；C2 撤回「聲音到界才歸零」，與來源位置超前的既有契約一致；C3 load／prepare／seek 一律遞增 `next_clear_epoch`，前端重送移到換歌分支外；C4 `TrackChain` 加檔尾自動交接政策，gap>0 時交給上游等待流程；C5 停頓安裝後以比較後設定轉 `Playing`，不覆寫 `Paused`；seq 改用實際計數器並寫明不變量；S1 非相鄰串流風險改寫為可能停住；S2 延續交接測試以連續解碼為對照、分界非區塊對齊
- **v22 (2026-11-28)**：吸收 v21 設計複審第 2 輪：DV21-1 新增 `commit_current_identity`，load／prepare、`install_next_track`、`sync_identity`（一般無縫交接）、延續交接一律提交目前身分；DV21-2 `enqueueNext` 送出後確認本輪 epoch，避免同輪重送；DV21-3 §11 串流交接測試列改為同檔相鄰延續，不設非相鄰串流安裝驗收；§11 補一般無縫交接後身分測試列
- **v23 (2026-11-29)**：吸收 v22 設計複審第 3 輪 DV22-1（使用者選定做法）：`commit_current_identity` 在自動交接（`install_next_track`、`sync_identity`、延續交接）只在待播 `(token, song_id)` 與已消費項目相符時才清 `next_identity`／`gap_decided_for`，保留交接途中排入的較新待播；load／prepare／seek 維持無條件清除；§11 補測試列
- **v24 (2026-11-29)**：吸收 v23 設計複審第 4 輪 DV23-1：前端 epoch 重送沿用原待播 token；`SetNext` 與目前軌同 `(token, song_id)` 時忽略；`poll_completion` 入槽與 `commit_current_identity` 配對清除時丟棄同身分項目，鎖序交接鎖 → 槽鎖；§11 補測試列；修正 v23「重送沿用同 token」的錯誤前提
- **v25 (2026-11-29)**：吸收 v24 設計複審第 5 輪：DV24-1 提交時槽內同身分項目一律移除，不以待播配對為前提；DV24-2 §4.4 鎖順序改為允許指定的「交接鎖 → 槽鎖」短臨界區；DV24-3 槽鎖內不寫 log、不析構，`set_next`／`clear_next` 改為釋放槽鎖後記錄；整理 §4.4.1 第 3 點條列順序；實作核對補三點：`load_at` 的目前身分 token 與對外 `now_token` 一致、前端 token 全程單調遞增不歸零、相鄰待播晚於分界到達時改為直接載入
- **v26 (2026-11-29)**：實作審查 Code 第 1 輪後新增 §4.4.3：相鄰待播晚到改每次 tick 檢查、去除靜音不套用於 CUE 分軌、停頓安裝後不再對新管線排尾、音訊執行緒改用回收佇列、gap=0 等待分支消費晚到預載、CUE 時間溢位、前端待播生命週期與行為測試；並補 §4.4.3 第 8、9 點（Code 第 2 輪：手動點播排下一首、enqueueNext 世代核對、毫秒範圍、回收工作者）

- **v27 (2026-11-29)**：移植至 v0.2.3 播放架構。背景：CUE 實作基於 be94cf4，期間 origin/main 已發布 v0.2.3（`98d75c9`，重寫播放交接）。移植計畫見 `scratch/cue_merge/port_plan.md`（Codex 唯讀分析）。規則：
  1. **以 origin/main 為骨架**，不把 feat 的播放補丁搬回：丟棄 `loaded_token`、`manualLoadTokenRef`、`nextResend.ts` 的 token 重用與 epoch 重送、`reclaim_inflight`／`pending_preload`、`DeferredDrop` 工作者、非相鄰串流 workaround、snake_case 快照欄位。改用 main 的 `lastManualLoadResult`、後端 token 配號、`nextRequestResult`／`nextCapacityEpoch`、來源配額與有界回收、自然交接單一入口、camelCase 快照。
  2. **必須移植的 CUE 專屬行為不變**：CUE 解析與編碼、DB 四欄、掃描與整軌隱藏、宣告路徑逐層本機驗證（與 main 的 `open_validated_file` 互補，先驗證後開檔）、相對／絕對時間換算、CUE 終點以 `source_position_ms` 判定、同檔相鄰延續解碼（不重開來源、無停頓、不重建重取樣器）、相鄰 SetNext 不預載與晚到相鄰載入、DV22-1 配對清除、同 `(token, song_id)` 去重、CUE 不去除靜音、B3 路徑分離、FFmpeg 分軌起點、歌詞整軌載入轉曲內時間。
  3. **整合契約**：延續交接走 main 的交接入口——配發新 `playSeq`、發 `nextRequestResult`、發布快照與播放事件，但**不重開來源、不重設來源時間、不插入停頓**；相鄰候選的回執在不預載的情況下也要結案，避免前端重送。
  4. **本輪一併修正**：所有 ffmpeg／ffprobe 子程序加 `CREATE_NO_WINDOW`（0x0800_0000）並以測試釘住；CUE 整軌中繼資料先 lofty、失敗才 ffprobe；查 FLAC CUE 分軌退回 ffmpeg 的原因，是產品缺陷就修，目標是常見格式與 CUE 不依賴 ffmpeg。
  5. **批次**：見移植計畫第 4 節（批次 0–8）。每批完成須 `cargo test --release` 與 `node --test` 全過，並 `git fetch` 確認未再落後。播放相關批次完成後重新送實作審查 Code 與 Security（播放部分）。
  6. **安全**：CUE 錯誤輸出套用 main 的 `mask_local_path`；CUE 補中繼資料遵守 main 的標籤預算與拒絕界線。
