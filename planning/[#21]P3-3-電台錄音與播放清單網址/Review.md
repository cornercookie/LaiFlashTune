# [#21] P3-3 Review

環境與審查方式同 `[#12]P2-1-歌單分組與顯示設定/Review.md`。

## 實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| radiorec 測試 | 5 項全過（Wine） |
| curl 輸出格式 | 本機 Linux curl 8.5 對 Python 的 ICY 測試伺服器：`--include --http0.9` 輸出「302 標頭＋ICY 200 標頭＋夾著標題的音訊」，跟解析器的假設一樣；不加 `--http0.9` 會失敗 |
| 全部測試 | node 13 檔全過；cargo test（Wine）403 passed、4 failed（junction，改動前就失敗）；release exe 建置成功；名稱檢查空的 |
| 沒測 | Windows 內建的 curl、真的網路電台、整條播放加錄音路徑（`radio_tests.rs` 的整合測試本來就標成 ignore，要 Windows 的 curl 與 ffmpeg） |

## 實作審查（Spec → Code → Security）

2026-12-24～26 做完，結果與每條的處理記在 `P3-tools/Review.md` 的「實作審查」。
