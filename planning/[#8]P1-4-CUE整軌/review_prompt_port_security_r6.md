# P1-4 CUE 整軌移植 — 實作審查 Security 階段（第 6 輪，只核對短檔 FFmpeg 收集的 handle 生命週期）

你是獨立的唯讀審查者。**全程只讀，不得修改任何檔案**。

## 範圍
- 上一輪：`planning/[#8]P1-4-CUE整軌/review_result_port_security_r5.md`，殘留：短檔 FFmpeg 收集的背景工作只接收路徑，未持有 handle。
- 本輪只判斷此項是否關閉。
- 作者端已執行：`cargo test --release` 272 passed、0 failed。

## 修正
- `player.rs` 的 `collect_ffmpeg_pcm_with_slot` 新增 `source_handle: Option<std::fs::File>` 參數，移入 `ffmpeg-pcm` 背景工作，在 `capture_ffmpeg_pcm`（內含 `spawn`）返回後才 `drop`。
- 播放路徑（`prepare_ffmpeg_track_with_validated_source`）以 `try_clone` 傳入已驗證 handle 的複本。
- 待播路徑（`playback_pipeline.rs` 的 `prepare_with_ffmpeg`）同樣以 `try_clone` 傳入。
- 既有不持有 handle 的呼叫點傳 `None`，行為不變。

## 請核對
1. 短檔 FFmpeg 收集的兩條路徑（播放、待播）是否都把已驗證 handle 交由背景工作持有到 spawn 完成。
2. 是否還有其他 ffmpeg／ffprobe 呼叫在子程序啟動前釋放已驗證 handle。
3. 修正本身有無新錯誤。

## 輸出
markdown 表：`# | 嚴重度 | 位置 | 問題 | 證據 | 建議`（沒有發現寫「無」）。
表後寫此項是否關閉，並簡答上面 3 題。
最後一行固定：`結論：通過` 或 `結論：有條件通過` 或 `結論：不通過`。
