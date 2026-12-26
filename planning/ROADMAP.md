# SonicLedger 功能路線圖

這份取代原本的差距清單。比對對象一律稱「參考播放器」，**repo 內的文件、程式註解、畫面文字都不寫參考播放器的名稱**（規則見 P0 第 0 項）。要串接的服務（例如聽歌紀錄網站）照實寫名稱。

## 範圍

- 參考播放器有、SonicLedger 沒有的功能都要做（使用者 2026-11-22 決定）。
- 仍不做：內建電台目錄。電台只收使用者自己貼的網址，參考播放器也沒有官方目錄。
- 連網功能一律**預設關閉**，帳號、權杖、快取都寫在執行檔旁的 `data/`，不寫 `%APPDATA%`。
- 舊規則照舊：控制項必須接到引擎才畫；沒有的能力明說沒有；SQLite `journal_mode=DELETE`；介面繁體中文；10 萬首要虛擬捲動。

## 分期

| 期 | 資料夾 | 主題 | 狀態 |
|---|---|---|---|
| P0 | `P0-daily-blockers/` | 名稱中性化、搜尋、格式、無縫播放 | `[#2]P0-SE7-lofty解析器限制` 已完成（Design v8 審查通過，實作 + cargo test 全過）；`[#3]P0-Imp1Imp3-長檔TrackResampler與DSP鏈` 已完成（Design v10，Spec/Code/Security 三階段審查通過，cargo test 54/54 全過） |
| P1 | `P1-playback-quality/` | ReplayGain、音量曲線、淡入淡出、CUE、獨佔輸出、20 段等化器 | `[#5]P1-1-ReplayGain` 已完成（Design v6，Spec/Code/Security 三階段審查通過，cargo test 全過）；`[#6]P1-2-音量曲線與響度補償` 已完成（Design v6，Spec/Code/Security 三階段審查通過，cargo test 全過）；`[#8]P1-4-CUE整軌` 已移植到 v0.2.3 並完成審查（Design v27；Code 第 3 輪、Security 第 7 輪通過；cargo test 272 passed；AC1–AC4 實機驗收由使用者執行）；[#10 P1-6 20 段等化器](%5B%2310%5DP1-6-20段等化器/Review.md) 已完成實作與三階段審查，Windows 介面驗收及本機建置通過。 [#11 P1-7 交叉淡化](%5B%2311%5DP1-7-交叉淡化補齊/Review.md) 已完成隔離實作、三階段獨立審查及兩組 3 秒 WASAPI 實機播放驗收 |
| P2 | `P2-library-playlists/` | 歌單分組與顯示、歌單工具、書籤、評分、智慧歌單編輯、快捷鍵、統計 | 七項已實作（[#12]–[#18]），自動測試通過；實作的 Spec → Code → Security 獨立審查已做（2026-12-26，Claude 子代理，阻擋項都已修，少數待做記在 [Review.md](P2-library-playlists/Review.md)）；實機驗收待做 |
| P3 | `P3-tools/` | 標籤編輯補齊、批次轉檔、電台錄音、鬧鐘排程、頻譜視覺化、延伸格式 | [#19]–[#24] 已實作，自動測試通過（簡繁轉換用 ferrous-opencc、MIDI 用 rustysynth，2026-12-24 使用者同意加）；實作的 Spec → Code → Security 獨立審查已做（2026-12-26，阻擋項都已修，待做與待確認見 [Review.md](P3-tools/Review.md)）；實機驗收待做。受阻：CD 抓軌與 .cda（要光碟機）、HLS 電台、事件觸發的排程。各項 Design.md 有寫 |
| P4 | （尚未開資料夾） | 連網與架構項目 | 排在 P3 之後 |

每期資料夾內有 `Design.md`（設計與實作步驟、圖、完成條件）與 `Review.md`（分階段審查紀錄），流程見根目錄 `AGENTS.md`。期內順序以各 Design.md 開頭寫的為準；跨期依賴寫在項目裡。

P1-5 音訊輸出已接入一般版並通過實作 Spec → Code → Security 三階段獨立審查，剩餘實機項目與 ASIO 另版待合法 SDK、驅動及呈現驗收。[P1-5 實作與驗證](<[#9]P1-5-輸出模式獨佔ASIO/Design.md#8-完成條件與驗收>)

## Hermes #1～#7 修復交付

2026-11-27 完成 #1～#7 本次修復、獨立複審與 Windows Release 自動驗收。Rust 187 項及前端 5 項測試全數通過，x64 執行檔、MSI 和 NSIS 安裝包已產生並核對雜湊。#6、#7 的實機聽感依原規劃另行驗收。範圍及證據見 [Design.md](hermes-1-7-remediation/Design.md) 與 [Review.md](hermes-1-7-remediation/Review.md)。

## P4 待辦（尚未展開）

| 項目 | 備註 |
|---|---|
| 聽歌紀錄上傳 | Last.fm、Libre.fm、ListenBrainz；離線先排隊，上線再送 |
| 雲端與網路磁碟 | 先做 WebDAV 與網路路徑，各家 OAuth 之後再說 |
| Podcast | 只收使用者貼的 RSS，不做目錄 |
| 外掛 | 要先定介面 |
| 換膚 | 封底曲目維持預設，換膚是額外主題 |
| 多語系 | 字串抽成語系檔，繁中為預設 |
| 多使用者 | `data/` 底下分使用者資料夾 |
| 高 DPI 縮放選項 | 檢查 900×600 最小尺寸在 200% 下還能用 |

桌面歌詞不在參考播放器的官方功能清單，所以沒列。

## 每期都要做完的事

1. 關掉正在跑的 `src-tauri/target/release/sonicledger.exe`，執行 `npx tauri build`，確認新的 `dist/assets/index-*.js` 檔名在 exe 裡。
2. `cargo test --release --manifest-path src-tauri/Cargo.toml`、`node --test "src/player/*.test.mjs"` 全過。
3. 更新 README 的功能與格式表，不寫做不到的事。
4. `git grep -n -i -e 'a[i]mp'` 結果必須是空的。
