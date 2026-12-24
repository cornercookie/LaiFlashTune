# [#19] P3-1 標籤編輯補齊：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 1 項、`planning/P3-tools/Review.md` 預審。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@5ed40a7` |
| 版本 | v1（2026-12-24） |
| 分段 | A 欄位、封面、格式限制；B 批次工具；C BPM、CUE 分軌點；D ReplayGain 計算；E 簡繁轉換 |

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

## 5.1 做法：C BPM 與 CUE 分軌點（已實作）

1. `analysis.rs`（新）：`decode_mono` 先用 symphonia（含 SE7 封包預檢），不行再用本機 ffmpeg（只允許 file、pipe 協議，輸出 22050 Hz 單聲道）。只解要的那一段。
2. BPM：一階差分後每約 5 ms 算對數能量，取正的增量當起音包絡，三點平滑、去平均；以 0.1 BPM 的格子算正規化自相關，60–200 之間找局部高峰，跟最高峰差不到 25% 的高峰裡取最快的（120 與 60 都對得上時取 120）。最高峰不到 0.3、包絡起伏太小或音訊不到 8 秒就回「偵測不到」。分析時跳過開頭（最多 30 秒或全長四分之一），看 60 秒；CUE 分軌只看自己那一段。
3. 標籤畫面「偵測 BPM」填進表單（按寫入才存）；批次工具多一個「偵測 BPM」。批次預覽與執行的 command 改成不在主執行緒跑。
4. `cueedit.rs`（新）：右鍵正在播放的歌「在目前位置加 CUE 分軌點」。一般檔案在同資料夾建 `<檔名>.cue`（第 1 軌是整個檔案，再切開）；已經有同名 .cue 就改那一份；CUE 分軌就改它的 .cue。分軌點離開頭、結尾、其他分軌點至少 1 秒；最多 99 軌。改既有的 .cue 先備份成 `.cue.bak`（已有備份不蓋），先寫暫存檔再改名。寫出 UTF-8 加 BOM；只保留 TITLE、PERFORMER、REM GENRE、REM DATE、INDEX 01，INDEX 00 不保留。.cue 指向別的檔案或有讀不懂的軌就不改。存完要重新掃描才會出現分軌。

## 5.2 做法：D ReplayGain 計算（已實作）

1. `rgcalc.rs`（新）：自己實作 ITU-R BS.1770-4／EBU R128，不用規劃寫的 `ebur128` crate，因為加新套件要使用者同意；完成條件（跟通用工具相差 0.1 dB）用 ffmpeg 的 `ebur128` 濾波器驗證。
   - K 加權：高架濾波＋RLB 高通，係數依取樣率計算（libebur128 的公式），所以 44.1 kHz 等非 48 kHz 也對。
   - 400 ms 區塊、每 100 ms 一塊（75% 重疊）；−70 LUFS 絕對門檻、−10 LU 相對門檻。5.1 的 LFE 不算、環繞聲道權重 1.41。
   - 參考響度 −18 LUFS（ReplayGain 2.0），增益＝−18 − 響度；峰值是取樣峰值（不是真峰值）。
   - 專輯：同一張專輯（專輯歌手或歌手＋專輯名稱，不分大小寫）所有區塊合起來算門檻，峰值取最大。沒有專輯名稱的歌不算專輯值。
2. 解碼：`analysis::for_each_chunk`，先 symphonia，不行用 ffmpeg 解成 48 kHz 立體聲（多聲道會被降成立體聲，這種檔案的數值會有差）。CUE 分軌只量自己那一段。
3. 寫入：REPLAYGAIN_TRACK_GAIN／PEAK、REPLAYGAIN_ALBUM_GAIN／PEAK（格式「-6.25 dB」、「0.987654」）。ID3v2 寫成 TXXX（lofty 0.9 從通用標籤轉換會失敗，所以直接組 ID3v2 標籤）；MP4 寫 `----:com.apple.iTunes:` freeform；Opus 另外寫 R128_TRACK_GAIN／R128_ALBUM_GAIN（Q7.8，對 −23 LUFS）。只算單首時清掉舊的專輯值。寫入成功同時更新資料庫的四個欄位，播放馬上用新值。CUE 分軌只算不寫。
4. 批次工具多一個「ReplayGain」：預覽只算、執行才寫，各算一次。command `replaygain_calc_cmd`，不在主執行緒跑。

## 5.3 做法：E 簡繁轉換

使用者 2026-12-24 同意加 `ferrous-opencc`（=0.4.0，Apache-2.0，純 Rust 的 OpenCC）。只開 `s2t-conversion`、`t2s-conversion`，不開日文與命令列。詞庫在編譯時嵌進執行檔，不用另外下載，也不連網。

- 放在批次工具裡，新的 `BatchOp::Chinese { fields, mode }`，跟大小寫一樣先預覽再執行，沿用 B 的寫入、CUE／WMA 唯讀規則。
- 方式四種：`s2twp`（簡→繁，台灣用詞，例如「软件」→「軟體」）、`s2t`（簡→繁，只換字）、`tw2sp`（繁→簡，台灣用詞轉回）、`t2s`（繁→簡）。預設 `s2twp`。
- 欄位只能是歌名、歌手、專輯、專輯歌手、曲風；其他欄位或方式一律拒絕。
- 轉換器第一次用時才建立，之後重用（`OnceLock`）。
- 限制：OpenCC 是詞庫對照，人名、團名這類專有名詞偶爾會轉錯，所以一定要先看預覽。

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
| AC9 | BPM：8 個速度（62–174）× 兩種取樣率的節拍音軌都在 ±1 BPM 內；長音與太短的音訊回「偵測不到」 | `analysis::tests::bpm_within_one_on_generated_click_tracks`、`bpm_none_for_steady_tone_and_short_audio` |
| AC10 | 新建與修改 .cue 後，P1-4 的解析器讀回來的分軌點、曲名、專輯一致；改既有檔先備份；指向別的檔案就不改 | `cueedit::tests::*` |
| AC11 | ReplayGain 響度跟 ffmpeg 6.1.1 `ebur128` 相差 0.1 以內（48 kHz、44.1 kHz 立體聲、48 kHz 單聲道、兩段接起來的專輯） | `rgcalc::tests::loudness_matches_ffmpeg_ebur128_within_0_1`；參考值與產生方式在 `src-tauri/tests/fixtures/rg/` |
| AC12 | ReplayGain 標籤寫進 MP3（TXXX）與 FLAC，P1-1 讀的鍵讀得回來；只算單首時清掉專輯值；專輯分組 | `tags_round_trip_through_p1_1_scanner_keys`、`album_grouping_and_compute_on_fixtures` |
| AC13 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |
| AC14 | 簡繁轉換是詞彙級（「软件」→「軟體」、「头发」→「頭髮」），四種方式來回正確；只改勾選的欄位；不合法的欄位或方式拒絕 | `batchtag::tests::chinese_conversion_uses_phrases_not_just_characters` |

## 8. 風險

- 寫標籤用 `lofty::read_from_path`，會把檔案原有的嵌入封面讀進記憶體（掃描時刻意避免的事）。這是使用者對單一檔案的操作，不是整個曲庫，跟改動前的寫入路徑相同。
- 一組歌的組標題封面用組裡第一首；改的不是第一首時，組標題不會變。
