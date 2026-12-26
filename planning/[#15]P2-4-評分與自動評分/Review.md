# [#15] P2-4 Review

環境與審查方式同 `[#12]P2-1-歌單分組與顯示設定/Review.md`。

## 實測（2026-12-24）

| 項目 | 結果 |
| --- | --- |
| node 測試 | 12 檔全過（新增 `listen.test.mjs`） |
| cargo test（Wine） | 370 passed、4 failed（Wine 不支援 junction，改動前就失敗）、43 ignored |
| 過程中發現 | lofty 0.9.0 寫 POPM 會被自己的 `verify_frame` 拒絕；已在 vendor 補一行並記錄。公式的測試值一開始寫錯（6 次聽完是 4 星不是 5 星），已改成跟公式一致 |
| release exe | 建置成功，新的 `index-*.js` 在 exe 裡 |
| 名稱檢查 | 空的 |
| 實機 | 沒做：點星星的手感、Windows 檔案總管或其他播放器讀不讀得到寫進去的評分 |

## Design／實作審查

自我審查（2026-12-24，非獨立審查）：repo 流程要的 Spec／Code／Security 獨立審查需要另一個審查者，這次只有實作者自己複查，結果記在 `planning/P2-library-playlists/Review.md` 的「P2 實作自我審查」。獨立審查仍待做。

## 實作審查（Spec → Code → Security）

2026-12-24～26 做完，結果與每條的處理記在 `P2-library-playlists/Review.md` 的「實作審查」。
