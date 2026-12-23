# [#15] P2-4 評分與自動評分：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#15] P2-4；`planning.md`；`planning/P2-library-playlists/Design.md` 第 4 項 |
| 預審處理 | P2 預審 #1：自動評分沒有公式、沒有「實際聽了多少」的紀錄；手動切歌、拖進度條不經過 `on_empty` |
| 基準 | `main@ab4654f` |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：手動評 0–5 星（清單評分欄與正在播放區都能直接點）；自動評分依聽完與略過次數計算，手動評分永遠優先；智慧歌單可以用評分與略過次數當條件；選用的「寫回檔案標籤」。
- 範圍：`db.rs`（新欄位、排序白名單）、`models.rs`（`Song.rating／auto_rating／skip_count`）、`ratings.rs`（新）、`commands.rs`（`set_rating_cmd`、`record_listen_cmd`）、`smart.rs`／`smartSpec.ts`（白名單）、`src/player/listen.ts`（聽完／略過判斷）、`Stars.tsx`、`listView.ts`（評分欄）、`Shell.tsx`、`vendor/lofty`（一行修正，見 §4.5）。

## 2. 圖

```mermaid
sequenceDiagram
  participant FE as Shell（每 250ms 輪詢）
  participant L as listen.ts
  participant DB as SQLite（ratings.rs）
  FE->>L: onSnapshot(playSeq, songId, ended)
  alt 新的 play_seq，而且上一首沒被手動換掉
    L-->>FE: complete = 上一首
    FE->>DB: record_listen_cmd(上一首, complete)
  else 順序模式播完 ended
    L-->>FE: complete = 這一首
    FE->>DB: record_listen_cmd(這一首, complete)
  end
  Note over FE,L: 使用者點歌、下一首、書籤、右鍵開檔（manualLoad／manualPrepareAndPlay）
  FE->>L: onManualSwitch(位置, 長度)
  alt 位置 ÷ 長度 < 30%
    FE->>DB: record_listen_cmd(這一首, skip)
  end
  DB->>DB: 同一交易重算 auto_rating（rating 不動）
```

## 3. 現況（`ab4654f`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 播放次數 | `song_played` 在每次新的 `play_seq` 開始播放時 +1（`Shell.tsx` 輪詢） | 「開始播」不等於「聽完」，另記 `complete_count` |
| 換曲事件 | 自然換曲、交叉淡化都會產生新的 `play_seq`；手動載入走 `manualLoad`（token 確認）；拖進度條是 `player_seek`，不改 `play_seq` | 前端在手動載入時判斷略過，在新 `play_seq` 出現時判斷聽完 |
| 標籤寫入 | lofty 0.9（vendor）。`ItemKey::Popularimeter` 在 ID3v2 對應 POPM（二進位）、在 Vorbis 對應 `RATING`（`tag/item.rs`） | 只支援這兩種標籤格式；其他格式逐一列為失敗 |

## 4. 做法與實作步驟

1. **資料**：`songs` 補 `rating INTEGER`、`auto_rating INTEGER`、`skip_count INTEGER DEFAULT 0`、`complete_count INTEGER DEFAULT 0`。所有查歌的欄位清單（`db.rs` 4 處、`extras.rs`、`smart.rs`）與兩個 `song_from_row` 一起補上 rating、auto_rating、skip_count。
2. **公式**（`ratings::compute_auto`）：`balance = (完成 − 略過) ÷ (完成 + 略過 + 2)`，`auto = round(2.5 + 2.5 × balance)`，夾在 1–5；完成與略過都是 0 時是 NULL。聽完 1 次 3 星、3 次 4 星、8 次以上 5 星；略過 1 次 2 星、3 次以上 1 星。分母 +2 讓前幾次不會一下子衝到兩端。測試涵蓋單調性（多聽完不降、多略過不升）。
3. **判斷**（`listen.ts`，有 node 測試）：略過＝手動換歌時位置 ÷ 長度 < 30%（長度不明不判）；聽完＝新的 `play_seq` 出現而上一首沒有被手動換掉，或順序模式 `ended`。同一次播放只記一次；電台與臨時歌曲（id 0）不記；暫停與拖進度條不算。
4. **手動評分**：`set_rating_cmd(songIds, rating)`，0–5 或 null（清除）；只動 `rating`。點目前那顆星會清除。多選時右鍵範圍內的每一首一起改（跟批次標籤一樣用 `actedSongs`）。
5. **寫回檔案標籤**（預設關，`app_config.rating_write_tags`）：ID3v2（MP3、WAV 的主要標籤）寫 POPM（email `SonicLedger`，星等對到 1／64／128／196／255），Vorbis Comment（FLAC、Ogg）寫 `RATING`（星等 × 20）。其他標籤格式、CUE 分軌（共用一個實體檔）不寫，逐一列出「檔名：原因」，資料庫的評分照樣改。
   - lofty 0.9.0 讀得到 POPM，但寫入時的 `verify_frame` 少了 POPM 這一條，會回「invalid frame」。在 `vendor/lofty/src/id3/v2/write/frame.rs` 補一行，並在 `vendor/lofty/README.md` 末尾記錄；升級 lofty 時要重新確認。
6. **自動評分開關**（預設開，`app_config.auto_rating`）：關掉時畫面不顯示自動評分；次數照樣記錄。
7. **畫面**：清單可以勾「評分」欄；正在播放區的歌手列後面有五顆星。手動評分亮紅色；沒有手動評分時用暗色顯示自動評分。設定頁有兩個開關。
8. **智慧歌單**：白名單加 `rating`（手動）、`auto_rating`、`skip_count`；前後端欄位表仍由 node 測試比對一致。

## 5. 資料變更

- `songs` 新欄位：`rating`、`auto_rating`、`skip_count`、`complete_count`。
- `app_config`：`auto_rating`（"true"／"false"，預設視為 true）、`rating_write_tags`（預設 false）。

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 評分關掉重開還在 | `ratings::tests::manual_rating_is_never_overwritten_by_listens`：寫入後關閉、重開資料庫讀回 |
| AC2 | 常聽完的上升、常被略過的下降 | `auto_rating_rises_with_completes_falls_with_skips`（含單調性）；同一個測試裡 8 次聽完到 5 星、再 40 次略過降到 1 星 |
| AC3 | 手動評過的不被自動值蓋掉 | 同一測試：自動值變化時 `rating` 一直是 2 |
| AC4 | 寫失敗的檔案逐一列出 | `set_rating_cmd` 回傳 `failed`，畫面列出；`rating_tag_round_trips_for_flac_mp3_and_wav` 驗證 FLAC、MP3、WAV 寫入、改值、清除都讀得回來 |
| AC5 | 略過的定義是播不到 30% 就換下一首 | `listen.test.mjs` |
| AC6 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

## 7. 風險

- 聽完與略過在前端判斷，視窗關著時（例如縮到系統匣但程序還在跑）仍會輪詢，所以照算；程式關掉時正在播的那一首不記。
- 「寫回檔案標籤」改的是使用者的音樂檔，所以預設關，而且只在手動評分時寫，自動評分不寫進檔案。
- 新增的 `sample_44100_stereo.mp3` 測試樣本由 ffmpeg 產生（見 `tests/fixtures/formats/SOURCES.md`）。
