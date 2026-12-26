# P2 Review

審查者：Codex（OpenAI，`codex exec --sandbox read-only`，簡稱 C）。預審另有 OpenCode + Nvidia Nemotron 3 Ultra（簡稱 O）；之後 OpenCode 只負責實作。作者不審自己的文件。

狀態：**已修**｜**成立**（待改 Design.md）｜**不成立**（附核對依據）｜**已涵蓋**（Design 已有）｜**待核對**（還沒拿原始資料驗證）｜**待決定**（需要使用者選）

## Design 審查

### 預審（2026-11-22，對象是改名前的 planning.md，Spec 與 Code 混在一起）

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
|---|---|---|---|---|---|
| 1 | C#26、O#14、O#35 | 重要 | 自動評分沒有公式，也沒有「實際聽了多少」的紀錄；手動切歌、拖進度條都不會經過 `on_empty` | `play_history` 只有 song_id 與時間 | 成立 |
| 2 | C#27 | 重要 | 智慧歌單的 AND/OR、介於、排序、上限需要擴充規則模型與查詢，不是只補畫面 | `models.rs` 規則只有 field/operator/value；`db.rs` 全部用 AND | 成立 |
| 3 | C#28 | 重要 | 同一首歌可以在歌單裡出現多次，但前端用 `song.id → item.id` 的單值映射，分組、多選、去重都會出錯 | `Shell.tsx` `itemIdsRef: Record<number, number>` | 成立 |
| 4 | C#29、O#18 | 重要 | Tauri ACL 的描述錯誤：自訂 command 預設全部允許，只有用 `AppManifest::commands` 宣告後才受 capability 控制；plugin 要 `.plugin(...)` 註冊 | Tauri 官方文件 capabilities 頁 | 成立（`Agents/permissions.md` 已改；Design P2-6 待改） |
| 5 | C#30 | 重要 | 期內順序衝突：快捷鍵排在書籤與評分前面，但它的動作依賴這兩項 | — | 成立 |
| 6 | C#32 | 重要 | 還有功能差距沒排入：搜尋所有已開歌單、使用者自訂分組範本 | 對照官方功能表 | 成立 |
| 7 | C#34 | 重要 | 宣稱 10 萬首卻只驗收 1 萬首 | — | 成立 |
| 8 | O#7 | 重要 | `estimateSize` 只拿得到 index，不能混排兩種高度 | Design P2-1 已攤平成陣列，`estimateSize(index)` 用 index 查列的種類即可 | 不成立 |
| 9 | O#23 | 次要 | 以資料夾為來源需要 `path` 欄位，但白名單沒有 | `db.rs` 白名單確實沒有 `path` | 成立 |
| 10 | O#28 | 次要 | 書籤表需要遷移 | Design 已寫「新表」 | 已涵蓋 |
| 11 | O#31 | 次要 | `playlist_view:<id>` 放在 key-value 表不好維護 | 設計取捨 | 待決定 |
| 12 | O#39 | 次要 | 「顯示或隱藏視窗」沒有對應的 command | — | 待核對 |

### Spec

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

### Code

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

### Security

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

## 實作審查

### Spec

審查者：Claude 子代理（general-purpose），每組只開唯讀工具（git log/show/diff、grep、sed、cat），在獨立的 git worktree 審查，不跑 cargo／npm、不連網。AGENTS.md 預設的 Codex、OpenCode 在這台機器上沒有安裝，所以沒用。每條發現都由實作者回到原始碼核對後才處理。

2026-12-24，3 組審查者，審查副本 @c3a36da，三組合計 71 條（P2、P3 一起審），其中 P2 的阻擋 0 條。

| 發現 | 處理 |
| --- | --- |
| 跨歌單篩選時按 Delete 會刪到別的歌單的項目 | 已修（41ca29a）：跨歌單模式擋 Delete |
| 智慧歌單後端沒擋鎖定、去重、移除缺檔 | 已修（41ca29a）：`db::ensure_not_smart` |
| 日期條件用 UTC 比 | 已修（41ca29a）：`date(col,'localtime')` |
| F 鍵說明文字 | 已修（41ca29a） |

其餘 P2 項目當時逐條核對為小問題、只改文件或不修，但逐條處理清單沒有留存下來，這是這次紀錄的缺口；Code 階段重新審過同一批程式，涵蓋了其中會影響行為的部分。

### Code

2026-12-26，3 組審查者，審查副本 @41ca29a，P2 共 16 條，阻擋 1 條。修正在 321f037。

| # | 發現 | 處理 |
| --- | --- | --- |
| 1 | 阻擋：MP3 評分經 lofty 通用 Tag 寫回，會把「3/12」、含「/」的文字切開，丟掉 TXXX 與別家 POPM | 已修：新的 `id3edit` 直接改 ID3v2 影格，只動 POPM 裡自己的 email；測試 `edits_keep_every_other_frame_intact` |
| 2 | 檔案有 ReplayGain TXXX 時寫評分失敗 | 已修：同上 |
| 3 | `set_rating` 在主執行緒、握著資料庫鎖寫檔、中途失敗留一半 | 已修：改 async；資料庫一個交易改完，寫檔在鎖外 |
| 4 | 歌單切換時舊的回應晚到，Delete 刪錯歌單 | 已修：`openSeqRef` 丟掉過期回應；後端 `remove_from_playlist` 可帶歌單 id 核對 |
| 5 | 全部歌曲分頁時分組不完整 | 待做 |
| 6 | 跨歌單篩選每打一個字重抓 | 已修：300 ms 防抖 |
| 7 | 5000 首上限沒有提示 | 待做 |
| 8 | `smart_json` 壞掉時整個曲庫變成歌單內容 | 已修：回錯誤 |
| 9 | 舊版規則的 = 與 != 被丟掉 | 已修：= 換成 between，!= 回錯誤；補測試 |
| 10 | localtime 沒有測試 | 待做 |
| 11 | NULL 欄位的比較語意沒定義 | 待做 |
| 12 | 快捷鍵設定兩個欄位共用逾時 | 待做 |
| 13 | 疑似重複的串連比較 | 已修：跟群組第一首比 |
| 14 | 本機快捷鍵可以搶固定鍵 | 已修：拒絕 `FIXED_LOCAL` |
| 15 | 多選時點同一顆星會清掉 | 已修 |
| 16 | 統計的標籤分組不一致 | 已修：`nullif` |

修正後：cargo test（Wine）421 passed，失敗只有 4 個 junction（Wine 不支援，改動前就失敗）與偶發的交叉淡化測試；node 17 檔全過；release exe 建置成功；名稱檢查空的。

### Security

2026-12-26，2 組審查者，審查副本 @321f037，P2 與 P3-1 合計 15 條（B 組），阻擋 0 條（#1 是潛在阻擋）。

| # | 發現 | 處理 |
| --- | --- | --- |
| B1 | 匯出封面可寫任意路徑 | 已修：完整本機路徑、資料夾經 `validate_local_path`、只建新檔、副檔名強制 jpg／png |
| B2 | lofty 寫標籤是截斷原檔再寫，中途失敗音檔就毀 | 已修：`safefs::edit_in_copy` 先在同資料夾的暫存檔上改，成功才換掉原檔 |
| B3 | 改檔名用 rename 會覆蓋、大小寫判斷自己轉小寫 | 已修：`MoveFileExW` 不帶 REPLACE_EXISTING；同一檔案用正規化路徑判斷 |
| B4 | 資料夾範圍只比字串、不跟 junction | 已修：`path_within_roots`（會解析連結），建資料夾後再驗一次 |
| B5 | 標籤編輯繞過 SE7 的讀取上限 | 部分修：寫入超過 1 GiB 的檔案拒絕；讀取仍走 lofty |
| B6 | CUE 的 .tmp、.bak 會跟隨連結 | 已修：只建新檔，用 `symlink_metadata` 判斷 |
| B7 | 讀 .cue 整份讀 | 已修：上限 1 MB |
| B8 | 錯誤訊息帶完整本機路徑 | 部分修：改名失敗的訊息遮蔽路徑；其他訊息待做 |
| B9 | 全域快捷鍵範圍太寬 | 已修：每個動作一個、常用系統組合拒絕；測試補上 |
| B10 | `save_smart_spec` 可以改一般歌單、繞過鎖定 | 已修：只接受智慧歌單，先 `ensure_unlocked` |
| B11 | 智慧歌單查詢 limit 沒上限 | 已修：1～5000 |
| B12 | `set_rating` 數量沒上限 | 已修：最多 5000 首 |
| B13 | CUE 參數沒上限 | 已修：名稱 4 KB、位置用 `checked_add`、不知道長度的歌拒絕 |
| B14 | Windows 保留檔名沒擋全 | 已修：CONIN$、CONOUT$、COM¹²³、「NUL .x」 |
| B15 | 5 個 command 寫在 permissions 但沒註冊 | 不修：改動前就存在，跟這輪無關，另外處理 |

修正後：cargo test（Wine）427 passed、4 failed（junction）；node 17 檔全過。Agents/permissions.md 已同步。


## P2 實作自我審查（2026-12-24）

> 實作者自己複查，不是獨立審查。範圍 `7a3293d..42bbd3e` 加本次修正。重點看 SQL 組字串、寫入使用者檔案、執行緒與鎖定入口。

| # | 項目 | 結果 | 處理 |
| --- | --- | --- | --- |
| 1 | 智慧歌單 SQL：欄名、運算子、排序欄只從白名單取，值全部綁定；LIKE 跳脫含 `\`、`%`、`_` | 沒有注入點 | 無 |
| 2 | 智慧歌單分頁：子查詢 `ORDER BY … LIMIT` 外層沒有 `ORDER BY`，SQLite 不保證順序留到外層 | 有缺陷 | 改成 `ROW_NUMBER() OVER (ORDER BY …)`，內外層都依列號排 |
| 3 | 智慧歌單畫面只讀前 5000 首；規則選中更多首時只顯示前 5000 首；隨機排序每次查詢重排 | 已知限制 | 記在這裡，未改 |
| 4 | 全域快捷鍵執行緒：先通知「準備好」才進 `GetMessageW`，太早的 `PostThreadMessageW` 可能因為還沒有訊息佇列而失敗 | 有缺陷（競態） | 通知前先 `PeekMessageW(PM_NOREMOVE)` 建佇列 |
| 5 | `record_listen` 的 `format!` 欄名只來自列舉 | 沒問題 | 無 |
| 6 | 評分寫進檔案：只寫曲庫裡已有的路徑；CUE 分軌不寫；檔案被占用時列為失敗、資料庫照樣更新 | 沒問題 | 無 |
| 7 | `set_rating_cmd` 多首時逐首更新，中途失敗會留下前面已更新的 | 小問題 | 記在這裡，未改 |
| 8 | 鎖定：會改內容的三個 command 與去重、移除缺檔都先 `ensure_unlocked`；刪除歌曲本身會從鎖定歌單移除該項目（歌已不在曲庫） | 符合 Design | 無 |
| 9 | 統計只讀 | 沒問題 | 無 |

修正後重跑：node 13 檔全過；cargo test（Wine）373 passed、4 failed（Wine 不支援 junction，改動前就失敗）；release exe 建置成功；名稱檢查空的。
