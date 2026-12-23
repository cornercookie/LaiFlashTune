# [#19] P3-1 標籤編輯補齊：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 1 項、`planning/P3-tools/Review.md` 預審。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@5ed40a7` |
| 版本 | v1（2026-12-24） |
| 分段 | A 欄位、封面、格式限制；B 批次工具；C BPM、CUE 分軌點；D ReplayGain 計算、簡繁轉換 |

## 1. 預審意見怎麼處理

| 預審 # | 意見 | 這份 Design 的處理 |
| --- | --- | --- |
| 3 | ReplayGain 計算規格不足 | §5 D：參考響度 −18 LUFS（ReplayGain 2.0）、峰值用取樣峰值、比較基準與誤差寫明 |
| 5 | 改檔名沒有部分失敗的回復；漏了 CUE 與綁定檔案 | §5 B：逐檔改名＋資料庫逐筆交易，失敗的檔案搬回原名；CUE 整軌與 CUE 分軌不改名 |
| 11 | 完成條件不可重現（BPM 誤差沒有定值） | §5 C：用產生的節拍音軌測，容許 ±1 BPM |
| 16 | 簡繁轉換要詞彙級對照（OpenCC） | §5 D：需要新套件或詞庫資料，要使用者同意後才加 |

## 2. 現況（`5ed40a7`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 讀標籤 | `extras::read_tags` 只回資料庫的欄位 | 改成讀檔案上的主要標籤 |
| 寫標籤 | `extras::write_tags` 只寫 7 個欄位；檔案沒有主要標籤就失敗；CUE 分軌也會試著寫 | 補欄位、沒有標籤就建一個、CUE 分軌直接拒絕 |
| 封面 | 掃描只用同資料夾的 cover.jpg；嵌入封面在掃描時不讀（P0-SE7） | 封面編輯另外處理，見 §3 |
| 大檔與封面 | `scanner::lofty_meta_for_scan`：50 MB 以上的檔案走舊預檢，含嵌入封面就拒絕入庫 | 50 MB 以上不寫嵌入封面 |
| 音軌總數 | lofty 0.9 把 ID3v2 `TRCK`、APE `Track` 讀成號碼／總數兩欄，寫回時不合併 | 這兩種格式寫成「3/12」 |
| WMA | lofty 不支援 ASF | 唯讀，畫面寫明原因 |

## 3. 圖

```mermaid
flowchart LR
  T["標籤畫面"] -- read_tags_cmd --> R["tagedit::read（檔案主要標籤）"]
  T -- write_tags_cmd --> W["tagedit::write → 更新 songs"]
  T -- "pick_image_cmd → set_cover_cmd" --> C["tagedit::set_cover<br/>（50 MB 以上拒絕）"]
  C --> TH["data/covers 縮圖 → songs.cover_path"]
  TH --> UI["清單與正在播放區重抓縮圖"]
  T -- remove_cover_cmd --> RM["移除嵌入圖；縮圖刪掉，改回 cover.jpg 或空"]
  T -- "pick_save_image_cmd → export_cover_cmd" --> EX["匯出（不覆蓋）"]
```

## 4. 做法：A 欄位、封面、格式（已實作）

1. `tagedit.rs`（新）：`read`、`validate`、`write`、`load_cover_image`、`set_cover`、`remove_cover`、`embedded_cover`、`export_cover`、`thumbnail_into`。
2. `TagEdit` 加專輯歌手、作曲、註解、總音軌數、總碟數、內嵌歌詞、BPM；讀取時另外回標籤格式、唯讀原因、有沒有封面。
3. 長度上限：一般欄位 4 KB（跟掃描器的單欄上限一樣）、歌詞 64 KB、封面圖檔 10 MB。空字串＝移除那一欄。
4. 封面：JPEG、PNG 原樣寫入，其他圖檔轉 JPEG；換封面只換「正面封面」，其他圖片保留；縮圖用掃描器同一套規則（200×200 JPG，檔名是路徑雜湊）。
5. 新 command：`set_cover_cmd`、`remove_cover_cmd`、`export_cover_cmd`、`pick_image_cmd`、`pick_save_image_cmd`（PowerShell 檔案對話框，跟既有的 `browse_folder_cmd` 同作法）。
6. 前端：標籤畫面全部欄位、歌詞、封面三個按鈕；換封面後清掉那首的縮圖快取，清單與底部正在播放區重抓。

## 5. 做法：B 批次工具（已實作）

1. `batchtag.rs`（新）：`BatchOp`（rename／number／fromFilename／case）、`plan_rename`、`plan_tags`、`apply_rename`；`extras::batch_preview`、`batch_apply`；command `batch_tag_preview_cmd`、`batch_tag_apply_cmd`。一次最多 5000 首。
2. 改檔名：範本變數 `%title% %artist% %album% %albumartist% %genre% %year% %track% %disc% %filename%`；空值寫「未知」（音軌號寫 00）；`%albumartist%` 空的用歌手。範本要是相對路徑、不能含 `.`、`..`、磁碟代號。每一層各自清理：`<>:"/\|?*` 與控制字元換 `_`，去掉結尾的點與空白，保留名稱（CON、NUL、COM1…）前面加 `_`，單層 200 個字元。
3. 不改的情況（預覽列「不改」並寫原因）：CUE 分軌、新路徑不在曲庫資料夾裡、新路徑超過 260 字元、新路徑已有檔案、兩首改成同一個檔名（兩首都不改）。目的資料夾要在曲庫資料夾裡。
4. 執行：後端重算計畫；逐首 `rename`，成功後 `UPDATE songs SET path WHERE id AND path=舊路徑`；資料庫沒更新就把檔案搬回原名，搬不回去時寫出檔案現在的位置。同名 `.lrc` 一起搬。歌單、播放次數、書籤都用 song_id 連，不用改。跨磁碟的搬移會失敗並列出（不做複製再刪除）。
5. 標籤工具：自動編號（依清單目前的順序）、從檔名填標籤（`%ignore%` 略過一段，兩個變數中間要有分隔文字）、大小寫（每字首大寫、句首大寫、全大寫、全小寫；只改歌名、歌手、專輯、專輯歌手）。寫入走 `extras::write_tags`，唯讀的歌列為不改。
6. 前端：右鍵「批次標籤工具…」開視窗，四種工具、預覽表、執行；改完重抓這幾首。

## 5.1 做法：C、D（待做）

- C BPM：onset 包絡＋自相關，60–200；測試用產生的節拍音軌，容許 ±1 BPM。CUE 分軌點：在目前位置加分軌點，存成 P1-4 格式的 .cue，不覆蓋既有 .cue 以外的檔案。
- D ReplayGain：EBU R128 響度，參考 −18 LUFS，取樣峰值，寫 P1-1 讀的那組標籤；簡繁轉換要詞彙級對照。兩者都需要新的套件或詞庫，要先問使用者。

## 6. 資料變更

無新欄位。`songs.album_artist` 在寫標籤時一起更新；`songs.cover_path` 在換封面、移除封面時更新。

## 7. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 新欄位在 MP3、FLAC、WAV 寫入後讀得回來；清空的欄位被移除，其他欄位不動 | `tagedit::tests::extended_fields_round_trip_on_mp3_flac_and_wav` |
| AC2 | 沒有標籤的檔案也能寫 | `write_creates_primary_tag_when_file_has_none` |
| AC3 | CUE 分軌、WMA 唯讀；長度與數字範圍有檢查 | `read_only_for_cue_tracks_and_wma_and_limits_are_checked` |
| AC4 | 封面加入、取代（正面封面只有一張）、匯出（不覆蓋）、移除、產生縮圖；不是圖的檔案拒絕 | `cover_set_export_remove_round_trip` |
| AC5 | 換封面後清單與正在播放區立刻更新 | 實機（沒做） |
| AC6 | 範本 20 首改名後，路徑、播放次數、歌單項目都對得上；資料庫失敗的那首搬回原名；.lrc 跟著搬 | `batchtag::tests::rename_apply_moves_files_keeps_ids_and_rolls_back_on_db_failure` |
| AC7 | 撞名、已有檔案、不在曲庫、CUE 都不改；範本與檔名清理規則 | `rename_plan_detects_conflicts_and_roots_and_cue`、`sanitize_and_template_rules` |
| AC8 | 自動編號、大小寫、從檔名填標籤 | `tag_plans_number_case_and_from_filename`、`filename_pattern_parsing` |
| AC9 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

## 8. 風險

- 寫標籤用 `lofty::read_from_path`，會把檔案原有的嵌入封面讀進記憶體（掃描時刻意避免的事）。這是使用者對單一檔案的操作，不是整個曲庫，跟改動前的寫入路徑相同。
- 一組歌的組標題封面用組裡第一首；改的不是第一首時，組標題不會變。
