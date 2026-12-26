# [#24] P3-6 Review

## 實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| 本機 ffmpeg 能力 | Docker 的 ffmpeg 6.1.1：`-demuxers` 有 libopenmpt、`-devices` 有 libcdio；沒有 MIDI 合成器 |
| 程式 | v1 沒有改動 |

## v2 MIDI：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| 套件 | `rustysynth` =1.3.8（MIT），沒有其他相依 |
| 測試 | midi 4 項、scanner 1 項、playback_pipeline 1 項全過（Wine）。音色檔與 MIDI 是測試程式產生的最小檔案 |
| 全部測試 | node 17 檔全過；cargo test（Wine）417 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：真正的 GM 音色檔、合成速度、在 Windows 上播放、seek、接下一首 |

## 實作審查（Spec → Code → Security）

2026-12-24～26 做完，結果與每條的處理記在 `P3-tools/Review.md` 的「實作審查」。
