# [#23] P3-5 頻譜視覺化：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 5 項、預審 #14。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@30355ca` |
| 版本 | v1（2026-12-24） |

## 1. 跟規劃不同的地方

| 規劃 | 這次 | 原因 |
| --- | --- | --- |
| 在 `DspSource.fill()` 取樣 | 在 `player.rs` 送進輸出裝置前的最後一個立體聲幀取樣（音量之前） | 本機檔案的主要播放路徑（playback_pipeline）不經過 `DspSource`；最後一個幀本機檔案與電台都會經過，而且已經過等化器、音效、限幅、交叉淡化 |
| `rustfft` | 自己寫的 2048 點基 2 FFT | 加新套件要使用者同意；2048 點約 30 fps 的計算量很小 |

## 2. 圖

```mermaid
flowchart LR
  O["輸出迴圈：每一幀<br/>spectrum::push（關著時只讀一個原子變數）"] --> R["無鎖環形緩衝（4096 格 AtomicU32）"]
  R --> S["player_spectrum_cmd：最近 2048 個樣本<br/>Hann 窗 → FFT → 32／64 個對數頻帶"]
  S --> C["前端 canvas（約 30 fps，requestAnimationFrame）＋峰值保持"]
```

## 3. 做法（已實作）

1. `spectrum.rs`（新）：`push`（單聲道＝左右平均）、`set_enabled`、`fft`、`band_edges`（30 Hz 到 16 kHz 或奈奎斯特頻率，對數平均）、`analyze`（每個 FFT 格只算進中心頻率所在的頻帶，低頻窄頻帶沒有格就用最近的那一格；−80 到 0 dBFS 對應 0 到 1）、`snapshot`。
2. 從上一次讀到現在沒有新樣本（暫停、停止）就回全零。
3. 前端 `Spectrum.tsx`：canvas，約 30 fps 拉一次，上一次還沒回來就不再發；視窗隱藏（縮到系統匣）時不拉；`spectrumMath.ts` 峰值保持。底部播放列與迷你模式各一個。
4. 開關：底部「頻譜」按鈕，存在 `app_config.spectrum_enabled`，預設關。只有開著而且在播放時後端才寫入環形緩衝。

## 4. 資料變更

無（`app_config` 多一個 key）。

## 5. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 1 kHz 正弦波的高峰落在含 1 kHz 的頻帶（44.1 kHz／32 帶、48 kHz／64 帶），大小對得上 −6 dBFS | `spectrum::tests::one_khz_peaks_in_the_band_that_contains_1k` |
| AC2 | FFT 跟直接算的 DFT 一樣 | `fft_matches_dft_on_small_input` |
| AC3 | 關閉時不寫、暫停（沒有新樣本）時歸零 | `ring_zero_when_disabled_or_no_new_samples` |
| AC4 | 開啟時 CPU 增加約 2% 以內、暫停後 CPU 回到原本的水準、畫面 | 實機（沒做） |
| AC5 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |
