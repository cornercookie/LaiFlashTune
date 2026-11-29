**Security 設計審查：需修正，剩餘 2 項阻塞。** 磁碟上的 Design 已含 v9 修正；本次依現行內容複查 SEC1–SEC3，並非未修改的 v8。

1. **SEC1｜BLOCKER：目錄前綴檢查仍不足以防止路徑越界。**  
   [Design.md:159](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:159>) 規定「`folders` 任一為前綴」，但未要求先消除 `..`、解析重解析點，再比較目錄邊界。現有 [scanner.rs:993](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/scanner.rs:993>) 也只有字串前綴檢查。  
   **證據與影響：** 本次純路徑運算確認，`C:\Music\..\Private\album.flac` 通過既有前綴算法，實際解析卻是 `C:\Private\album.flac`；`validate_local_path` 不檢查掃描根目錄。因此仍可能接受越界引用。  
   **最小修正：** 明定比較正規化後的根目錄與實際目標，按目錄元件判定；缺檔也須先通過範圍檢查，不能直接以 `missing=1` 入庫。

2. **SEC3｜BLOCKER：保留本次第一份 CUE，仍可能覆寫既有來源。**  
   [Design.md:90](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:90>) 規定「拒絕後來者，保留第一份解析結果」，沒有與 DB 既有 `cue_path` 核對。現有 [db.rs:299](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/src-tauri/src/db.rs:299>) 僅依 `path` 更新。  
   **失效情境：** 原本 A.cue 的曲目已加入歌單；新增指向同檔同曲號的 B.cue，若重掃先處理 B，就會拒絕 A、以 B 更新既有列。`song_id` 雖保留，標題、播放邊界與來源仍被替換。  
   **最小修正：** 衝突判定納入既有列的來源，在同一交易拒絕不同來源覆寫；同來源修改仍可更新。同步統一 [Design.md:168](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:168>) 殘留的單一 `CueSheet` 型別，避免衝突資料在檢查前被覆蓋。

已確認的設計修正：

- **SEC2 已在契約層級關閉**：[Design.md:180](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:180>) 明定 DB 路徑為唯一來源、不一致拒絕，以及各開流入口重新驗證。
- 已補有界讀取、超限拒絕與逐檔錯誤隔離。
- 未發現重掃要求刪除重建既有列的設計路徑；移除的軌標記 `missing=1`。

`cue.rs` 尚未建立，以上是設計缺漏，非已重現的執行期漏洞。未修改任何檔案、未跑測試或建置；Design 前後 SHA-256 一致。環境找不到 `codex` CLI，本次由 Codex 直接唯讀審查，未執行指定的巢狀 `codex exec`。