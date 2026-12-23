# [#18] P2-7 曲庫統計：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#18] P2-7；`planning.md`；`planning/P2-library-playlists/Design.md` 第 7 項 |
| 基準 | `main@7c2f380` |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：一個只讀的統計檢視：總曲數（含缺檔數）、總長度、總容量、總播放次數、格式分布、最常播的歌手與專輯（前 10）、每月播放量（`play_history`，最近 24 個有播放的月份）。不新增資料表。
- 範圍：`src-tauri/src/stats.rs`（新）、`commands.rs`（`library_stats_cmd`）、`src/player/Stats.tsx`、`Shell.tsx`（側欄「統計」）。

## 2. 圖

```mermaid
flowchart LR
  V["側欄「統計」"] --> C["library_stats_cmd"]
  C --> S["stats::library_stats（只讀 SQL）"]
  S --> A["songs：排除被 CUE 引用的整軌"]
  S --> H["play_history：strftime('%Y-%m', played_at, 'localtime')"]
  S --> R["LibraryStats → Stats.tsx（數字＋長條）"]
```

## 3. 現況（`7c2f380`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 曲庫範圍 | 清單、搜尋、facet 都排除被 CUE 引用的整軌（`path NOT IN (SELECT file_path …)`） | 統計用同一個範圍 |
| CUE 分軌長度 | 虛擬曲目的 `duration_ms` 是整軌長度，區間在 `start_ms`／`end_ms` | 分軌用 `end_ms − start_ms`（`end_ms` 大於 `start_ms` 時），否則用 `duration_ms` |
| 大小 | 分軌的 `file_size` 是整軌的大小 | 分軌不算大小，改加一次整軌那一列的大小 |
| 播放時間 | `play_history.played_at` 是 UTC 的 RFC 3339 | 月份用 SQLite 的 `localtime` 換成電腦的時區 |

## 4. 做法與實作步驟

1. `stats.rs`：`library_stats(conn, top, months)` 一次查完；格式名稱轉大寫合併（`flac` 與 `FLAC` 算同一種），空的算「未知」；歌手、專輯依播放次數排序，只列播放次數大於 0 的；專輯依「專輯＋專輯歌手（沒有就用歌手）」分組。
2. command `library_stats_cmd`（前 10、最近 24 個月），登錄到 `build.rs`、capability、`main.rs`。
3. `Stats.tsx`：四個數字卡、格式與排行用長條，每月播放量用柱狀；只用現有顏色，不加圖表套件。

## 5. 資料變更

無。

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 統計數字跟直接從資料算的一致 | `stats::tests::stats_match_independent_computation`：把列讀出來在 Rust 裡自己加總，跟 `library_stats` 比對（曲數、缺檔、長度、容量、播放次數、格式、排行、每月） |
| AC2 | 只讀、不新增資料表 | 只有 SELECT |
| AC3 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

## 7. 風險

- 10 萬首時每次打開都重算；幾個 GROUP BY 都是整表掃描，只在打開統計時跑一次。
- 每月播放量只列有播放的月份，中間沒有播放的月份不補 0。
