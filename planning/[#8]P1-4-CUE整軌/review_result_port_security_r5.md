| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | [player.rs:1105](/C:/tempDevelopmenyEnviroment/LaiFlashTune/_merge_cue/src-tauri/src/player.rs:1105)、`:1122–1131、1217–1223、1172`；呼叫端 `player.rs:2449–2457`、`playback_pipeline.rs:3608–3613` | 短檔 FFmpeg 收集仍可能在已驗證 handle 釋放後才啟動子程序。 | 背景工作只接收路徑，未持有 handle。若工作通過 `cancelled()` 檢查後暫停於 spawn 前，呼叫端可因取消或等待逾時先返回，使播放的 `validated_source_handle`／待播外層的 `file` 被釋放；工作恢復後仍會執行 `command.spawn()`。這是靜態控制流程證據，未實測競態。 | 同樣將已驗證 handle 的複本移入 `ffmpeg-pcm` 工作，至少持有至實際 spawn 返回；不能只依賴啟動前取消檢查。 |

**上一輪指定的 ffprobe 殘留已關閉；播放與待播整條路徑的 handle 生命週期仍未全部關閉。**

1. **兩條 ffprobe 路徑是否符合？是。** 播放於 `player.rs:2419–2420` 複製並移交 handle；待播兩個分支於 `playback_pipeline.rs:3565、3571` 複製，再於 `:3587` 移交。共用 supervisor 在 [audio_decode.rs:413–415](/C:/tempDevelopmenyEnviroment/LaiFlashTune/_merge_cue/src-tauri/src/audio_decode.rs:413) 等 `ffprobe_capture` 返回後才 drop，涵蓋 spawn；呼叫端逾時或取消不會提前釋放該複本。
2. **是否還有其他提前釋放？有。** 如表列短檔 FFmpeg 收集路徑。
3. **本次修正有無新錯誤？未發現。** 移入 supervisor 的均為複本或獨立參數，後續沒有再使用已移動值；複製或執行緒建立失敗時直接返回，尚無待啟動的子程序。

全程唯讀；四個核心檔案複核雜湊一致。未執行測試；272 passed、0 failed 為作者提供。

結論：不通過