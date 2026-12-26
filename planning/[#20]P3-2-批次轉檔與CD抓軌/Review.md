# [#20] P3-2 Review

環境與審查方式同 `[#12]P2-1-歌單分組與顯示設定/Review.md`。

## 實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| convert 測試 | 6 項全過（Wine） |
| ffmpeg 參數 | 12 組都轉得出檔案（Linux ffmpeg 6.1.1；Windows 版 ffmpeg 沒測） |
| 全部測試 | node 13 檔全過；cargo test（Wine）398 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 實機 | 沒做：Windows 上的實際轉檔、進度條、取消、關機倒數、外部編碼器、50 首的速度 |

## 實作審查（Spec → Code → Security）

2026-12-24～26 做完，結果與每條的處理記在 `P3-tools/Review.md` 的「實作審查」。
