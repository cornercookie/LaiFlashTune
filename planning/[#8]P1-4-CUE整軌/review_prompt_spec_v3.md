# P1-4 CUE整軌 Design v3 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v3)

## v2→v3 修正摘要
| 原阻塞 | 修正位置 | 核心修正 |
|--------|----------|----------|
| SC2：查詢條件排除分軌 | §2 R4、§4.2 | 曲庫查詢改用 `WHERE path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)`；get_song 不套用 |
| SC3：missing 寫入契約不完整 | §4.2、§4.3 | upsert 同一交易依實體檔存在性寫入 missing(0/1)；INSERT 同；重掃同步 |
| SC5：load_at 雙重加起點 | §4.4 時間基準契約 | 統一對外介面用相對時間；內部僅解碼器開啟時加 cue_start_ms |
| SC6：串流交接缺世代/緩衝/身分順序 | §4.4 串流軌完整交接流程 | req_gen 捕捉、meta.gen==stream_gen 核對、截斷→排尾→安裝→提交身分、過期失效 |
| SC7：來源位置定義衝突 | §4.4 來源位置定義 | 分開 source_truncation_cursor_ms(結束邊界) 與 source_position_ms(解碼位置)；累計邏輯明確；刪除 played_out_frames |

## 審查重點
確認上述 5 項阻塞是否在設計契約層級關閉。重點核對：
1. 曲庫查詢排除條件正確性、get_song 單筆查詢不受影響
2. missing 欄位在 upsert/INSERT/重掃中一致寫入 0/1
3. 時間基準：前端/load_at/prepare/seek/position_ms/lyrics 全鏈路相對時間，僅解碼器收絕對位置
4. 串流軌交接：req_gen 捕捉、gen 核對、安裝順序（截斷→排尾→安裝→提交身分）、過期失效
5. 來源位置：source_truncation_cursor_ms(靜態結束邊界) vs source_position_ms(動態解碼位置) 區分清楚；TrackResampler 輸入端累計；OutputProxy 不累計；載入/seek/交接重設值