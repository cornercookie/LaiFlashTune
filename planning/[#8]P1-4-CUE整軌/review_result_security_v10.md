**Security 設計審查：需修正，1 項阻塞。** 目前檔案已含 v10 修正，且未納入 Git，沒有可核對的 v8 快照；以下結論針對目前磁碟內容。

**SEC3｜BLOCKER｜來源歸屬仍有矛盾，可能削弱衝突防護。**

- **證據：** [Design.md:89](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:89>) 保留同一音檔的多份 `CueSheet`，只拒絕重複曲號；但第 93 行要求「從第一份有效 CueSheet 取得來源路徑」賦值。第 92 行的覆寫防護則完全依賴 `cue_path` 判斷來源。
- **失效情境（設計推論）：** A.cue 定義第 1 軌、B.cue 定義第 2 軌，兩者不衝突。若依第 93 行把第 2 軌也標成 A.cue，後續來源核對便可能誤拒 B 的合法更新，或把 A 對該軌的更新誤認為同來源。
- **最小修正：** 每個虛擬曲目保留其所屬 `CueSheet.cue_path`，不可統一取第一份；同步修正 [Design.md:152](</C:/tempDevelopmenyEnviroment/LaiFlashTune/SonicLedger/planning/[#8]P1-4-CUE整軌/Design.md:152>) 殘留的單一 `CueSheet` Map 型別。
- **複查方式：** 核對上述 A／B 不重複曲號情境，確認各軌來源不變，且不同來源更新遭拒。

其餘指定重點：目前設計已寫入路徑正規化與範圍檢查、有界解析與逐檔錯誤隔離、以 DB `file_path` 為播放來源並重新驗證。既有 `songs.path` 有 UNIQUE，upsert 採 UPDATE 後 INSERT；未發現設計要求重掃刪除重建既有列。

`cue.rs` 尚未建立，以上不是執行期漏洞驗證。未修改檔案、未跑測試或建置；Design 前後雜湊一致。環境找不到 `codex` CLI，本次由 Codex 直接唯讀審查，未執行指定的巢狀 `codex exec`。