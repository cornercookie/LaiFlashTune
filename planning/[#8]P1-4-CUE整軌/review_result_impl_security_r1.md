本輪為唯讀靜態審查，依據 Design.md v26 與相對 `be94cf4` 的指定差異。未修改檔案、未執行建置或測試；前後核對的 38 個檔案雜湊一致。下表的 `Design.md` 均指 `planning/[#8]P1-4-CUE整軌/Design.md`。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | `Design.md:181、190、456`；`src-tauri/src/scanner.rs:415、433、474–479` | **安全驗證前已存取 CUE 指定的目錄。** 惡意 `FILE "\\server\share\album.flac"` 會先觸發遠端目錄列舉，後續拒絕入庫無法撤回該存取。 | `resolve_real_physical_path` 先執行 `read_dir(dir)`，且對所有候選呼叫 `is_file()`；之後才執行 `validate_physical_file`。呼叫順序可直接確認；實際網路連線與驗證資訊外洩情境未實測。 | 列舉前先拒絕 UNC／裝置命名空間，核對父目錄最終目標為本機且位於掃描界線內；候選也須驗證後才查檔案屬性。 |
| 2 | 重要（競態推測） | `Design.md:211、452`；`src-tauri/src/playback_pipeline.rs:3097、3220、3243、3318` | **FFmpeg 預載移除了最終路徑固定機制。** 驗證並持有檔案後，子程序仍重新解析原始路徑。 | 基準會由 handle 取得 `final_path`，再傳入 `prepare_with_ffmpeg_final`；目前改傳 `request.file_path`。若中間重解析點遭置換，可能使子程序讀取不同目標；Windows 上的置換可行性未實測。 | 恢復從持有 handle 取得最終路徑，確認其本機性後供 ffprobe／FFmpeg 使用，並保留 handle 至開流完成；虛擬識別另存。 |
| 3 | 重要 | `Design.md:108`；`src-tauri/src/cue.rs:121、165、281–295` | **99 軌限制在大量配置後才生效。** 超限檔案雖最終遭拒，仍可先放大記憶體使用。 | 所有曲目先累積，再逐軌複製全域 GENRE／DATE，最後才檢查 `MAX_TRACKS`。10,000 個重複有效 TRACK、兩個各 4,096 個三位元組字元的全域欄位，單計欄位複本約 **234 MiB**；輸入仍可低於原始檔與解碼文字限制。此為靜態配置量估算。 | 在接受第 100 軌前立即拒絕整份 CUE，早於曲目累積與全域欄位複製；拒絕軌的錯誤累積也應受處理軌數限制。 |
| 4 | 重要 | `Design.md:344、348`；`src-tauri/src/playback_pipeline.rs:1295–1326`；`src-tauri/src/player.rs:194–200、311、1180–1189` | **來源回收沒有容量限制，只把積壓移到第二條無界佇列。** | 第一層 Track／Source 無條件 `push_back`；第二層使用無界 `mpsc::channel()`，工作者逐筆析構。只有 log 限 256 筆。FFmpeg 取消最長可等待約 40 秒（`playback_pipeline.rs:2747–2775`）。持續積壓與資源耗盡屬條件性推測，未實測。 | 對兩層合計的待回收來源設定容量；滿載時暫停新增預載／來源交接，待工作者消費後恢復，避免在音訊回呼阻塞或析構。 |
| 5 | 次要 | `Design.md:190`；`src-tauri/src/scanner.rs:476、483、511–513、698–710` | **目錄迭代錯誤被忽略，未完整實作拒絕規則。** | `entries.flatten()` 吞掉逐項讀取錯誤，只有建立 `read_dir` 失敗才設定錯誤旗標。不完整列舉可能被視為唯一大小寫候選或合法缺檔。 | 逐筆處理 `Result<DirEntry>`，任一列舉錯誤即回傳 `Err`、記錄 `ScanError`，拒絕該引用。 |

1. **CUE 讀取：** `File::open`＋`take(MAX_RAW_FILE_SIZE + 1)`、文字／欄位限制及單軌時間錯誤隔離已實作；曲目數限制有 #3。ADS、保留名稱未見專門拒絕規則，不能宣稱已完整防護。
2. **掃描界線：** 正規化界線、缺檔祖先驗證與接受後建立排除集合均存在；驗證前存取及列舉錯誤處理有 #1、#5。
3. **播放路徑：** 有效虛擬歌曲 ID 使用 DB `file_path`，前端前綴不符會拒絕；未見直接改寫前綴的繞過。FFmpeg 重新解析路徑有 #2。查無 ID 的一般開檔退路是既有行為。
4. **子程序參數：** 起點轉成數字字串，路徑以獨立參數傳遞，保留 `-protocol_whitelist file,pipe`；未見新增的選項注入路徑。
5. **LRC：** 同 handle 最終路徑驗證、本機磁碟與掃描界線、有界讀取、解析輸出限制、鎖外解析及寫回前重查均已落實。
6. **資源耗盡：** 回收有 #4；晚到相鄰載入失敗會清待播，未見每 tick 無限重試。前端有 250ms 輪詢與 busy 防重疊。
7. **Log：** 新增寫檔入口經 `log_line` 清洗，deferred log 多為固定文字與數字，未見直接記錄 CUE 標題。既有清洗保留 CR／LF，因此不能視為通用防日誌注入；本次未確認新增可利用路徑。輪替機制存在。
8. **Capability／command：** 未新增 command；`commands.rs` 前後均為 86 個。`build.rs`、`capabilities/default.json` 無差異，`main.rs` 僅新增 `mod cue`，無新增註冊不一致。

結論：不通過