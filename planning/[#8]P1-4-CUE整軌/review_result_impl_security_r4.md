本輪僅核對 ISE3#1–#4 與直接呼叫鏈。全程唯讀，四個受審檔案前後 SHA-256 一致；未執行建置、測試或 npm。188 passed 為作者提供結果。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 阻擋 | `src-tauri/src/scanner.rs:415、426、538–552`；`src-tauri/src/open_with.rs:157、291、320–337` | **ISE3#1：本機性驗證仍晚於會跟隨連結的存取。** | `resolve_real_physical_path()` 仍先經 `path_within_roots()` 執行 `exists/canonicalize`，之後才驗證祖先；新的 `validate_final_path_local()` 本身也先呼叫 `current.exists()`。[Rust 官方文件](https://doc.rust-lang.org/stable/std/path/struct.Path.html#method.exists)明確說明 `exists()` 會跟隨符號連結。因此即使最後拒絕，仍未達成「驗證前不解析遠端目標」；實際網路連線為推測，未實測。 | 將祖先與重解析點驗證移至上述跟隨連結操作之前；由磁碟根逐層向下檢查，確認可接受後才解析或列舉。 |
| 2 | 阻擋 | `src-tauri/src/open_with.rs:178–220`；`src-tauri/src/scanner.rs:541–552` | **ISE3#1：檢查連結本身所在磁碟，不能證明其目標在本機。** | 每層均以 `OPEN_REPARSE_POINT` 開啟，再僅檢查該 handle 的路徑與磁碟類型，沒有讀取或拒絕重解析目標。[Microsoft 文件](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew#symbolic-link-behavior)指出，此旗標取得的是符號連結本身的 handle。若最近存在祖先就是指向 UNC 的目錄連結，可能只驗到本機連結及其本機父目錄，隨後放行 `read_dir`。此情境依程式與 API 語義推導，未實測。 | 對重解析點讀取並驗證目標，或明確拒絕無法安全確認的重解析點；不能把連結本身的本機磁碟判定當成目標驗證成功。 |

關閉狀態：

- **ISE3#1：未關閉。** 見表 #1、#2。
- **ISE3#2：已關閉（靜態核對）。** `player.rs:353–359、1616–1619` 清 pending、待播身分與 token，並同步 `clear_next()` 回傳的新世代。
- **ISE3#3：已關閉（依本輪「滿載前先失效」定義）。** 失效實際位於呼叫端 `player.rs:416`，早於 `433` 呼叫協調器及 `playback_pipeline.rs:2972–2979` 的容量判斷。
- **ISE3#4：已關閉（本輪指定修正）。** Load／Seek 共用路徑清 pending（`player.rs:844`）；Stop、ClearNext、新 SetNext 分別在 `1543、461、407／416` 清除；Ignored 保留（`401–403`）；tick 在 `1820–1828` 核對有效性後才補發。

三題簡答：

1. **祖先迴圈有逐層向上走，但安全覆蓋不足。** 缺檔回退先跟隨連結，且落在重解析點時驗到的是連結本身。元件前綴比對也不能單獨處理 `..` 或連結越界；目前 `scanner.rs:767` 尚保留後續解析界線檢查，因此不另宣稱已證實可越界入庫，但它不能補救驗證前的遠端存取。
2. **可以阻擋該 pending 復活。** `SetMode` 取消會清 pending／身分並同步實際世代；容量解除後沒有原 pending 可補發。
3. **可以。** `player.rs:364–368` 讀協調器實際世代，`246–248` 與 pending 記錄比較；快取即使漏更新，協調器世代已前進就會拒絕舊 pending。

指定保護區塊已讀取：`scanner.rs:431–437`、`player.rs:86–94、124–126、1218`。缺少上一輪原始碼快照，無法獨立證明跨輪逐字未改。未重審指定已關閉項目、背景開流 handle 生命週期或 `select_subprocess_path`。

結論：不通過