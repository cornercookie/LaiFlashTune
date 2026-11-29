# P1-4 CUE整軌 Design v1 — Spec 設計審查請求

## 背景
SonicLedger：Tauri v2 + Rust + React 可攜 Windows 音樂播放器。
任務：支援 CUE 整軌分軌（掃描解析、虛擬曲目、無縫播放、歌單 id 穩定）。

## 當前設計
檔案：`planning/[#8]P1-4-CUE整軌/Design.md` (v1)

## 審查重點
1. 需求對照表 R1-R8 是否完整對應 Planning Acceptance Criteria
2. 虛擬曲目 path 設計（`實體檔#track_index`）是否能維持 UNIQUE 且 id 穩定
3. 重掃時 CUE 內容變更的處理邏輯是否正確（不換 id）
4. 播放結束判定（end_ms）與無縫排入（P0-3）銜接是否無縫
5. 進度條/歌詞相對時間計算是否正確
6. 串流模式（>15min）下 cue_end_ms 判定邏輯一致性