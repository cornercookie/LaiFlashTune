# [#11] P1-7 交叉淡化補齊：Design

> 依根目錄 `AGENTS.md` 記錄設計契約、最終實作與驗收方式。審查與實測結果見 [Review.md](./Review.md)。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#11] P1-7；`planning/[#11]P1-7-交叉淡化補齊/planning.md`（下稱 Planning）；`planning/P1-playback-quality/Design.md:156–170` |
| 依賴 | P0-2、P0-3（`planning/P0-daily-blockers/design.md`） |
| 版本／日期 | v11（最終實作與驗收更新）／2026-12-07（台灣） |
| 角色 | 設計與實作依委派流程執行，Codex 負責獨立審查、驗收與交付。 |
| 基準 | `main@9af2bed`，產品 0.2.5（`src-tauri/Cargo.toml:3`） |
| 狀態 | 實作、三階段獨立審查、自動驗收、Release 建置與 WASAPI 共享實機播放驗收已完成。 |

| 版本 | 內容 |
| --- | --- |
| v1 | 初稿。在固定 48 kHz 層混音、全程使用 sinc、多聲道只取前兩聲道、淡化結束只換 `RateStage`，並向使用者詢問是否改用 sinc、是否只取前兩聲道。 |
| v2 | 依 Codex 送審前退修（S1–S4）改寫：(S1) 改回 Planning 原需求，在 TrackChain 原生層、以 A 的取樣率為時基混音，B 用線性插值，聲道依明列的雙聲道規則轉換並實際降混，淡化結束才切回 B 的原生格式並重新開始 DSP 狀態；刪除 sinc 與前兩聲道的替代規格。(S2) 四種 3 秒驗收改用獨立的解析基準；更正 v1 AC1-7 的錯誤（0.3 秒不小於 0.2 秒）；回歸測試降為風險自查。(S3) 不新增 200 ms 門檻、模式旗標與命令範圍檢查；更正 manifest 敘述。(S4) 獨佔模式只限縮成一題產品選擇；說明原生直通的行為；未知長度的軌使用有界尾端。 |
| v3 | 送審前小幅修訂（P1–P4）：(P1) n0 改依半開時間區間 `[0, L/ra)` 取 `ceil(L·rb/ra)`，44.1k→48k 的 n0 由 143999 改為 144000；四種測試寫明實例參數；單聲道只斷言 A 的貢獻左右相等；零值檢查改在 48 kHz、送入裝置轉換前的 PCM。(P2) 新增 TrackResampler 的完整幀入口，在入口先把聲道映射成內部雙聲道，A 的取樣率與輸入相位連續；同為多聲道但取樣率不同時也走雙聲道規則。(P3) 刪除「依聲道數推定揚聲器順序」，改用聲道數可證明的確定性降混。(P4) 裝置轉換入口改為 FrameConverter；不再對 A 的重取樣器呼叫 `retarget_metadata(B)`，改用邏輯身分中繼；CUE 終點、前瞻邊界與記憶體算式更正（≈140.625 MiB）。 |
| v4 | 送審前更正兩處不一致：(1) `b_read == n0` 和「右鄰點 B[n0] 可能已被讀出」互相矛盾（例如 ra = 4、rb = 3、L = 4 時已讀 4 幀、n0 = 3）。改為分開兩個量：實體讀游標 `b_pulled` 與重疊已越過的幀數 `b_passed`；接手條件改成讀游標條件，並套用到來源位置、接手步驟與測試；B 在 n0 之前就到 EOF 時，不要求湊齊不存在的幀。(2) 「同時最多一個環」和「A 的環送入回收通道後才配置 B 的環」矛盾，改為單一環預算持有權。WASAPI 跨格式的待決選項不變。 |
| v5 | 使用者於 2026-12-07 確認 WASAPI 獨佔跨取樣率換曲選 A（原話見 §9），取代 v2–v4 的待決狀態；同題的 B（淡化後重開裝置）與 C（要改格式時略過淡化）未採用。同步圖、§1、§3、§5.5、§5.7、§5.8、§6、§7.3、§8、§9。核對程式後一併更正 v4 §5.8：原生來源改為「仍可探測格式，但不 detach」，並補上淡化途中才開啟設定、來源已 detach 的情況。 |
| v6 | 處理 Spec 首審的 S-01、S-02：(S-01) §7.1 直接斷言 `now_seq()`，並以同一個 k 核對 token 與 `play_seq`；§5.5 補上 B.seq 的配號與同步，因為待播請求的 `seq` 恆為 0（`playback_pipeline.rs:3168`）。(S-02) 測試訊號改為恆正波形，零值檢查涵蓋整個有訊號區段；§5.5 補上接手時的重取樣延遲對齊，不再把新重取樣器的起始延遲當成可接受的界線。 |
| v7 | 處理 Code 首審的 C-01 至 C-04，產品契約與驗收不變：(C-01) TrackChain 拆出不含淡化狀態的 `TrackQueue`，消除遞迴型別，B 只有一個讀取者。(C-02) 以「前後文補齊、在 T 硬切」的單一路徑 H1–H5 取代 v6 的雙重取樣器相加。(C-03) 來源、節目幀與裝置轉換改用具型態結果，失敗不當成 EOF，暫缺時凍結相位。(C-04) 尾端環由回收執行緒配置與析構，以單一 `RingSlot` 管理；待播改為先檢查、後提交。更正 v6 把回收執行緒誤寫成命令端。 |
| v8 | 處理 Code 複查殘留的 C-02 與 C-03：起播延遲改在排程或取樣索引側處理，不以任何軌的有效首尾幀相抵銷；接手段送滿 `E_s` 而非 `E_s − d`，B 曲終由內部濾波上下文或延遲補償供給，不送人工節目零，EOF 不發明內容。`FrameConverter` 新增有界「已讀未提交」緩衝，明定提交與相位、`Drained` 收尾、seek/stop/換路線按世代重設，且淡化切點不清緩衝亦不改相位。圖文、驗收與風險同步對齊。 |
| v9 | 僅文字更正：§5.5 第 222–225 行釐清 `D_A` 只進入內部 resampler 輸出索引或脈衝校準、不列入有效檢查點索引，補償段落一旦開始必須完成既定有效幀計數；§7.1 檢查點公式移除 `+ D_A`，零值檢查起始窗口以有效檢查點索引 0 為起點；§5.10 與 §7.2 更正 `Pending` 時凍結已提交狀態、待提交幀留在 FIFO，僅真實換路線清空 FIFO、淡化切點不碰 FIFO。 |
| v10 | Security 首審 SEC-01：在新淡化讀取邊界與實際混音／H1–H2 前後文進入重取樣器前，驗證所有輸入 f32 有限；加權、插值與降混以 f64 中間值計算，窄化回 f32 前檢查成品有限且可表示；不對正常合法有限樣本套新幅度門檻。§5.4 平均值範圍只在每個輸入已落在 ±1 時成立。非法 A/B 幀走現有逐來源 Failed 與世代過濾，新 B 在第一個完整有效混音幀前不發布身分，首幀被拒絕時 A 照原路徑繼續且拒絕錯誤不進入 A 的重取樣與 DSP；B 開始後遇非法幀循既有 B 失敗收尾，不合成假零、不回退已發布身份；被拒絕只記原因代碼，不寫 PCM、路徑或額外個資，驗證限於工程自查的來源錯誤分支，不增使用者驗收。 |
| v11 | 對齊最後實作。補上中途關閉後的有效段收尾、A 分軌 seek 與 B 前瞻的 CUE 上限、連續換曲共用的前綴讀取、H1 固定陣列、先原生插值再降混，以及實際驗收結果。 |

## 1. 目標、範圍、非本期

- 目標：自然換曲時，前後兩軌在淡化時間內各自乘上增益曲線後相加；記憶體軌與串流軌都適用；取樣率或聲道不同時不混錯；輸出長度正確、交界不填零；淡化後是下一首的頻率。
- 範圍：`playback_pipeline.rs`（TrackChain 混音、尾端、接手）、`eq.rs`／`dsp.rs`（新增 DSP 歷史重置入口）、`player.rs`（獨佔模式淡化換曲時沿用裝置格式、原生直通不繞過 TrackChain）、`src/player/Tools.tsx:441` 的說明文字、單元測試。
- 非本期：手動切歌（沿用 P1-3 的 `fade_switch_ms`）；電台；同檔相鄰 CUE（沿用 P1-4 的無縫延續，`Agents/business-logic.md:118`）；全播放器的多聲道處理（本案的降混只用在重疊路徑）；ASIO 實機測試；共享與 ASIO 的裝置格式行為（§9 的決策只適用 WASAPI 獨佔）；新增 UI、命令、資料欄位。

## 2. 原需求（逐條保留）

| 編號 | Planning 原文 | 對應 |
| --- | --- | --- |
| R1 | 交叉淡化改在 TrackChain 裡做：下一首開始時，前後兩軌在淡化時間內各自乘上增益曲線後相加（:15） | §5.1 |
| R2 | 記憶體軌與串流軌都適用（:16） | §5.2 |
| R3 | 取樣率或聲道不同時，下一首先轉成目前這一軌的格式（線性插值重取樣，單聲道複製成兩聲道、多聲道降混成兩聲道），淡化結束後再切回原生格式並重新開始 DSP 狀態（:17） | §5.3–5.5 |
| R4 | 切換點選在淡化結束的那一刻（:18） | §5.5 |
| R5 | now_seq 在下一首第一個樣本進入混音時更新（:19） | §5.5 |
| R6 | 跟曲間停頓互斥；任一首是電台時不淡化（:20） | §5.7 |
| AC | 四種 3 秒單元測試（:23）、兩項實聽（:24）、Cargo release（:25）、Tauri build（:26） | §7 |

## 3. 現況（`9af2bed`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 歷史混音函式 | 找不到 `maybe_crossfade`、`mix_crossfade`。`crossfade_ms` 只被儲存（`playback_pipeline.rs:177,877–885`；`player.rs:1668–1676`），並用於位元完美判定（`player.rs:1585`） | 現在沒有任何交叉淡化，本案從頭補上 |
| 管線分層 | TrackChain 保留各軌的原生格式，TrackResampler 轉成 48 kHz 雙聲道，DSP 固定 48 kHz（`playback_pipeline.rs:4–10,30–32`）。實際產品的裝置轉換入口是生產工作者的 `FrameConverter`（`player.rs:3357–3387`；`output_backend/playback.rs:17–55`）；`DeviceConverter`（`playback_pipeline.rs:2543–2641`）屬於 `OutputProxy` 等其他路徑 | 混音放在 TrackChain 原生層；48 kHz 與 FrameConverter 的既有契約不變 |
| 記憶體軌 | 原生樣本在 `TrackChainItem.samples`，逐樣本給出（`:1937–1972,2091–2124`） | 尾端位置確定 |
| 串流軌 | 來源是 `stream_source` 的 `PreparedStream`（`:86–94,1454–1481`），佇列只有 4096 幀（`prefetch_stream.rs:9`），可能回 `Pending`，持續 10 秒轉為 `Stall`（`:10,190–214`）；長度可能為 0（`playback_pipeline.rs:3579,3694`） | 需要有界尾端；`Pending` 不能當成 EOF |
| 待播準備與回收 | 預建 `PreparedHandoff`（`:3071–3077,3484–3528`）；以 `try_lock` 安裝（`:1217–1245`）；換裝後舊物件送入 `bounded(3)` 回收通道（`:228,1154–1193`），由回收執行緒每 100 ms 內析構一次（`:1195–1206`；`player.rs:1759–1766`）。命令處理與 `pump_output()` 都在同一條 `audio-producer` 執行緒（`player.rs:3739–3744,4179`） | 沿用 |
| 身分發布 | `sync_identity` → `publish_track_handoff`，同時換 TrackResampler 與 `RateStage`（`:1515–1619`）；以 `begin/finish_handoff_publication` 保護快照（`:1621–1663`） | 拆成「發布」與「接手」兩步 |
| TrackResampler 輸入 | `process()` 逐樣本收交錯資料，依 `current_track.channels` 判斷幀邊界（`:2427–2437`），湊滿一個區塊後以 `c < ch ? c : 0` 映射成內部雙聲道（`:2446–2453`）；rubato 固定雙聲道（`:2318–2324`）。`cue_end_ms`、`effective_end_frame`、來源游標都綁在 `current_track` 上（`:2234–2249`） | 聲道數改變時不能直接把交錯樣本送進去（§5.4）；A 的邊界欄位在排空前不能被改掉（§5.5） |
| 佈局中繼 | `PreparedTrack`／`TrackChainItem`／`TrackResamplerTrack` 只有聲道數（`:2759–2782,1937–1972,2193–2212`）；FFmpeg 預載只讀 `codec_name`、`sample_rate`、`channels`（`:3682–3688`）；Symphonia 的聲道遮罩沒有往下傳 | 沒有已驗證的揚聲器佈局可用（§5.4） |
| 快照讀取者 | 進度、長度／歌曲、seek 透過 `current_track_meta()` 讀 A 的重取樣器中繼（`player.rs:1832–1838,1868,2306–2307`） | 重疊期間要改讀 B 的邏輯中繼（§5.5） |
| 設定值 | 引擎夾在 0..=12000 ms（`player.rs:1669`）；畫面滑桿 0–8000、步進 200（`Tools.tsx:436`）；P0 設計曾記載歷史條件 ≥ 200 ms（`P0 design:364`），但現行程式沒有這條 | 沿用引擎夾值，不新增門檻 |
| 模式與待播 | 前端依模式決定待播（`Agents/business-logic.md:32,35`）；`SetMode` 切到非全部循環／隨機時清除待播（`player.rs:3931–3934`） | 沒有待播就不淡化，不新增後端模式旗標 |
| 互斥 | 停頓與交叉淡化雙向歸零（`commands.rs:944–949,1045–1047`；`player.rs:3889–3896`；`main.rs:96–102`） | 沿用 |
| 權限 | `player_set_crossfade` 已列入 `build.rs:14,52` 與 `capabilities/default.json:35,73`，由 main capability 授權。**v1 §3.6 寫成「未列入 manifest」是錯的** | 不改 |
| 獨佔／原生直通 | 獨佔模式在曲終關閉端點並依下一首重新協商格式（`player.rs:3128–3184`）。軌開頭若合格就開原生串流並 detach：把 TrackChain 換成空鏈、回收核心來源（`:3185–3221`）。即使位元完美標記被 `crossfade_enabled` 擋下，只要符合 `native_compatible`（`:3209–3214`）仍可能 detach | detach 後會繞過核心與 TrackChain，見 §5.8 |
| 裝置格式與路由世代 | 每次 `pump_output()` 由 `decoded_layout()` 算 `requested_rate` 並呼叫 `ensure(format)`（`player.rs:3181–3195`），但 session 已開啟時 `ensure()` 直接返回（`output_backend/playback.rs:283–286`）。`generation` 只在 `open()` 遞增（`:345–346`）。`FrameConverter` 只在一般曲終交接與 `reset_output_source()` 時重建（`player.rs:3173,2405`） | 來源取樣率改變本身不會重開端點；會換格式的是 session 關閉後的下一次 `ensure()`，見 §5.8 |

## 4. 圖

```mermaid
flowchart LR
  A["A 來源<br/>記憶體樣本／PreparedStream"] --> TA["TrackChain 尾端環<br/>A 原生幀，≤ L_A"]
  B["B 唯一讀取者 BReader<br/>（由 PreparedHandoff 解構）"] --> LI["線性插值器<br/>B → A 取樣率"]
  TA --> CA["A 貢獻：A 既有映射<br/>（c<ch?c:0）"]
  LI --> CB["B 貢獻：Planning 雙聲道規則<br/>單聲道複製／多聲道降混"]
  CA --> MX["TrackChain 混音（完整雙聲道幀）<br/>gA·A + gB·cB·B<br/>第 0 幀時發布 B 邏輯身分"]
  CB --> MX
  MX --> IN["TrackResampler 完整幀入口<br/>push_internal_frame<br/>（A 取樣率、同一 rubato 狀態）"]
  IN --> DSP["DSP 48 kHz"] --> CHK{{"零值檢查點<br/>next_output_frame()"}} --> FC["FrameConverter（不重置）<br/>48 kHz → 已協商的裝置格式"] --> EP["同一 SPSC／端點<br/>獨佔淡化換曲不重開"]
  MX -. "混完 L 幀後 H1–H4：補前後文 → A 輸出到 T → 排空 RateStage → 重啟 DSP" .-> HO["H5：B 原生接手<br/>同一 BReader，從第 n0 幀開始"]
  HO --> IN
```

## 5. 設計契約

### 5.1 TrackChain 的職責（R1）

TrackChain 新增 `crossfade: Option<CrossfadeLane>`，負責四件事：A 的尾端環、B 的來源與插值游標、聲道對齊、混音。`PlaybackCore::next_playing()` 改成以**完整原生幀**向 TrackChain（或串流來源）取資料，交給 TrackResampler 的完整幀入口（§5.4）。淡化期間，TrackChain 交出的是已經映射好的內部雙聲道幀。

```rust
pub(crate) struct TrackChain {
    queue: TrackQueue,                // 現有的 tracks、current_index、finished、coordinator、_source_slot
    crossfade: Option<CrossfadeLane>, // 放在 A 的 TrackChain；TrackQueue 不含此欄，所以沒有遞迴
}

struct BReader {                 // B 的唯一讀取者
    queue: TrackQueue,           // 記憶體軌由此讀；串流軌保留中繼與來源配額
    stream: Option<PreparedStream>,
    window: VecDeque<Frame>,     // 固定容量，由準備工作者預先配置（§5.5）
}

pub(crate) struct CrossfadeLane {
    b: BReader,
    b_resampler: TrackResampler, // 預建，H5 才安裝
    b_rate_stage: RateStage,     // 預建，H4 才安裝
    source_generation: u64,      // k = 0 時配給 B，失敗回報用
    phase: LanePhase,            // Mixing → H1 … H5
    rate_a: u32, rate_b: u32,    // 混音時基 = rate_a
    convert: bool,               // rate_a != rate_b || ch_a != ch_b（Planning:17 的轉換分支）
    total: u64,                  // L_A，A 的原生幀數
    k: u64,                      // 已混幀數
    b_prev: Frame, b_next: Frame,// 插值的兩個鄰點（B 原生幀）
    b_next_idx: u64,             // b_next 在 B 中的幀索引
    b_pulled: u64,               // 實體讀游標：已從 B 來源拉取的原生幀數（可能含右鄰點 B[n0]）
    b_passed: u64,               // 重疊已越過的 B 幀數 = min(ceil(k·rb/ra), n0, B_eof)，供來源位置使用
    b_cached: Option<Frame>,     // 已拉取但不屬於重疊的 B[n0]，接手時第一個交付
    b_eof: Option<u64>,          // B 在 n0 前回 End 時的實際總幀數
    b_meta: TrackResamplerTrack, // B 的邏輯中繼（§5.5），不寫進 A 的重取樣器
    gain_ratio: f32,             // cB，§5.6
}
```

**所有權交接**：

- 取得：提交時（§5.2）把 `PreparedHandoff { source, identity, chain, resampler, rate_stage }` 就地解構。`chain.queue` 與 `source` 移入 `BReader`，`resampler`、`rate_stage` 移入 lane，`identity` 用於發布。全部是移動，生產路徑不新配置。`chain.crossfade` 在預建時必為 `None`。
- 單一讀取者：lane 存在時，`next_playing()` 只呼叫 TrackChain 的淡化入口。B 的串流不放進 `core.stream_source`，B 的記憶體軌也不放進 A 的 `queue`，所以 `next_stream()` 與 `TrackChain::next()` 都讀不到 B。A 的 `stream_source` 已到 `End`，留在原處不再輪詢。
- 交回：H5 一次完成。記憶體軌以 `mem::swap` 交換 `chain.queue` 與 `b.queue`，`native_frame_pos` 就是已讀位置；串流軌把同一個 `PreparedStream` 放回 `core.stream_source`，沿用 `source_generation`。`window` 中索引 ≥ n0 的整幀先移入重取樣器的待讀前綴，讀完才繼續讀來源。
- 配額與回收：B 的 `PcmCaptureSlot` 一直跟著 `queue` 或 `PreparedStream`。A 的 `queue`、串流、重取樣器與 `RateStage` 在 H5 組成一個 `RetiredHandoff::Active` 送回收。

### 5.2 有界尾端與觸發（R2，含長度不明的軌）

- `L_A = round(crossfade_ms × rate_a / 1000)`（A 的原生幀數）；`crossfade_ms` 沿用引擎的夾值。3 秒時 `L_A = 3·rate_a`，正好是 3 秒。
- 記憶體軌 A：尾端位置確定，`R = 剩餘原生幀數`，不需要預讀。
- 終點：A 的有效終點取 `min(來源結束, effective_end_frame, CUE 終點幀)`，CUE 終點幀為 `native_frame_at_ms(cue_end_ms, ra) − 起點幀`（`:1990–1993`）。所有非相鄰 CUE 範圍的終點都是邊界。前瞻讀取到終點就停止，不讀界外資料。同檔相鄰分軌不建立 `CrossfadeLane`：環先排空，再由既有 `try_continue_adjacent()`（`:582–656`）延續，不重開來源。
- 串流軌 A（含長度不明）：在 `crossfade_ms > 0` 且 `gap_ms == 0` 時啟用固定容量 `L_A × ch_a` 的尾端環，建立一次，`Vec` 不擴充。每輸出一個原生幀，最多再從來源多讀一幀進環（4096 幀佇列之上的第二層緩衝）。多讀時遇到 `Pending` 就停止，本次照常輸出，不阻塞。只有 §5.10 的 `FrameRead::End` 是邊界；`Failed`（含 `Stall`）走既有失敗處理，不淡化。到達邊界時，`R = 環內幀數`。
- 重疊長度 `L = min(L_A, R, B 的已知原生長度換算到 rate_a)`；`L == 0` 時不淡化。不設任何新的最小值。
- 邊界後先輸出 `R − L` 幀未混音的 A；剩 L 幀時取得 B，分三步，全程持有 `playback_state`，再依既有順序 `try_lock` 提交鎖、待播槽、staged 鎖（`:1217–1232`）：
  1. **claim（只看不取）**：狀態為 `Playing` 且 `state_gen == entry_gen`；協調器世代相符；B 的 token 與 `next_identity` 相符且不是同檔相鄰分軌；沒有暫停／停止淡出；回收通道與 §5.9 的溢位格都有空位；B 的 `window` 已備妥。再窺看 B[0]：`PreparedStream` 把事件讀進自己的 `current_frame` 但不推進游標，留在槽內也不會遺失。
  2. **recheck**：用 A 的下一幀（未取出）與 B[0] 算出完整的 k = 0 混音幀。
  3. **commit**：串流以 `try_install()` 做 READY → INSTALLED 的最後一次可失敗動作；成功後才 `take` 槽與 staged、取出 A 的那一幀、送出混音幀並發布身分。之後沒有會失敗的步驟。
- commit 之前任何一步不成立，待播槽與 A 的游標都不變：鎖暫時被占用時回 `Pending`，下次從同一幀重試（持鎖者只做短暫搬移）；其他條件不成立則這次不淡化，A 照常播完，槽內的 B 由既有 `WaitingForNext` 交接使用（`:1425–1447`）。B 已失敗時由既有 `discard_failed_buffered()` 結案。
- seek、停止、清除待播或換路徑會遞增 `state_gen` 或協調器世代（`:353–356,3203–3206`），舊世代在 claim 就被擋下，不能發布。

記憶體上限：尾端環的位元組數為 `round(crossfade_ms × rate / 1000) × ch × sizeof(f32)`。3 秒、44.1 kHz 雙聲道為 132300 × 2 × 4 = 1058400 位元組。理論最壞為 12000 ms、384 kHz、8 聲道：4608000 × 8 × 4 = 147456000 位元組（約 140.625 MiB，147.456 MB）。取樣率與聲道上限見 `scanner.rs` 的 `SAMPLE_RATE_MAX`／`CHANNELS_MAX` 與 `prefetch_stream.rs:7`。

為何不會疊加失控：

- 容量在配置前就以已驗證的 `rate`、`ch` 與夾過的 `crossfade_ms`，經 `checked_mul` 算出；任何一步溢位或超出範圍就不啟用前瞻（等同不淡化），不做規模未知的配置。
- 環只在 A 是串流時配置一次，容量固定，`Vec` 不擴充。
- 單一環預算持有權：`PlaybackCore` 只有一個 `RingSlot`，它就是唯一的預算，也是環唯一的歸還處；環不進 `bounded(3)` 回收通道。鎖內只移動所有權，配置與析構都在鎖外，由既有回收執行緒執行：

| 狀態 | 意義 | 下一步 |
| --- | --- | --- |
| `Idle` | 沒有環 | 生產端在串流 A 播放且需要前瞻時寫入 `Requested { 容量, state_gen }` |
| `Requested` | 等回收執行緒處理 | 改為 `Allocating` 後離開鎖，以 `Vec::try_reserve_exact` 配置 |
| `Allocating` | 配置中，占用預算 | 成功且要求仍有效 → `Ready`；已被取消 → 析構後 `Idle`；配置失敗 → `Failed` |
| `Ready`／`Active` | 可用／已移入 TrackChain | 生產端領用，把緩衝移出；用完或中止時移回，成為 `Retired` |
| `Retired` | 待析構，仍占用預算 | 容量足夠時直接清空重用為 `Ready`；否則回收執行緒改為 `Reclaiming`，**析構完成後**才設為 `Idle` |
| `Failed` | 配置失敗 | 播放照常；同一首不再重試，換曲或改淡化秒數時回到 `Idle` |

- 還沒有環、配置失敗或回收執行緒忙碌時，只是沒有前瞻：A 不停頓，這次結尾不淡化，待播槽不受影響。
- B 的資料仍在既有三份來源配額內準備，本案不增加配額，也不新增執行緒。`window` 的容量見 §5.5，由準備工作者以可失敗的方式配置；失敗只讓這一首不能淡入，準備結果仍算成功。
- 以上是資源保護，不是新的產品門檻。

### 5.3 線性插值的相位、取整與前瞻（R3）

- 相位：B 第 0 幀對齊混音第 0 幀。第 k 個混音幀對應的 B 位置用整數有理數計算：`num = k·rate_b`、`i = num / rate_a`、`frac = (num % rate_a) / rate_a`，不累積浮點誤差。
- 取值：`B'(k) = B[i] + (B[i+1] − B[i])·frac`（逐聲道計算，聲道對齊在插值之後）。`frac == 0` 時直接取 `B[i]`；同取樣率時恆為 0，等於原樣。
- 前瞻：只保留 `b_prev = B[i]`、`b_next = B[i+1]`。`B[i+1]` 為 `Pending` 時整個混音不前進，不以 0 代替。B 真的到 `End` 時，`B[i+1] = B[i]`（保持末值）；之後 B 的貢獻為真實結束後的 0，A 依曲線繼續淡出。
- 時間邊界：重疊佔用的時間是半開區間 `[0, L/rate_a)`。B 中原生時刻落在這個區間內的幀 `j/rate_b < L/rate_a`，即 `j < L·rate_b/rate_a`，都屬於重疊。因此 `n0 = ceil(L·rate_b / rate_a)`，以整數計算為 `(L·rate_b + rate_a − 1) / rate_a`（u128，不會溢位）。B 原生段從 n0 開始。
- 兩種讀取要分開：
  - 屬於重疊的原生幀：`0 ≤ j < n0`。接手前必須全部從來源讀出，沒有被插值取樣到的也要讀出並丟棄，因為它們的時刻已經被重疊播過。
  - 讀游標條件（混完 L 幀、H1 補前後文之前檢查；H1 多讀的幀同樣以「已讀、未播」留在 `window`）：右鄰點未讀出時，`b_pulled == n0`、`b_cached == None`；已快取 `B[n0]` 時，`b_pulled == n0 + 1`、`b_cached == Some(B[n0])`，接手時先交付快取，之後從 `n0 + 1` 續讀。兩種情況下 B 原生段的第一幀都是 `B[n0]`。
  - B 在 n0 之前回 `End`：記下 `b_eof = b_pulled`，不要求湊齊不存在的幀，也不空轉等待；`b_passed` 以 `b_eof` 為上限，接手後 B 直接走自己的結束流程。
  - 單純為插值讀的右鄰點：最後一個混音幀用到 `i_last = floor((L−1)·rate_b/rate_a)` 與 `i_last + 1`。若 `i_last + 1 ≥ n0`（右鄰點落在區間外），它就是 `B[n0]`，接手時原樣交回、當作 B 原生段的第一幀，**不重讀也不丟棄**；若 `i_last + 1 < n0`，它屬於重疊區間。
- 例：44.1k 接 48k，`L = 132300`。`(L−1)·48000/44100 ≈ 143998.9116`，`i_last = 143998`，右鄰點 143999 仍在區間內；`n0 = ceil(132300·48000/44100) = 144000`，正好是 3 秒時刻。v2 的 `n0 = 143999` 是錯的。

### 5.4 聲道對齊（R3）

**完整幀入口**：TrackResampler 新增兩個入口，取代淡化路徑上的逐樣本 `process()`：

- `push_native_frame(&[f32])`：收一個完整原生幀（長度 = `current_track.channels`），立刻以既有的 `c < ch ? c : 0` 映射成內部雙聲道並存入輸入緩衝。
- `push_internal_frame([f32; 2])`：收一個已映射好的雙聲道幀。

輸入緩衝改存內部雙聲道幀（區塊組裝 `:2444–2453` 改為直接取用）。`frames_in_buffer`、`consumed_native_frames`、rubato 狀態都以「幀」累計，與來源聲道數無關。所以在重疊起點從 `push_native_frame` 換成 `push_internal_frame` 時：A 的取樣率與區塊相位連續，不重算前段，來源游標仍是 A 的原生幀數；非淡化播放的結果與現行逐位元相同。

**聲道規則**：

- 轉換分支（`convert = rate_a ≠ rate_b || ch_a ≠ ch_b`，依 Planning:17，同為多聲道但取樣率不同也包含在內）：
  - A 的貢獻用 A 的既有映射（單聲道複製、雙聲道原樣、多聲道取前兩聲道），和重疊前一致，A 在起點不會換聲道處理。
  - B 的貢獻依 Planning 的雙聲道規則：單聲道複製、雙聲道原樣、多聲道降混。
  - 兩者在雙聲道相加，交給 `push_internal_frame`。
- 非轉換分支（取樣率與聲道數都相同）：逐聲道在原生版面相加，交給 `push_native_frame`，與非淡化播放的映射相同。

**降混**：目前沒有已驗證的揚聲器佈局可用（§3「佈局中繼」）。同樣 4 聲道可能是 quad 或 3.1，FFmpeg 也可能輸出其他佈局，所以**不依聲道數推定揚聲器角色**。改用聲道數就能證明的確定性降混：`N ≥ 3` 時，`L = (1/⌈N/2⌉)·Σ x_c`（c 為偶數），`R = (1/⌊N/2⌋)·Σ x_c`（c 為奇數）。每個聲道都參與，輸出是雙聲道；結果落在各聲道值的平均範圍內，不會超出 ±1，但前提是每個輸入 f32 皆有限且已落在 ±1 內，否則此界線不成立。混音前必須先驗證所有輸入 f32 有限；加權、插值與降混以 f64 中間值計算，窄化回 f32 前檢查成品有限且可表示，不對正常合法有限樣本套新的幅度門檻。這是技術選擇，不是使用者驗收門檻。要改成依角色降混，前提是把已驗證的解碼佈局帶入 `PreparedTrack` 等非持久化中繼（Symphonia 聲道遮罩、ffprobe 的 `channel_layout`），本期不做。這個降混只用在重疊路徑；接手後 B 依 Planning 切回原生格式，經 `push_native_frame` 走既有映射。

### 5.5 時間點分開（R4、R5）

| 時刻 | 動作 | 位置 |
| --- | --- | --- |
| k = 0：B 第一個樣本進入混音 | 一次 `begin_handoff_publication`：`now_seq`／`now_token`、`play_seq` 加一、`seek_origin`、`played_out_frames` 歸零、交界紀錄、`fade_gate.current_identity`。**不對 A 的重取樣器呼叫 `retarget_metadata`**：A 的 `cue_end_ms`、`effective_end_frame`、取樣率與來源游標要保持到排空，剩餘 A 幀的邊界判定才會正確。新增 `PlaybackCore::logical_track_meta()`：重疊期間回傳 `CrossfadeLane.b_meta`，其餘時間等於 `current_track_meta()`。進度（`player.rs:1832–1838`）、長度與歌曲快照（`:1868`）、seek（`:2306–2307`）改讀它；B 的來源位置以 `B 起點 + b_passed·1000/rate_b` 計算（用越過的幀數，不用實體讀游標）。`finish` 之後在鎖外呼叫 `on_track_change`。A 的來源在 H5 才送回收 | TrackChain 回報事件，PlaybackCore 發布；只發布一次（以 `CrossfadeLane` 是否存在作為防重） |
| 0 < k < L | 只混音。不換重取樣器，不動 DSP，不再發布 | TrackChain |
| 第 L−1 幀混完（R4 的切換點） | 依表後「接手」的 H1–H5 單一路徑執行，切換位置是 48 kHz 的 T | PlaybackCore + TrackChain |

這張表的切回與重置只到來源和 48 kHz DSP 為止：第 L 幀後，B 的取樣率、聲道與 DSP 歷史切換；`FrameConverter` 的相位與前瞻幀、SPSC 佇列、端點及裝置格式都不動（§5.8）。

先排空再重建，所以 A 時期緩衝的樣本全部送出。B 的幀以 n0 為界，不重複也不跳過。

**B.seq（R5）**：待播請求的 `seq` 是 0（`playback_pipeline.rs:3168`），直接發布會讓 `now_seq` 變成 0，連續兩次換曲時甚至不變。因此 k = 0 發布前，`identity.seq` 為 0 或等於目前 `now_seq` 時，從 `next_id` 取號（同 `:608`），取到非 0 且不同於目前 `now_seq` 為止。同一個值先寫入 B 的 identity、TrackChainItem、預建重取樣器的中繼與 `b_meta`，再發布。否則接手後 `sync_identity` 會因鏈上的 seq 不同（`:1527–1530`）而第二次發布。

**接手（H1–H5）**：sinc 濾波器在切點兩側都需要真實樣本。做法是讓 A 的重取樣器看得到切點之後的內容，讓 B 的重取樣器看得到切點之前的內容，兩邊都在 T 切齊，不相加，也不補零。`H = 256` 幀（等於 `sinc_len`，`:2311`）。

| 步驟 | 動作 |
| --- | --- |
| H1 補前後文 | `BReader` 讀到足以計算 `B'(k)`、`k < L + H` 為止；`window` 保留索引 ≥ `n0 − H` 的整幀。遇 `Pending` 就回 `Pending`，尚未改變任何 A 或 DSP 狀態。B 已 `End` 時，之後的內容是真實靜音；`n0 < H` 時，B[0] 之前以 B[0] 作為前文（只供濾波，不輸出）。 |
| H2 A 輸出到 T | 設定 A 重取樣器的 `emit_limit`，再送入 `k = L … L+H−1` 的後文 `cB·B'(k)`（`gA = 0`、`gB = 1`，不計入 `consumed_native_frames`），以新方法 `finish_at(emit_limit)` 產出到上限為止。`process_partial` 內部補的零在濾波範圍外，受它影響的輸出都超過上限而被丟棄。**不呼叫 `flush_tail`**。 |
| H3 舊 DSP 消化 | 走 `next_playing()` 原本的第 1–3 步：依序取 `pending_output`、`output_buffer`、`track_out`，每個 48 kHz 幀只經舊 DSP 一次。三者皆空且已輸出到上限後，舊 `RateStage` 以 `run(&[], flush=true)` 排空一次，經後段 DSP 進 `dsp_out`。 |
| H4 重啟 DSP | 換上 B 的 `RateStage`；EQ 濾波器歷史、響度擱架、`FxChain` 歸零，參數保留；增益情境換成 B 並 `retarget_now`（不再乘 `cB`）。`dsp_out` 裡已處理的 A 幀照常送出。 |
| H5 B 接手 | 換上 B 的重取樣器，設定 `skip_out = q(H,r_b)`，先送 `window` 的 H 個前文幀（不計入來源游標），再送 B[n0]、B[n0+1]…。來源游標設為 `min(n0, b_eof)` 幀。依 §5.1 交回同一個 `BReader`，`logical_track_meta()` 改回讀重取樣器，環歸還 `RingSlot`，A 送回收。 |

位置計算：

- Rubato 0.16.2 固定輸入區塊的 `output_delay()` 用於辨識濾波所需的處理延遲。有效幀起點以獨立脈衝量測校準。44.1→48 kHz 回報 139 幀，輸入第 0 幀與第 3,072 幀的輸出峰值分別在第 0 幀與第 3,344 幀。在串接各次 `process()` 的原始輸出時，以全數裁掉 139 幀會移除有效音訊。
- 令 `q(i,r)` 為本管線中原生索引 `i` 在 48 kHz 重取樣器輸出的校準索引。依既有 `SincFixedIn` 的初始相位，以 `(i+1)·48000/r − 1` 取最近整數，同距取較小整數，索引下限為 0。可用整數商與餘數計算。48 kHz 來源在既有 `SincFixedIn` 中亦為 `q(i,48000)=i`。附加的空間邊界由前後文提供，套件回報的處理延遲與校準索引分開使用。
- 每段長度 `E_s = round(C_s × 48000 / r_s)`，`C_s` 是該段在自己時基上播放的幀數（§7.1 第一段為 `N_A`，接手段為 `N_B − n0`）。從 `q(0,r_a)` 取得首段有效輸出，接手時從 `q(H,r_b)` 取得 B 的有效輸出。每段產出至有效幀數 `E_s` 完成，重取樣器原始輸出上限等於該段起點索引加 `E_s`。H2 的前瞻、H5 的前文及曲終濾波上下文只供重取樣器使用。B 已結束時，有效段長度以實際存在的樣本計算。
- 絕對輸出基準為 `T_1 = E_1`，後續為 `T_{s+1} = T_s + E_{s+1}`。每段從自己的原生時間軸取整。中途才啟用時，保留先前已提交的輸出，尚待交付的有效幀數以該段已提交的實際幀數扣抵。
- 已啟用補償的段落，遇待播未就緒、設定中途關閉或一般曲終，仍須完成該段有效幀計數，結尾以真實末值作濾波上下文。淡化全程未啟用的原有段落沿用 `flush_tail`。
- `window` 容量上限：`H + ceil(H × r_b / 8000) + 2` 幀；384 kHz 時為 12546 幀，每幀 8 個 f32，約 392 KiB。

### 5.6 增益

曲線：`t = (k+½)/L`，`gA = cos(πt/2)`，`gB = sin(πt/2)`；重疊內兩者都大於 0。混音在 EqProcessor 增益之前，重疊期間 EqProcessor 仍是 A 的增益，所以 B 乘上 `cB = gainB / gainA`。這兩個值由 `eq.rs:400–483` 抽出的純函式計算；非有限值時取 1。H4 切換到 B 增益的同時拿掉 `cB`，用 `retarget_now()` 令 `gain_now = gain_target`，不經平滑，避免約 250 幀的錯配。

### 5.7 條件與無淡化路徑（R6）

淡化需要同時符合：`crossfade_ms > 0`、`gap_ms == 0`、本機來源（電台不經 `next_playing`，`player.rs:3359–3362`）、有預建待播（前端依模式決定）、A 的來源由核心供應（沒有 detach，§5.8）。獨佔模式與 B 的原生取樣率都不是略過淡化的理由；`output_boundary_mode`（`player.rs:3112`）只管 `WaitingForNext` 的安裝，不作為淡化條件。不符合時不建立尾端環或 `CrossfadeLane`，`next_playing()` 與現行逐步相同。

淡化中的控制動作：暫停時凍結 k 與兩個游標；seek、載入、停止時換掉鏈，`CrossfadeLane` 隨舊鏈送回收，之後從 B 的新位置播放；共享模式換輸出裝置時，混音段在 DSP 之前，依 P1-5 Design:293 保留兩軌游標、k 與已發布的身分，同一段只混一次。

### 5.8 輸出模式

**共享**：照上述契約，端點格式由系統混音器決定，沿用現行行為。

**WASAPI 獨佔（§9 已確認）**：淡化換曲時沿用目前已協商的裝置格式，不論 B 的原生取樣率是否相同。

| 環節 | 契約 |
| --- | --- |
| 淡化全程與接手 | 淡化在 `Playing` 內完成，不進 `WaitingForNext`，所以不會走到曲終等待排空、`output.close()` 與 `FrameConverter` 重建（`player.rs:3128–3180`）。接手後 `requested_rate` 雖變成 `rate_b`，session 仍開啟，`ensure()` 不做事，`generation` 與 `output.format()` 不變。`FrameConverter` 的輸入恆為 48 kHz，輸出率取 `output.rate()`，不取 `requested_rate`。淡化切點不清 `FrameConverter` 的 `current`/`ahead`/`phase` 與已讀未提交緩衝，也不改相位。 |
| 保存有效格式 | AudioEngine 新增僅存於記憶體的 `carried_format: Option<OutputFormat>`。核心在 k = 0 發布與第 L 幀接手時各遞增一次交接計數；`pump_output()` 在計算 `requested_rate` 之前發現計數改變，就在 `active_mode()` 為獨佔時記下 `output.format()`，共享時設為 `None`。 |
| 使用 | 計算 `format`（`player.rs:3193–3194`）時，獨佔且 `carried_format` 有值就優先用它。平常 `ensure()` 不做事；只有同一首 B 因暫停釋放端點（`:3120–3122`）後繼續，才會真的用它開流，避免只因 `rate_b` 不同就換格式。裝置拒絕時走 `ensure()` 既有的退回順序。 |
| 失效 | 以下情況清為 `None`，之後依既有路徑協商：沒有淡化的曲終交接（`:3166–3179`）；使用者換裝置或模式（`advance_route()` 實際套用 `pending_route` 時，呼叫前先記下是否有待處理路由）；`reset_output_source()`（`:2399–2419`，seek、載入、停止）。 |
| 端點故障 | 沿用 `recover()`：保留未確認幀並標記退回（`playback.rs:551–563`），下次 `ensure()` 走共享。不因本決策新增硬體保證。 |
| 世代 | 路由世代由 `PlaybackOutput.generation` 管，只隨 `open()` 改變；淡化換曲不觸發它，也不拿它判斷來源新舊。來源新舊仍由 `state_gen`、`stream_gen` 與協調器世代判斷。 |

**原生直通**：detach 會把 TrackChain 換成空鏈並繞過核心（`player.rs:3218–3221`），不能混音。

- `native_compatible`（`:3209–3214`）加上 `crossfade_ms == 0`。淡化開啟時仍可開原生來源探測格式，所以首次協商的裝置格式與 `crossfade_enabled` 原因（`:1585,2047–2052`）不變，但不 detach，整軌由核心供應。
- A 已 detach 才開啟淡化：`native_compatible` 變為 false，走既有的返回路徑（`:3335–3351`），排空後把同一個解碼器以 `NativeSamples` 交回核心，端點不關閉。這段排空發生在切換設定時，不在換曲交界。若 A 在返回前就播完，該次走無淡化交接。
- k = 0 時 `played_out_frames` 會歸零，A 的原生來源若還留著，可能又符合 `played_out_frames() == 0` 而被 detach。因此偵測到交接計數時，把 `native`、`native_format` 設為 `None`，`native_checked` 維持 `true`，B 在本次播放中不再開原生來源。同時由 B 的中繼更新 `source_trimmed`；A 的 `decode_failure` 在接手時清除，避免 A 的訊號停掉 B。

本節只規範 WASAPI 獨佔，不替共享或 ASIO 新增契約。

### 5.9 資源與信任邊界

不新增命令、事件、capability、檔案、子程序、網路或資料欄位；`app_config.crossfade_ms` 不遷移。B 的資料來自既有 `NextCoordinator` 的配額與驗證流程。音訊端不做大型配置或析構，待播鎖只用 `try_lock`。世代檢查沿用 `state_gen` 與協調器世代。

**浮點 PCM 與非法幀邊界**：新淡化讀取邊界與實際混音／H1–H2 前後文進入重取樣器前，驗證所有輸入 f32 有限；加權、插值與降混以 f64 中間值計算，窄化回 f32 前檢查成品有限且可表示，不對正常合法有限樣本套新的幅度門檻。§5.4 降混的平均值範圍只在每個輸入已落在 ±1 時成立。非法 A/B 幀走現有逐來源 `Failed` 與世代過濾：新 B 在第一個完整有效混音幀前不發布身分；首幀被拒絕時 A 照原路徑繼續，拒絕錯誤不進入 A 的重取樣與 DSP；B 開始後遇非法幀循既有 B 失敗收尾，不合成假零、不回退已發布身分。被拒絕時保留原始診斷邊界，只記原因代碼，不寫 PCM、路徑或額外個資；驗證限於工程自查的來源錯誤分支，不增使用者驗收。

回收只有一個執行者，就是既有回收執行緒：

- 來源類物件（A 的舊物件、中止時的整個 `CrossfadeLane`）走 `bounded(3)` 回收通道。現行 `try_send` 失敗會在生產端析構，所以新增一格 `retire_overflow: Option<RetiredHandoff>`，通道滿時放這裡，`reap_retired_handoffs()` 一併清掉。claim 要求通道與溢位格都有空位，所以最多只有一個淡化物件需要它。
- 尾端環走 `RingSlot`（§5.2）。
- k = 0 之前中止：B 還在待播槽，由既有 `clear_next()` 處理，只需把環歸還。k = 0 之後中止（seek、載入、停止）：在 `abort_handoff()` 遞增 `state_gen` 之後、換鏈之前，把 lane 整個取出送回收，環歸還 `RingSlot`，不留在被覆寫的鏈裡析構。記錄只寫 token、song_id、幀數與原因代碼，不寫路徑。

### 5.10 具型態的幀與失敗

本機播放由 `uses_typed_playback()` 判定是否使用具型態的完整幀路徑。設定開啟、lane 存在、尾端環或前綴待排空、有效段仍在收尾時，都保留此路徑。設為 0 時停止新的尾端前瞻，照順序送完已讀幀。裝置端也會排完 `FrameConverter` 已讀未提交的節目幀。電台及全程未進入此路徑的本機播放沿用原出口。

```rust
enum FrameRead   { Frame(Frame), Pending, End, Failed(StreamFailure) } // 來源的完整原生幀
enum ProgramRead { Frame([f32; 2]), Pending, Drained }                 // 48 kHz 節目幀
```

**來源 → `FrameRead`**

| 來源 | 對應 |
| --- | --- |
| 記憶體軌 | 完整幀 → `Frame`；讀完 → `End` |
| `PreparedStream` | 新增 `poll_playing_frame()`，一個事件就是一幀，沿用 10 秒 `Stall` 判定。`Failed` 記在來源上，之後一直回 `Failed`；不使用 `:1467` 第二次轉 `End` 的規則 |
| 已 detach 後交回的原生解碼器 | `StreamInput` 新增 `Native(NativeSamples)`，取代返回路徑（`player.rs:3345–3350`）的 `Legacy`。直接看 `next_native()`：`Ok(Some)` → `Frame`、`Ok(None)` → `End`、`Err` → `Failed(Decode)`。淡化關閉時仍走原本的迭代器與 `decode_failure` |
| 其他 `Legacy` 迭代器 | `None` 分不出結束或錯誤，所以它的結束不觸發淡化，走現行交接 |

**失敗歸屬**

- 來源回傳的幀若含 NaN、±∞ 或其他非法 f32，視為該來源 `Failed`，走下列逐來源過檔，不進入重取樣器、DSP 或混音輸出。
- A 在邊界前 `Failed`：沿用現行 `stream_failure` 或 `decode_failure` 回報（A 的世代與 token），並標記這段來源是失敗結束，之後即使排空也不 claim B。
- B 在 k = 0 之前 `Failed`：不發布，B 以既有失敗流程結案，A 播完。
- B 在 k = 0 之後 `Failed`：以 lane 的 `source_generation` 與 B 的 token 回報，符合命令端的核對（`player.rs:4146–4149`）；停止混音，不再發布別首。k = 0 配號時 `stream_gen` 同步遞增，A 晚到的失敗不會算到 B。

**節目幀**：新增 `poll_output_frame() -> ProgramRead`，`next_output_frame()` 成為它的包裝（`Frame` 以外回 `None`）。它在 `dsp_out` 有完整一對樣本時才一次取出左右聲道，並在持有 `playback_state` 時核對世代；世代已變就不取出，回 `Pending`。來源暫缺或暫停回 `Pending`，不使用 `stream_pending_right`，不產生 0，也不增加 `played_out_frames`。只有尾端排空、進入 `WaitingForNext` 或 `Finished` 才回 `Drained`。

**裝置轉換**：`FrameConverter` 新增 `try_next(..) -> ProgramRead`，與 `next()` 共用 `current`、`ahead`、`phase`，並新增有界、先進先出的「已讀未提交」緩衝（`read_ahead`；上限由取樣率比決定且固定，48→44.1 kHz 至多兩個來源幀，永不無限增長）。

- `current`、`ahead`、`phase` 是已提交狀態：只在一個輸出幀真正產出、相位隨之推進時，才提交消耗與新相位。尚未產出輸出的來源幀先拉進 `read_ahead`，跨呼叫保留，序列順序不變。
- 需要推進 `current`，或相位不為 0 而需要 `ahead` 時：先窺看 FIFO（`read_ahead`）內已讀但尚未提交的幀；不足時再向來源讀，同次拉到的幀新增到 FIFO 尾端。來源回 `Pending` 就立刻回 `Pending`，已提交的 `current`、`ahead`、`phase` 與緩衝的已提交讀頭皆不變，不移除任何待提交幀；下次呼叫從同一相位、同一序列繼續，先使用 FIFO 已在的幀，避免重拉。`try_next` 對 FIFO 使用臨時索引/窺看，只有成功產出幀時才提交相位，並移除對應已消耗的前綴。
- 一個輸出幀產出後才提交：消耗對應的來源幀數並前進相位；緩衝中已用的幀移除。
- 來源回 `Drained` 時：先將 `read_ahead` 耗盡（缺 `ahead` 時以 `current` 完成最後的插值，沿用現行收尾），之後才回 `Drained`；`Drained` 才表示轉換結案。
- `pump_output()` 收到 `Pending` 或 `Drained` 都停止本輪並 `expect_audio(false)`，同現行的 `None`。
- 重設：seek、停止、或實際換路線時，依既有世代（`state_gen`/`stream_gen` 或路由世代）重設 `current`、`ahead`、`phase` 並清空 `read_ahead`。淡化切點本身不重設：WASAPI 獨佔同一端點沿用 §5.8（session 不關閉、`generation` 不變、FrameConverter 不重建），淡化切點不清已讀未提交緩衝，也不改相位。

來源真的欠載時，裝置仍可能停頓；本契約只保證混音與裝置轉換不自行造幀或跳幀。

## 6. 最終實作

| 模組 | 實作 |
| --- | --- |
| [playback_pipeline.rs](../../src-tauri/src/playback_pipeline.rs) | `TrackQueue` 保存來源佇列，`TrackChain` 保存淡化狀態與接手前綴。`try_trigger_crossfade()` 依序檢查、預混與提交，第一個混音幀發布 B 身分。後續換曲共用前綴的檢查與消耗順序。 |
| [prefetch_stream.rs](../../src-tauri/src/prefetch_stream.rs) | `FrameRead` 區分完整幀、暫缺、結束和失敗。`RingSlot` 的尾端環交由回收工作者配置，A 的前瞻以當次實際來源起點計算 CUE 界線。B 讀取前核對精確 CUE 或有效段終點。容器的估算時長僅用於重疊長度估計。 |
| [playback_pipeline.rs](../../src-tauri/src/playback_pipeline.rs)、[eq.rs](../../src-tauri/src/eq.rs)、[dsp.rs](../../src-tauri/src/dsp.rs) | B 的原生聲道先以 f64 插值再降混。H1 使用固定 256 幀陣列。H2–H3 排空 A 的重取樣與 DSP，H4 重置濾波器歷史並切換增益，H5 從 B 的有效原生位置續播。 |
| [player.rs](../../src-tauri/src/player.rs)、[output_backend/playback.rs](../../src-tauri/src/output_backend/playback.rs) | `poll_output_frame()` 與 `FrameConverter::try_next()` 保留暫缺前已讀幀。WASAPI 獨佔淡化沿用已協商的端點格式。重疊時以 B 的 `b_passed` 更新曲內進度。 |
| [Tools.tsx](../../src/player/Tools.tsx) | 說明本機記憶體與串流都適用，並標示曲間停頓、同檔相鄰分軌及電台的交接條件。 |

## 7. 驗收（Planning:23–26）與測試方法

### 7.1 四種 3 秒單元測試

A、B 都是恆正的受控波形 `x(t) = 0.25 + 0.1·sin(2πft)`，各聲道相同，頻率 fA ≠ fB，各 8 秒。波形最小值 `m = 0.15`，沒有自然過零；同一版面的線性插值不會低於 m，等功率曲線的 `gA + gB ≥ 1`，所以混音幀也不低於 m（兩軌增益相同，`cB = 1`）。測試的 A.seq、A.token 與 B.seq、B.token 都不同且 seq 非 0。基準一律由測試從時間邊界獨立推導，不呼叫產品的插值、聲道或重取樣函式。

| 情境 | A（ra, ch） | B（rb, ch） | L = 3·ra | n0 = ceil(L·rb/ra) |
| --- | --- | --- | --- | --- |
| ① 記憶體接串流 | 記憶體 48000, 2 | 串流 44100, 2 | 144000 | 132300 |
| ② 串流接串流 | 串流 48000, 2（`duration_ms = 0`） | 串流 48000, 2 | 144000 | 144000 |
| ③ 44.1k 接 48k | 記憶體 44100, 2 | 記憶體 48000, 2 | 132300 | **144000** |
| ④ 單聲道接立體聲 | 記憶體 48000, 1 | 記憶體 48000, 2 | 144000 | 144000 |

48 kHz 檢查點：`PlaybackCore::next_output_frame()` 的輸出，也就是 DSP 之後、送入 FrameConverter 之前的 PCM（DSP 中性）。A 時基第 m 幀（重疊第 k 幀為 `m = N_A − L + k`）對應的檢查點索引為 `floor(m·48000/ra)`（此處 m 是幀號，以 §5.5 校準後的有效輸出計數）。B 原生段第 j 幀對應 `E_1 + floor((j − n0)·48000/rb)`，其中 `E_1 = round(N_A·48000/ra)`。

入口檢查點：測試專用的記錄器，記下每個送進 `push_native_frame`／`push_internal_frame` 的節目幀（H1–H5 只供濾波的前後文另走入口，不計），以及當下的 `now_seq()`、`now_token()`、`play_seq()`。記錄器只觀察，判定值由測試自行計算。

每個情境各自檢查：

| 檢查 | 獨立基準與判定 |
| --- | --- |
| 恰 3 秒 | TrackChain 回報的混音幀數 `== L`（上表）；B 身分發布在 A 時基第 `N_A − L` 幀；混完 L 幀、H1 之前，讀游標條件成立：`b_pulled − (b_cached 有值 ? 1 : 0) == n0`（n0 取上表）。 |
| 輸出長度正確 | A 時基段共有 `N_A` 個原生幀（`R − L` 幀未混音加上 L 幀混音），B 原生段從 n0 開始。所以檢查點總幀數 `== round(N_A·48000/ra) + round((N_B − n0)·48000/rb)`，n0 取上表的值。例：44.1k 接 48k、各 8 秒、淡化 3 秒，A 段 384000 幀、B 原生段 240000 幀，檢查點總長 624000 個 48 kHz 幀；總長計入 A 與 B 各自完整的有效幀。容差 ±1 幀，來自兩段各自取整。 |
| 中間沒有零值空白 | 兩處都查，逐幀、逐聲道，不取樣、不略過接手點。**48 kHz 檢查點**：從消除起播延遲後的第一個有效檢查點（索引 0，依 §5.5 校準有效起點）到總長度的最後一幀，涵蓋 A 單獨段、整段 3 秒重疊、接手與其後全部 B 原生段，每個值都要 > `m/2`，包含交界。**入口檢查點**：從 A 第一幀到 B 最後一幀，總數為 `N_A + (N_B − n0)`，每個值都要 ≥ m（容許 f32 捨入），確認重取樣前也沒有補零，不會被濾波器抹平而漏掉。`m/2` 只是把 0 與恆正波形分開的測試判定值，不是產品門檻。 |
| 下一首原生布局 | 接手後 `decoded_layout() == (rate_b, ch_b)`。 |
| 下一首的正頻率 | 接手後取視窗 W 秒，先減去 0.25 的直流，再以過零點估計頻率：`|f̂ − fB| ≤ 1/W`（解析度由視窗長度推得），且與 fA 的差距大於該解析度。取樣率處理錯誤造成的偏差（44.1k 當 48k 約 8.8%）會遠大於這個範圍。 |
| now_seq 在 k = 0 更新一次 | 入口檢查點逐幀斷言三元組 `(now_seq(), now_token(), play_seq())`，p 是開始時的 `play_seq`。A 時基幀號 < `N_A − L`：`(A.seq, A.token, p)`。幀號 `N_A − L`（k = 0，B 參與的第一個完整混音幀）起：`(B.seq, B.token, p + 1)`，直到 B 最後一幀都不變。因此 `now_seq` 在整段序列中恰好變更一次，k = L 的格式接手點不再更新；三個值必須在同一個 k 一起改變。 |

### 7.2 分支與邊界測試

- 線性插值：`rate_b ≠ rate_a` 時，測試逐幀以 `B[i] + (B[i+1]−B[i])·frac` 的獨立實作比對 TrackChain 的 B 貢獻，誤差 ≤ `4·f32::EPSILON·max|B|`（最多四次 f32 運算的捨入）。同時斷言結果與「最近樣本」、「sinc」的差距遠大於這個 EPS，證明用的是線性插值分支。
- 降混：直接對聲道對齊的純函式送確定的 6 聲道幀（第 c 聲道的值為 `c + 1`），斷言 `L == (1+3+5)/3`、`R == (2+4+6)/3`，誤差在 EPS 內；也涵蓋 N = 3、5、7（奇數）。第 3 聲道以後的值必須影響輸出，證明不是只取前兩聲道。另外補一個 A、B 都是 6 聲道但取樣率不同的情況，證明它走轉換分支。
- 單聲道複製：只斷言 **A 的貢獻**左右相等，方法是以 B 為全零的序列呼叫聲道對齊的純函式，或比對情境④重疊前的檢查點輸出。B 是立體聲時，混音結果本來就可能左右不同，不能對整個輸出做這個斷言。
- n0 與右鄰點：以小整數取樣率（例如 ra = 3、rb = 4、L = 3，得 n0 = 4，`i_last = 2`，右鄰點 3 仍在區間內；以及 ra = 4、rb = 3、L = 4，得 n0 = 3，`i_last = 2`，右鄰點 3 = n0 在區間外、須交回）配上確定序列，檢查接手後第一個 B 原生幀是 `B[n0]`、沒有重複讀取。第一例在混完 L 幀、H1 之前 `b_pulled == 4 == n0`、沒有快取。第二例在同一時點 `b_pulled == 4 == n0 + 1`、快取為 `B[3]`，下一次從來源讀到的是 `B[4]`。另測 B 只有 2 幀（在 n0 = 3 之前回 `End`）：`b_eof == 2`，接手不等待，`b_passed ≤ 2`。
- B.seq 配號：以 `seq = 0` 的預建待播連續淡化換曲兩次，每次 `now_seq` 都改變、非 0，且接手後沒有第二次發布。
- 環預算：`RingSlot` 為 `Retired`／`Reclaiming` 時不得配置第二個環，析構後才可以；另測容量足夠時直接重用、模擬配置失敗時播放照常且待播槽仍在。
- claim 中止：在 claim 前後分別遞增 `state_gen` 或協調器世代、占住待播鎖、填滿回收通道，確認沒有發布、A 游標不變、待播槽未遺失。
- 失敗分類：A 或 B 的 `PreparedStream`、交回的原生解碼器在 k = 0 前後回 `Failed`，確認不會被當成 `End` 而觸發淡化或發布。
- 暫缺：重疊中與 H1 讓 B 回 `Pending`，確認 `try_next` 前後的相位與快取不變；恢復後的裝置端幀序列與沒有暫缺時完全相同。
- 裝置轉換暫缺（§5.10）：以 48→44.1 kHz 的固定來源序列，在同一 `try_next` 輸出步驟中先拿到有效幀 `X`（進入 FIFO，未提交）、再因缺 `ahead` 而回 `Pending`；斷言 `try_next` 回 `Pending`，`X` 留在 FIFO（FIFO 內容比呼叫前增加一幀），已提交 `current`/`ahead`/`phase` 維持不變。恢復來源後，輸出幀序列與同一來源序列從不 `Pending` 的裝置轉換逐幀相同；連續 `Pending` 不造幀、不跳幀。真實換路線才清空 FIFO，淡化切點不碰 FIFO，既有 seek/stop 重設規則不變。
- 連續轉場：A→B→C 兩次淡化、取樣率各不同，切點必須等於測試自行以 `T_1 = E_1`、`T_2 = T_1 + E_2` 算出的絕對位置，並重複 §7.1 的零值與長度檢查。
- 完整幀入口：A 單聲道、B 立體聲，以及 A 6 聲道、B 立體聲時，檢查重疊前後 `consumed_native_frames` 每幀只加 1，且非淡化路徑的輸出與修改前逐位元相同。

### 7.3 其餘驗收與專案要求

- 實機播放（Planning 第 24 行）：APE 接 FLAC、901 秒串流接 8 秒短檔，兩組均設定 3 秒。以 WASAPI 共享輸出錄音量得 3.00 秒重疊，未偵測到斷音。接手頻率分別為 730 Hz 與 550 Hz。這一輪以錄音與波形評估實際裝置輸出，結果見 [Review.md](./Review.md)。
- §9 決策的核對方式（不新增使用者驗收）：四種單元測試的檢查點在 FrameConverter 之前，與輸出模式無關，內容不變。獨佔行為以靜態檢查核對：(a) 從 k = 0 到接手的程式路徑不呼叫 `output.close()`、`reset()`、`drain_close()`，也不重建 `self.converter`；(b) `FrameConverter::try_next` 的輸出率來自 `output.rate()`；(c) `carried_format` 的寫入與清除點與 §5.8 一致；(d) detach 的唯一入口受 `crossfade_ms == 0` 限制。
- Rust Release 測試 361 項通過、43 項略過，前端 8 項通過。Tauri Release 建置成功，EXE 已核對內嵌新版前端資產。
- AGENTS 完成定義：`node --test "src/player/*.test.mjs"`；關閉執行中的 exe 後建置，確認新的 `dist/assets/index-*.js` 在 exe 內；`git grep -n -i -e 'a[i]mp'` 結果為空；不留執行中的程序。

## 8. 風險（含設計自查，不屬於使用者驗收）

| 風險 | 自查或緩解 |
| --- | --- |
| `next_playing()` 是熱路徑，可能影響無淡化播放 | 自查：`crossfade_ms = 0` 時，與修改前產生的輸出逐樣本相同。 |
| 重疊期間 TrackResampler 以 A 的取樣率處理 B，B 的高頻受 A 的奈奎斯特頻率限制 | 這是「先轉成目前軌格式」的必然結果；接手後恢復 B 原生。 |
| B 為多聲道時，重疊期間是全聲道降混，接手後依 Planning 切回原生、走既有映射，聲場會改變 | 這是 Planning 指定的切換點；A 始終用既有映射，所以起點處不會改變。 |
| 輸入緩衝改存內部雙聲道幀，會動到所有播放的熱路徑 | 自查：非淡化路徑的輸出與修改前逐位元相同（§7.2）。 |
| `output_delay()` 與實際脈衝中心不符，切點會前後偏移 | 隔離實作前以脈衝核對並更新 §5.5 的原始輸出索引。§7.1 的長度與零值檢查、§7.2 的連續轉場都會發現。 |
| 切點相位取整最多偏半個 48 kHz 幀，n0 取整最多偏一個 B 原生幀 | 都不累積，不遺失也不重複整幀。 |
| 接手時重置 DSP 歷史，可能有輕微的濾波器暫態 | Planning 明訂；先排空再重置；自查時量測接手前後 1 ms 的峰值。 |
| 串流尾端環在高取樣率、多聲道時很大 | §5.2 已列出上限，交由 Code 審查判斷。 |
| 預讀讓解碼速度約為兩倍 | 遇到 `Pending` 就停，不阻塞；填不滿時 L 縮短，A 不會被截斷。 |
| 獨佔模式連續淡化換曲時，裝置格式可能一直是較早那首的格式，與目前歌曲的原生取樣率不同 | §9 已確認的取捨；下次無淡化交接或使用者換裝置時依既有路徑重新協商。狀態列照實顯示端點格式。 |
| 裝置轉換的已讀未提交緩衝在長時間 `Pending` 時佔用記憶；重設時機錯誤會造成相位跳變或重複幀 | 緩衝上界由取樣率比決定（48→44.1 kHz 至多兩個來源幀）；僅 seek、停止、實際換路線按既有世代重設，淡化切點不清緩衝亦不改相位（§5.10、§5.8 選 A）。 |
| 日後修改可能在淡化途中加入關閉端點或重建 FrameConverter 的動作，破壞連續性 | §7.3 的靜態檢查。 |

## 9. 已確認的使用者決策

| 項目 | 內容 |
| --- | --- |
| 日期 | 2026-12-07（台灣） |
| 使用者原話 | 「選 A。WASAPI 獨佔模式跨取樣率換曲時沿用目前的裝置格式，讓淡化連續。」 |
| 適用範圍 | WASAPI 獨佔、交叉淡化換曲。共享與 ASIO 不變。 |
| 影響 | B 的取樣率、聲道與 DSP 在第 L 幀後切回；端點沿用已協商的裝置格式，48 kHz 內容由 FrameConverter 繼續送到同一端點（§5.8）。不因 B 的原生取樣率重開端點、略過淡化或重置裝置轉換。 |
| 與 P1-5 的關係 | P1-5「待播曲的實際格式在自己的邊界協商」（P1-5 Design:294）在淡化換曲時由本決策取代；沒有淡化的換曲照舊。 |
| 歷程 | v2–v4 列為待決，v5 確認（§0 版本表）。 |

目前沒有其他待使用者決定的事項。
