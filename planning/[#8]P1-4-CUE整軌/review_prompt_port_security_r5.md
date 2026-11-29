# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 5 輪，只核對播放與待播的 handle 生命週期）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r4.md`，殘留：播放與待播路徑呼叫 `ffprobe_playback_json_for_request` 時 supervisor 未持有 handle。
- 本輪只判斷此項是否關閉。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正
- `audio_decode.rs` 新增 `ffprobe_playback_json_for_request_with_handle`：接受一個 `File`，移入 supervisor，在 `ffprobe_capture`（內含 spawn）返回後才 drop。
- `player.rs` 的 `prepare_ffmpeg_track_with_validated_source`：以 `try_clone` 複製已驗證 handle，把複本傳給上述函式；原 handle 仍由函式持有到返回。
- `playback_pipeline.rs` 的 `prepare_with_ffmpeg`：新增 `source_handle` 參數，呼叫者（`prepare_track` 內已持有 `file`）以 `try_clone` 傳入；函式內把 handle 移交給 supervisor。

## 請核對
1. 播放與待播兩條路徑是否都把已驗證 handle 交由 supervisor 持有到 spawn 完成。
2. 是否還有其他 ffprobe／ffmpeg 呼叫在子程序啟動前釋放已驗證 handle。
3. 修正本身有無新錯誤（例如 handle 被移動後仍被使用）。

## 輸出
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
表後寫此項是否關閉，並簡答上面 3 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
