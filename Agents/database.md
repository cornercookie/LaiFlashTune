# 資料庫結構

單一檔案 `data/app.db`（執行檔旁）。連線設定（`open_connection`）：`journal_mode=DELETE`、`synchronous=FULL`、`foreign_keys=ON`。因為會放在隨身碟上，不要密集寫入。結構在 `src-tauri/src/db.rs` 的 `init_db`。

**升級規則**：既有的資料庫不能重建。缺欄時才 `ALTER TABLE`，作法見 `ensure_song_columns`（先讀 `PRAGMA table_info`）。衍生資料（搜尋索引）可以砍掉重建，作法見 `ensure_search_index`。

```mermaid
erDiagram
  songs ||--o{ playlist_items : "song_id"
  playlists ||--o{ playlist_items : "playlist_id"
  playlists ||--o{ smart_playlist_rules : "playlist_id"
  songs ||--o| lyrics : "song_id"
  songs ||--o{ play_history : "song_id"
  songs ||--o{ bookmarks : "song_id"
  songs ||--|| songs_fts_content : "rowid = id（觸發器同步）"

  songs {
    int id PK
    text path UK "絕對路徑"
    text title
    text artist
    text album
    text album_artist
    text genre
    int year
    int duration_ms
    int file_mtime
    int file_size
    text cover_path "data/covers 縮圖的檔案路徑"
    text title_pinyin
    text artist_pinyin
    text title_pinyin_initial
    text artist_pinyin_initial
    text added_at
    int play_count
    text last_played_at
    int track_number "正整數或 NULL，不存 0"
    int disc_number "正整數或 NULL，不存 0"
    text format
    int bitrate
    int sample_rate
    int channels
    int missing "1 = 檔案不見了，列保留"
    text cue_path "被 CUE 引用時的 CUE 檔絕對路徑；非虛擬曲目為 NULL"
    int start_ms "虛擬曲目在實體檔內的起始毫秒；實體曲目為 0"
    int end_ms "虛擬曲目在實體檔內的結束毫秒；0 表示檔尾；實體曲目為 0"
    text file_path "虛擬曲目對應的實體檔絕對路徑（不含 #曲號）；實體曲目同 path"
    int rating "手動評分 0–5，NULL = 沒評過（P2-4）"
    int auto_rating "自動評分 1–5（P2-4，ratings.rs 公式）"
    int skip_count "播不到 30% 就手動換歌的次數"
    int complete_count "自然播完的次數"
  }
  playlists {
    int id PK
    text name
    int sort_order
    text created_at
    int is_smart "1 = 智慧歌單，不存項目"
    int locked "1 = 鎖定，不能改內容（P2-2）"
    text smart_json "智慧歌單規格（P2-5，smart.rs）；NULL = 沿用舊版 smart_playlist_rules"
  }
  playlist_items {
    int id PK "排序與移除都用這個 id"
    int playlist_id FK
    int song_id FK
    int position
    text added_at
  }
  smart_playlist_rules {
    int id PK
    int playlist_id FK
    text field "白名單欄位"
    text operator "> < = like !="
    text value
  }
  lyrics {
    int song_id PK
    text source
    text raw_lrc
    int offset_ms
  }
  play_history {
    int id PK
    int song_id FK
    text played_at
  }
  bookmarks {
    int id PK
    int song_id FK
    int position_ms
    text label "預設「曲名 位置」，最多 200 字"
    text created_at
  }
  music_folders {
    int id PK
    text path UK
    text added_at
  }
  radio_stations {
    int id PK
    text name
    text url "只收 http/https"
    text created_at
  }
  app_config {
    text key PK
    text value
  }
  songs_fts_content {
    int rowid "= songs.id"
    text title
    text artist
    text album
    text title_pinyin
    text artist_pinyin
    text pinyin_compact "兩個拼音欄去掉空白後串接"
    text initials "兩個首字母欄串接"
  }
```

## 表的說明

- **songs**：一列一個實體檔案。`missing=1` 表示檔案不見了，列仍然保留（歌單、播放次數靠 `id`）。掃描某個資料夾時，只能標記那個資料夾底下的缺檔。
- **songs_fts_content**：獨立的 FTS5 trigram 表，不是 `content='songs'` 的外部內容表。由觸發器 `songs_fts_ai`、`songs_fts_au`、`songs_fts_ad` 跟 `songs` 同步。沒有 `id` 欄，用 `rowid`。
- **songs_fts**：舊版留下來的空表，沒有程式使用。
- **playlists / playlist_items**：「全部歌曲」「最近播放」是檢視，不是歌單。智慧歌單（`is_smart=1`）沒有項目，開啟時依規則重算。
- **play_history**：最近播放依 `played_at` 排序，不套用曲庫的排序鍵。
- **bookmarks**（P2-3）：歌曲標成缺檔時保留；歌曲刪除時一起刪（`delete_song` 與 `ON DELETE CASCADE`）。
- **radio_stations**：電台書籤，不放進 `session`。

## 索引

`idx_songs_path`、`idx_songs_artist`、`idx_songs_album`、`idx_songs_added_at`、`idx_playlist_items_playlist`、`idx_playlist_items_position (playlist_id, position)`、`idx_play_history_song`、`idx_bookmarks_song`。

## `app_config` 的 key

本節於 2026-12-06 更新 #10 的等化器向量格式、舊資料遷移與回存時機。

| key | 值 | 寫入時機 |
|---|---|---|
| `session` | JSON：volume、muted、mode、eq（20 段）、eqEnabled、fx、preamp、normalize、crossfade、songId、positionMs、queueIds | 暫停、切歌、關閉時；位置最多每 5 秒寫一次。不在 250ms 輪詢時寫 |
| `eq_presets` | JSON 陣列，每筆含名稱 `name`、20 段增益 `bands`、選填前級 `preamp` 與綁定 `bind` | 儲存、刪除或載入成功後確認需遷移或合併種子時 |
| `eq_presets_seed` | 種子版本（目前是 `"2"`） | 補種子時 |
| `eq_auto` | `{ enabled, fallback }` | 切換自動套用時 |
| `playlist_tabs` | 開著的歌單頁籤 id | 開、關頁籤時 |
| `lyrics_open` | `"0"` 或 `"1"` | 切換歌詞欄時 |
| `volume_curve` | `"log"`（預設）或 `"linear"` | `player_set_volume_curve` command 呼叫時，由 `save_config_kv` 寫入 |
| `audio_output` | `{"version":1,"mode":"wasapi_shared","deviceRef":null}`，最多 4096 位元組 | `db::load_audio_output_pref`／`save_audio_output_pref` 專用，切換接受後更新。`AppConfig` 不含此值，通用指令拒絕保留鍵及前後空白變體 |
| `loudness_compensation` | `"true"` 或 `"false"`（預設 `"false"`） | `player_set_loudness_compensation` command 呼叫時，由 `save_config_kv` 寫入 |
| `hotkeys` | JSON `{ local, global, seekSeconds }`（P2-6，`hotkeys.ts` 的 `parseHotkeys` 讀取） | 設定頁改快捷鍵時 |
| `auto_rating` | `"true"`／`"false"`，沒有時視為 true（P2-4） | 設定頁切換時 |
| `rating_write_tags` | `"true"`／`"false"`，預設 false（P2-4） | 設定頁切換時；`set_rating_cmd` 讀取 |
| `playlist_view:<歌單 id>`、`playlist_view:default` | JSON `{ group, template, twoLine, columns, widths }`（P2-1，`src/player/listView.ts` 的 `parseViewConfig` 讀取，壞資料退回預設） | 在「顯示」面板改設定時；拖欄寬停 500ms 後 |

`session.eq` 與預設由 `eq.ts` 的 `migrateBands` 在讀取時換算成 20 段。10 段依對數頻率內插。18 段保留原中心點增益，43 Hz 依 31 與 63 Hz 內插，22 kHz 沿用 16 kHz。寫回 20 段後，本任務前的 18 段版本無法解讀該向量。

設定缺欄時，`db.rs` 的 `load_config` 沿用 `AppConfig::default()` 的 `volume_curve = "log"` 與 `loudness_compensation = false`。


## scheduled_tasks（P3-4）

| 欄位 | 說明 |
| --- | --- |
| id | 主鍵 |
| name | 任務名稱 |
| enabled | 1／0 |
| trigger_json | 觸發條件（once、daily、weekly、monthly、yearly、interval） |
| action_json | 動作（固定清單） |
| last_run | 上一次執行（本機時間） |
| created_at | 建立或修改的時間，錯過的計算從這裡開始 |
| note | 停用原因等說明 |
