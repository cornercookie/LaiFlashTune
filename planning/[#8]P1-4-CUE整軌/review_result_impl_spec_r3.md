本輪全程唯讀，未修改 repo、未執行測試或建置。149／6 passed 與 TypeScript 通過屬作者回報；本輪只核對程式及測試內容。結束前複核的 12 份主要檔案雜湊均未變動。

以下 `Design.md` 位於 `planning/[#8]P1-4-CUE整軌/`；Rust 檔名位於 `src-tauri/src/`。

| # | 嚴重度 | 位置 | 問題 | 證據 | 建議 |
|---|---|---|---|---|---|
| 1 | 重要 | `Design.md:319–329`；`playback_pipeline.rs:595–615`；`player.rs:960–975` | **IS2#2 部分修正：暫停安裝 B 後立即 seek，仍可能把 B 的序號／token 改回 A 的值。** | 安裝只提交 B 的 `current_identity`，atomics 仍為 A；暫停時 `playback_pipeline.rs:876–879` 直接返回，不會執行 `sync_identity()`。發布已能回報 B 的三元組，但 `restart_from()` 仍讀取舊 `now_seq／now_token`，再經 `load_at()` 的 `player.rs:599–612` 提交成「B 歌曲＋A 序號／token」，違反 seek 保留目前身分的契約。前端因此漏判換歌、或將原 B 待播重送視為新要求的時序影響屬**推測，未實測**。 | seek 使用與目前軌資料一致的身分來源，保留 `sync_identity()` 必要的 DSP 處理；補暫停安裝後 seek 的身分保持核對。 |
| 2 | 重要 | `Design.md:555–562、634`；`player.rs:1898–1922`；`playback_pipeline.rs:4719–4775`；`src/player/nextResend.test.mjs:17–105` | **IS2#5 尚未完整關閉：新增測試仍有呼叫路徑缺口，§15 未逐項交代。** | `adjacent_direct_load_args` 測試只驗參數，未呼叫實際 `load_at()`；安裝測試驗證的是 `published_identity()`，未經 `AudioEngine::publish()`，亦未涵蓋第 1 項。前端仍主要是純函式及原始碼斷言。§15 列出 AC1–AC4 實機驗收，但未明列上一輪指出的 Load／Prepare／seek 三入口 epoch、實際發布等未驗證範圍。 | 將仍缺的呼叫路徑逐項標為未驗證並指定驗證方式；無須以總測試數推定完整覆蓋。 |

IS2#1–#5 關閉狀態：

- **IS2#1：已關閉。** `models.rs:602–608` 正確區分分軌曲長；`player.rs:600、1446` 已改用新函式。對應測試位於 `models.rs:913–916`、`playback_pipeline.rs:5062–5086`。
- **IS2#2：部分關閉。** 安裝後直接發布的混用問題已修；暫停安裝後 seek 仍有上表第 1 項。
- **IS2#3：已關閉。** `cue.rs:166、188–205、239–247` 隔離錯誤軌後續欄位，下一個 TRACK 才解除；`:950–981` fixture 已涵蓋錯誤 INDEX 後的 TITLE／PERFORMER。
- **IS2#4：已關閉。** `src/player/Shell.tsx:223–226` 統一配發，`playSong`、`open()`、拖放分別於 `:602、632、1191` 使用；拖放於 `:1194` 傳入新 token。
- **IS2#5：部分關閉。** 已補曲長、欄位隔離、安裝身分與參數組裝測試；剩餘證據缺口見上表第 2 項。

三題核對：

1. **未找到其他曲長語義錯置。** 剩餘正式呼叫只有 `player.rs:644、796`、`playback_pipeline.rs:2995、3115`，第三參數皆來自解碼器或 ffprobe 的整檔曲長。
2. **電台與初始未載入分支未見本次新增矛盾。** 電台維持 atomics 分支，前端亦排除電台換歌判斷；初始 atomics 為 0。一般已同步的 seek 沿用身分，延續交接完成後也更新新序號／token；但暫停安裝後 seek 尚有上述缺口，因此不能確認所有指定情境皆正確。
3. **播放器正式 SetNext 路徑會配發非零 seq。** `player.rs:302、1445、1507–1510` 從初值 1 的共同計數器取號；四個準備結果分支均沿用 `request.seq`（`playback_pipeline.rs:3001、3049、3149、3209`）。`next_track.rs` 雖由 `main.rs:15` 宣告模組，但未找到播放器引用，其零值建構不在正式播放路徑；亦未找到名為 `prepare_in_memory` 的函式。

結論：不通過