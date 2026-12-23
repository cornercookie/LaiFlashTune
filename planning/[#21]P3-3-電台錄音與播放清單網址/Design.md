# [#21] P3-3 電台錄音與播放清單網址：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 3 項、預審 #7。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@73c5f01` |
| 版本 | v1（2026-12-24） |

## 1. 現況（`73c5f01`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 電台播放 | `radio.rs`：系統 curl 抓串流 → ffmpeg（只讀 pipe）解成 PCM | 只有 curl 連網，這個安全做法保留 |
| 電台畫面的播放鍵 | `Tools.tsx` `RadioView` 的 ▶ 只呼叫 `onPlay(s.url)`（= `setRadioTitle`），從來沒有呼叫 `player_play_url` | 畫面上按了不會播，這次一併修正 |
| ICY 回應 | 本機 curl 8.5 對 SHOUTcast v1 的「ICY 200 OK」不加 `--http0.9` 會失敗 | 加 `--http0.9`（curl 7.64 以後才有） |
| 預審 #7 | ffmpeg tee 拿不到播放用的 PCM 加原樣的壓縮串流 | 在 curl 與 ffmpeg 中間加一條轉送執行緒分流 |

## 2. 圖

```mermaid
flowchart LR
  C["系統 curl<br/>--include --http0.9<br/>Icy-MetaData: 1"] --> R["radiorec::relay<br/>讀掉回應標頭、拿掉 ICY 標題區塊"]
  R -- 純音訊位元組 --> F["ffmpeg（只讀 pipe）→ PCM → 播放"]
  R -- 錄音中 --> W["錄音檔（原樣保存）<br/>標題換了／到時間就切檔"]
  W -- 停止後 --> T["選了其他格式：ffmpeg 轉檔，成功才刪原檔"]
  U["貼 .pls／.m3u／.asx"] --> P["radiorec::resolve<br/>curl 下載 ≤ 64 KB、解析"] --> C
```

## 3. 做法（已實作）

1. 播放清單：網址路徑以 `.pls`、`.m3u`、`.m3u8`、`.asx` 結尾時先用系統 curl 下載（64 KB、15 秒、只允許 http／https、最多 5 次轉址），解析 PLS 的 `FileN=`、M3U 的非註解行、ASX 的 `<ref href>`，只收 http／https，最多兩層。含 `#EXT-X-` 的是 HLS：要讓 ffmpeg 自己連網，跟現在的安全做法不合，回「還不支援」（受阻，見 §5）。
2. curl 加 `--include` 與 `Icy-MetaData: 1`；轉送執行緒讀掉所有回應標頭（含轉址那幾次），從最後一個讀 `icy-metaint`、`content-type`、`icy-name`。
3. 有 `icy-metaint` 就把每隔 metaint 個位元組夾著的標題區塊拿掉，解出 `StreamTitle`（UTF-8 不合法就當 Latin-1）。交給 ffmpeg 的是純音訊。
4. 錄音：使用者按開始時，轉送執行緒從下一段開始把同一份音訊位元組寫進檔案（`create_new`，不覆蓋，同名加編號）。副檔名依 content-type（mp3、aac、ogg、flac、wav）。分檔：不分、曲目標題換了就切、每 N 分鐘切。檔名「日期時間 標題」或「日期時間 電台名」。
5. 收尾：停止錄音、串流結束（停止播放、換台）、程式關閉時，轉送執行緒結束就 flush 並關檔。換台時用串流編號避免舊的執行緒動到新串流的狀態。
6. 轉存其他格式（flac、ogg、mp3、wav、WavPack）：錄完以後在背景用 ffmpeg 轉（`-n`、只允許 file、pipe），轉成功才刪原樣保存的檔。
7. 前端：電台的 ▶ 先解析再呼叫 `player_play_url`；錄音區塊（資料夾、格式、分檔、開始／停止、每秒更新錄音時間與檔名、目前曲目）。
8. command：`radio_resolve_cmd`、`radio_record_start_cmd`、`radio_record_stop_cmd`、`radio_record_status_cmd`。排程開始／停止錄音在 P3-4 用這幾個。

## 4. 資料變更

無。

## 5. 受阻與待辦

| 項目 | 狀態 | 原因 |
| --- | --- | --- |
| HLS（m3u8 分段串流） | 受阻 | 要讓 ffmpeg 用 http／tls 協議自己抓分段，跟「只有 curl 連網」的安全做法衝突，要另外設計與審查 |
| 舊版 Windows 的 curl | 風險 | `--http0.9` 要 curl 7.64 以後；Windows 10 1803 內建 7.55 會因為不認得參數而整個播不了 |

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | PLS、M3U、ASX 解析出串流網址；HLS 認得出來；只收 http／https | `radiorec::tests::playlists_parse` |
| AC2 | 轉址加 ICY 的回應標頭讀得對 | `headers_across_redirects_and_icy`；另外用本機 curl 8.5 對 Python 寫的 ICY 測試伺服器確認 `--include --http0.9` 的輸出格式跟解析器假設的一樣 |
| AC3 | 標題區塊不論切在哪裡都拿得乾淨，標題解得出來 | `icy_stripper_removes_metadata_across_chunk_boundaries`（每次 1、3、7、100 位元組） |
| AC4 | 錄音是原樣的音訊位元組、標題換了切檔、檔名用標題、交給 ffmpeg 的不含標題區塊；沒在播不能錄 | `relay_records_raw_bytes_and_splits_by_title` |
| AC5 | 錄一個 mp3 電台 5 分鐘能直接播、長度約 5 分鐘；貼 .pls 網址播得出聲音 | 實機（沒做，沒有網路電台可以測） |
| AC6 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |
