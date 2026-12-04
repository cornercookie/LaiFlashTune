# [#9]P1-5-輸出模式獨佔ASIO Review.md

> 設計審查與實作審查紀錄。依 `AGENTS.md` 流程：設計階段 Spec → Code → Security 三階段（每階段阻擋問題修完才進下一階段）；實作階段同三階段。

---

## 設計審查（實作前）

### Spec 階段

#### 第 1 輪（審查對象：Design.md v1）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（Google DeepMind，唯讀核對工作區檔案，不修改 `Design.md` 與原始碼） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v1（SHA-256 `6DFD0AB8C49798A18C34B23C0C89A3A9455175A82BABB0C03927C9648DA9641D`） |
| 核對依據 | `planning/[#9]P1-5-輸出模式獨佔ASIO/planning.md`、`planning/P1-playback-quality/Design.md`、`PRODUCT.md`、`AGENTS.md`、`Agents/*.md`、現行工作區原始碼 |
| 結論 | **需修正**（4 項阻擋，2 項非阻擋；中性稱呼檢查通過） |

| 編號 | 嚴重度 | 位置 | 問題與核對證據 | 建議修正 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| S1 | 阻擋 | §5.3（第 118–119 行）、§8 AC4（第 250 行） | 位元完美條件表多處使用未決措辭，導致可觀測行為歧義：<br>1. 第 118 行「響度補償須停用或在 100% 時已確定為零且無殘留」同時包含兩種互斥規則，未明定音量 100% 且 `loudness_compensation=true` 時是否顯示「位元完美」（與 AC4「逐次啟動各處理……然後復原」衝突）。<br>2. 第 119 行「交叉淡化或曲間停頓已設定時採保守判定」未明定是設定 `> 0` 就整首禁直通，還是僅在停頓／混音期間撤下。<br>3. 第 119 行「預設有淡入時間，可在淡入結束且下一批已採用原生路徑後顯示」使用「可」字；且現況預設 `fade_play_ms=150`、`fade_pause_ms=150`、`fade_resume_ms=150`、`fade_seek_ms=30`（`models.rs:214–219`），未明定預設淡入／淡出期間是否切入處理路徑（以及暫停／停止／seek 時原生直通是否執行淡出或直接套用）。 | 以唯一、無「或／可／保守判定」的確定性布林條件表，逐項明定音量、靜音、`eq_enabled`、10 種音效、`volume_norm_mode`/`rg_mode`/RG 前級、`loudness_compensation`、`fade_*_ms`、`gap_ms`、`crossfade_ms`、`silence_removal` 的允許條件，以及淡入淡出與直通的精確轉換規則，並同步對齊 AC4。 | **已修（v2）** |
| S2 | 阻擋 | §5.1（第 92 行）、§5.2（第 102、105 行）、§6.1（第 205 行）、§6.2（第 214–215 行）、§8 AC1–AC2（第 247–248 行） | 獨佔模式生命週期與自動跨軌切換存在三項規格缺口：<br>1. 閒置／啟動恢復暫停時已存或剛選擇獨佔（第 102、205 行不立即占用端點），此時 `output.activeMode`、`output.activeDeviceId`、`output.state` 應為何值、UI 如何區分「已套用獨佔（待播時占用）」與「未套用」，未明定。<br>2. 暫停（Pause）、停止（Stop）、順序播畢（`Finished`）三種狀態各自是否釋放獨佔端點讓其他程式出聲，未明定（直接影響 AC1）。<br>3. AC2「48k／96k 檔案各自切換裝置格式」涵蓋自動播完切下一首（全部循環／隨機）情境，但 §5.2 僅一句「跨檔或來源格式變更前重新協商」，未規定自動交接時的排空與重協商時序、與 `gap_ms` 的前後順序，以及自動交接獨佔重開失敗時的回退行為。 | 補齊獨佔端點狀態機（閒置／啟動恢復／暫停／停止／播畢各狀態的占用與釋放規則，以及對應的 `output.state`／`activeMode` 契約）；補齊自動跨軌格式重協商流程、`gap_ms` 順序與失敗回退規則。 | **已修（v2）** |
| S3 | 阻擋 | §6.3（第 223、226、230 行） | 前端介面落點與操作行為有缺口：<br>1. 現況頁尾已有輸出裝置下拉與「重整裝置」（`Shell.tsx:1712–1715`，走 `playerOutputDevices`/`playerSetOutput`），`Tools.tsx:785–832` 目前僅有音樂資料夾。第 230 行未明確規定頁尾舊選單是否改接新命令（在目前模式內切換並持久化）或移除、模式切換器擺放位置，以及兩處元件的同步契約。<br>2. 第 223 行僅寫「保留既有共享的螢幕／HDMI 過濾規則」，未規定獨佔模式（`wasapi_exclusive`）是否同樣過濾螢幕／HDMI 音訊（外接 AVR／HDMI DAC 情境）。<br>3. 未交代在最小視窗 `900×600`（`Agents/business-logic.md:131`）下，頁尾狀態列同時呈現模式、格式、降級原因與「位元完美」徽章的版面策略。 | 明定 `Shell.tsx` 頁尾與 `Tools.tsx` 設定頁各自的控制項職責、共用的新命令契約；明定獨佔模式的裝置過濾規則；補齊 `900×600` 狀態列資訊呈現與降級原因顯示規則。 | **已修（v2）** |
| S4 | 阻擋 | §5.6（第 179、181 行）、§5.7（第 194 行）、§6.1（第 203 行） | `audio_output` 設定契約內部矛盾：第 179、181 行規定前端絕不收到原生裝置 ID，但第 194 行要求擴充 `models.rs:172–225`（`AppConfig`）與 `db.rs:940–990`（`load_config`），而現況 `commands.rs:696–699` `load_config_cmd` 直接把 `AppConfig` 序列化給前端，且 `commands.rs:713–716` `get_config_cmd` 可讀任意 `app_config` 鍵（第 203 行只封鎖了 `save_config_cmd`）。 | 明定 `audio_output` 的原始 `deviceRef` 絕不進入對外序列化之 `AppConfig`（改由獨立內部載入函式或 `#[serde(skip)]`），並於 `get_config_cmd` 與 `save_config_cmd` 同時封鎖保留鍵 `audio_output`，確保前端一律經 `player_output_options` 與 `player_status` 取得不透明 `deviceId` 與狀態。 | **已修（v2）** |
| S5 | 非阻擋 | §2（第 27 行）、§5.3（第 109、120 行） | 初版位元完美限定已驗證的無損整數格式且不含 MP3/AAC/OGG/電台/ASIO，建議於 §2／§5.3 明確對照此範圍，並規定未達位元完美時（例如在獨佔模式下因 EQ 開啟或格式降級）於狀態列 tooltip 或設定詳情說明原因，呼應 `PRODUCT.md` 誠實呈現原則。 | 補上初版格式範圍說明與未達位元完美原因呈現（可放於狀態列細節或 `output` 理由欄位）。 | **已修（v2）** |
| S6 | 非阻擋 | §5.3（第 109 行） | 現況 `Cargo.toml:43` 啟用的 Symphonia 無損整數格式除 WAV／FLAC 外尚包含 ALAC／AIFF。建議明確寫出初版以「已逐樣本驗證之無損整數解碼白名單（初版先驗證 WAV／FLAC 16/24-bit，後續通過測試再擴充 ALAC／AIFF 等）」管理，避免實作誤將未測格式一併開啟。 | 在 §5.3 補明白名單擴充準則。 | **已修（v2）** |

#### 第 2 輪（審查對象：Design.md v2）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀複查） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v2（SHA-256 `CAA1A101E2AE151E5E83CE92563B2CDFB374F45E8C1720D361FAAA3A579E5F82`） |
| 結論 | **通過**（S1–S6 全數核對關閉，無新阻擋問題，中性稱呼檢查通過；進入 Code 階段） |

---

### Code 階段

#### 第 1 輪（審查對象：Design.md v2）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對工作區原始碼與本地 Cargo 快取之實際鎖定套件原始碼：`rodio 0.19.0`、`cpal 0.15.3`、`symphonia 0.5.5`） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v2（SHA-256 `CAA1A101E2AE151E5E83CE92563B2CDFB374F45E8C1720D361FAAA3A579E5F82`） |
| 結論 | **需修正**（6 項阻擋，1 項非阻擋） |

| 編號 | 嚴重度 | 位置 | 問題與核對證據 | 建議修正 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| C1 | 阻擋 | §5.2（第 122 行）、§5.3（第 164–173 行）、§5.7 步驟 5（第 246 行） | 現行 `AudioEngine::audio_loop` 與淡化狀態機有四項程式碼缺口，會直接讓 §5.2 獨佔端點釋放與 §5.3 六種淡化契約失效：<br>1. `player.rs:1400–1464`：`done_target` 只在 `Ok(command)` 分支內消費，`Err(Timeout)` 不檢查，送出 `Pause`/`Stop` 後若無後續指令，淡出完成通知永遠不會被消費、獨佔端點永遠不會釋放。<br>2. `player.rs:1503–1515, 1557`：`Play` 只讀 `fade_play_ms`，`fade_resume_ms` 全檔無讀取點；`Toggle`（`:1524–1539`）完全繞過淡化與端點釋放。<br>3. `player.rs:1585–1597`：`Seek` 呼叫 `start_fade(FadeTarget::Seek, ...)` 後立刻同步 `restart_from()` 並以 `FadeTarget::None` 覆寫淡段，從未等待 `fade_seek_ms` 淡出完成，且暫停中 seek 也會寫入淡段。<br>4. `player.rs:1467–1491`、`Shell.tsx:622`：前端手動切歌呼叫 `player_load`（不呼叫 `player_next`/`player_prev`），但 `Load` 未觸發 `fade_switch_ms`／`fade_play_ms`。 | 補明 `audio_loop` 事件喚醒架構（改為可即時喚醒之多來源等待或每輪必消費 `done_target`／後端事件／排空通知／跨軌事件，消除 80 ms 盲區）；補明 `Pause`/`Stop`/`Play`(區分首次與 `Paused` 恢復走 `fade_resume_ms`)/`Toggle`/`Seek`(延後 `pending_seek_ms` 至淡出完成，暫停中不淡化)/`Load`(播放中切歌走 `fade_switch_ms` → 載入 → `fade_play_ms`) 的具體狀態機修補與對應修改清單。 | **已修（v3）** |
| C2 | 阻擋 | §5.1（第 88、97 行）、§5.2（第 124–129 行）、§5.5（第 215 行） | 執行緒拓樸、SPSC 生產者所有權與自動跨軌攔截點未定義，與現有 `PlaybackCore` / `TrackChain` 鎖模型衝突：<br>1. 現況 `playback_pipeline.rs:2614–2654` 由輸出回呼直接拉取 `PlaybackCore::next()` 並鎖十餘把 `Mutex`，設計引入「音訊生產工作者」與「獨佔裝置工作者」兩條新執行緒，卻未明定 `PlaybackCore` 由誰獨占或共享、鎖序，以及 `AudioEngine` 如何在完整幀邊界安全暫停生產者執行切換交易。<br>2. 現況 `playback_pipeline.rs:2017–2024`（`TrackChain::next()`）在 `gap_ms == 0` 時會直接 `coord.take_next()` 吞掉下一首並推進 `sync_identity()`，完全不會停下來通知 `AudioEngine` 做 48k→96k 格式重協商與關／開獨佔流。<br>3. 現況 `player.rs:1858–2020` 與 `models.rs:633–649` 的 `StreamMeta` 缺少 `codec`、`valid_bits`、`channel_mask`、`sample_type`，長檔背景開流交付（`deliver_stream_result`）也未與獨佔格式重協商對接。 | 補齊三執行緒（`AudioEngine` 命令、音訊生產工作者、輸出後端）的所有權、控制通道、幀邊界暫停協定與鎖序；明定自動跨軌在獨佔模式下如何透過 `TrackChain` 攔截（當待播格式與現行串流不符或須釋放端點時禁止鏈內自吞，改發 `TrackBoundary` 事件交 `AudioEngine` 排空→關流→重協商開流→安裝）；補齊 `PreparedTrack`／`StreamMeta` 的原生格式中繼欄位。 | **已修（v3）** |
| C3 | 阻擋 | §5.1（第 97 行）、§5.7 步驟 1（第 242 行） | `RodioSharedBackend` 以 `Sink::new_idle` + `cpal` `OutputCallbackInfo` 取得硬體呈現水位的設計與實際鎖定套件不符：<br>1. 實查 `cpal-0.15.3/src/host/wasapi/stream.rs:505–559`：`OutputCallbackInfo.timestamp` 僅由 QPC 時間加 `frames_available / sample_rate` 估算（原始碼 `TODO` 明註為估計），**不提供 `IAudioClock::GetPosition` 幀計數或 `GetCurrentPadding`**。<br>2. 實查 `rodio-0.19.0/src/sink.rs:81–159` 與 `rodio-0.19.0/src/stream.rs:204–250`：用自建 `cpal` 回呼驅動 `Sink::new_idle()` 回傳的 `SourcesQueueOutput<f32>` 時，已不使用 `OutputStream`/`OutputStreamHandle`，卻仍須自行處理 `cpal::SampleFormat` 分派，且承受 `Sink` 內部 `periodic_access(5ms)`（5 ms 控制延遲）與額外 `amplify` 層。 | 修正對 `cpal` `OutputCallbackInfo` 能力的描述，並釐清共享後端實作策略：階段 1 封裝既有 `OutputStream`/`Sink`（或直接以 `cpal` 共享輸出回呼消費 SPSC 佇列、由引擎統一控音量與暫停，避免疊加 `Sink` 的 5ms `periodic_access` 與雙重音量層），並明定共享呈現水位在 `cpal` 估計時間戳與直接 WASAPI 共享 `IAudioClock`／排空確認之間的具體採用條件。 | **已修（v3）** |
| C4 | 阻擋 | §5.3（第 133–135 行）、§5.7 步驟 3（第 244 行） | Symphonia 0.5.5 的 FLAC 與 WAV 原生整數輸出表示完全不同，設計未處理將導致所有 16/24-bit FLAC 直通失效或位移錯誤：<br>1. 實查 `symphonia-bundle-flac-0.5.5/src/decoder.rs:170–174`：不論 16 或 24 位元，FLAC 解碼器一律回傳 `AudioBufferRef::S32` 且把樣本**左移 `32 - bits_per_sample`** 放進高位。<br>2. 實查 `symphonia-codec-pcm-0.5.5/src/lib.rs:50–84`：16-bit WAV 回傳 `AudioBufferRef::S16`，24-bit WAV 回傳 `AudioBufferRef::S24`（`i24` 低 24 位右對齊）。<br>3. 實查 `audio_decode.rs:342, 393–401` 與 `player.rs:192`：`SymStream` 未保存 `codec`、`bits_per_sample`、`channels` bitmask（`symphonia-core-0.5.5/src/audio.rs:32–33` 前 18 位對應 `WAVEFORMATEXTENSIBLE`），且短檔 `PCM_MAX_BYTES`（400 MB）未說明是否改為單份原生儲存以防原生+`f32` 雙倍記憶體占用，以及 `seek_ms` 精準跳原生幀的規則。 | 在 §5.3 補上 Symphonia 0.5.5 原生解包與位元對齊規則表（FLAC 由 `S32` 依 `bits_per_sample` 還原／對齊；WAV 由 `S16`/`S24` 解包；驗證 `spec.channels` 非空且無 >18 位未定義聲道）；明定短檔記憶體單份原生緩衝預算策略與 `seek_ms` 原生幀精準跳過。 | **已修（v3）** |
| C5 | 阻擋 | §5.1、§5.5（第 224 行）、§5.7 步驟 5（第 246 行） | `play_url`（電台）在現況 `player.rs:1227–1358` 直接將 `DspSource<LiveSource>`（44.1 kHz 立體聲）`sink.append(dsp)`，完全繞過 `PlaybackCore` 與 `OutputProxy`；且 `player.rs:625–630, 650` 用 `sink.get_pos()` 與 `!sink.empty()` 回報電台時間與播放狀態。切至 WASAPI 獨佔或 ASIO 時根本沒有 `rodio::Sink`，且端點獨佔可能不支援 44.1 kHz 須重取樣，設計未交代電台如何接入 `OutputBackend` 管線。 | 補明電台統一併入音訊生產工作者（讀取 `DspSource<LiveSource>`，必要時經裝置重取樣）寫入同一 SPSC 佇列並由當前 `OutputBackend` 播放；電台播放時間與狀態改由引擎／後端呈現水位維護，脫鉤 `sink.get_pos()` 與 `sink.empty()`。 | **已修（v3）** |
| C6 | 阻擋 | §5.4（第 179–181 行）、§5.5（第 215 行）、§6.3（第 279 行） | `cpal 0.15.3` ASIO 後端受 `asio-sys` 單程序單驅動限制，現行設計有三個實作陷阱：<br>1. 實查 `cpal-0.15.3/src/host/asio/device.rs:173–206`：`Devices::next()` 會對每個驅動名呼叫 `load_driver(&name)` 並吞掉錯誤。因此一次 `.collect()` 會因前一個 `Device` 未 `drop` 而最多只列 1 個驅動；更嚴重的是，**ASIO 播放中呼叫 `player_output_options` 會導致所有驅動載入失敗、回傳空清單**。<br>2. 實查 `cpal-0.15.3/src/host/asio/device.rs:208–219`：`convert_data_type` 僅支援 `Int16`/`Float32`/`Int32`，不支援 packed 24-bit（`ASIOSTInt24LSB` 會回 `StreamTypeNotSupported`）。<br>3. 實查 `cpal-0.15.3/src/host/asio/stream.rs:23–32`：`Stream::pause()` 僅設 `AtomicBool`，且 ASIO 切驅動不可並開，必先釋放舊 `Stream` 與 `Device`。 | 在 §5.4／§5.5 補明 `cpal` ASIO 實作策略：閒置列舉逐一 `drop` 探測裝置（禁止一次 `.collect()`）；ASIO 播放中重整選項使用現行驅動加閒置快取驅動名單（不重載第二驅動）；ASIO 切換一律走先排空並完全釋放舊 `Stream`/`Device` 再載新驅動；明列 `cpal 0.15.3` 不支援 packed 24-bit ASIO 驅動的套件限制與處理方式。 | **已修（v3）** |
| C7 | 非阻擋 | §5.2（第 104 行）、§5.7 步驟 2（第 243 行） | `Cargo.lock:5664–5686` 已含多版 `windows`（0.44 / 0.54 / 0.62），而 `wasapi` crate 跨主版本 API 差異大（`is_supported_exclusive_with_quirks` 非各版皆有），設計僅引 `latest` 文件未鎖定選型原則。 | 在 §5.2／§5.7 步驟 2 註明優先選用與既有 `windows` 版本樹相容的 `wasapi` 固定版號，於閘門 2 記錄鎖定版號與實際可用的格式查詢 API（無 quirks 輔助時以 `WaveFormatExtensible` + `is_supported` 直接探測）。 | **已修（v3）** |

#### 第 2 輪（審查對象：Design.md v3）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀複查） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v3（SHA-256 `4A2D2D34C6D1E2A6163ECB608826CE6589E11AFCF10DA3F99B8AB8EB34E9211C`） |
| 結論 | **通過**（C1–C7 全數核對關閉，Mermaid 語法與中性稱呼檢查通過；進入 Security 階段） |

---

### Security 階段

#### 第 1 輪（審查對象：Design.md v3）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對 `Agents/permissions.md`、`src-tauri/tauri.conf.json`、`src-tauri/build.rs`、`src-tauri/capabilities/default.json`、`src-tauri/src/open_with.rs`、`src-tauri/src/db.rs`、`src-tauri/src/player.rs` 及鎖定套件 `symphonia-bundle-flac-0.5.5`、`cpal-0.15.3`） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v3（SHA-256 `4A2D2D34C6D1E2A6163ECB608826CE6589E11AFCF10DA3F99B8AB8EB34E9211C`） |
| 結論 | **需修正**（3 項阻擋，1 項非阻擋） |

| 編號 | 嚴重度 | 位置 | 問題與核對證據 | 建議修正 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| SEC1 | 阻擋 | §5.2（第 125 行）、§5.3（第 155–165 行）、§5.6（第 289 行） | 不可信音檔進入原生 PCM 解包、Seek 與 WASAPI COM 緩衝寫入缺乏邊界上限與防溢位規則：<br>1. 實查 `symphonia-bundle-flac-0.5.5/src/decoder.rs:102`：FLAC 允許個別 frame header 改寫 `bits_per_sample`；若惡意音檔（可經右鍵開啟或拖放直接進 `player_load`，繞過掃描器 SE7 檢查）在後續封包改變 `bps` 或宣告異常值（如 `0` 或 `>32`），以動態 `32 - bps` 位移會觸發下溢 panic 或越界。<br>2. 第 155 行僅限制聲道遮罩在最低 18 位，未對播放期原生路徑與 WASAPI 格式協商設定取樣率範圍（`8000–384000 Hz`）與聲道數上限（`1–8`，對齊 SE7），惡意檔可將異常參數送進 `WAVEFORMATEXTENSIBLE` 與緩衝計算。<br>3. 第 165 行長檔原生 `skip_frames` 缺最大解碼丟棄上限，異常 `time_base` 或巨大 `required_ts - actual_ts` 可讓解碼迴圈長時間阻塞（DoS）。<br>4. WASAPI `GetBuffer`/`ReleaseBuffer` 寫入邊界未明定強制核對 `frames <= buffer_frame_count` 及 `frames.checked_mul(block_align) == slice.len()`。 | 於 §5.2／§5.3／§5.6 明定：<br>(1) 播放期對不可信音檔強制檢查取樣率 `8000–384000 Hz`、聲道 `1–8`；FLAC 逐封包驗證 `bps` 固定命中白名單常數（`16` → 右移 16、`24` → 右移 8），不符即撤原生或終止解碼，不用未檢動態減法；<br>(2) `skip_frames` 採 `checked`/`saturating` 換算並設最大丟棄上限（例如上限對應 30 秒或既有封包預算），超限回錯不無限迴圈；<br>(3) WASAPI 緩衝寫入前強制檢查 `frames <= buffer_frame_count` 與 `checked_mul(block_align)` 對齊後才拷貝。 | **已修（v4）** |
| SEC2 | 阻擋 | §5.4（第 223、225 行）、§5.6（第 289 行）、§6.3（第 335 行） | ASIO 供應鏈自動下載防護不足，且啟動自動列舉會把第三方 ASIO DLL 載入主程序：<br>1. `cpal 0.15.3` 依賴之 `asio-sys` 在缺少 `CPAL_ASIO_DIR` 或標頭時會自動連網下載未校驗雜湊的 SDK 壓縮檔。第 225 行僅於建置程序文字提醒，未要求於 `src-tauri/build.rs` 設編譯期硬閘門。<br>2. 第 335 行要求「主視窗啟動時」呼叫 `player_output_options()`，而第 223 行 ASIO 閒置列舉會呼叫 `cpal` `Devices::next()` → `asio-sys::load_driver()`，透過 COM `InprocServer32` 將本機**每一個**已註冊第三方 ASIO 驅動 DLL 載入 SonicLedger 主程序位址空間！即使使用者在 ASIO 另版預設使用 `wasapi_shared`，啟動就會擴大原生程式碼攻擊面並暴露於非使用中壞驅動造成的啟動閃退風險。 | 於 §5.4／§5.6／§6.3 明定：<br>(1) 在 `src-tauri/build.rs` 加入 `#[cfg(feature = "asio")]` 編譯期閘門：檢查 `CPAL_ASIO_DIR` 為本機已存在目錄且包含必要標頭（如 `common/asio.h`），否則立即 `panic!` 終止建置，杜絕 `asio-sys` 隱式上網下載（並記錄 SDK 檔案雜湊核對步驟）；<br>(2) ASIO 驅動探測採**延遲觸發**：啟動時若已存偏好非 `asio`，`player_output_options()` 不主動呼叫 `load_driver` 載入第三方 ASIO DLL（可先以設定頁「開啟音訊輸出設定／手動重整驅動」或使用者切換至 ASIO 時才觸發探測，且僅在已存偏好為 `asio` 時於啟動驗證該單一目標驅動），減少主程序無謂載入第三方原生 DLL 的風險。 | **已修（v4）** |
| SEC3 | 阻擋 | §5.6（第 288、290 行）、§6.1（第 314 行）、§6.3（第 336–339 行） | IPC 輸入上限、SQLite 偏好反序列化上限與 `open-with.log` 日誌清理細節有缺口：<br>1. 實查 `player.rs:754, 791`：舊入口 `player_set_output(name)` 直接將前端傳入的 `name` 寫入錯誤字串與 `log_line`，且實查 `open_with.rs:527–542` 的 `sanitize_log` **只清洗 URL query/token，不清洗換行、控制字元、Windows 裝置介面路徑（`\\?\SWD#...`）或端點 GUID**。若新舊命令或驅動錯誤未明定輸入上限與日誌白名單欄位，仍有 log injection 與原生裝置 ID 洩漏至 `data/open-with.log` 的風險。<br>2. 第 314 行 `db::load_audio_output_pref` 讀取可能被外部修改的 `data/app.db` JSON 時，未定義整列 JSON 位元組上限與 `deviceRef` 長度／字元上限；`get_config_cmd`/`save_config_cmd` 亦應對 `key.trim()` 拒絕保留鍵 `audio_output`（防止空白變體混用）。 | 於 §5.6／§6.1／§6.3 明定：<br>(1) IPC 輸入硬上限：`player_set_output(name)` 限 ≤ 256 字元且拒絕控制字元／NUL；`player_configure_output` 限 `mode` 白名單與定長 ASCII `deviceId`（例如 ≤ 64 字元，僅 `[A-Za-z0-9_-]`）；<br>(2) `db::load_audio_output_pref` 限原始 JSON ≤ 4 KiB、`deviceRef` ≤ 512 字元且無 NUL／控制字元，超限或格式錯誤一律視為無效並回退預設；`get_config_cmd`/`save_config_cmd` 檢查 `key.trim() == "audio_output"` 即拒絕；<br>(3) 寫入 `data/open-with.log` 的輸出事件嚴格採**安全欄位白名單**（僅記事件名、不透明 `deviceId`、錯誤代碼、十六進位 `HRESULT`、Hz／聲道／位元數值），禁止寫入未過濾的裝置名、原生端點 ID、裝置介面路徑或原始驅動錯誤文字。 | **已修（v4）** |
| SEC4 | 非阻擋 | §5.6（第 287 行）、§6.3（第 343 行） | 實查 `src-tauri/tauri.conf.json:23` 現行已設有嚴格 CSP（`default-src 'self'; script-src 'self'; ...`），與舊文件 `Agents/permissions.md:37` 所述 `null` 不同；同時 `tauri.conf.json:27–36` 列有未掛載之 `dialog`/`fs`/`shell`/`notification` 區段。建議於 §5.6 明確聲明本任務不放寬既有 CSP、不掛載未使用的 plugin，且新增兩命令僅授權予 `main` 視窗並於 `build.rs`、`capabilities/default.json`（`permissions` 與 `commands`）三處同步。 | 於 §5.6 補上 CSP 與未使用 plugin 之不變量聲明。 | **已修（v4）** |

#### 第 2 輪（審查對象：Design.md v4）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 設計作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀複查，並以本地 `cpal-0.15.3/src/platform/mod.rs:661`、`src/host/asio/device.rs:21–30` 驗證 `cpal::platform::AsioDevice` 公開介面） |
| 審查對象 | `planning/[#9]P1-5-輸出模式獨佔ASIO/Design.md` v4（SHA-256 `57BFFF6861A7FBD2CB0F9A6A497231EE70041275F2212026834B8846959D5AFE`） |
| 結論 | **通過**（SEC1–SEC4 全數核對關閉，中性稱呼檢查通過） |

---

## 設計審查總結

| 階段 | 審查輪次 | 通過版本 | 摘要 |
| --- | --- | --- | --- |
| Design × Spec | 2 輪（v1 需修正 → v2 通過） | Design.md v2+ | S1–S4 阻擋項與 S5–S6 建議全數修正關閉 |
| Design × Code | 2 輪（v2 需修正 → v3 通過） | Design.md v3+ | C1–C6 阻擋項與 C7 建議全數修正關閉 |
| Design × Security | 2 輪（v3 需修正 → v4 通過） | Design.md v4 | SEC1–SEC3 阻擋項與 SEC4 建議全數修正關閉 |

**目前狀態**：`Design.md` v4 已通過 Spec → Code → Security 三階段獨立設計審查，可進入下一開發階段（小實驗驗證與由 OpenCode 依 `Design.md` 步驟實作）。

---

## 實作審查

### Spec 階段

#### 第 1 輪（審查對象：階段 A–C 實作與 Design.md v7）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 實作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`，分階段 A／B／C 實作） |
| 審查者與工具 | Antigravity（唯讀核對工作區原始碼、`Design.md` v4／v7、`planning.md`、`PRODUCT.md`、`AGENTS.md`、`Agents/*.md`；另獨立執行 `cargo test --release` 219 過／0 敗、`node --test "src/player/*.test.mjs"` 9 過／0 敗、`git grep -n -i -e 'a[i]mp'` 空結果） |
| 結論 | **需修正**（2 項阻擋，1 項非阻擋；中性稱呼與測試基準檢查通過） |

| 編號 | 嚴重度 | 位置 | 問題與核對證據 | 建議修正 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| IS1 | 阻擋 | `src-tauri/src/player.rs:1836–1843, 1858–1863, 1953–1966`；`Design.md` v7 §5.3（第 224 行）、§5.7（第 333、364、382 行）、§8 AC4（第 412 行） | 動態停用處理（EQ／音效／正規化／響度補償／音量還原 100%）後無法在曲中恢復位元完美，違反已通過設計審查的 §5.3（「停用處理後排空舊世代已提交的尾段，丟棄未提交的處理尾段，於同一來源幀邊界接回原生」）與 AC4（「逐次啟動每項會阻斷直通的處理……逐次復原後再測下一項」）。實作一旦退出原生即 `self.native.take()` 交給 `core.set_stream_source`，且後續因 `played_out_frames() != 0` 永遠不再進入原生路徑，導致必須重新載入或手動 seek 才能復原。 | 實作「處理路徑 → 原生路徑」的曲中恢復（停用處理且其餘條件全滿足時，排空已提交的處理尾段、於對應來源幀邊界接回原生解碼並亮起 `bitPerfect`），並新增自動化測試覆蓋音量／EQ／音效／正規化／響度補償各開→關復原；同步更新 `Design.md` 實作紀錄。 | **已修（v8）** |
| IS2 | 阻擋 | `src/player/outputStatus.mjs:14–27`、`src-tauri/src/output_backend/playback.rs:231–248`、`src-tauri/src/player.rs:2084–2096` | 共享模式在啟動閒置、暫停或停止時，頁尾狀態區誤顯示「無輸出」，違反 §6.3（第 467 行「切換及全數失敗分別顯示『切換中』及『無輸出』」）。實作在 `session` 為 `None` 且 `!unavailable && !exclusive` 時發布 `state: "idle"`、`activeMode: null`，而 `outputStatus.mjs:18` 將所有 `activeMode == null`（非 `switching`/`standby`）一律落入 `'無輸出'`。 | 區分 `state === 'unavailable'`（顯示「無輸出」）與 `state === 'idle'`（顯示 `modeLabel[output.requestedMode]` 如「共享」，省略格式），並更新 `src/player/outputStatus.test.mjs` 覆蓋 `idle`、`standby`、`unavailable`。 | **已修（v8）** |
| IS3 | 非阻擋 | `src/player/AudioOutput.tsx:68–80`、`src-tauri/src/output_control.rs:100–102`、`src-tauri/src/player.rs:1004–1014` | 兩處提示文字未完整對齊 §5.2：(1) §5.2（第 143 行）要求獨佔待播詳細提示顯示「已選用，播放時占用裝置」，且暫停／等待下一首列出實際播放狀態，`OutputDetails` 尚未呈現；(2) §5.2（第 127 行）要求格式降級顯示「裝置不支援來源格式，已改用 …」，`output_control.rs:101` 目前為靜態 `"裝置使用替代輸出格式"`，未含實際協商格式。 | 在 `OutputDetails` 補上 `standby` 說明與播放狀態；在 `player.rs:1004–1014` 組合 `format_fallback` 訊息時帶入 `active_format` 的取樣率、位元與整數／浮點資訊。 | **已修（v8）** |

#### 第 2 輪（審查對象：IS1–IS3 修正與 Design.md v8）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 實作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對 `player.rs`、`output_control.rs`、`outputStatus.mjs`、`outputStatus.test.mjs`、`AudioOutput.tsx`、`Design.md` v8；另獨立執行 `cargo test --release` 220 過／0 敗／23 略過、`node --test "src/player/*.test.mjs"` 9 過／0 敗、`git grep -n -i -e 'a[i]mp'` 空結果） |
| 結論 | **通過**（IS1–IS3 全數核對關閉；進入 Code 階段） |

---

### Code 階段

#### 第 1 輪（審查對象：階段 A–C 及 Spec 修正後之原始碼）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 實作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對 `player.rs`、`playback_pipeline.rs`、`output_backend.rs`、`output_backend/playback.rs`、`output_backend/wasapi_exclusive.rs`、`output_backend/asio.rs`、`output_backend/asio_probe.rs`、`native_pcm.rs`、`audio_decode.rs`、`output_control.rs`、`commands.rs`、`db.rs`、`AudioOutput.tsx`、`Tools.tsx`、`Shell.tsx`） |
| 結論 | **需修正**（3 項阻擋，0 項非阻擋） |

| 編號 | 嚴重度 | 位置 | 問題與核對證據 | 建議修正 | 狀態 |
| --- | --- | --- | --- | --- | --- |
| IC1 | 阻擋 | `src-tauri/src/player.rs:2496–2506, 462` | `PlayerCommand::SetCrossfade` 僅更新 `engine.crossfade_ms`、`engine.core.set_crossfade_ms(...)` 與 `p.gap_ms = 0`，未同步寫入 `eq_shared` 的 `p.crossfade_ms`。`processing_reason`（`:462`）檢查 `params.crossfade_ms > 0`，導致開啟交叉淡化後永遠不會觸發 `crossfade_enabled`、無法退出位元完美。 | 於 `SetCrossfade` 同步寫入 `p.crossfade_ms = ms`（並確保 `ms == 0` 時也寫回 `0`），新增單元測試驗證 `SetCrossfade` 開啟與關閉對 `crossfade_enabled` 的判定。 | **已修（v9）** |
| IC2 | 阻擋 | `src-tauri/src/output_backend/playback.rs:171–174, 256, 268–288`、`src-tauri/src/player.rs:1096–1118` | 切換輸出失敗並恢復原路線（`RetainedPrevious`）後，`PlaybackOutput.fallback` 仍留在 `true`（`ensure()` 在失敗時設 `self.fallback = true`，重開 `previous_route` 成功與 `restore_preference()` 皆未清除）。造成：(1) 仍在使用原健康路線時 `output.state` 誤報 `"fallback"`；(2) 若原路線為獨佔，下次暫停恢復或跨軌呼叫 `ensure()` 時因 `self.exclusive && !self.fallback` 為假而靜默降為共享。 | `ensure()` 恢復 `previous_route` 成功或 `finish_output_selection` 判定 `RetainedPrevious` 時清除 `self.fallback`（保留本次切換錯誤於 `issue` 供提示），並新增回歸測試驗證切換失敗保留原獨佔路線後 `state == "ready"` 且再次開流仍維持獨佔。 | **已修（v9）** |
| IC3 | 阻擋 | `src-tauri/src/player.rs:499–516, 2065–2103` | 電台播放中執行 `Pause`、`Stop` 或 `Load`（`fade_*_ms > 0`）時，`fade_out()` 啟動 `FadeSegment`，但電台取樣迴圈（`:2065–2103`）從未呼叫 `core.apply_fade_gain_to_sample(...)` 推進 `fade_gate`，僅在 `frame` 為 `None`（串流中斷）時才結算 `done_target`。只要直播持續送樣本，`done_target` 永不觸發，導致電台無法暫停、停止或切回本機歌曲。 | 電台輸出迴圈對樣本套用 `core.apply_fade_gain_to_sample(...)`（依電台取樣率或輸出率推進淡化包絡），讓電台平滑淡入／淡出並在淡出終點觸發 `Pause`／`Stop`／`SwitchLoad`；新增持續產樣本的假電台測試覆蓋三項操作。 | **已修（v9）** |

#### 第 2 輪（審查對象：IC1–IC3 修正與 Design.md v9）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 實作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對 `player.rs`、`output_backend/playback.rs`、`Design.md` v9；另獨立執行 `cargo test --release` 224 過／0 敗／23 略過、`node --test "src/player/*.test.mjs"` 9 過／0 敗、`git grep -n -i -e 'a[i]mp'` 空結果） |
| 結論 | **通過**（IC1–IC3 全數核對關閉；進入 Security 階段） |

---

### Security 階段

#### 第 1 輪（審查對象：實作原始碼、`Cargo.toml`、`build.rs`、`vendor/`、`capabilities/default.json`、`tauri.conf.json`）

| 項目 | 紀錄 |
| --- | --- |
| 日期 | 2026-12-04 |
| 實作者與工具 | Codex CLI 0.172.0（`gpt-6.2-sol`，`--sandbox workspace-write`） |
| 審查者與工具 | Antigravity（唯讀核對 `vendor/symphonia-bundle-flac/src/decoder.rs`、`audio_decode.rs`、`native_pcm.rs`、`output_backend/wasapi_exclusive.rs`、`build.rs`、`vendor/asio-sys/build.rs`、`Cargo.toml`、`output_backend/asio.rs`、`output_backend/asio_probe.rs`、`commands.rs`、`db.rs`、`output_control.rs`、`player.rs`、`capabilities/default.json`、`tauri.conf.json`；並核對獨立測試 224 過／0 敗、exe 內嵌 `index-D1vZ0BQw.js`、無背景殘留程序） |
| 核對項目 | **SEC1**：`vendor/symphonia-bundle-flac/src/decoder.rs:100–189` 逐封包驗證位深／取樣率／聲道／區塊長度並以固定常數位移；`audio_decode.rs:329–360, 421–428, 536–575` 強制 8000–384000 Hz、1–8 聲道、256 KiB 封包、30 秒定位幀預算與 4,096 封包預算；`wasapi_exclusive.rs:372–409` 強制 `validate_buffer`、`checked_mul` 與空指標靜音成對 `ReleaseBuffer`。<br>**SEC2**：`build.rs:49–50, 70–82` 與 `vendor/asio-sys/build.rs:15–38` 雙層硬閘門且無下載備援；`Cargo.toml:63–65` 精確固定版本並以 `[patch.crates-io]` 指向本機修補；`player.rs:1032–1068` 與 `asio.rs` 延遲探測、單一目標載入、逐一釋放。<br>**SEC3**：`commands.rs:787–837` 驗證 `player_set_output`（≤256 字元、無控制字元）與 `player_configure_output`（模式白名單、1–64 ASCII `[A-Za-z0-9_-]`）；`db.rs:1010–1033` 強制 SQL 4096 位元組與 `typeof='text'`、`deny_unknown_fields`、`valid()`（≤512 字元、ASIO 非空）及 `key.trim()=="audio_output"` 拒絕；`output_control.rs:428–478` 嚴格白名單寫入日誌，無原生端點 ID、路徑或原始輸入回吐。<br>**SEC4**：`git diff src-tauri/tauri.conf.json` 為空（既有嚴格 CSP 與未註冊四插件不變）；`build.rs`、`capabilities/default.json`（`permissions` 與 `commands`）、`main.rs` 三處同步，僅授權 `main` 視窗，並通過 `sec4_output_commands_are_granted_only_in_main_by_tauri_authority` 測試。 |
| 結論 | **通過**（0 項阻擋，0 項非阻擋；中性稱呼檢查通過） |

---

## 實作審查總結

| 階段 | 審查輪次 | 結論 | 摘要 |
| --- | --- | --- | --- |
| 實作 × Spec | 2 輪（R1 需修正 → R2 通過） | **通過** | IS1（曲中停用處理恢復位元完美）、IS2（共享 `idle` 誤顯「無輸出」）、IS3（待播與格式降級提示文字）全數修正並驗證關閉 |
| 實作 × Code | 2 輪（R1 需修正 → R2 通過） | **通過** | IC1（`SetCrossfade` 同步 `EqParams.crossfade_ms`）、IC2（`RetainedPrevious` 清除 `fallback`）、IC3（電台淡出推進 `fade_gate`）全數修正並驗證關閉 |
| 實作 × Security | 1 輪 | **通過** | SEC1–SEC4 全數程式碼與自動化測試核對通過；CSP、權限邊界、輸入與緩衝界線、日誌白名單與雙層 ASIO SDK 閘門皆到位 |

**待實機／另版驗收（依 `PRODUCT.md` 誠實標記，非阻擋一般版交付）**：雙程式同端點聽感、作業系統禁用獨佔、裝置熱拔除與驅動卡住復原、實際電台網路串流，以及 ASIO 另版之合法 SDK SHA-256 核對、建置、實體驅動與呈現水位驗收（一般版與未通過閘門前不開放 ASIO 選項）。
