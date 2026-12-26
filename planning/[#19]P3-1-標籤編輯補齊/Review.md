# [#19] P3-1 Review

環境與審查方式同 `[#12]P2-1-歌單分組與顯示設定/Review.md`。

## A 欄位、封面、格式：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| tagedit 測試 | 4 項全過（Wine） |
| 全部測試 | node 13 檔全過；cargo test（Wine）377 passed、4 failed（Wine 不支援 junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：檔案對話框、換封面後畫面更新、WMA 唯讀提示 |

## B 批次工具：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| batchtag 測試 | 5 項全過（Wine，測試環境改成 UTF-8 語系，否則 Wine 建不了中文資料夾） |
| 全部測試 | node 13 檔全過；cargo test（Wine）382 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：真的曲庫改名、跨磁碟搬移、視窗操作 |

## C BPM 與 CUE 分軌點：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| analysis、cueedit 測試 | 6 項全過（Wine） |
| 全部測試 | node 13 檔全過；cargo test（Wine）388 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：真實音樂的 BPM 準確度（只用產生的節拍音軌測）、右鍵加分軌點後重新掃描 |

## D ReplayGain：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| rgcalc 測試 | 4 項全過（Wine） |
| 跟 ffmpeg 比 | 48 kHz 立體聲、44.1 kHz 立體聲、單聲道、專輯四組都在 0.1 以內（ffmpeg 只印到 0.1） |
| 全部測試 | node 13 檔全過；cargo test（Wine）392 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 偶發失敗 | 整套平行跑時，`playback_pipeline` 兩個交叉淡化測試（`crossfade_mid_playback_disable_memory_b_and_stream_a_ring_no_skip`、`crossfade_case2_stream_to_stream_playback_core`）在 4 核心的 Wine 環境偶爾失敗（這次 7 輪有 4 輪多 1 個失敗）；單獨跑 5 輪全過。這兩個測試等背景執行緒填資料，跟這次的改動沒有共用程式；加了新測試之後整套比較忙才出現 |
| 實機 | 沒做：真實音樂、MP4 與 Opus 的 ReplayGain 標籤、多聲道檔案 |

## E 簡繁轉換：實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| 套件 | `ferrous-opencc` =0.4.0（Apache-2.0），只開簡繁兩個 feature；新增的相依：fst、rkyv 與它的 derive 等 |
| 測試 | `chinese_conversion_uses_phrases_not_just_characters` 通過（Wine） |
| 全部測試 | node 17 檔全過；cargo test（Wine）417 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：真實曲庫的專有名詞轉換結果 |

## 實作審查（Spec → Code → Security）

2026-12-24～26 做完，結果與每條的處理記在 `P3-tools/Review.md` 的「實作審查」。
