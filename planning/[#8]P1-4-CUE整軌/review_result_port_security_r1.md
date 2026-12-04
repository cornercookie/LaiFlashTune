本輪全程唯讀，基準為 `origin/main`（`c872a96`）與工作目錄差異。未建置、未跑測試；270 passed 與建置通過為作者提供。核讀的九個核心檔案前後 SHA-256 一致。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | `src-tauri/src/player.rs:57`、`:2123`、`:2377`、`:2383`、`:2413`；`src-tauri/src/scanner.rs:1087` | 手動載入、seek 與掃描後備未完整使用已驗證 handle 的最終路徑。 | `resolve_playback_path` 驗證後仍回傳原始字串；原生解碼另以 `File::open` 開檔，FFmpeg／ffprobe 亦直接接收原始實體路徑。驗證與實際開檔之間若重解析目標改變，後續讀取沒有同 handle 綁定。 | 開啟並驗證 handle、取得最終路徑；解碼使用同 handle，子程序使用其最終路徑並持有 handle 至啟動完成。失敗直接拒絕，虛擬識別另存。 |
| 2 | 重要 | `src-tauri/src/scanner.rs:576`、`:601`、`:602`、`:464` | 大小寫候選在逐層驗證前先呼叫 `is_file()`。 | 預檢只驗證宣告路徑；列舉後，所有大小寫相符候選先經會跟隨連結的 `is_file()`，選中後才驗證。大小寫敏感目錄可同時存在普通檔與不同大小寫的遠端連結，可能先觸發網路 I/O；此影響為推測，未實測。[Windows 大小寫敏感](https://learn.microsoft.com/en-us/windows/wsl/case-sensitivity)、[Rust `is_file`](https://doc.rust-lang.org/std/path/struct.Path.html#method.is_file)。 | 每個候選先完成逐層本機驗證，再查檔案類型。 |
| 3 | 重要 | `src-tauri/src/scanner.rs:817`、`:827`、`:918`；對照 `:1656`、`:1664` | CUE 的 ffprobe 回落繞過單欄 4 KiB／總計 16 KiB 標籤預算。 | 一般掃描逐欄檢查預算；CUE 直接接受 `ffprobe_meta`，再複製標籤到虛擬曲目。64 KiB 子程序輸出限制不能取代欄位預算。 | 共用一般掃描的標籤過濾函式，超限欄位捨棄並記錄錯誤。 |
| 4 | 次要 | `src-tauri/src/cue.rs:429`；`src-tauri/src/scanner.rs:351`、`:356`；`src-tauri/src/open_with.rs:98`、`:103` | 含多條路徑的 CUE 錯誤仍會洩漏完整使用者路徑。 | 衝突訊息包含兩條路徑，但 `mask_local_path` 找到第一個使用者目錄後立即回傳；第二條路徑仍保留使用者名稱。錯誤會送到前端（`scanner.rs:379`）。 | 每條路徑先各自遮蔽再組字串，或讓遮蔽函式處理所有匹配。 |
| 5 | 重要 | `src-tauri/src/extras.rs:234`、`:236`、`:247` | 既有轉檔分支的白名單未套用到輸入，且未停用 stdin。 | `-protocol_whitelist file,pipe` 位於 `-i` 之後；依 [FFmpeg 選項作用順序](https://ffmpeg.org/ffmpeg.html)，不能限制前面的輸入。此分支也沒有 `-nostdin`／`stdin(null)`。這是既有問題，非 CUE 移植新增。 | 將白名單移至 `-i` 前，加入 `-nostdin` 與空 stdin；輸入沿用 handle 驗證機制。 |

八面向核對：

1. **路徑驗證：部分符合。** UNC／裝置／ADS 字串拒絕、元件前綴與重解析目標逐層驗證均保留；遞迴深度共用上限 8，可限制循環（`open_with.rs:297`、`:326`）。候選檔案仍有第 2 項缺口。
2. **開檔 handle：未完整符合。** 預載分支以 `open_validated_file` 及最終路徑處理，失敗用 `?` 拒絕，CUE 身分保留原虛擬識別（`playback_pipeline.rs:3463–3465`）；手動載入與掃描後備見第 1 項。
3. **子程序參數：未全部符合。** CUE 主播放分支保留白名單、`-nostdin` 與隱藏視窗旗標（`player.rs:1138–1162`）；ffprobe 沒有字面上的 `-nostdin`，但使用空 stdin（`audio_decode.rs:459`）。轉檔例外見第 5 項，未見 shell 命令字串拼接。
4. **LRC：符合所查靜態條件。** 同 handle 取得最終路徑、核對本機掃描根目錄後讀取；512 KiB、10,000 行、2 MiB 上限均在（`commands.rs:469–472`、`:1277–1287`、`:1310`）。
5. **資源上限：部分符合。** CUE 第 100 個 TRACK 宣告即拒絕（`cue.rs:172`）；三份來源配額與有界待播／回收保留（`player.rs:36`、`:562`、`:1464`；`playback_pipeline.rs:2928`）。未見新增無界回收佇列，標籤預算見第 3 項。
6. **錯誤輸出：未完整符合。** `path`、`reason` 都有呼叫遮蔽函式（`scanner.rs:414–415`），但多路徑訊息仍有第 4 項殘漏。
7. **拒絕界線：明確拒絕已保留。** 嵌入封面、宣告標籤超標與原生解析拒絕會進入 `HardRejected`，移除同實體檔全部虛擬曲目（`scanner.rs:674`、`:690`、`:700`、`:820`、`:943`）；ffprobe 欄位預算仍不同，見第 3 項。
8. **Capability：無新增。** `main.rs`、`build.rs`、capability 與產生的 permission 檔案相對基準無實質差異，沿用既有 command 權限。

結論：不通過

