# P1-4 CUE整軌 Design v2 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v2)

## v1→v2 修正摘要
| 原阻塞 | 修正位置 | 核心修正 |
|--------|----------|----------|
| SC1：file_path 缺失 | §2 R3、§4.2、§12 | 新增 file_path 欄位、模型、遷移、查詢 |
| SC2：實體檔未隱藏 | §2 R4、§4.2 | 曲庫查詢加 WHERE cue_path IS NULL |
| SC3：缺檔建立、missing 被清除 | §2 R5、§4.3 | 解析直接建立虛擬曲目、upsert 不覆蓋 missing |
| SC4：重掃不更新 | §2 R6、§4.3 | 掃描階段以解析結果為準 upsert、增減軌差異處理 |
| SC5：seek 反向換算缺失 | §2 R8、§4.4 | 統一對外介面用相對時間、內部轉絕對 |
| SC6：串流交接不完整 | §4.4 串流軌完整交接流程 | 預載→背景開流→安裝→身分交接完整流程 |
| SC7：輸出樣本≠來源位置 | §4.4 來源位置追蹤 | 維護 source_position_ms、不受 RateStage 影響 |

## 審查重點
確認上述 7 項阻塞是否在設計契約層級關閉。重點核對：
1. file_path 是否完整串聯（DB→模型→掃描→播放）
2. 曲庫查詢排除條件是否正確且不影響 get_song 單筆查詢
3. missing 欄位語義是否一致（掃描決定、upsert 保留、重掃同步）
4. 相對/絕對時間轉換在 load_at/prepare/seek/position_ms/lyrics 全鏈路一致
5. 串流軌交接的 gen 核對、舊來源截斷、緩衝處理
6. source_position_ms 在 TrackResampler/DspSource/OutputProxy 傳遞正確性