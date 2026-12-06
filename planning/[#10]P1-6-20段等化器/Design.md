# [#10] P1-6 20 段等化器設計與實作 v0.5

## 1. 文件基本資訊

### 1.1 基本資訊

| 項目 | 內容 |
|---|---|
| 任務編號 | #10 P1-6-20段等化器 |
| 文件 | planning/[#10]P1-6-20段等化器/Design.md |
| 作者 | OpenCode 撰寫初稿，Claude Code 修訂 v0.2 至 v0.4 並實作，Codex 更新 v0.5 實作紀錄 |
| 審查者 | Codex 獨立審查，詳見 [Review.md](Review.md) |
| 日期 | 2026-12-06 |
| 版本 | v0.5 |
| 狀態 | 實作、三階段獨立審查、Windows 介面驗收及本機建置完成 |
| 程式基準 | f2a1dd31402fbf3d66f659f6f5148c9f05d65ddc |
| 對應規劃 | [planning.md](planning.md)（本任務不修改） |
| 設計來源 | planning/P1-playback-quality/Design.md 第 6 項 |

### 1.2 版本歷程

| 版本 | 日期 | 作者 | 變更摘要 |
|---|---|---|---|
| v0.1 | 2026-12-06 | OpenCode | 初稿。頻率表、22.6k、48k 門檻、預覽取樣率皆列為待決；驗收以 0.6 dB 比對遷移前後響應。 |
| v0.2 | 2026-12-06 | Claude CLI | 寫入已確認的三項決策（頻率表、可用門檻、遷移語義），取代 v0.1 互相矛盾處；新增後端 EQ 取樣率快照欄位、停用推桿入口分類、預覽軸與 IPC 長度邊界；修正 v0.1 行號與現況錯誤；整份重寫並同步。 |
| v0.3 | 2026-12-06 | Claude CLI | 依 Reviewer 覆核修訂：C1 EQ 取樣率改獨立判定，不沿用 ReplayGain 的 `is_valid_local`，非致命錯誤或下一首預載失敗時仍讀運作中的實例（§2.5.3）；C2 實作步驟改為 Rust 表與測試同組、前端表與測試同組，雙端配齊後才跑完整測試與建置（§3.1）；另修 18 項筆誤、歸零鈕依據、§2.5.5 曲線描述、`EngineSnapshot` literal 計數、§2.5.6／§2.7 寫回描述、§2.8 信任邊界。 |
| v0.4 | 2026-12-06 | Claude CLI | 小修：版本與審查狀態用語統一（審查以 Review.md 為準）；§2.7／§2.8 明訂命令層驗預覽取樣率與兩項等化器向量長度，並分清預覽值（預覽命令正規化）與播放寫入值（`EqShared::update` 正規化）；§2.5.3 接線步驟 3 具體化 C1 的鎖讀取條件。不新增行為，不改其他決策。 |
| v0.5 | 2026-12-06 | Codex | §2.5.5 補記曲線與有效取樣率的顯示條件，§3.6 記錄實作、驗收、獨立審查與交付限制。實作依核准的 v0.4 與決策 D1–D3。 |

本文件隨實作若有變更，先修 Design.md 再修程式；版本號遞增並補記本表。

### 1.3 v0.1 發現與 v0.2 處置（保留溯源）

| # | v0.1 發現或缺陷 | v0.2 處置 |
|---|---|---|
| F1 | planning 與 v0.1 §7.1：22.6k 在 48k 下可用（23040 > 22600），但 planning 又寫「44.1k／48k 下的 22.6k 停用」，自相矛盾。 | 頻率表已確認為 22000（決策 D1），門檻採既有 `< 0.48 × 取樣率`（決策 D2）：44.1k 停用、48k 可用。 |
| F2 | v0.1 §7.3 方案 A 實際只列 19 個值（漏 700）；方案 B 為推測公式。 | 方案 A 補全為 20 點並定案；方案 B（`31.25 × 2^(n/2)`，最高 22.6k）僅保留為 planning 的溯源，不定案。 |
| F3 | v0.1 §8.4 引用 `commands.rs:7915`，該行不存在。 | 改引真實位置：`SetEq` 在 [player.rs:3913-3919](../../src-tauri/src/player.rs#L3913-L3919)，預覽在 [commands.rs:779-785](../../src-tauri/src/commands.rs#L779-L785)。 |
| F4 | v0.1 §6.1／§11.2 同時說「短陣列靜默截斷」與「缺段維持舊值」。 | 實際：`take(BANDS)` 只更新傳入前綴、其餘維持舊值，**超長才截斷**；`eq_response_cmd` 則是補 0。兩者契約不同，v0.2 以 §2.7 統一邊界。 |
| F5 | v0.1 §6.3 稱電台 `EqProcessor` 建於 44100、又稱核心建於 48000，並在風險表主張「前端依來源類型判定 DSP 率」。 | 實況有三種處理率（§2.4.2）；原生 WASAPI 獨佔會隨輸出率改變，**不可**以來源類型、輸出或檔案取樣率推算，改由後端明確發布（§2.5.3）。 |
| F6 | v0.1 §11.1／§14 以「遷移後各段中心響應與原值差 < 0.6 dB」驗遷移；§8.3 又說 0.6 dB 不適用遷移。 | 決策 D3：遷移驗收改為增益向量逐點比對；0.6 dB 只用於有效中心點的後端響應（§3.3）。 |
| F7 | v0.1 §10 步驟 2 只說「更新測試」，未發現現行測試用固定索引（`i == 9`、`bands[1]`），表一換立刻錯位。 | §3.2 逐一列出現行測試的修正。 |
| F8 | v0.1 §14 把「`npx tauri build` 成功」與「缺 .ico 不算失敗」混寫。 | §3.3 兩者分開記錄，不得互相冒充。 |
| F9 | v0.1 未處理停用推桿的各入口、預覽 20 kHz 軸、`eq_response_cmd` 取樣率邊界、`preamp` 非有限值。 | §2.5.4、§2.5.5、§2.7。 |

### 1.4 Planning 來源與程式基準

[planning.md](planning.md) 要求：18 段擴為 20 段、舊檔遷移、超過可用上限者停用並標「此取樣率不適用」、`design_gains` 改 20×20、`eq.rs` 與 `eq.ts` 頻率表一起改、測試同步。planning 自述「不完全是實作依據」，其 `31.25 × 2^(n/2)` 與 22.6k 是先前推測，本設計不採。

程式基準為 commit `f2a1dd31402fbf3d66f659f6f5148c9f05d65ddc`。本文行號皆指該版本；不依賴未提交變更。

## 2. 決策與資料流

### 2.1 已確認決策

| 編號 | 決策 | 依據 |
|---|---|---|
| D1 | 20 個標稱中心頻率（Hz）：31、43、63、87、125、175、250、350、500、700、1000、1400、2000、2800、4000、5600、8000、11200、16000、22000。恰為現有 18 點加 43、22000。 | 審查者逐項比對參考播放器的官方等化器圖，並核對版本公告列出的 43 Hz 和 22 kHz。專案的 20 點頻率表可在兩端程式核對。[Rust 頻率表](../../src-tauri/src/eq.rs#L14-L18)、[前端頻率表](../../src/player/eq.ts#L1-L4) |
| D1 限制 | 此表只是**本產品的標稱中心頻率**。不聲稱取得參考播放器未公開的內部資料（濾波器型式、Q、內部精度）；本產品仍用既有 `Q = 2.0` 與 `design_gains`。planning 的半八度公式與 22.6k 僅作溯源，不定案。 | 圖與公告只公開標稱頻點。 |
| D2 | 可用條件沿用既有嚴格式：`center_hz < 0.48 × 處理該段的實際 EQ 取樣率`。上限：44.1k＝21168、48k＝23040、96k＝46080 Hz；可用段數分別為 19／20／20；44.1k 下 22 kHz 真停用（DSP 無響應），UI 顯示「此取樣率不適用」並**保留設定值**。48k 門檻不另改。 | 使用者 2026-12-06 回覆「一個優秀的音樂播放軟體應該怎麼規劃，依你建議」。 |
| D2 驗收 | 0.6 dB 只比較「該取樣率下有效中心點」的**後端響應**對應**推桿目標**（前級歸零）；不拿預覽採樣點對比，也不用於遷移驗收。 | 同上。 |
| D3 | 舊 18 點的頻率與其合法增益**維持原值**（沿用既有正規化規則 `clampDb`）；43 Hz 在 31 與 63 Hz 之間按 log Hz 線性內插、再依既有 0.1 dB 進位；22 kHz 延續 16 kHz 的增益。實際 DSP 曲線在頻點之間可能改變，容許此差異。遷移驗收不再以舊響應曲線或 0.6 dB 判定。 | 使用者回覆「採用建議，保留原增益點與遷移曲線」。 |
| D3 補充 | 10 段原資料沿用既有對數內插並保留舊 18 段與新版 20 段的輸入解碼。載入只做記憶體遷移，沿用原保存觸發點；不得清空查詢失敗的預設，不得覆蓋種子／重調曲；保持 JSON key、啟用、前級、名稱、綁定與其他 Fx。 | 同上。 |

### 2.2 需求追溯

| Planning 需求 | 對應 | 主要涉及檔案 |
|---|---|---|
| 擴充到 20 段、`eq.rs`／`eq.ts` 表一致 | D1；§2.5.1；§3.1 步驟 1、5 | `src-tauri/src/eq.rs`、`src/player/eq.ts` |
| 舊 18 段載入後「曲線形狀一樣」 | D3 改寫為「18 點增益逐點保留」；§2.5.6；§3.3 驗收 A | `src/player/eq.ts`、`fx.ts`、`session.ts` |
| 20 段在 44.1k／48k／96k 通過中心頻率測試 | D2；§3.2 | `src-tauri/src/eq.rs` 測試 |
| 22.6k 在 44.1k 顯示停用 | 改為 22 kHz（D1）；§2.5.3、§2.5.4 | `eq.rs`、`player.rs`、`models.rs`、`Tools.tsx` |
| `design_gains` 改 20×20 | §2.5.2（型別以 `BANDS` 為界，不改邏輯） | `eq.rs:217-252` |
| 保留前級、啟用、情境其他 Fx／綁定／名稱 | D3 補充；§2.5.6 | `session.ts`、`eq.ts`、`fx.ts`、`Shell.tsx` |
| `cargo test --release`、`npx tauri build` | §3.3（兩者分開記錄） | — |

### 2.3 術語

| 術語 | 說明 |
|---|---|
| 段（band） | 一組以中心頻率為標的的 peaking 濾波器，推桿 ±15 dB |
| 有效段／停用段 | 在某 EQ 取樣率下 `hz < 0.48 × fs` 為有效；否則為停用（不產生濾波器、不參與矩陣求解） |
| EQ 取樣率 | 實際執行該段 `EqProcessor` 的取樣率。與輸出率、檔案率可不同（§2.4.2） |
| 意圖（intent） | 使用者存下、但目前 EQ 取樣率下不作用的段增益；預設、情境、session 都要保留 |
| 前級 | 乘在等化器之前的增益；等化器關閉時一併略過（[eq.rs:383](../../src-tauri/src/eq.rs#L383)） |
| 情境（scene） | 程式定義的一組等化器＋前級＋Fx。**內建情境是 [fx.ts:154-206](../../src/player/fx.ts#L154-L206) 的 10 點程式碼定義**；repo 內沒有獨立的情境檔（`src` 下搜尋 `*scene*` 無檔案）。套用後的結果只經 `session` 保存。 |

### 2.4 現況（以程式基準為準）

#### 2.4.1 程式與行號

| 檔案 | 行號 | 現況 |
|---|---|---|
| [eq.rs](../../src-tauri/src/eq.rs) | [13](../../src-tauri/src/eq.rs#L13)、[14-17](../../src-tauri/src/eq.rs#L14-L17) | `BANDS = 18`；`EQ_HZ` 18 點 |
| eq.rs | [18-22](../../src-tauri/src/eq.rs#L18-L22) | `GAIN_LIMIT_DB = 15`、`Q = 2.0`、`INTERNAL_LIMIT_DB = 30` |
| eq.rs | [103-132](../../src-tauri/src/eq.rs#L103-L132) | `EqShared`；`update`（[121-131](../../src-tauri/src/eq.rs#L121-L131)）對每段與前級做非有限→0、夾 ±15，`fx` 另行 `sanitized()` |
| eq.rs | [154-170](../../src-tauri/src/eq.rs#L154-L170) | `peaking`：增益 < 0.01 dB、`sample_rate <= 0`、`freq >= sample_rate * 0.48` 回 `None`（第 155 行） |
| eq.rs | [217-252](../../src-tauri/src/eq.rs#L217-L252) | `design_gains`：`usable` 遮罩（第 223 行）；`solve` 失敗時回傳未補償的 `target`（第 248 行） |
| eq.rs | [254-262](../../src-tauri/src/eq.rs#L254-L262) | `make_chain` |
| eq.rs | [351-359](../../src-tauri/src/eq.rs#L351-L359)、[361-478](../../src-tauri/src/eq.rs#L361-L478) | `set_sample_rate`（換率會清鏈並重算）；`refresh` 只在版本號變動時重算（[363-366](../../src-tauri/src/eq.rs#L363-L366)） |
| eq.rs | [542-554](../../src-tauri/src/eq.rs#L542-L554) | `response_curve`：上限 `20000.min(fs * 0.48)`（第 547 行）；點數夾 16–512 |
| eq.rs | [556-780](../../src-tauri/src/eq.rs#L556-L780) | 測試；見 §3.2 |
| [commands.rs](../../src-tauri/src/commands.rs) | [252-258](../../src-tauri/src/commands.rs#L252-L258)、[752-768](../../src-tauri/src/commands.rs#L752-L768) | `send_cmd`；`player_set_eq`／`player_set_preamp`／`player_set_eq_enabled` 只轉送命令 |
| commands.rs | [777-785](../../src-tauri/src/commands.rs#L777-L785) | `eq_response_cmd(bands, preamp, enabled, sample_rate: Option<u32>)`：`take(BANDS)` 其餘補 0、省略取樣率用 44100、回傳 `Vec`（非 `Result`）；`preamp.clamp` 對 NaN 不處理 |
| commands.rs | [703-726](../../src-tauri/src/commands.rs#L703-L726) | `get_config_cmd`／`save_config_cmd`（前端 [api.ts:93-94](../../src/lib/api.ts#L93-L94) 的 `saveConfig`／`getConfig`）；本機 SQLite `app_config`（[db.rs:932](../../src-tauri/src/db.rs#L932)、[1039-1046](../../src-tauri/src/db.rs#L1039-L1046)） |
| [models.rs](../../src-tauri/src/models.rs) | [335-336](../../src-tauri/src/models.rs#L335-L336)、[353](../../src-tauri/src/models.rs#L353)、[360](../../src-tauri/src/models.rs#L360)、[427](../../src-tauri/src/models.rs#L427)、[434](../../src-tauri/src/models.rs#L434)、[759-761](../../src-tauri/src/models.rs#L759-L761) | `EngineSnapshot`（camelCase）；`eq_bands`、`band_hz` 隨 `BANDS`／`EQ_HZ`；`PlayerCommand::SetEq/SetPreamp/SetEqEnabled`；`EngineSnapshot` 已有 `active_output_rate_hz: Option<u32>`（[341](../../src-tauri/src/models.rs#L341)）可作命名參照 |
| [player.rs](../../src-tauri/src/player.rs) | [3913-3919](../../src-tauri/src/player.rs#L3913-L3919) | `SetEq`：只更新前綴、超長截斷；`SetPreamp`／`SetEqEnabled` 同走 `eq_shared.update`（3920-3925） |
| [playback_pipeline.rs](../../src-tauri/src/playback_pipeline.rs) | [30](../../src-tauri/src/playback_pipeline.rs#L30)、[1699-1710](../../src-tauri/src/playback_pipeline.rs#L1699-L1710)、[1712-1726](../../src-tauri/src/playback_pipeline.rs#L1712-L1726) | `INTERNAL_SAMPLE_RATE = 48000`；`set_output_dsp_rate` 轉呼叫 `EqProcessor::set_sample_rate`；`process_output_frame` 在傳入率下跑 EQ |
| [dsp.rs](../../src-tauri/src/dsp.rs) | [603-667](../../src-tauri/src/dsp.rs#L603-L667)、[772-773](../../src-tauri/src/dsp.rs#L772-L773) | `DspSource` 自帶 `EqProcessor`（建構率＝傳入 `sample_rate`），無改率路徑；已有 `sample_rate()` 存取 |
| [eq.ts](../../src/player/eq.ts) | [2-4](../../src/player/eq.ts#L2-L4)、[8](../../src/player/eq.ts#L8)、[23-27](../../src/player/eq.ts#L23-L27)、[33-47](../../src/player/eq.ts#L33-L47)、[49-71](../../src/player/eq.ts#L49-L71)、[73-102](../../src/player/eq.ts#L73-L102) | 18 點表／標籤；10 段舊頻率；`clampDb`（非有限→0、夾 ±15、進位 0.1）；`migrateBands`（18 直通、10 內插、其餘 `null`）；`parsePresets`；`SEED_10`、`SEED_VERSION='2'`、`mergeSeeds` |
| [fx.ts](../../src/player/fx.ts) | [151-152](../../src/player/fx.ts#L151-L152)、[154-206](../../src/player/fx.ts#L154-L206) | `b18` 與 `SCENES`（10 點寫法，載入時遷移） |
| [session.ts](../../src/player/session.ts) | [22-37](../../src/player/session.ts#L22-L37)、[57-58](../../src/player/session.ts#L57-L58) | `emptySession`；`migrateBands(row.eq) ?? flatBands()` |
| [Shell.tsx](../../src/player/Shell.tsx) | [243-263](../../src/player/Shell.tsx#L243-L263)、[433-446](../../src/player/Shell.tsx#L433-L446)、[458-488](../../src/player/Shell.tsx#L458-L488)、[852-894](../../src/player/Shell.tsx#L852-L894)、[1012-1072](../../src/player/Shell.tsx#L1012-L1072)、[1137-1145](../../src/player/Shell.tsx#L1137-L1145)、[1910-1918](../../src/player/Shell.tsx#L1910-L1918) | session 快照與寫入；預設載入與回寫；session 還原；250 ms 輪詢快照；預設套用／儲存／刪除與三條 setter；情境套用；`EqPanel` 掛載 |
| [Tools.tsx](../../src/player/Tools.tsx) | [148-155](../../src/player/Tools.tsx#L148-L155)、[163-176](../../src/player/Tools.tsx#L163-L176)、[241-253](../../src/player/Tools.tsx#L241-L253)、[261-291](../../src/player/Tools.tsx#L261-L291) | 預覽 `eqResponse(bands, preamp, enabled)` 未傳取樣率；`set()`；固定 SVG 軸 20–20000（第 174 行）、端點標籤「20 kHz」（第 257 行）；文案「18 段」（第 241 行）；歸零鈕（第 242 行）；推桿 `range`＋`onDoubleClick`（第 280-287 行）。**曲線 SVG 沒有指標事件，目前無「圖拖曳」入口。** |
| [api.ts](../../src/lib/api.ts)／[types.ts](../../src/types.ts) | [99-105](../../src/lib/api.ts#L99-L105)／[172-190](../../src/types.ts#L172-L190) | `playerSetEq`／`playerSetPreamp`／`playerSetEqEnabled`／`eqResponse(…, sampleRate?)`；`EngineSnapshot` 型別 |
| 權限 | [capabilities/default.json:30-32、72](../../src-tauri/capabilities/default.json#L30-L32)；[build.rs:12-13](../../src-tauri/build.rs#L12-L13) | 四個 EQ 命令已在 `permissions`、`commands` 與 `COMMANDS` |
| 速率邊界 | [audio_decode.rs:674](../../src-tauri/src/audio_decode.rs#L674)、[output_backend.rs:46](../../src-tauri/src/output_backend.rs#L46) | 引擎接受的取樣率為 8000–384000 Hz |

#### 2.4.2 實際 EQ 取樣率（三種處理）

| 情境 | 處理 EQ 的實例與率 | 來源 |
|---|---|---|
| 本地一般路徑 | 核心 `eq_processor`，率 48000（來源經重取樣；輸出端另有 `FrameConverter`） | [player.rs:1744-1752](../../src-tauri/src/player.rs#L1744-L1752)、[playback_pipeline.rs:30](../../src-tauri/src/playback_pipeline.rs#L30) |
| 電台 | 每個 `RadioPlayback` 內 `DspSource` 自帶的 `EqProcessor`，率 44100；與輸出率無關 | [player.rs:1414、1421-1427](../../src-tauri/src/player.rs#L1414)；電台不走原生路徑（[3161](../../src-tauri/src/player.rs#L3161) 的 `radio.is_none()`） |
| 原生 WASAPI 獨佔且可 detach | 同一個核心 `eq_processor`，率改為**實際輸出率** `rate`；離開時還原 48000 | `native_compatible`（[3185-3190](../../src-tauri/src/player.rs#L3185-L3190)）→ `set_output_dsp_rate(rate)`（[3194](../../src-tauri/src/player.rs#L3194)）→ 處理分支 `process_output_frame(…, rate, …)`（[3271](../../src-tauri/src/player.rs#L3271)）；還原於 [3153](../../src-tauri/src/player.rs#L3153)、[3315](../../src-tauri/src/player.rs#L3315)、[2386](../../src-tauri/src/player.rs#L2386) |
| 原生路徑的「無處理直通」 | 不經 EQ（`output.push_native`，[3278](../../src-tauri/src/player.rs#L3278)）。`processing_reason`（[1568-1587](../../src-tauri/src/player.rs#L1568-L1587)）只在 EQ 關閉且其他處理皆關時為 `None`。 | — |

直通的「若啟用 EQ」率：`set_output_dsp_rate(rate)` 在 detach 時就已執行（與是否處理無關），之後使用者開啟 EQ，處理分支用同一個 `rate`，故**直通期間核心處理器的率就等於啟用 EQ 後的率**，讀處理器即可，不需特例。尚未 detach（`played_out_frames > 0` 或格式不支援，[3186-3189](../../src-tauri/src/player.rs#L3186-L3189)）時走一般路徑，率為 48000，同樣讀處理器即得。

### 2.5 設計

#### 2.5.1 頻率表、標籤與可用條件

後端 `EQ_HZ`、前端 `EQ_HZ`／`EQ_LABELS` 同時改為（索引 0–19）：

| 索引 | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 |
|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 31 | 43 | 63 | 87 | 125 | 175 | 250 | 350 | 500 | 700 |
| 標籤 | 31 | 43 | 63 | 87 | 125 | 175 | 250 | 350 | 500 | 700 |

| 索引 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 17 | 18 | 19 |
|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 1000 | 1400 | 2000 | 2800 | 4000 | 5600 | 8000 | 11200 | 16000 | 22000 |
| 標籤 | 1K | 1.4K | 2K | 2.8K | 4K | 5.6K | 8K | 11K | 16K | 22K |

可用性（`< 0.48 × fs`，嚴格小於）：

| fs | 上限 Hz | 有效段 | 停用段 |
|---|---|---|---|
| 44100 | 21168 | 19（索引 0–18） | 索引 19（22000） |
| 48000 | 23040 | 20 | 無 |
| 96000 | 46080 | 20 | 無 |
| 邊界：22000 Hz 段僅在 `fs > 45833.33…`，故 u32 的 45833 停用、45834 有效 | | | |

單一規則落地：後端新增 `USABLE_RATIO: f64 = 0.48` 與 `band_usable(hz, fs) -> bool`，供 `peaking`（eq.rs:155）、`design_gains` 遮罩（eq.rs:223）、`response_curve` 上限（eq.rs:547）共用；前端新增等價的 `bandUsable(hz, fs)`，不另造第二套門檻。兩端以同一組向量測試（§3.2）。

#### 2.5.2 後端 DSP

- `BANDS` 18→20、`EQ_HZ` 換新表；`design_gains`／`solve`／`make_chain`／`chain_db` 皆以 `BANDS` 定型陣列，**邏輯不改**，矩陣自動為 20×20（棧上約 3.2 KB）。
- 停用段：`peaking` 回 `None`、`design_gains` 該列設單位元並令 `y=0`，使其補償增益為 0 且不影響其他段（[eq.rs:228-231、241-245](../../src-tauri/src/eq.rs#L228-L245)）。因此 44.1k 下調整 22 kHz 的推桿值，`design_gains` 與 `make_chain` 的結果**不變**。
- 重算時機：僅在 `EqShared` 版本號變動或 `set_sample_rate` 換率時重算（[eq.rs:361-366、351-359](../../src-tauri/src/eq.rs#L351-L366)）；音訊逐 frame 只做版本比較，不為 UI 重算。本設計不新增任何 frame-loop 內的 EQ 計算。
- 非有限值：`EqShared::update` 已將各段與前級的非有限值歸 0、夾 ±15（[eq.rs:124-127](../../src-tauri/src/eq.rs#L124-L127)）；`process` 輸出再以 `is_finite` 保護（[eq.rs:537](../../src-tauri/src/eq.rs#L537)）。`design_gains` 在 `solve` 失敗時回傳未補償 `target`（不致發散），屬既有行為。
- 風險註記：20×20 矩陣與 43／22000 的新增鄰近關係可能使既有 0.6 dB 判準在某些 pattern 下不過；若發生**不得悄悄放寬判準**，須回到本文件記錄原因再決定。

#### 2.5.3 後端 EQ 取樣率快照欄位

新增 `EngineSnapshot.eq_sample_rate_hz: Option<u32>`（序列化 `eqSampleRateHz: number | null`，沿用 [models.rs:335](../../src-tauri/src/models.rs#L335) 的 camelCase），利用既有 `fill_snapshot` → `publish` → `player_status` 通道，**不新增 command／事件／capability**。

語義與取值（在 `fill_snapshot`，約 [player.rs:1933-1966](../../src-tauri/src/player.rs#L1933-L1966) 處，沿用該處同一次對 `eq_processor` 的鎖讀取，不另鎖、不重算 DSP）：

| 條件 | 值 |
|---|---|
| 初始／`EngineSnapshot::default()`（[models.rs:409-](../../src-tauri/src/models.rs#L409)） | `None` |
| `kind == "radio"` 且 `self.radio` 為 `Some` | `Some(該 DspSource 的 EQ 率)`（現為 44100） |
| `kind == "file"`，有當前本機軌、未 Finished、核心 `eq_processor` 存在（**不看 `self.error`**） | `Some(核心 eq_processor 的 sample_rate)`（48000；原生 detach 期間為輸出率；原生直通同上，見 §2.4.2） |
| 其餘：idle、真正載入失敗（[player.rs:2356-2361](../../src-tauri/src/player.rs#L2356-L2361) 將 `kind` 設 idle）、Finished、`radio` 尚未建立（`kind` 於 [2998/3007](../../src-tauri/src/player.rs#L2998) 設 idle、[3010-3013](../../src-tauri/src/player.rs#L3010-L3013) 才設 radio） | `None` |

不沿用 ReplayGain 的 `is_valid_local`（要求 `self.error.is_empty()`）；該判定與行為**維持原樣不改**，EQ 率另設獨立條件。原因：下一首預載失敗只對 next coordinator 標失敗並設 `engine.error`（[player.rs:4112-4117](../../src-tauri/src/player.rs#L4112-L4117)），[3179-3197](../../src-tauri/src/player.rs#L3179-L3197) 也可能在設 issue 後續處理，此時目前曲目仍由原生 44.1k／96k 或一般路徑處理；若因非致命錯誤回 `None`，UI 會以 48k 顯示（44.1k 原生下誤判 22 kHz 可調、96k 用錯曲線）。故下一首或非致命錯誤存在時，仍從運作中的處理器取率；只有 idle、真正載入失敗、Finished 才清為 `None`。

接線：
1. `EqProcessor` 新增 `pub(crate) fn sample_rate(&self) -> u32`（eq.rs，緊鄰 `set_sample_rate`）。
2. `DspSource` 新增 `pub(crate) fn eq_sample_rate(&self) -> u32`（dsp.rs，轉呼 `self.eq.sample_rate()`）。
3. `fill_snapshot` 原本只在 `is_valid_local` 時才進入對 `eq_processor` 的鎖讀取；改為兩種讀取需求任一成立時進入（①取樣率有效的本機軌；②既有 ReplayGain 條件），並在該次鎖內一次取得處理器率 `p.sample_rate()`。`refresh_published` 與 ReplayGain 欄位的發布／清除仍只在原 ReplayGain 條件下執行，因此非致命錯誤時照樣拿得到 EQ 率。電台分支讀 `radio.source.eq_sample_rate()`（其 `DspSource`）。此為 C1 實作敘述的具體化，不新增行為。
4. `models.rs` 加欄位與預設 `None`；前端 [types.ts](../../src/types.ts#L172) 加 `eqSampleRateHz: number | null`。所有以 struct literal 建構 `EngineSnapshot` 之處（以 `rg -n 'EngineSnapshot \{'` 重查，不預設固定數量）需補欄位或使用 `..Default::default()`。

切換期間：快照由 `read_handoff_snapshot` 與身分一起原子讀取（[player.rs:1845](../../src-tauri/src/player.rs#L1845)），每次 publish 內部一致；但跨 publish 允許短暫經過 `None` 或 48000（例如原生 detach 前後、電台與本地交接）。前端不得因率變動改寫任何已存增益（§2.5.4）。

同頻率預覽：預覽命令必須使用**同一個**快照率（§2.5.5），不得再自行推算。

#### 2.5.4 前端 EQ 取樣率狀態與停用推桿

狀態：
- `Shell.tsx` 於輪詢（[852-894](../../src/player/Shell.tsx#L852-L894)）把 `s.eqSampleRateHz ?? null` 存入 state，**僅在值改變時 set**（避免每 250 ms 重繪）。
- 傳給 `EqPanel` 的有效率 `effectiveRate = eqSampleRateHz ?? 48000`。`None` 時的 48000 只用於**畫面顯示**（本地路徑的預設率），畫面要標「尚未播放，以 48 kHz 顯示」，**絕不送進 DSP**。
- 可用遮罩 `usable[i] = bandUsable(EQ_HZ[i], effectiveRate)` 以 `useMemo([effectiveRate])` 計算；不在 rAF 或 render 迴圈內重算。

推桿各入口（本地推桿的 `index` 為停用段時）：

| 入口 | 對停用段 | 作法 |
|---|---|---|
| `range` 拖曳／點擊 | 不可調 | 該 `input` 設 `disabled`（同時 `aria-disabled`）；`set()` 再加 `if (!usable[i]) return`（縱深防禦） |
| 鍵盤（方向鍵、Home／End、PageUp／Down） | 不可調 | `disabled` 的 range 不可聚焦、不吃鍵盤；不另掛 key handler |
| 雙擊歸零（`onDoubleClick`） | 不可調 | `disabled` 元素不觸發；`set()` 守衛同上 |
| 圖拖曳 | **現況沒有此入口**（曲線 SVG 無指標事件，[Tools.tsx:245-253](../../src/player/Tools.tsx#L245-L253)） | 本任務不新增；日後若加，須套同一守衛 |
| 「歸零」鈕（整條曲線重設，[Tools.tsx:242](../../src/player/Tools.tsx#L242)） | **作用於全部 20 段**（含停用段）與前級 | 現行即為整體重設，而非對停用推桿的單項調整，沿用此行為：停用段也歸零（意圖一併清除） |
| 套用預設／情境／自動預設／session 還原 | 整條向量寫入，**保留停用段的值** | 不因目前率過濾或清零；DSP 對停用段無響應（§2.5.2） |

停用段的顯示：值文字用 dimmed 顯示已存值（不顯示成 0、不偽裝可調），推桿下方標籤旁加「此取樣率不適用」小字，`title` 說明目前率與上限（例：「22 kHz：此取樣率不適用（目前 44.1 kHz，上限 21.2 kHz）」）。這與 PRODUCT.md「不畫不能動的推桿」並不衝突：該段在 48k／96k 路徑是真的可用，停用時明確標示「做不到」並**不接受操作**，符合 AGENTS「做不到的功能明確寫做不到」。

排版：20 欄推桿於面板寬 `min(860px, 100vw-24px)`（[Tools.tsx:203](../../src/player/Tools.tsx#L203)）下每欄約 33 px，須人工確認標籤（如 `1.4K`、`5.6K`、`22K`）不重疊；不足則縮小標籤字級，不改欄數。文案「18 段」（[Tools.tsx:241](../../src/player/Tools.tsx#L241)）改為「20 段」。

#### 2.5.5 預覽曲線（取樣率、軸與數值邊界）

現況：預覽不傳取樣率（回退 44100）；`response_curve` 上限 `20000.min(fs·0.48)`；SVG 軸固定 20–20000 Hz（[Tools.tsx:174](../../src/player/Tools.tsx#L174)），因此 22 kHz 段落在曲線之外，無法反映有效的 22 kHz。

設計：
- **軸**：前後端統一預覽上限 `24000 Hz`（後端 `PREVIEW_MAX_HZ`、前端 `EQ_AXIS_MAX_HZ`），曲線上限 `min(24000, 0.48·fs)`：44.1k 到 21168、48k 到 23040、96k 到 24000。SVG `xOf = ln(f/20)/ln(24000/20) × W`；右端標籤改「24 kHz」；各中心頻率格線沿用 `EQ_HZ`，**停用段的格線改為虛線／暗色**。曲線在上限處自然結束（不延伸、不補值）。
- **取樣率**：`EqPanel` 呼叫 `eqResponse(bands, preamp, enabled, effectiveRate)`，`effectiveRate` 與 §2.5.4 為同一值；`useEffect` 依賴加入 `effectiveRate`（現有 rAF 去抖保留，見 [Tools.tsx:148-155](../../src/player/Tools.tsx#L148-L155)）。速率改變僅觸發一次重算。
- **取樣率切換**：預覽資料帶有發出請求時的取樣率。畫面僅在資料取樣率與停用推桿使用的有效率相同時呈現線條與峰值。等待新資料時沿用「曲線不可用」提示。 [前端曲線狀態](../../src/player/Tools.tsx#L147-L172)
- **後端數值邊界**（`eq_response_cmd`）：
  - `sample_rate` 有給時必須在 8000–384000（與引擎一致），否則回 `Err`（回傳型別改為 `Result<Vec<[f32;2]>, String>`；前端 `invoke` 已有 `.catch`，不影響 capability）。省略時沿用既有 44100（舊呼叫語義不動；新 UI 一律明確傳入）。8000 Hz 時上限 3840 Hz > 20 Hz，保證 `top > 20`，避免曲線逆向取樣。
  - `bands` 必須剛好 20 個（§2.7），`preamp` 非有限→0 再夾 ±15（修正 NaN 不被 `clamp` 處理）。
  - 點數維持 160（[commands.rs:784](../../src-tauri/src/commands.rs#L784)）；曲線採樣點**不是**驗收依據（D2 驗收）。
- 曲線與 DSP 的一致性：實際音檔走 `make_chain`→`peaking`，預覽走 `chain_db`→`peaking`，兩端共享 `design_gains` 與係數設計（[eq.rs:544](../../src-tauri/src/eq.rs#L544)），且現在使用同一個取樣率來源；曲線與推桿互動的一致性 = 停用段推桿不可操作（§2.5.4）＋曲線在停用段中心不含該段貢獻。

#### 2.5.6 遷移（記憶體內）、持久化與情境

`migrateBands(raw)` 新語義（前端 `eq.ts`；回傳長度 20 的陣列或 `null`）：

| 輸入 | 規則 |
|---|---|
| 非陣列 | `null` |
| 長度 20 | 逐項 `clampDb` |
| 長度 18（舊） | 先逐項 `clampDb`；新 20 點中凡頻率等於舊 18 點之一者**直接取值（不經內插）**；43 Hz：`v0 + (v1 − v0) × t`，`t = ln(43/31) / ln(63/31) ≈ 0.4614`，結果再 `clampDb`；22000 Hz：取 16000 Hz 的值 |
| 長度 10（更舊） | 沿用既有對數內插（`OLD_HZ = [32,64,125,250,500,1000,2000,4000,8000,16000]`），目標改為新 20 點；小於等於 32 取首、大於等於 16000 取末（故 22000 取末值） |
| 其他長度 | `null`（壞資料） |

具體重現（**設計推算值，非測試結果；實作後須由測試驗證**）：

| 向量 | 輸入 | 期望 20 點輸出 |
|---|---|---|
| 18 段非平直 | `[6, -2, 0×15, -5]`（31 Hz=6、63 Hz=-2、16 kHz=-5，其餘 0） | `[6, 2.3, -2, 0×15, -5, -5]`（43 Hz：`6 − 8 × 0.4614 = 2.309 → 2.3`；22 kHz＝16 kHz＝-5） |
| 10 段（既有測試向量） | `[4,3,2,1,0,0,0,0,0,6]` | 31:4、43:3.6、63:3.0、87:2.5、125:2、175:1.5、250:1、350:0.5、500～8000 皆 0、11200:2.9、16000:6、22000:6 |
| 20 段 | 20 項任意合法值 | 逐項 `clampDb`，其餘不變 |

持久化（**解碼與遷移只在記憶體進行；沿用原保存觸發點，不新增、不移除、不改條件**。載入後原本就會發生的成功回寫（如 `migrated`、種子合併）仍照舊；讀取預設失敗的自動路徑不寫回。手動儲存／刪除與 session flush 為既有行為，不在此保證範圍）：

| 資料 | 載入 | 既有保存觸發點（不改） | 本任務保證 |
|---|---|---|---|
| `app_config.session` | [Shell.tsx:458-488](../../src/player/Shell.tsx#L458-L488)：`parseSession` → `migrateBands` → `playerSetEq`／`playerSetEqEnabled`／`playerSetPreamp` | `flushNowRef`（[257-263](../../src/player/Shell.tsx#L257-L263)）於暫停、切歌、關閉；位置最多每 5 秒 | 解碼不動 `eqEnabled`、`preamp`、`fx`、`volume` 等其他欄位與 JSON key |
| `app_config.eq_presets` | [Shell.tsx:433-446](../../src/player/Shell.tsx#L433-L446)：`parsePresets`（逐項 `migrateBands`） | 已存在的回寫條件 `merged.changed \|\| migrated`（第 440-444 行）、`savePreset`／`deletePreset`（1049／1056） | 名稱、`preamp`、`bind` 原樣保留；**不新增載入回寫、不改該條件**；`getConfig('eq_presets')` 失敗時整段被外層 `catch` 吞掉，不 `setEqPresets`、不 `saveConfig`（不清空查詢失敗的預設） |
| `app_config.eq_presets_seed` | 同上 | 同上 | `SEED_VERSION` 維持 `'2'`；`mergeSeeds` 不改；不重調種子曲線；使用者同名覆寫與刪除不被覆蓋或補回 |
| `app_config.eq_auto` | 不變 | `changeAuto` | 不變 |
| 內建情境（`SCENES`） | 模組載入時 `b18` → 改名 `b20`，以 10 點定義經同一個 `migrateBands` 轉 20 點 | **情境本身不寫入 `app_config`**；`applyScene`（[Shell.tsx:1138-1145](../../src/player/Shell.tsx#L1138-L1145)）→ `changeBands`／`changePreamp`／`changeFx`，結果只經 `session` 保存 | 沒有獨立情境檔；`karaoke`／`practice`／`reset` 用 `flatBands()`（20 個 0） |

既有行為需明說（不改、列入風險）：①升級後第一次啟動，既有 18 段 `eq_presets` 會因 `migrated` 判定（`JSON.stringify(parsed) !== raw`）被一次性回寫成 20 段（與當年 10→18 相同）；②回寫後的 20 段資料，舊版（v0.2.5）會視為壞資料（`migrateBands` 回 `null`），故不支援降版；使用者升級前可自行備份 `data/`。③第 433-446 行在查詢失敗時 `eqPresets` 保持 `[]`，之後 `savePreset` 會以單一預設覆寫儲存值，這是既有行為，本任務不處理。

#### 2.5.7 IPC 與資料契約

| command（不新增、不改名） | 契約 |
|---|---|
| `player_set_eq(bands: Vec<f32>)` | **新 UI 契約：必須剛好 20 個值**，單位 dB。於 command 層檢查長度（`bands.len() != BANDS` → `Err("等化器需要 20 段增益")`），再 `send_cmd`。引擎層 `PlayerCommand::SetEq`（[player.rs:3913-3919](../../src-tauri/src/player.rs#L3913-L3919)）維持既有「前綴更新、超長截斷」語義，**僅供內部**；原因：舊 18 值陣列若被當前綴寫入，43 Hz 之後全部錯位。非有限值由 `EqShared::update` 歸 0、夾 ±15。 |
| `player_set_preamp(db: f32)` | 不變；非有限→0、夾 ±15（`EqShared::update`） |
| `player_set_eq_enabled(enabled: bool)` | 不變 |
| `eq_response_cmd(bands, preamp, enabled, sampleRate?)` | 同樣要求 `bands` 剛好 20；`sampleRate` 8000–384000；回傳 `Result<Vec<[f32; 2]>, String>`；省略取樣率＝44100（舊語義） |

跨端一致：新 UI 只透過 `migrateBands`／`flatBands` 產生長度 20 的向量，所有呼叫點（`applyPreset`、`changeBands`、session 還原）因此天然符合；`SetEq`／預覽的「前綴／補 0」差異不再暴露給 UI。`capabilities/default.json` 與 `build.rs` 的命令清單**不需變動**。本設計不新增網路、不改 SQLite schema；`session`／`eq_presets` 仍為 JSON 存在 `app_config`，經 `get_config_cmd`／`save_config_cmd`。

`EngineSnapshot`：`eq_bands`、`band_hz` 長度 20（`band_hz` 以 `i32` 存，22000 可容納）；新增 `eq_sample_rate_hz`（§2.5.3）。

### 2.6 資料流（Mermaid）

三條 setter（`player_set_eq`、`player_set_preamp`、`player_set_eq_enabled`）與取樣率快照：

```mermaid
flowchart LR
  UI["EqPanel 推桿／預設／情境<br/>Tools.tsx, Shell.tsx"] -->|"完整 20 段 bands"| SE["player_set_eq<br/>commands.rs:754<br/>長度≠20 回 Err"]
  UI -->|"db"| SP["player_set_preamp<br/>commands.rs:760"]
  UI -->|"enabled"| SN["player_set_eq_enabled<br/>commands.rs:766"]
  SE --> TX["send_cmd<br/>commands.rs:254"]
  SP --> TX
  SN --> TX
  TX --> ENG["引擎執行緒<br/>player.rs:3913-3925"]
  ENG --> SH["EqShared.update<br/>非有限→0、夾±15、版本+1<br/>eq.rs:121-131"]
  SH --> PROC["EqProcessor.refresh<br/>版本變動才重算<br/>用該實例的 EQ 取樣率"]
  PROC --> OUT["有效段做 biquad；停用段不產生"]
  PROC -. "sample_rate()" .-> FS["fill_snapshot<br/>eq_sample_rate_hz"]
  FS --> ST["player_status → Shell 輪詢<br/>值改變才 setState"]
  ST --> UI
```

取樣率來源與預覽（同一率）：

```mermaid
sequenceDiagram
  participant E as 引擎執行緒
  participant S as EngineSnapshot
  participant U as Shell／EqPanel
  participant C as eq_response_cmd
  E->>E: 本地 48000／電台 44100／原生 detach 設為輸出率
  E->>S: fill_snapshot 寫入 eq_sample_rate_hz（無路徑為 None）
  U->>S: player_status 輪詢
  U->>U: effectiveRate = 快照率 ?? 48000（僅顯示）<br/>useMemo 計算可用遮罩
  U->>C: bands(20), preamp, enabled, effectiveRate
  C->>C: 驗長度與 8000–384000；design_gains 同 DSP
  C-->>U: [Hz, dB][]（上限 min(24000, 0.48·fs)）
```

`app_config` 讀寫與遷移（只在記憶體遷移）：

```mermaid
flowchart LR
  DB[("app_config<br/>session / eq_presets<br/>eq_presets_seed / eq_auto")] -->|"get_config_cmd"| LOAD["parseSession／parsePresets<br/>migrateBands 10→20、18→20、20"]
  LOAD --> MEM["前端狀態 eq(20)、preamp、enabled<br/>含停用段意圖"]
  MEM -->|"player_set_eq／preamp／enabled"| ENG["EqShared"]
  MEM -->|"既有觸發點：session flush、savePreset、<br/>deletePreset、migrated／seed 回寫"| SAVE["save_config_cmd"]
  SAVE --> DB
  SCN["SCENES（程式內 10 點定義）"] -->|"b20 → migrateBands"| MEM
```

### 2.7 失敗與邊界行為

| 情況 | 行為 |
|---|---|
| `player_set_eq`／`eq_response_cmd` 長度 ≠ 20 | 回 `Err`，不改狀態、不畫曲線 |
| 取樣率不在 8000–384000（預覽） | 回 `Err`；前端現有 `.catch` 顯示「曲線不可用」 |
| 命令層驗證 | `player_set_eq`、`eq_response_cmd` 的向量長度與預覽取樣率（8000–384000）一律在命令層檢查，不通過即 `Err` |
| 值非有限／超 ±15 | 預覽：增益與前級由預覽命令（`eq_response_cmd`）正規化；播放：寫入的值由 `EqShared::update` 歸 0／夾 ±15（§2.5.5、§2.5.7 行為不變）；`clampDb` 於前端同樣處理 |
| 停用段被寫入非 0 值 | 保留於狀態與存檔；DSP 無響應；換到有效率時立即作用 |
| 無播放路徑／`eqSampleRateHz = null` | UI 以 48 kHz 顯示並標註；不送 DSP |
| 載入的 JSON 壞掉 | `parseSession` 回預設、`parsePresets` 跳過壞項（既有行為） |
| 預設查詢失敗 | 載入的自動路徑不寫回、不清空（見 §2.5.6）；後續手動 `savePreset` 的既有覆寫行為不在此列 |
| 非致命錯誤或下一首預載失敗 | 目前曲目仍在處理時照常發布運作中實例的率（§2.5.3） |

### 2.8 授權、身分驗證、傳輸加密

帳號身分驗證與傳輸加密不適用：單一使用者、本機、無帳號（[Agents/permissions.md](../../Agents/permissions.md)）。本次信任邊界為本機 IPC：Tauri main 視窗依既有 capability 明列開放 EQ／設定 IPC，不改 capability；命令層驗證預覽取樣率（8000–384000）與 `player_set_eq`、`eq_response_cmd` 兩項等化器向量長度（須為 20，§2.5.7）；預覽的增益與前級由預覽命令正規化，播放寫入的值則由 `EqShared::update` 正規化（§2.5.5、§2.5.7 原行為不變）。SQLite 沿用既有參數繫結。不新增命令、capability、檔案存取、子程序、連接埠或網路請求。D1 引用的官方圖／公告網址僅為文件溯源，**實作與執行期不得連線取用**。

## 3. 實作步驟與驗收依據

### 3.1 實作步驟

依序執行；做法有變動先改本文件。步驟 1–2 為一組（Rust 表與測試同改）、步驟 5、7 為一組（前端表與測試同改）；中途只跑相關子集（如 `cargo test --release --manifest-path src-tauri/Cargo.toml eq::`、單一 `node --test` 檔），不承諾每步跑全套；雙端配齊後才跑 §3.3 完整指令與建置。

1. **後端表與規則**（eq.rs；與步驟 2 同一組，表改成 20 後既有 22 kHz 斷言會失敗，須一併修測試）：`BANDS = 20`、`EQ_HZ` 換 D1 表；新增 `USABLE_RATIO`、`band_usable`；`peaking`、`design_gains` 遮罩、`response_curve` 改用 `band_usable`；`PREVIEW_MAX_HZ = 24000`；`EqProcessor::sample_rate()`；更新檔頭註解（第 1、6 行）。
2. **後端測試**：依 §3.2 修正現行測試並補新測試。
3. **快照欄位**：`DspSource::eq_sample_rate()`（dsp.rs）；`models.rs` 加 `eq_sample_rate_hz`（含 `Default`）；`fill_snapshot` 賦值；補齊所有 `EngineSnapshot` literal。
4. **命令**：`player_set_eq` 長度檢查；`eq_response_cmd` 改 `Result`、長度與取樣率檢查、`preamp` 非有限處理；更新 [commands.rs:752](../../src-tauri/src/commands.rs#L752) 註解（18→20）。
5. **前端表與遷移**（eq.ts）：`EQ_HZ`／`EQ_LABELS` 20 點；`OLD18_HZ`；`migrateBands` 依 §2.5.6；新增 `bandUsable`、`EQ_AXIS_MAX_HZ`、速率邊界常數；更新註解（7、33、73 行）。
6. **前端消費端**：`fx.ts` `b18→b20`、情境文案「18 段」（[fx.ts:186](../../src/player/fx.ts#L186)）；`session.ts` 註解；`types.ts` 與 `api.ts`（`eqResponse` 已有 `sampleRate?`，不需改）；`Shell.tsx` 讀快照率並傳入 `EqPanel`；`Tools.tsx` 依 §2.5.4／§2.5.5 修改推桿、軸、預覽呼叫與文案。
7. **前端測試**：依 §3.2 更新 `eq.test.mjs`、`fx.test.mjs`。
8. **驗收與收尾**：跑 §3.3 全部指令；人工驗收 UI；更新受影響的文件（見 §3.5 與 AGENTS 收尾）；`git grep -n -i -e 'a[i]mp'` 須為空。

### 3.2 測試設計

#### 3.2.1 後端（eq.rs 既有測試的修正）

| 既有測試 | 問題 | 修正 |
|---|---|---|
| `center_response_matches_sliders`（[eq.rs:564-580](../../src-tauri/src/eq.rs#L564-L580)）四種 pattern：全 12；`i%3==0 ? 9 : -4`；`i<5 ? 15-3i : 0`；`i==9 ? 15 : 0` | ①迴圈對所有段斷言，44.1k 的 22 kHz 段會因停用而失敗；②第四種的 `i==9` 原指 1 kHz，新表索引 9＝700 Hz；③第三種前五段的頻率從 31/63/87/125/175 變為 31/43/63/87/125 | 迴圈只對 `band_usable` 為真的段斷言；第四種改以 `EQ_HZ.iter().position(\|h\| *h == 1000.0)` 定位；其餘 pattern 保留索引式寫法並註明頻率對應已改變 |
| `live_update_changes_output_without_new_processor`（[eq.rs:588-610](../../src-tauri/src/eq.rs#L588-L610)） | 用 `bands[1] = 12.0` 測 63 Hz；新表索引 1＝43 Hz | 以頻率查表取 63 Hz 的索引（現為 2） |
| `flat_is_bypass`、`preamp_applies`、RG 系列 | 只依 `BANDS`／無索引 | 不變（`playback_pipeline.rs:4043` 的 `bands[0]` 仍為 31 Hz，不受影響） |

新增測試：
- **可用段數與中心點**：44100／48000／96000 各跑四種現有 pattern，有效段 19／20／20，各有效段誤差 < 0.6 dB（後端響應對推桿目標，前級 0）。
- **44.1k 的 22 kHz 真停用**：僅 22 kHz 段為 ±12 時 `make_chain(…, 44100)` 為空；混合 pattern 下改變索引 19 的值，`design_gains` 的其餘段輸出不變且 `[19] == 0.0`；48000 時同樣設定則產生濾波器且中心誤差 < 0.6 dB。
- **邊界**：`band_usable(22000, 45833)` 為假、`45834` 為真；`16000` 於 33333／33334 的切換。
- **預覽**：`response_curve` 末點頻率＝`min(24000, 0.48·fs)`（44100→21168、48000→23040、96000→24000）；全部輸出有限；`eq_response_cmd` 對長度 19／21、取樣率 7999／384001 回 `Err`，8000／384000 可用；`preamp` 非有限不產生 NaN。
- **命令長度檢查**：抽出不依賴 `State` 的小函式測試 `len != BANDS`。
- **快照**：`EngineSnapshot::default().eq_sample_rate_hz == None`；序列化鍵為 `eqSampleRateHz`（參照 [models.rs:931](../../src-tauri/src/models.rs#L931) 附近既有鍵名測試的寫法）；電台分支＝44100、本地分支＝48000（利用既有引擎測試設施，如 [player.rs:4489、5760](../../src-tauri/src/player.rs#L4489) 設 `kind` 的測試）。**原生獨佔 detach 於非 48k 率**是否能以現有假輸出測試，實作時確認；不能則明確標示為未自動測試，不得宣稱已驗。
- **C1 驗證**：原生 44.1k 與 96k 下，當前曲目與非致命 `engine.error`（含下一首預載失敗）同時存在時，快照仍讀到 44100／96000，而非 `None`；idle、真正載入失敗（`kind` 設 idle）、Finished 才為 `None`；ReplayGain 的 `is_valid_local` 行為不變（既有測試維持）。device 需實機的部分可註記，可擴充 [player.rs:5972-6004](../../src-tauri/src/player.rs#L5972-L6004) 已有的 96k 原生直通切處理實機測試骨架。

#### 3.2.2 前端（`src/player/*.test.mjs`，只有 node 純函式測試）

| 檔案 | 更新 |
|---|---|
| [eq.test.mjs:5](../../src/player/eq.test.mjs#L5) | `EQ_BANDS === 20` |
| eq.test.mjs 8-15 | 10 段向量 `[4,3,2,1,0,0,0,0,0,6]` 長度 20；`m[0]=4`；`m[4]=2`（125 Hz，原索引 3）；`m[18]=16k=6`、`m[19]=22k=6`；87 Hz 為索引 3（介於 3 與 2，期望 2.5）；`[1,2,3]` 仍為 `null` |
| 新增 | 18 段向量 `[6,-2,0×15,-5]` → `[6,2.3,-2,0×15,-5,-5]`；18 段全 18 項「舊點直取」逐項相等；非有限、超界值於 18／20 段皆經 `clampDb`；長度 19／21 為 `null` |
| eq.test.mjs 20-25、28-30 | session／預設遷移後長度 20；`eqEnabled`、`preamp`、`name`、`bind`、`preamp` 欄位與 JSON key 保留 |
| eq.test.mjs 36-42 | `mergeSeeds`：同名覆寫與刪除不被補回；`SEED_VERSION` 為 `'2'` 時 `changed === false`（`mine` 改 `Array(20)`） |
| 新增 | `bandUsable`：與後端同一組向量（44100→19、48000→20、96000→20；45833／45834 邊界）；停用段「保留意圖」純函式層面：向量不被可用遮罩改寫 |
| [fx.test.mjs:31-33、50-52](../../src/player/fx.test.mjs#L31-L33) | 預設向量改 `Array(20)`；每個情境 `bands.length === 20` |
| 新增（跨端一致） | 讀取 `src-tauri/src/eq.rs` 文字，解析 `EQ_HZ` 數值與 `eq.ts` 的 `EQ_HZ` 逐項相等 |

UI 互動（`disabled` 推桿、標籤、軸、排版）以 Windows 執行檔驗收（§3.3 項 E），結果見 §3.6。

### 3.3 完成條件（可量測、可重現）

指令一律完整寫出：

- `cargo test --release --manifest-path src-tauri/Cargo.toml`
- `node --test "src/player/*.test.mjs"`（glob 加引號，交給 node 展開）
- 關閉執行中的 `src-tauri/target/release/sonicledger.exe` 後執行 `npx tauri build`
- `git grep -n -i -e 'a[i]mp'`（輸出須為空）

| 編號 | 驗收項 | 判準 |
|---|---|---|
| A | 18 點增益保留 | §3.2.2 的 18／10 段向量測試通過：舊 18 點逐項相等、43 Hz 內插、22 kHz＝16 kHz；非以舊響應曲線或 0.6 dB 判定 |
| B | 有效中心點 | 44.1k／48k／96k 下 19／20／20 個有效段，後端響應對推桿目標誤差 < 0.6 dB；4 種現行 pattern 皆已修正（§3.2.1） |
| C | 44.1k 的 22 kHz 停用 | `make_chain`／`design_gains` 測試證實 DSP 無響應 |
| D | 快照與預覽 | `eqSampleRateHz`：電台 44100、本地 48000、無路徑 `null`；預覽使用同一率；預覽上限與軸一致 |
| E | Windows 介面驗收 | 44.1k 電台：22K 推桿 `disabled`、標示「此取樣率不適用」、值保留；range／鍵盤／雙擊皆無法改；歸零鈕與套用預設照常寫入全部 20 段；切到本地 48k 後 22K 恢復可調且保留先前值；曲線軸到 24 kHz；20 欄標籤不重疊 |
| F | 遷移不覆寫 | 預設／session 的名稱、前級、啟用、綁定、其他 Fx 不變；查詢失敗時不寫回；`SEED_VERSION` 仍為 `'2'` |
| G | 後端完整測試 | `cargo test --release --manifest-path src-tauri/Cargo.toml` 全過 |
| H | 前端測試 | `node --test "src/player/*.test.mjs"` 全過 |
| I | exe 建置 | 執行 `npx tauri build` 後，確認新的 `dist/assets/index-*.js` 檔名出現在 exe 內。**此項只證明 exe 內容更新** |
| J | `npx tauri build` 指令結果 | 如實記錄其結束狀態。若僅因安裝程式步驟缺 `.ico` 而失敗，記為「exe 建置通過（I）；安裝程式步驟因缺 `.ico` 失敗（AGENTS 已知例外）」，**不得寫成「`npx tauri build` 成功」**；若指令本身成功才可寫成功 |
| K | 公開 repo 檢查 | `git grep -n -i -e 'a[i]mp'` 為空；文件一律稱「參考播放器」 |
| L | 無殘留程序 | 無 `npm run dev`、vite 或測試用程序在跑 |

### 3.4 風險

| 風險 | 說明 | 緩解 |
|---|---|---|
| 20×20 補償矩陣精度 | 新增 43／22000 後 0.6 dB 判準可能在某 pattern 失敗；`solve` 失敗時退回未補償 | 先跑測試；失敗時記錄並回到本文件，不悄悄放寬 |
| 取樣率推算錯誤 | 以來源／輸出／檔案率推斷會在原生獨佔路徑出錯 | 一律讀實際處理器的率（§2.5.3） |
| 升級回寫與降版 | 既有 `migrated` 回寫使 18 段預設變 20 段，舊版不認得 | 已列為既有行為（§2.5.6）；不支援降版，使用者可自行備份 `data/` |
| 預覽軸變動 | 軸由 20k 改 24k，曲線視覺比例略變 | 人工驗收（E）；格線與標籤同步改 |
| 20 欄擁擠 | 窄視窗標籤重疊 | 人工驗收（E）；縮字級不減欄 |
| 切換期短暫 `None` | UI 短暫以 48k 顯示 | 不改寫任何已存增益，僅影響顯示；已標註 |
| 文件同步遺漏 | 其他文件仍寫 18 段 | §3.5 列出清單，收尾時處理 |

### 3.5 範圍外

- 不修改 `planning.md`、`PRODUCT.md`、`AGENTS.md`、`Agents/*` 與其他任務規劃（本次僅改本 Design.md）。**PRODUCT.md 第 40 行的「18 段」是現況描述；實作完成後須在收尾同步改為 20 段**，另同步 [Agents/business-logic.md:101](../../Agents/business-logic.md#L101)、[Agents/database.md:124、134](../../Agents/database.md#L124)；[PLAN.md:136](../../PLAN.md#L136) 為歷史記錄，不改。
- 不新增或移除 Tauri command／capability；不改資料庫 schema；不改輸出後端、硬體輸出率與 DSP 率的關係。
- 不重調種子預設與內建情境的曲線；不改 `Q`、濾波器型式、±15 dB 範圍。
- 不新增「圖拖曳」調整入口；不新增網路功能。
- 不宣稱與參考播放器的內部實作或精度一致。
- 不處理 `savePreset` 在查詢失敗後覆寫的既有行為（§2.5.6 ③）。

### 3.6 實作狀態

實作沿用既有播放狀態命令發布取樣率，讓推桿和預覽共用同一個值。本機、電台與無播放路徑分別實測為 48 kHz、44.1 kHz 和 `null`。預覽僅於畫面和回傳資料同率時呈現線條與峰值。舊資料經既有設定讀取入口遷移，持久化仍走原本的寫入時機。 [取樣率快照](../../src-tauri/src/player.rs#L1933-L1970)、[預覽曲線接線](../../src/player/Tools.tsx#L147-L172)、[遷移](../../src/player/eq.ts#L84-L95)

| 項目 | 狀態 | 說明 |
|---|---|---|
| 核准設計 | v0.4 | 三階段設計審查紀錄保留於 [Review.md](Review.md)。 |
| 實作 | 完成 | Claude Code 擴充雙端頻率表、DSP 補償、IPC 取樣率快照、資料遷移與 20 欄介面。複查後讓曲線只採用同率資料。 |
| 實作審查 | Spec、Code、Security 通過 | Codex 獨立執行，Code 發現 C-IMP1 已交由 Claude Code 修正並複查。 [實作審查紀錄](Review.md#實作審查) |
| 測試與建置 | 完成 | Rust 310 項通過、43 項標記忽略，前端 8 項通過。最終 Tauri 指令結束碼為 0，產出 EXE、MSI、NSIS，EXE 已核對含 `index-DmBGvErT.js`。 |
| Windows 介面驗收 | 完成 | 用本機 HTTP 測試電台、48 kHz WAV 與獨立 SQLite 驗證原 18 點、前級與綁定、停用與恢復、整體歸零與預設、24 kHz 軸、900／1200 像素 20 欄配置及跨取樣率曲線。 |
| 收尾 | 完成 | 同步產品說明、路線圖及等化器相關專案知識。 |
| 驗證限制 | 原生獨佔與安裝待驗 | 44.1／96 kHz 原生獨佔欄位以處理器改率模擬。裝置實測、聽感及安裝程式執行尚待確認。 |

### 3.7 設計階段審查重點

下列項目保留供追溯 v0.4 的審查範圍。 [設計審查](Review.md#設計審查)
1. `player_set_eq` 與 `eq_response_cmd` 改為嚴格要求 20 個值（§2.5.7）。
2. `eq_response_cmd` 回傳型別改為 `Result`（§2.5.5）。
3. 預覽軸上限 24 kHz，`None` 時以 48 kHz 顯示（§2.5.4、§2.5.5）。
4. 沿用既有 `migrated` 回寫而不新增或移除載入時的保存（§2.5.6）。
5. 「歸零」鈕作用於全部 20 段含停用段（§2.5.4）。
