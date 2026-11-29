# P1-4 CUE整軌 Design v5 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v5)

## v4→v5 修正摘要
| 原阻塞 | 修正位置 | 核心修正 |
|--------|----------|----------|
| SC6：串流交接仍可能丟失 TrackResampler 尾端 | §4.4 串流軌完整交接流程 | 明定先停止接受新資料 → flush_tail() → track_out 送舊 RateStage → flush=true → 再清空與重建 |
| SC7：source_position_ms 仍有兩種不等價定義 | §4.4 來源位置定義 | 唯一定義為 TrackResampler 輸入端已消費的完整來源幀數；不包含解碼預讀/緩衝；OutputProxy 不參與 |

## 審查重點
確認上述 2 項阻塞是否在設計契約層級關閉。重點核對：
1. 串流軌交接：停止接受新資料 → TrackResampler.flush_tail() → track_out 送舊 RateStage → flush=true → 清空與重建
2. 來源位置：唯一定義為 TrackResampler 輸入端已消費的完整來源幀數；不包含解碼預讀/緩衝區位置；OutputProxy 不參與