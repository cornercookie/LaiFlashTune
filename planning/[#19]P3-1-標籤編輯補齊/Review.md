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

## Design／實作審查

待進行。
