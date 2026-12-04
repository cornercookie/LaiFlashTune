| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | `player.rs:2407–2419`；`playback_pipeline.rs:3463–3468、3565–3587`；`audio_decode.rs:393、420、531` | 播放與待播仍有相同的 handle 提前釋放競態。 | 兩條路徑仍呼叫 `ffprobe_playback_json_for_request`，經 `ffprobe_run` 傳入 `None`，supervisor 未持有 handle。若 supervisor 通過期限檢查後暫停於 spawn 前，呼叫端可先逾時並經 `?` 返回，釋放外層 handle，之後 supervisor 才繼續 spawn（`:466–475`）。此為靜態控制流程判讀，未實測競態。 | 播放用 helper 同樣讓 supervisor 持有已驗證 handle；後續解碼仍需使用時，可移入複製的 handle，保留播放輸出選擇與取消機制。 |

**掃描路徑的上一輪殘留已關閉；但依第 2 題核對，#1 的 handle 生命週期問題尚未全部關閉。**

1. **掃描逾時時是否持有至 spawn 完成？是。** `scanner.rs:1176` 移交所有權；`audio_decode.rs:413–415` 在 `ffprobe_capture` 返回後才 drop，涵蓋 spawn 與清理。呼叫端逾時不會釋放 supervisor 持有的 handle。
2. **其他地方是否仍可能提前釋放？是。** 如表列播放與待播路徑，仍存在同一競態。
3. **修正本身有無新錯誤？未發現。** 配額取得或 supervisor 建立失敗時，尚無背景子程序待啟動，釋放 handle 合理；既有無 handle 呼叫仍保留原行為。

全程唯讀；核讀的五個核心程式檔複核雜湊一致。未執行測試，272 passed、0 failed 為作者提供。

結論：不通過