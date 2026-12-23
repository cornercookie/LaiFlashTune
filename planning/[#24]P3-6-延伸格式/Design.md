# [#24] P3-6 延伸格式：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 6 項、預審 #6、#15。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@fa0ebb4` |
| 版本 | v1（2026-12-24） |

## 1. 每一項的狀態

| 項目 | 狀態 | 證據與原因 |
| --- | --- | --- |
| 模組音樂（mod、xm、it、s3m、mtm、umx、mo3 與壓縮的 mdz、s3z、xmz、itz） | 已經有 | `scanner.rs` 的 `FORMAT_MATRIX` 在 P0 就把這些列成 ffmpeg 播放、ffprobe 讀資訊；Docker 裡的 ffmpeg 6.1.1 有 `libopenmpt` 解碼器（預審 #15）。使用者電腦上的 ffmpeg 有沒有 libopenmpt 沒有實測 |
| MIDI | 受阻，等決定 | ffmpeg 沒有載入 SoundFont 的合成器（預審 #6）。可行的路：加 `rustysynth`（MIT，純 Rust 的 SoundFont 合成器）並讓使用者在設定頁指定 .sf2；或讓使用者指定外部的 FluidSynth。兩條都要使用者同意（新套件，或執行外部程式） |
| 音樂 CD 直接播放（.cda） | 受阻 | 跟 P3-2 的 CD 抓軌一起，要光碟機實測（Docker 的 ffmpeg 有 `libcdio`，Windows 版沒確認） |
| MPEG-DASH 等串流網址 | 不在本期 | 要連網，歸 P4，預設關 |

## 2. 這次的改動

沒有程式改動。`scanner.rs` 既有的測試已經確認 `mid`、`cda` 不在支援清單裡（不會畫出播不了的項目）。

## 3. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 支援清單裡沒有播不了的格式 | 既有的 scanner 測試（`mid`、`cda` 不在清單） |
| AC2 | 模組音樂在 Windows 上播得出來 | 實機（沒做） |
