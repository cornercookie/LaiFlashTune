# P1-4 CUE整軌 Design v4 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v4)

## v3→v4 修正摘要
| 原阻塞 | 修正位置 | 核心修正 |
|--------|----------|----------|
| SC6：串流交接缺世代/緩衝/身分順序 | §4.4 串流軌完整交接流程 | 排尾→截斷→安裝→提交身分（含 seq/token）、req_gen 捕捉、meta.gen==stream_gen 核對、請求失效規則 |
| SC7：來源位置定義衝突 | §4.4 來源位置定義 | 分開 source_truncation_cursor_ms(靜態結束邊界) vs source_position_ms(動態解碼位置)；TrackResampler 輸入端累計；OutputProxy 不累計；載入/seek/交接重設值；畫面進度與管線緩衝關係說明；刪除 played_out_frames |

## 審查重點
確認上述 2 項阻塞是否在設計契約層級關閉。重點核對：
1. 串流軌交接：req_gen 捕捉、gen 核對、安裝順序（排尾→截斷→安裝→提交身分含 seq/token）、過期失效、請求失效規則
2. 來源位置：source_truncation_cursor_ms(靜態結束邊界) vs source_position_ms(動態解碼位置) 區分清楚；TrackResampler 輸入端累計；OutputProxy 不累計；載入/seek/交接重設值；畫面進度與管線緩衝關係說明