# [#20] P3-2 批次轉檔與 CD 抓軌：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 2 項、`planning/P3-tools/Review.md` 預審。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@6873b1e` |
| 版本 | v1（2026-12-24） |

## 1. 預審意見怎麼處理

| 預審 # | 意見 | 處理 |
| --- | --- | --- |
| 1 | `shutdown /s /t 60` 隱含 `/f`，會強制關閉其他程式 | 程式自己倒數 60 秒（畫面上可以取消），倒數完才跑 `shutdown /s /t 0`；預設關 |
| 2、12 | ffmpeg 有 libcdio；要不要系統管理員權限待核對 | CD 抓軌標成「受阻」：這次沒有光碟機可以實測，見 §5 |
| 4 | loudnorm 要指定線性或動態、單次或雙次；動態會升頻到 192k | 固定線性雙次：第一次量、第二次帶入量到的值加 `linear=true`，最後 `aresample` 回原取樣率；只在一對一模式 |
| 9 | 轉檔時的峰值正規化、WMA Pro 編碼沒排進任何一期 | 本機 ffmpeg 沒有 `wmapro` 編碼器，只做 WMA（wmav2）；峰值正規化留待辦（§5） |
| 10 | 做不到的要標「受阻」並保留待辦 | CD 抓軌、峰值正規化列在 §5 |
| 11 | 「CPU 吃滿」不可重現 | 改成：同時轉的數量預設是核心數減 1，可以調；測試檢查每個工作剛好回報一次 |

## 2. 現況（`6873b1e`）

`convert_audio_cmd` 一次一首、`mp3 flac wav ogg` 四種、沒有進度。新的批次轉檔另外做，舊的 command 保留（前端不再用）。

## 3. 圖

```mermaid
flowchart LR
  UI["轉檔畫面（選到的歌）"] -- convert_start_cmd --> P["convert::plan<br/>輸出路徑、撞名與已有檔案先擋"]
  P --> Q["工作佇列"]
  Q --> W1["工作者 1..N（核心數 − 1）"]
  W1 --> F["ffmpeg -n -progress pipe:1<br/>（只允許 file、pipe）"]
  F -- 外部編碼器 --> X["先解成 WAV → 使用者設定的 .exe"]
  F --> T["lofty 補標籤、封面；寫 ReplayGain；合併時寫 .cue"]
  W1 -- convert-progress --> UI
  Q -- convert-done --> UI
  UI -- "勾了關機" --> C["倒數 60 秒（可取消）→ shutdown /s /t 0"]
```

## 4. 做法（已實作）

1. `convert.rs`（新）：格式表（mp3、m4a AAC、ALAC、flac、wav、ogg、opus、WavPack、wma）、`ConvertOptions`、`plan`、`codec_args`、`single_args`、`merge_args`、`merge_cue`、`loudnorm_second_pass`、`external_args`、佇列 `start`／`cancel`。
2. 選項：位元率（有損）、Vorbis 品質、FLAC 壓縮等級、取樣率、位元深度（16／24，無損與外部編碼器）、聲道、同時轉幾首、檔名範本（P3-1 的變數）、輸出模式、正規化（寫 ReplayGain 標籤／loudnorm／不做，預設寫標籤）、保留標籤、保留封面。
3. 不覆蓋：計畫時已有檔案、好幾首寫到同一個檔名、路徑超過 260 字元就整批不開始並列出；ffmpeg 也加 `-n`。
4. 進度：`-progress pipe:1` 的 `out_time_us` 除以預期長度；每首回報 running、done、failed、cancelled。取消時殺掉正在跑的程序並刪掉沒做完的輸出檔。
5. 標籤與封面：一般檔案 `-map_metadata 0`；CUE 分軌不複製整軌的標籤（`-map_metadata -1`）。轉完再用 lofty 寫 P3-1 讀到的標籤（WMA 寫不了，會註明）；封面取來源的嵌入封面，沒有就用同資料夾的 cover.jpg。
6. 合併：每個輸入先 `aresample`＋`aformat` 成同樣的取樣率與聲道，再 `concat`；CUE 每軌起點是前面幾首長度的總和，存成 UTF-8 加 BOM（同 P3-1 的 `cueedit::save`）。
7. 外部編碼器：名稱、副檔名、完整路徑的 .exe、參數範本（要有 `%input%`、`%output%`）。只能從 `set_external_encoders_cmd` 設定，通用設定的 key 擋掉，因為這些程式會被執行。
8. 輸入檔照舊用 `open_validated_file` 驗證是本機檔案（SE11）。
9. 前端：`BatchConvert.tsx` 取代舊的轉檔畫面；右鍵「轉檔…」帶入選到的歌；側欄「轉檔」帶入目前選取。

## 5. 受阻與待辦

| 項目 | 狀態 | 原因與下一步 |
| --- | --- | --- |
| CD 抓軌 | 受阻 | 沒有光碟機可以測。Windows 版 ffmpeg 是否帶 libcdio、讀 CDDA 要不要系統管理員權限都還沒實測（預審 #2、#12）。不畫按鈕，等有光碟機時用 `ffmpeg -f libcdio` 或 `IOCTL_CDROM_RAW_READ` 做小實驗。CD 資料查詢要連網，屬於 P4 |
| 轉檔時的峰值正規化 | 待辦 | 預審 #9。目前只有 ReplayGain 標籤與 loudnorm |
| WMA Pro 編碼 | 不做 | 本機 ffmpeg 沒有 `wmapro` 編碼器 |

## 6. 資料變更

無新資料表。`app_config.convert_external_encoders`（JSON），只能用專用 command 寫。

## 7. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 每種格式產生的 ffmpeg 參數真的轉得出檔案（含 CUE 分軌切段、合併、loudnorm 第二次） | `/home/claude/ci/cache/ffargs.sh`：Linux ffmpeg 6.1.1 跑 `dump_args_for_external_ffmpeg_check` 產生的 12 組參數，ffprobe 檢查編碼、取樣率、聲道、長度 |
| AC2 | 50 個工作的佇列：每個剛好一個最終狀態、結束只通知一次、失敗的不留檔 | `queue_reports_every_job_once_and_finishes_once` |
| AC3 | 轉出的檔（opus）標籤與封面讀得回來；合併的 .cue 讀回來分軌點一致（誤差在 1/75 秒內） | `output_tags_cover_and_merged_cue_round_trip` |
| AC4 | 選項檢查、撞名與已有檔案擋下、合併分組 | `options_are_checked`、`plan_paths_conflicts_and_merge_groups` |
| AC5 | 50 首 flac 轉 opus 的實際速度與 CPU 使用；整張專輯合併後重新掃描跟原本分軌一致 | 實機（沒做） |
| AC6 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |
