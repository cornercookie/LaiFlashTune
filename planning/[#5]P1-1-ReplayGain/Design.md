<!-- 本文件為設計與實作合併文件，不另外維護 Implementation.md -->
# [#5]P1-1-ReplayGain Design.md

## 文件資訊表

| 項目 | 內容 |
|------|------|
| 版本 | v19（2026-11-25 更新） |
| 對應 Planning | `planning/[#5]P1-1-ReplayGain/planning.md` |
| 設計依據 | `planning/P1-playback-quality/Design.md` 第 1 項 |
| 程式基準 | `src-tauri/src/scanner.rs`、`src-tauri/src/db.rs`、`src-tauri/src/eq.rs`、`src-tauri/src/player.rs`、`src-tauri/src/playback_pipeline.rs`、`src-tauri/src/models.rs` |

---

## 需求對照表（R1…Rn）

| 編號 | Planning 原文 | 現況 (`path:line`) | 設計決策 |
|------|---------------|-------------------|----------|
| R1 | 掃描時讀 REPLAYGAIN_TRACK_GAIN / _PEAK、REPLAYGAIN_ALBUM_GAIN / _PEAK（ID3 TXXX、Vorbis、APE、MP4 freeform、Opus R128_TRACK_GAIN） | `scanner.rs:737-821` 以 lofty/ffprobe 讀標籤，目前只映射 title/artist/album/album_artist/genre/date/track_number/disc_number | 掃描階段在 `process_single_file` 內，`lofty` 成功或 `ffprobe_meta` 後備時，額外解析 ReplayGain 相關標籤，寫入 `tags` HashMap，再對應寫入 `NewSong` 新增欄位 |
| R2 | `songs` 加 4 欄（缺欄才 ALTER） | `db.rs:240-261` `ensure_song_columns` 已有缺欄 ALTER 模式 | 在 `ensure_song_columns` 新增 4 欄：`replaygain_track_gain` (REAL)、`replaygain_track_peak` (REAL)、`replaygain_album_gain` (REAL)、`replaygain_album_peak` (REAL) |
| R3 | 模式：關閉／曲目／專輯／依播放方式自動選 | `models.rs:161-167` `PlayMode` 只有 Sequence/Single/All/Random | 新增 `ReplayGainMode` enum（Off/Track/Album/Auto），存在 `app_config` key `replaygain_mode`，預設 Track |
| R4 | 有 ReplayGain 的檔案一個前級（預設 0 dB），沒有的另一個前級（預設 −6 dB） | `eq.rs:224-299` `EqProcessor` 有 `norm_gain`、`gain_target`、`gain_now` 平滑機制 | 在 `EqProcessor` 新增 `rg_preamp_has` (f32, default 0.0)、`rg_preamp_none` (f32, default -6.0)，`gain_target` 依據 `norm_gain` 來源（ReplayGain 增益 vs 峰值正規化增益）切換前級 |
| R5 | 防削波：用峰值限制增益，避免超過 1.0 | `eq.rs:598-622` `apply_dsp` 單樣本路徑有 `clamp(-1.0, 1.0)`；`playback_pipeline.rs:676-690` `apply_dsp_block` 區塊路徑有限幅 | ReplayGain 增益套用時，若檔案有 peak 值，計算 `max_gain = 1.0 / peak`，實際增益取 `min(requested_gain, max_gain)`；無 peak 時不做預先限制，保留末端限幅，不保證無削波 |
| R6 | 與峰值正規化互斥，設定裡二選一 | `eq.rs:24-32` `EqParams` 有 `normalize: bool`；`player.rs:932-934` `SetNormalize` 指令 | 新增 `app_config` key `volume_normalization` (enum: "replaygain" \| "peak" \| "off")，互斥在設定 UI 強制二選一；引擎端 `EqParams.normalize` 只在 peak 模式下生效 |
|| R7 | 長檔串流也能套用（不需要先掃整首） | `player.rs:417-441` 長檔走 `stream` decoder，`norm_gain: 1.0` 固定 | 掃描時長檔也讀取 ReplayGain 標籤（只需標頭，不解碼全檔），寫入 DB；播放時 command 查 DB 取得 RG 4 欄位，經 `PlayerCommand::Load/Prepare` 攜帶 RG 資料交給 AudioEngine，長檔串流同樣套用 |
| R8 | 增益接進 EqProcessor 現有的 gain_target（已有平滑），不另外開一條路 | `eq.rs:256-266` `refresh()` 計算 `gain_target = norm * pre`，`process()` 以 `gain_now += (gain_target - gain_now) * 0.004` 平滑 | `EqProcessor::refresh()` 內根據 `norm_gain` 來源（ReplayGain vs peak）選擇前級，統一寫入 `gain_target`，現有平滑機制自動生效 |

---

## 架構變更圖

### ReplayGain 資料流（掃描 → DB → 播放）

```mermaid
flowchart TD
  SCAN[掃描檔案] --> LOFTY[lofty 讀標籤]
  SCAN --> FFPROBE[ffprobe 後備]
  LOFTY --> EXTRACT[解析 ReplayGain 標籤]
  FFPROBE --> EXTRACT
  EXTRACT --> UPSERT[upsert_song 寫入 4 欄]
  UPSERT --> DB[(songs 表)]
  DB --> CMD[Tauri command 查 DB]
  CMD --> LOAD[PlayerCommand 攜帶 RG]
  LOAD --> EQ[EqProcessor.refresh]
  EQ --> GAIN[gain_target 含前級與防削波]
  GAIN --> PLAY[播放管線套用]
```

### 增益處理鏈（更新版，對應 P1-playback-quality/Design.md 圖）

```mermaid
flowchart LR
  IN[解碼樣本] --> RT[速度／節奏／音高]
  RT --> G[增益級<br/>ReplayGain 或峰值正規化（二選一）<br/>＋前級]
  G --> EQ[18 段等化器]
  EQ --> FX[十種音效]
  FX --> FD[淡入淡出包絡]
  FD --> CL[限幅]
  CL --> VOL[Sink 音量<br/>（對數曲線）]
  VOL --> OUT[輸出後端]
```

---

## 詳細設計

### 1. 資料庫結構變更 (`db.rs`)

**新增欄位於 `songs` 表：**

```rust
// ensure_song_columns 內新增
("replaygain_track_gain", "REAL"),
("replaygain_track_peak", "REAL"),
("replaygain_album_gain", "REAL"),
("replaygain_album_peak", "REAL"),
```

**`upsert_song` 更新：** 在 UPDATE/INSERT 參數中加入 4 個欄位（位置對應 `NewSong` 結構順序）。

**`song_from_row` 更新：** 讀取 4 個新欄位對應 `Song` 結構。

### 2. 掃描階段解析 ReplayGain 標籤 (`scanner.rs`)

**標籤鍵值對照表：**

| 格式 | 曲目增益 | 曲目峰值 | 專輯增益 | 專輯峰值 |
|------|----------|----------|----------|----------|
| ID3 (TXXX) | `REPLAYGAIN_TRACK_GAIN` | `REPLAYGAIN_TRACK_PEAK` | `REPLAYGAIN_ALBUM_GAIN` | `REPLAYGAIN_ALBUM_PEAK` |
| Vorbis Comment | `REPLAYGAIN_TRACK_GAIN` | `REPLAYGAIN_TRACK_PEAK` | `REPLAYGAIN_ALBUM_GAIN` | `REPLAYGAIN_ALBUM_PEAK` |
| APEv2 | `REPLAYGAIN_TRACK_GAIN` | `REPLAYGAIN_TRACK_PEAK` | `REPLAYGAIN_ALBUM_GAIN` | `REPLAYGAIN_ALBUM_PEAK` |
| MP4 (freeform) | `----:com.apple.iTunes:replaygain_track_gain` | `----:com.apple.iTunes:replaygain_track_peak` | `----:com.apple.iTunes:replaygain_album_gain` | `----:com.apple.iTunes:replaygain_album_peak` |
| Opus | `R128_TRACK_GAIN` (Q7.8 固定點，需轉 dB) | — | `R128_ALBUM_GAIN` | — |

> **說明**：RFC 7845 僅定義 `R128_TRACK_GAIN`、`R128_ALBUM_GAIN` 兩個增益欄位，無峰值欄位。Opus 標頭另有 `output_gain`（Q7.8），由解碼器（FFmpeg）自動套用並輸出已修正增益的 PCM。本專案掃描讀取 `R128_*_GAIN` 並轉換為 dB（+5 dB 對齊 -18 LUFS），峰值欄位存 NULL。**RG 層不再重複套用 output_gain**，避免雙重增益。

**解析邏輯（在 `process_single_file` 內，`lofty` 成功或 `ffprobe_meta` 後）：**

```rust
// 從 tags HashMap 取得 ReplayGain 欄位
let mut rg_track_gain = parse_gain_db(tags.get("replaygain_track_gain"));
let rg_track_peak = parse_peak(tags.get("replaygain_track_peak"));
let mut rg_album_gain = parse_gain_db(tags.get("replaygain_album_gain"));
let rg_album_peak = parse_peak(tags.get("replaygain_album_peak"));

// Opus R128 特殊處理
if rg_track_gain.is_none() {
    if let Some(v) = tags.get("r128_track_gain") {
        rg_track_gain = parse_r128_gain(v); // Q7.8 轉 dB +5 dB，返回 Option<f32>
    }
}
if rg_album_gain.is_none() {
    if let Some(v) = tags.get("r128_album_gain") {
        rg_album_gain = parse_r128_gain(v);
    }
}
// Opus 無峰值標籤，rg_track_peak/rg_album_peak 維持 None
```

**FLAC 標籤預檢修正（既有問題修正，納入本期）：**
```rust
// scanner.rs 預檢：讀取 16 bytes 判斷 FLAC 後，解析 metadata 前必須定位回 offset 4
// 否則後續讀取會從錯誤位置開始，導致正常檔案被誤判為超限而拒絕
fn precheck_tag_budget(path: &Path) -> Result<(), String> {
    // ... 既有邏輯 ...
    // FLAC 特殊處理：讀取 magic 後 seek 回 4 開始解析 STREAMINFO
    if is_flac(path) {
        file.seek(SeekFrom::Start(4))?;
    }
    // 繼續解析 ...
}
```

**解析函數（含數值驗證，修正 SE2）：**

```rust
fn parse_gain_db(s: Option<&String>) -> Option<f32> {
    // 格式："2.5 dB"、"−1.2 dB"、"+3.0"、"2.5"
    // 驗證：有效範圍 -60..+60 dB，過濾 NaN/inf
    s?.trim().trim_end_matches("dB").trim().parse::<f32>().ok()
        .filter(|&v| v.is_finite() && v >= -60.0 && v <= 60.0)
}

fn parse_r128_gain(s: &str) -> Option<f32> {
    // Opus R128_TRACK_GAIN: Q7.8 固定點，單位 1/256 dB，參考響度 -23 LUFS
    // 實際增益 = (int16 值 / 256.0) + 5.0 (EBU R128 -23 LUFS 對齊 ReplayGain -18 LUFS)
    // 注意：解碼器已自動套用 header output_gain，此處僅補上 R128→ReplayGain 基準差
    s.parse::<i16>().ok().map(|v| v as f32 / 256.0 + 5.0)
        .filter(|&v| v.is_finite() && v >= -60.0 && v <= 60.0)
}

fn parse_peak(s: Option<&String>) -> Option<f32> {
    // 格式："0.95"、"1.0"、"0.89"
    // 驗證：0 < peak <= 2.0（理論上不超過 1.0，留容差），過濾 NaN/inf
    s?.trim().parse::<f32>().ok()
        .filter(|&v| v.is_finite() && v > 0.0 && v <= 2.0)
}
```

**MP4 freeform 鍵名映射：**

lofty/ffprobe 回傳的 MP4 freeform 標籤鍵為完整形式（如 `----:com.apple.iTunes:replaygain_track_gain`）。解析時以 `replaygain_` 為關鍵字提取短名稱，統一映射至共同 RG 欄位：

```rust
// 將完整鍵名轉為短名
let short_key = full_key.split(':').last().unwrap_or(full_key);
if short_key.starts_with("replaygain_") {
    tags.insert(short_key.to_string(), value);
}
```

### lofty 0.9 實際取值方式（四格式統一）

**lofty 0.9 `ItemKey` 對照表（核對自 `lofty-0.9.0/src/tag/item.rs`）：**

| 格式 | 曲目增益 | 曲目峰值 | 專輯增益 | 專輯峰值 | 備註 |
|------|----------|----------|----------|----------|------|
| ID3v2.4 (TXXX) | `ReplayGainTrackGain` | `ReplayGainTrackPeak` | `ReplayGainAlbumGain` | `ReplayGainAlbumPeak` | 專用 `ItemKey` |
| APEv2 | `REPLAYGAIN_TRACK_GAIN` | `REPLAYGAIN_TRACK_PEAK` | `REPLAYGAIN_ALBUM_GAIN` | `REPLAYGAIN_ALBUM_PEAK` | 專用 `ItemKey` |
| Vorbis Comment | `REPLAYGAIN_TRACK_GAIN` | `REPLAYGAIN_TRACK_PEAK` | `REPLAYGAIN_ALBUM_GAIN` | `REPLAYGAIN_ALBUM_PEAK` | 專用 `ItemKey` |
| MP4 (iTunes freeform) | `----:com.apple.iTunes:replaygain_track_gain` | `----:com.apple.iTunes:replaygain_track_peak` | `----:com.apple.iTunes:replaygain_album_gain` | `----:com.apple.iTunes:replaygain_album_peak` | 需處理 `Unknown` 鍵，以 `replaygain_` 提取短名 |
| Opus | `R128_TRACK_GAIN` (Q7.8) | — | `R128_ALBUM_GAIN` | — | Opus 無峰值標籤，`output_gain` 由 FFmpeg 解碼器自動套用一次 |

**解析策略（lofty 0.9）：**

1. **ID3/APE/Vorbis**：直接用 `tag.get_string(&ItemKey::ReplayGainTrackGain)` 等專用 `ItemKey` 取值（lofty 0.9 提供 `get_string`/`get_item_ref`）
2. **MP4 freeform**：lofty 將未知鍵歸類為 `ItemKey::Unknown(full_key)`，需遍歷 `tag.items()` 擷取 `Unknown` 並以 `replaygain_` 關鍵字提取
3. **Opus R128**：`R128_TRACK_GAIN` / `R128_ALBUM_GAIN` 為 `ItemKey::Unknown`，同 MP4 處理；`parse_r128_gain` 返回 `Option<f32>`（Q7.8 → dB + 5 dB）；峰值存 `None`
4. **統一流程**：先收集 `HashMap<String, String>`，再經共同解析函數 `parse_gain_db` / `parse_r128_gain` / `parse_peak`
5. **ffprobe 後備**：lofty 讀取失敗（回傳 `None`）時呼叫 ffprobe JSON 再同樣流程

**注意**：lofty 成功讀取標籤時不會因缺少 RG 而觸發 ffprobe 後備；標籤預算超限（單欄 >4 KB 或總長 >16 KB）直接拒絕整檔（`ScanResult::Rejected`），不進入 ffprobe 後備；ffprobe 後備僅在 lofty 讀取失敗或檔案 >50 MB 時觸發（`!lofty_ok`），成功讀取但沒有 RG 欄位時保留缺值（`None`），不再呼叫 ffprobe。

**Unknown 鍵處理細節**：
- lofty 回傳的 `ItemKey::Unknown(full_key)` 保留原始大小寫
- 解析前統一轉為 ASCII 小寫（`full_key.to_ascii_lowercase()`），再以 `replaygain_` 關鍵字提取短名
- 此舉確保 MP4 `----:com.apple.iTunes:REPLAYGAIN_TRACK_GAIN` 等大小寫變體能正確匹配

**寫入 `NewSong`：** `upsert_song` 參數表加入 4 個 `Option<f32>`。

### 3. 播放模式與設定 (`models.rs`、`db.rs`)

**新增 enum：**

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
    Auto,
}

impl Default for ReplayGainMode {
    fn default() -> Self { ReplayGainMode::Track }
}
```

**`AppConfig` 新增欄位：**

```rust
pub replaygain_mode: ReplayGainMode,
pub volume_normalization: VolumeNormalization, // "replaygain" | "peak" | "off"
pub rg_preamp_has: f32,      // 有 ReplayGain 的前級（預設 0.0 dB）
pub rg_preamp_none: f32,     // 無 ReplayGain 的前級（預設 -6.0 dB）
```

**`load_config` / `save_config_kv`：** 處理新 key。

### 4. EqProcessor 整合 (`eq.rs`)

**`EqParams` 新增欄位：**

```rust
pub rg_preamp_has: f32,      // 有 ReplayGain 的前級（預設 0.0 dB）
pub rg_preamp_none: f32,     // 無 ReplayGain 的前級（預設 -6.0 dB）
pub rg_mode: ReplayGainMode, // 當前模式
pub rg_peak: Option<f32>,    // 當前軌的 peak 值（用於防削波）
```

**`EqProcessor` 結構新增欄位：**

```rust
rg_preamp_has: f32,
rg_preamp_none: f32,
rg_mode: ReplayGainMode,
volume_norm_mode: VolumeNormalization,
rg_track_gain_db: Option<f32>,
rg_track_peak: Option<f32>,
rg_album_gain_db: Option<f32>,
rg_album_peak: Option<f32>,
has_rg_track: bool,
has_rg_album: bool,
has_rg: bool,               // 新增：當前軌是否有 ReplayGain（供 publish 讀取）
is_album_playback_context: bool,
current_rg_preamp_db: f32,
current_rg_source: String,
```

**`EqProcessor::new` 初始化：**

```rust
Self {
    // ...既有欄位
    rg_preamp_has: 0.0,
    rg_preamp_none: -6.0,
    rg_mode: ReplayGainMode::Track,
    volume_norm_mode: VolumeNormalization::ReplayGain,
    rg_track_gain_db: None,
    rg_track_peak: None,
    rg_album_gain_db: None,
    rg_album_peak: None,
    has_rg_track: false,
    has_rg_album: false,
    has_rg: false,
    is_album_playback_context: false,
    current_rg_preamp_db: 0.0,
    current_rg_source: "Unknown".to_string(),
    }
```

**`EqProcessor::refresh()` 修改：**

```rust
fn refresh(&mut self) {
    let v = self.shared.version();
    if v == self.seen { return; }
    self.seen = v;
    let params = self.shared.get();

    // 決定 norm_gain 來源與前級
    // 防削波邏輯：先合併 RG 增益與 RG 前級，再套用峰值限制
    // RG 前級不受 EQ enabled 影響；EQ 前級由 params.enabled 控制
    match self.volume_norm_mode {
        VolumeNormalization::Peak => {
            // 峰值正規化模式：既有邏輯
            let eq_preamp = if params.enabled { db_to_linear(params.preamp_db) } else { 1.0 };
            self.gain_target = self.norm_gain * eq_preamp;
            self.has_rg = false;
            self.current_rg_preamp_db = params.preamp_db; // 供顯示用，不影響增益
            self.current_rg_source = "Peak".to_string();
        }
        VolumeNormalization::Off => {
            // 完全關閉：不套用任何增益與前級
            let eq_preamp = if params.enabled { db_to_linear(params.preamp_db) } else { 1.0 };
            self.gain_target = 1.0 * eq_preamp;
            self.has_rg = false;
            self.current_rg_preamp_db = 0.0;
            self.current_rg_source = "Off".to_string();
        }
        VolumeNormalization::ReplayGain => {
            // ReplayGain 模式：統一選取增益 dB、峰值、來源標記
            // RG_Off 特殊處理：單位增益 + EQ 前級，不經任何 RG 前級
            if matches!(self.rg_mode, ReplayGainMode::Off) {
                let eq_preamp = if params.enabled { db_to_linear(params.preamp_db) } else { 1.0 };
                self.gain_target = 1.0 * eq_preamp;
                self.has_rg = false;
                self.current_rg_preamp_db = 0.0;
                self.current_rg_source = "RG_Off".to_string();
            } else {
                let (selected_gain_db, selected_peak, rg_source, has_rg) = match self.rg_mode {
                    ReplayGainMode::Track => {
                        if self.has_rg_track {
                            (self.rg_track_gain_db, self.rg_track_peak, "RG_Track".to_string(), true)
                        } else {
                            // Track 無標籤：標記為無 RG，前級稍後套用 rg_preamp_none
                            (None, None, "RG_None".to_string(), false)
                        }
                    }
                    ReplayGainMode::Album => {
                        if self.has_rg_album {
                            (self.rg_album_gain_db, self.rg_album_peak, "RG_Album".to_string(), true)
                        } else if self.has_rg_track {
                            // 專輯增益缺失：回退曲目增益
                            (self.rg_track_gain_db, self.rg_track_peak, "RG_Track_Fallback".to_string(), true)
                        } else {
                            // 無標籤
                            (None, None, "RG_None".to_string(), false)
                        }
                    }
                    ReplayGainMode::Auto => {
                        let is_album_ctx = self.is_album_playback_context;
                        if is_album_ctx && self.has_rg_album {
                            (self.rg_album_gain_db, self.rg_album_peak, "RG_Album".to_string(), true)
                        } else if self.has_rg_track {
                            // 非專輯情境或專輯增益缺失：回退曲目增益
                            let source = if is_album_ctx { "RG_Track_Fallback".to_string() } else { "RG_Track".to_string() };
                            (self.rg_track_gain_db, self.rg_track_peak, source, true)
                        } else {
                            // 無標籤
                            (None, None, "RG_None".to_string(), false)
                        }
                    }
                    _ => unreachable!(), // Off 已在上方處理
                };

                // 計算請求增益（線性）與 RG 前級（dB）
                let (requested_gain_linear, rg_preamp_db) = if has_rg {
                    // 有標籤：選取增益 + 有標籤前級
                    let gain_with_preamp = selected_gain_db.unwrap_or(0.0) + params.rg_preamp_has;
                    (db_to_linear(gain_with_preamp), params.rg_preamp_has)
                } else {
                    // 無標籤：單位增益 + 無標籤前級
                    (db_to_linear(params.rg_preamp_none), params.rg_preamp_none)
                };

                // 防削波：僅當有峰值時限制
                let norm_gain_final = if let Some(peak) = selected_peak {
                    let max_gain = 1.0 / peak.max(0.0001);
                    requested_gain_linear.min(max_gain)
                } else {
                    requested_gain_linear
                };

                // EQ 前級（僅受 params.enabled 控制，不影響 RG 前級）
                let eq_preamp = if params.enabled { db_to_linear(params.preamp_db) } else { 1.0 };
                self.gain_target = norm_gain_final * eq_preamp;
                self.has_rg = has_rg;
                self.current_rg_preamp_db = rg_preamp_db; // 供狀態列顯示
                self.current_rg_source = rg_source; // 供狀態列顯示來源
            }
        }
    };
    // ... 既有濾波鏈更新邏輯
}
```

**`EqProcessor` 新增方法：**

```rust
impl EqProcessor {
    // 由 PlaybackCore 在軌切換、模式切換時呼叫
    pub fn set_rg_context(&mut self, track_gain: Option<f32>, track_peak: Option<f32>,
                          album_gain: Option<f32>, album_peak: Option<f32>,
                          rg_mode: ReplayGainMode, volume_norm_mode: VolumeNormalization,
                          is_album_playback: bool) {
        self.rg_mode = rg_mode;
        self.volume_norm_mode = volume_norm_mode;
        self.rg_track_gain_db = track_gain;
        self.rg_track_peak = track_peak;
        self.rg_album_gain_db = album_gain;
        self.rg_album_peak = album_peak;
        self.has_rg_track = track_gain.is_some();
        self.has_rg_album = album_gain.is_some();
        self.is_album_playback_context = is_album_playback;

        // Peak 模式需同步更新 norm_gain（由既有峰值正規化邏輯計算）
        // 實作：呼叫者在 load_at/prepare_track 取得 peak 後，依 volume_norm_mode 計算 norm_gain 並更新
        // - Peak 模式：norm_gain = 0.89 / peak.clamp(0.05, 6.0) （既有邏輯）
        // - ReplayGain/Off 模式：不使用 norm_gain（refresh 內各自分支處理）
        // 此處僅使快取失效，具體 norm_gain 更新由呼叫者在 set_rg_context 後同步完成

        // 立即重新計算增益（使快取失效並觸發 refresh）
        self.seen = 0; // 強制下次 refresh 重新計算
    }
}
```

**Peak 模式 norm_gain 同步完整方案：**

```rust
// 在 load_at / prepare_track / 自然換軌後，呼叫者同步更新：
fn sync_peak_norm_gain(engine: &mut AudioEngine, peak: f32, volume_norm_mode: VolumeNormalization) {
    if volume_norm_mode == VolumeNormalization::Peak {
        let norm_gain = if peak > 0.0001 { 
            (0.89 / peak).clamp(0.05, 6.0) 
        } else { 1.0 };
        // 使用 EqProcessor.set_norm_gain（避免重建處理器，保留平滑狀態）
        if let Ok(mut eq) = engine.core.eq_processor.lock() {
            if let Some(p) = eq.as_mut() {
                p.set_norm_gain(norm_gain);
            }
        }
    }
}
```

**EqProcessor 新增 norm_gain setter：**

```rust
impl EqProcessor {
    pub fn set_norm_gain(&mut self, norm_gain: f32) {
        self.norm_gain = norm_gain;
        self.seen = 0; // 觸發 refresh 重算
    }
}
```

**Peak 模式完整行為定義：**
- **長檔**：無 PCM 峰值掃描，`norm_gain = 1.0`（不做峰值正規化）
- **模式切換**：切換至 Peak 時，依**該軌已保存的 PCM `norm_gain`**（載入/交接時保存）交給 `set_norm_gain`；切換離開 Peak 時，不再使用 `norm_gain`（refresh 內各自分支處理）
- **長檔**：無 PCM 峰值掃描，`norm_gain = 1.0`（不做峰值正規化）
- **後段正規化**：Peak 模式下 `EqParams.normalize = true`，但 `refresh()` 內 Peak 分支已完整計算 `gain_target`，**後段不再重複乘入** `norm_gain`（既有 `apply_dsp_block` 的 `clamp(-1.0, 1.0)` 作為最後防線）

**載入/交接時保存 PCM `norm_gain`：**
```rust
// 短檔 load_at_cmd / player_prepare_cmd 取得 peak 後：
let pcm_norm_gain = if peak > 0.0001 { (0.89 / peak).clamp(0.05, 6.0) } else { 1.0 };
// 保存至 TrackChainItem / PreparedTrack 的 norm_gain 欄位
item.norm_gain = pcm_norm_gain;

// 自然換軌交接時：從當前軌取得保存的 norm_gain
let saved_norm_gain = cur.norm_gain;

// 模式切換至 Peak 時：使用保存值
engine.set_norm_gain(saved_norm_gain);
```

**EqProcessor 新增 norm_gain setter：**

```rust
impl EqProcessor {
    pub fn set_norm_gain(&mut self, norm_gain: f32) {
        self.norm_gain = norm_gain;
        self.seen = 0; // 觸發 refresh 重算
    }
}
```

**`PlaybackCore` 需在軌切換、模式切換、載入時更新 `EqProcessor`：**

在 `sync_identity()`、`set_rg_mode()`、`load_at()`、`prepare_track()` 後，呼叫 `eq_processor.lock().unwrap().as_mut().map(|p| p.set_rg_context(...))`。

### 5.1 載入路徑與 RG Context 設定

**短檔（記憶體軌）載入流程：**
```rust
// Tauri command (commands.rs: player_load / player_preload)
async fn player_load_cmd(song_id: i64, ...) -> Result<(), String> {
    // 1. Command 執行緒查 DB 取得 RG 4 欄位（song_id=0 表示臨時播放，不查 DB，傳 None）
    let rg = if song_id == 0 {
        ReplayGainData { track_gain: None, track_peak: None, album_gain: None, album_peak: None }
    } else {
        db.get_replaygain(song_id)?
    };
    
    // 2. 構造 PlayerCommand 攜帶 RG 資料
    let cmd = PlayerCommand::Load {
        path, song_id, position_ms, token,
        rg_track_gain: rg.track_gain,
        rg_track_peak: rg.track_peak,
        rg_album_gain: rg.album_gain,
        rg_album_peak: rg.album_peak,
    };
    player_tx.send(cmd).await?;
    Ok(())
}
```

**長檔（串流軌）載入流程（修正 C3，配合既有架構）：**
```rust
// Tauri command (commands.rs: player_prepare / player_preload)
// player_prepare：前端右鍵開啟或重新開啟時接進度用，發送 PlayerCommand::Prepare
// 由 AudioEngine 背景執行緒執行 load_at(..., false)；RG 同樣在 command 查 DB 後帶入
async fn player_prepare_cmd(song_id: i64, position_ms: i64, ...) -> Result<(), String> {
    // 1. Command 執行緒查 DB 取得 RG 4 欄位（song_id=0 為臨時播放）
    let rg = if song_id == 0 {
        ReplayGainData { track_gain: None, track_peak: None, album_gain: None, album_peak: None }
    } else {
        db.get_replaygain(song_id)?
    };
    
    // 2. 構造 PlayerCommand::Prepare 攜帶 RG 資料（而非私有 PrepareRequest）
    // AudioEngine 接收後在背景執行緒執行 load_at(path, song_id, position_ms, token, false)
    let cmd = PlayerCommand::Prepare {
        path, song_id, position_ms, token,
        rg_track_gain: rg.track_gain,
        rg_track_peak: rg.track_peak,
        rg_album_gain: rg.album_gain,
        rg_album_peak: rg.album_peak,
    };
    player_tx.send(cmd).await?;
    Ok(())
}

// player_preload (SetNext)：無縫切歌預載，發送 PlayerCommand::SetNext
// NextCoordinator 背景執行緒建立 PrepareRequest (含 generation) 執行 prepare_track
// RG 同樣在 player_set_next command 查 DB 後帶入 SetNext 指令
async fn player_set_next_cmd(song_id: i64, ...) -> Result<(), String> {
    let rg = if song_id == 0 {
        ReplayGainData { track_gain: None, track_peak: None, album_gain: None, album_peak: None }
    } else {
        db.get_replaygain(song_id)?
    };
    let cmd = PlayerCommand::SetNext {
        path, song_id, token,
        rg_track_gain: rg.track_gain,
        rg_track_peak: rg.track_peak,
        rg_album_gain: rg.album_gain,
        rg_album_peak: rg.album_peak,
    };
    player_tx.send(cmd).await?;
    Ok(())
}
```

**自然換軌（播放結束自動下一首）：**
```rust
// AudioEngine 實際換軌交接點：舊尾音淡出完成、新軌準備就緒、開始輸出前
// 注意：poll_completion 僅預備完成入槽，並非實際換軌；實際交接在新軌開始輸出前
engine.set_rg_context(new_track_rg..., rg_mode, volume_norm_mode, is_album_ctx);
```

**跨執行緒資料傳遞方案：**
- **DB 查詢責任**：統一在 Tauri command 執行緒查詢 DB（`commands.rs` 入口：`player_load`/`player_preload`/`player_prepare`/`player_set_next`），不由 AudioEngine 直接查 DB
- **指令傳遞**：`PlayerCommand::Load/Prepare/SetNext` 全部新增 4 個 RG 欄位（`rg_track_gain`, `rg_track_peak`, `rg_album_gain`, `rg_album_peak`），command 查 DB 後帶入指令
- **背景準備請求**：`PrepareRequest` 結構體新增 4 個 RG 欄位，`AudioEngine` 背景執行緒接收時直接用
- **Seek 處理**：`PlayerCommand::Seek` **不查 DB**，沿用當前軌 RG 資料（已在 `TrackChainItem` / `PreparedTrack` 中）；查無歌曲時回傳錯誤，不設定 RG
- **EqProcessor 更新**：`set_rg_context()` 由 `AudioEngine` 在音訊執行緒呼叫，確保執行緒安全（`Mutex<EqProcessor>`）

**實際 command 入口（`commands.rs`）：**
- `player_load` / `player_preload` / `player_prepare` / `player_set_next`：查 DB 取得 RG 4 欄位（`song_id=0` 回傳四個 `None`）→ 構造 `PlayerCommand::Load` / `PlayerCommand::Prepare` / `PlayerCommand::SetNext` 帶入
- `player_seek`：**不查 DB**，沿用當前軌 RG → 構造 `PlayerCommand::Seek` 帶入

### 5.2 `sync_identity()` 更新 EqProcessor（自然換軌、手動切歌時）

**`TrackChainItem` 新增欄位：**

```rust
pub replaygain_track_gain: Option<f32>,
pub replaygain_track_peak: Option<f32>,
pub replaygain_album_gain: Option<f32>,
pub replaygain_album_peak: Option<f32>,
```

**`PreparedTrack` / `TrackData::Memory`：** 同步包含 4 個欄位。

**`sync_identity()` 更新 EqProcessor：**

```rust
// 取得當前軌的 ReplayGain 資訊
let (track_gain, track_peak, album_gain, album_peak) = (
    cur.replaygain_track_gain,
    cur.replaygain_track_peak,
    cur.replaygain_album_gain,
    cur.replaygain_album_peak,
);

// 判斷專輯播放上下文
// 專輯播放上下文來源：前端歌單排序模式、播放模式、當前軌專輯、佇列下一首專輯
// 傳遞方式：前端在 set_rg_mode / set_volume_normalization 時攜帶 is_album_context 參數
// 更新時機：模式切換、切歌、歌單排序變更、佇列更新時
// 判斷邏輯：is_album_context 為 true 且當前軌有專輯增益時使用專輯增益
// 註：不綁定 PlayMode::All；Sequence/Random 模式下若前端判定為專輯播放上下文同樣生效
let is_album_playback = self.is_album_playback_context; // 由前端經指令更新的欄位

// 更新 EqProcessor
if let Ok(mut eq) = self.eq_processor.lock() {
    if let Some(p) = eq.as_mut() {
        p.set_rg_context(
            track_gain, track_peak,
            album_gain, album_peak,
            self.rg_mode,
            self.volume_norm_mode,
            is_album_playback,
        );
    }
}
```

**`set_rg_mode()` / `set_volume_normalization()` 指令處理：** 同步更新 `self.rg_mode`、`self.volume_norm_mode` 並呼叫 EqProcessor 更新（強制 seen=0 觸發重算）。

### 6. 狀態列顯示 (`EngineSnapshot`、`models.rs`)

**`EngineSnapshot` 新增欄位：**

```rust
pub applied_replaygain_db: Option<f32>, // 實際套用的 ReplayGain 增益（含防削波限制後）
pub applied_preamp_db: f32,             // 實際套用的前級
pub has_replaygain: bool,               // 當前軌是否有 ReplayGain
pub rg_mode: ReplayGainMode,            // 當前模式
pub volume_norm_mode: VolumeNormalization, // 正規化模式
pub rg_source: String,                  // 實際選取的 RG 來源
```

**`AudioEngine::publish()` 更新：**

```rust
// 從 EqProcessor 取得實際套用值（已含防削波限制）
// 注意：EqProcessor 欄位需提供唯讀 accessor 或設為 pub(crate)
let eq_proc = self.core.eq_processor.lock().unwrap();
let (applied_gain, applied_preamp, has_rg, rg_mode, vol_norm_mode, rg_source) = if let Some(p) = eq_proc.as_ref() {
    // 實際增益 = gain_target / EQ前級（已含防削波）
    let eq_params = self.core.eq_shared.get();
    let eq_preamp = if eq_params.enabled { db_to_linear(eq_params.preamp_db) } else { 1.0 };
    let actual_gain = if eq_preamp > 0.0 { p.gain_target() / eq_preamp } else { p.gain_target() };
    let actual_gain_db = 20.0 * actual_gain.log10();
    
    // 實際套用的 RG 前級：取 EqProcessor 記錄的 current_rg_preamp_db
    let applied_preamp = p.current_rg_preamp_db();
    
    // 實際選取的 RG 來源：直接使用 refresh 計算出的 current_rg_source
    let has_rg = p.has_rg();
    let rg_source = p.current_rg_source().clone();
    
    (Some(actual_gain_db), applied_preamp, has_rg, p.rg_mode(), p.volume_norm_mode(), rg_source)
} else {
    (None, 0.0, false, ReplayGainMode::Track, VolumeNormalization::ReplayGain, "Unknown".to_string())
};

s.applied_replaygain_db = applied_gain;
s.applied_preamp_db = applied_preamp;
s.has_replaygain = has_rg;
s.rg_mode = rg_mode;
s.volume_norm_mode = vol_norm_mode;
s.rg_source = rg_source; // 新增：實際選取的 RG 來源
```

**前端顯示邏輯：**
- `volume_norm_mode == Off` → 顯示「音量正規化：關閉」
- `volume_norm_mode == Peak` → 顯示 `套用增益: +2.5 dB (峰值正規化 + 前級 0 dB)`（或實際峰值增益值）
- `volume_norm_mode == ReplayGain` 且 `rg_source == "RG_Track"` → 顯示 `套用增益: +2.5 dB (ReplayGain 曲目 + 前級 0 dB)`
- `volume_norm_mode == ReplayGain` 且 `rg_source == "RG_Album"` → 顯示 `套用增益: +2.5 dB (ReplayGain 專輯 + 前級 0 dB)`
- `volume_norm_mode == ReplayGain` 且 `rg_source == "RG_Track_Fallback"` → 顯示 `套用增益: +2.5 dB (ReplayGain 專輯回退曲目 + 前級 0 dB)`
- `volume_norm_mode == ReplayGain` 且 `rg_source == "RG_Off"` → 顯示 `套用增益: 0.0 dB (ReplayGain 關閉)`
- `volume_norm_mode == ReplayGain` 且 `rg_source == "RG_None"` → 顯示 `套用增益: -6.0 dB (無 ReplayGain 前級)`
- 若有峰值限制，可顯示 `（已限制峰值）`

### 7. 防削波細節

**計算公式：**

```
requested_gain_linear = 10^(rg_gain_db / 20) * 10^(preamp_db / 20)
max_gain_linear = 1.0 / peak
actual_gain_linear = min(requested_gain_linear, max_gain_linear)
```

**套用位置：** `EqProcessor::refresh()` 計算 `gain_target` 時；`apply_dsp_block` / `apply_dsp_block_post` 的正規化步驟已有 `clamp(-1.0, 1.0)` 作為最後防線。

---

## IPC 指令契約變更

**IPC 指令契約變更**

### 新增/修改指令

| 指令 | 參數 | 回傳 | 說明 |
|------|------|------|------|
| `set_replaygain_mode` | `{ mode: "off" \| "track" \| "album" \| "auto", isAlbumContext?: boolean }` | `()` | 設定 ReplayGain 模式，可選攜帶專輯上下文 |
| `set_volume_normalization` | `{ mode: "replaygain" \| "peak" \| "off", isAlbumContext?: boolean }` | `()` | 設定音量正規化模式（互斥），可選攜帶專輯上下文 |
| `set_rg_preamp_has` | `{ db: number }` | `()` | 設定有 RG 檔案的前級 |
| `set_rg_preamp_none` | `{ db: number }` | `()` | 設定無 RG 檔案的前級 |
| `set_album_context` | `{ isAlbumContext: boolean }` | `()` | 設定專輯播放上下文（排序/佇列/切歌時由前端呼叫） |

**DTO 定義範例（Rust）：**

```rust
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetReplayGainMode { pub mode: ReplayGainMode, pub is_album_context: Option<bool> }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetVolumeNormalization { pub mode: VolumeNormalization, pub is_album_context: Option<bool> }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRgPreamp { pub db: f32 }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAlbumContext { pub is_album_context: bool }
```

**指令處理邏輯（含驗證契約，修正 SE2）：**

- `set_replaygain_mode` / `set_volume_normalization`：更新 `rg_mode` / `volume_norm_mode`，若提供 `isAlbumContext` 則更新 `is_album_playback_context`，並呼叫 `set_rg_context` 觸發當前軌重算（`seen=0` 強制 refresh）。
- `set_album_context`：單獨更新 `is_album_playback_context`，並呼叫 `set_rg_context` 觸發當前軌重算。前端在以下情況呼叫：
  - 播放模式切換（Sequence/Random/All/Shuffle）
  - 歌單排序變更
  - 佇列更新（添加/移除/排序）
  - 切歌（自然播放完畢或手動 Next/Prev）
- 省略 `isAlbumContext` 參數時保留原值。

- **`set_rg_preamp_has` / `set_rg_preamp_none`（前級驗證，修正 SE2）：**
  - 參數 `db: f32` 必須為有限值且在 **−20.0..=+20.0 dB** 範圍內（與 UI Slider 範圍一致）
  - **驗證失敗**：回傳錯誤 `Result<(), String>`，不更新持久化、不觸發 DSP 狀態變更
  - **驗證通過**：持久化至 `app_config`、更新 `EqParams` 對應欄位、呼叫 `EqProcessor` 同步（透過 `seen=0` 強制 refresh）

**前端呼叫範例：**

```typescript
await invoke('set_replaygain_mode', { mode: 'track', isAlbumContext: false });
await invoke('set_volume_normalization', { mode: 'replaygain', isAlbumContext: true });
await invoke('set_rg_preamp_has', { db: 0.0 });
await invoke('set_rg_preamp_none', { db: -6.0 });
await invoke('set_album_context', { isAlbumContext: true });
```

---

## 前端狀態與 UI 變更

### 新增狀態

| 狀態 | 類型 | 用途 |
|------|------|------|
| `rgMode` | `ReplayGainMode` | 當前 ReplayGain 模式 |
| `volumeNormalization` | `VolumeNormalization` | 音量正規化模式 |
| `rgPreampHas` | `number` | 有 RG 前級 |
| `rgPreampNone` | `number` | 無 RG 前級 |
| `appliedReplayGainDb` | `number \| null` | 狀態列顯示用 |
| `hasReplayGain` | `boolean` | 當前軌是否有 RG |
| `volumeNormMode` | `VolumeNormalization` | 正規化模式 |

### UI 元件

1. **設定面板 > 播放品質**（掛載於 `src/player/Tools.tsx`）：
   - Radio group：音量正規化（ReplayGain / 峰值正規化 / 關閉）
   - 當選 ReplayGain 時顯示：
     - Select：模式（關閉 / 曲目 / 專輯 / 自動）
     - Slider：有 RG 前級（−20 到 +20 dB，預設 0）
     - Slider：無 RG 前級（−20 到 +20 dB，預設 -6）

2. **狀態列/正在播放區**（`src/player/Shell.tsx` 底部）：
  - 顯示 `套用增益: +2.5 dB (ReplayGain 曲目 + 前級 0 dB)` 或 `套用增益: -6.0 dB (無 ReplayGain 前級)`
  - 無 RG 檔案時顯示「無 ReplayGain 前級」
  - 音量正規化關閉時顯示「音量正規化：關閉」
  - 若有峰值限制，可顯示 `（已限制峰值）`

### 3.1 設定遷移：舊 `normalize` → 新 `volume_normalization` + 雙前級

**現況**：`app_config.session` 中的 `normalize: boolean` 與 `playerSetNormalize(enabled: boolean)` 指令

**遷移策略**：
- 啟動時讀取 `session.normalize`：
  - `normalize: true` → `volume_normalization = "peak"`（保持既有峰值正規化行為）
  - `normalize: false` → `volume_normalization = "off"`
- 新增 `app_config` keys（統一持久化位置，不再分散在 `session`）：
  - `volume_normalization` (enum: "replaygain" | "peak" | "off")
  - `replaygain_mode` (enum: "off" | "track" | "album" | "auto")
  - `rg_preamp_has` (f32, default 0.0)
  - `rg_preamp_none` (f32, default -6.0)
- 相容處理：舊 `session.eqEnabled` / `session.preamp` 保持不變
- 遷移邏輯（啟動時 `load_config` 執行）：
  - 讀取新 keys，若存在直接使用
  - 新 keys 不存在時，遷移舊 `session.normalize`：
    - `normalize: true` → `volume_normalization = "peak"`
    - `normalize: false` → `volume_normalization = "off"`
    - 遷移完成後刪除舊 `session.normalize`（避免重複遷移）
  - `replaygain_mode` 預設 "track"，`rg_preamp_has` 預設 0.0，`rg_preamp_none` 預設 -6.0
- 舊指令 `SetNormalize(enabled: bool)`：保留相容但標記棄用，內部轉接為：
  - `enabled: true` → `set_volume_normalization({ mode: "peak" })`
  - `enabled: false` → `set_volume_normalization({ mode: "off" })`
- `load_config` 回傳物件新增四個欄位：
  - `volume_normalization: "replaygain" | "peak" | "off"`
  - `replaygain_mode: "off" | "track" | "album" | "auto"`
  - `rg_preamp_has: f32`
  - `rg_preamp_none: f32`
- UI：Tools.tsx 提供 Radio 選擇三種正規化模式，ReplayGain 時顯示模式 Select 與雙前級 Slider

**Shell.tsx 啟動恢復邏輯更新（含驗證，修正 SE2）：
```typescript
// 原：const saved = parseSession(raw); await playerSetNormalize(saved.normalize);
// 新：使用既有 loadConfig() API 包裝，回傳型別包含四個新欄位
// 注意：設定恢復也需經過相同驗證，不合法值不得更新 DSP
const config = await loadConfig();
let volNormMode = config.volume_normalization ?? "off";
let rgMode = config.replaygain_mode ?? "track";
await invoke('set_volume_normalization', { mode: volNormMode });
await invoke('set_replaygain_mode', { mode: rgMode });
// 前級驗證：有限值且 −20..+20 dB；不合法時回傳錯誤、保留原狀態
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));
if (Number.isFinite(config.rg_preamp_has) && config.rg_preamp_has >= -20 && config.rg_preamp_has <= 20) {
    await invoke('set_rg_preamp_has', { db: config.rg_preamp_has });
}
if (Number.isFinite(config.rg_preamp_none) && config.rg_preamp_none >= -20 && config.rg_preamp_none <= 20) {
    await invoke('set_rg_preamp_none', { db: config.rg_preamp_none });
}
```

### CSS 規則（使用 CSS 變數）

```css
.rg-badge {
  background: var(--card);
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 2px 8px;
  font-size: 12px;
  color: var(--muted-foreground);
}

.rg-badge.has-rg { color: var(--accent); }
.rg-badge.no-rg { color: var(--warn); }
```

---

## 設計待確認事項

| 編號 | 事項 | 決定（已確認） | 理由 | 確認來源 |
|------|------|---------------|------|----------|
| Q1 | Auto 模式的「專輯播放」判定邏輯 | 專輯播放上下文：整張專輯連續播放、或歌單按專輯排序時；非專輯情境用曲目增益 | 符合 P1-playback-quality/Design.md:65「依專輯排序時用專輯增益」；不等同 PlayMode::All | 使用者確認：依建議（2026-11-25） |
| Q2 | Opus R128_GAIN 轉換公式是否加 5 dB | **是**，加 5 dB（-23 LUFS 對齊 -18 LUFS）；Opus header output_gain 播放層另行疊加 | 參考 opus-tools/mpv 實作與 EBU R128 標準 | 使用者確認：依建議（2026-11-25） |
| Q3 | MP4 freeform 標籤鍵名映射 | 完整鍵 `----:com.apple.iTunes:replaygain_*` 取短名 `replaygain_*` 映射 | 採用互通慣例；lofty/ffprobe 回傳完整鍵，解析時統一提取 | 使用者確認：依建議（2026-11-25） |
| Q4 | 沒有 peak 值時防削波策略 | 無 peak 不做預先限制，保留末端限幅，不保證無削波 | RG 峰值標籤非強制；既有短檔從 PCM 算 peak、長檔固定 1.0，策略不同 | 使用者確認：依建議（2026-11-25） |
| Q5 | 專輯增益缺失時回退策略 | Album 模式缺 album_gain 回退 track_gain；Auto 同理；兩者皆缺才用無 RG 前級 | 避免無增益可用；符合 ReplayGain 規格回退建議 | 使用者確認：依建議（2026-11-25） |

---

## 驗收條件對照

| AC 編號 | Planning 條件 | 設計對應 | 測試方式 |
|---------|---------------|----------|----------|
| AC1 | 掃描讀取 ReplayGain 標籤並寫入 songs 欄位 | §2 掃描解析 + §1 DB 欄位 | 單元測試：建立帶 RG 標籤測試檔，掃描後查 DB 4 欄位正確 |
| AC2 | 曲目／專輯／自動模式切換正確套用增益 | §4 EqProcessor.refresh + §5 sync_identity | 整合測試：播放同專輯兩首歌，切模式驗證套用增益差異 |
| AC3 | 有 RG 標籤的兩首歌音量明顯不同；切到曲目模式後聽起來接近 | §4 gain_target 計算 + 平滑 | 手動測試：準備兩首增益差 > 6 dB 的測試檔，聽感驗證 |
| AC4 | 狀態列顯示目前套用的增益 | §6 EngineSnapshot 新增欄位 | 前端測試：播放有/無 RG 檔案，檢查狀態列文字 |
| AC5 | 沒有標籤的檔案套用「無 ReplayGain 前級」 | §4 has_rg=false 分支 | 單元測試：無 RG 檔案播放，EqProcessor gain_target 等於 `db_to_linear(rg_preamp_none) * eq_preamp` |
| AC6 | 與峰值正規化互斥 | §3 volume_normalization 設定 + EqParams.normalize 互斥 | 整合測試：開啟 ReplayGain 時 peak normalize 自動關閉，反之亦然 |
| AC7 | 長檔串流也能套用 ReplayGain | §5 command 查 DB、PlayerCommand 攜帶 RG + §4 同樣流程 | 整合測試：>15 分鐘測試檔，驗證實際套用增益與預期一致（含防削波） |
| AC8 | `cargo test --release` 全過 | 所有新增測試通過 | CI 執行 |
| AC9 | `npx tauri build` 成功 | 無編譯錯誤 | 本地建置 |

---

## 風險對策表

| 風險 | 可能性 | 影響 | 對策 |
|------|--------|------|------|
| lofty/ffprobe 讀不到某些格式的 RG 標籤 | 中 | 部分檔案無 RG 資料 | 多格式支援（ID3/Vorbis/APE/MP4/Opus），ffprobe 後備；缺失記錄 ScanError 不阻斷掃描 |
| Opus R128_GAIN 單位轉換錯誤 | 低 | 增益偏移 5 dB | 單元測試對照已知測試檔；參考 opus-tools 原始碼 |
| Auto 模式專輯判定邏輯不符使用者預期 | 中 | 體驗不一致 | 先以專輯播放上下文實作，收集回饋再細化；文件說明判定邏輯 |
| 防削波導致音量比預期小 | 低 | 使用者以為 RG 沒生效 | 狀態列顯示「已限制峰值」提示 |
| 長檔串流讀取 RG 標籤失敗 | 低 | 長檔無 RG | 掃描階段讀取容器中繼資料，不必解碼整首分析響度 |
| **既有曲庫增量掃描不補入 RG 標籤** | **高** | 舊檔案無 RG 資料 | **確定升級路徑**：1) Tools.tsx 新增「重掃資料夾（強制重讀標籤）」按鈕，掃描時傳 `force_reread_tags=true` 忽略 mtime/size；2) 設定頁新增「全庫補 ReplayGain 標籤」選項，啟動時可選執行，遍歷所有 `songs` 逐檔讀取標籤並更新 4 欄；3) 普通增量掃描保持現狀（mtime/size 未變則跳過），避免影響效能；4) 升級腳本不自動跑全庫，由使用者決定時機，保留歌曲 id、歌單、播放歷史 |
| **Peak 模式 norm_gain 未同步** | 中 | 峰值正規化增益錯誤 | **set_rg_context 或 sync_identity 依 volume_norm_mode 同步更新 norm_gain；refresh 內各分支完整計算** |

---

## 實作順序建議

```mermaid
flowchart TD
  A[DB Migration: ensure_song_columns 加 4 欄] --> B[models.rs: 新增 ReplayGainMode, VolumeNormalization, Song/EngineSnapshot 欄位]
  B --> C[db.rs: upsert_song/song_from_row 處理 4 欄]
  C --> D[scanner.rs: process_single_file 解析 RG 標籤]
  D --> E[eq.rs: EqParams/EqProcessor 新增 RG 相關欄位與邏輯]
  E --> F[playback_pipeline.rs: TrackChainItem/PreparedTrack 加 RG 欄位]
  F --> G[player.rs: load_at/prepare_track 接收 RG 填入 TrackChainItem/PreparedTrack]
  G --> H[player.rs: sync_identity 更新 EqProcessor RG context]
  H --> I[commands.rs: 新增 4 個設定指令]
  I --> J[前端: 設定面板 + 狀態列顯示]
  J --> K[測試: 單元 + 整合 + 手動聽感]
  K --> L[npx tauri build 驗收]
```

---

## 測試案例表

| 測試案例 | 對應 AC | 類型 | 驗證重點 |
|----------|---------|------|----------|
| 掃描 MP3 (ID3 TXXX) 讀取 RG 標籤 | AC1 | 單元 | 4 欄位正確寫入 DB |
| 掃描 FLAC (Vorbis) 讀取 RG 標籤 | AC1 | 單元 | 4 欄位正確寫入 DB |
| 掃描 Opus 讀取 R128_GAIN | AC1 | 單元 | Q7.8 轉 dB + 5 dB 正確；峰值存 NULL |
| 掃描 MP4 讀取 freeform RG | AC1 | 單元 | iTunes 鍵名正確映射為短名 |
| 掃描無 RG 檔案，4 欄為 NULL | AC1 | 單元 | DB 欄位為 NULL |
| 曲目模式播放：套用 track_gain | AC2, AC3 | 整合 | gain_target = db_to_linear(track_gain + preamp_has) → peak limit → × eq_preamp |
| 專輯模式播放：套用 album_gain | AC2 | 整合 | gain_target = db_to_linear(album_gain + preamp_has) → peak limit → × eq_preamp |
| 專輯模式缺 album_gain：回退 track_gain | AC2, AC5 | 整合 | 回退曲目增益及其峰值 |
| Auto 模式專輯情境：套用 album_gain | AC2 | 整合 | 專輯播放上下文時用 album_gain |
| Auto 模式非專輯情境：套用 track_gain | AC2 | 整合 | 非專輯情境用 track_gain |
| Auto 模式缺 album_gain：回退 track_gain | AC2, AC5 | 整合 | 專輯增益缺失回退曲目增益 |
| 無 RG 檔案：套用 rg_preamp_none | AC5 | 整合 | gain_target = db_to_linear(preamp_none) × eq_preamp |
| 有 peak 值：防削波限制增益 | AC3 隱含 | 單元 | peak=0.5, gain=12dB → 限制到線性 2.0（約 6.02 dB, 12dB=3.98>2.0) |
| 無 peak 值：不限制增益 | AC3 隱含 | 單元 | gain=12dB → 直接套用 |
| ReplayGain 與峰值正規化互斥 | AC6 | 整合 | 開啟一個另一個自動關閉 |
| 音量正規化 Off：不套用任何增益 | AC6 | 整合 | gain_target = 1.0 × eq_preamp |
| 長檔 (>15min) 串流套用 RG | AC7 | 整合 | 驗證實際套用增益與預期一致（含防削波） |
| 狀態列顯示正確增益文字 | AC4 | 前端 | `rg_source=RG_Track` 顯示 `+2.5 dB (ReplayGain 曲目 + 前級 0 dB)` |
| 狀態列專輯模式顯示專輯增益 | AC4 | 前端 | `rg_source=RG_Album` 顯示 `+2.5 dB (ReplayGain 專輯 + 前級 0 dB)` |
| 狀態列專輯回退曲目顯示 fallback | AC4 | 前端 | `rg_source=RG_Track_Fallback` 顯示 `+2.5 dB (ReplayGain 專輯回退曲目 + 前級 0 dB)` |
| 狀態列無 RG 顯示「無 ReplayGain 前級」 | AC4, AC5 | 前端 | `volume_norm_mode=ReplayGain` 且 `rg_source=RG_None` 顯示 `-6.0 dB (無 ReplayGain 前級)` |
| 狀態列 Off 顯示「音量正規化：關閉」 | AC4, AC6 | 前端 | `volume_norm_mode=Off` 正確顯示 |
| 狀態列 Peak 顯示峰值正規化 | AC4 | 前端 | `volume_norm_mode=Peak` 顯示峰值正規化增益 |
| 狀態列 RG Off 顯示關閉 | AC4 | 前端 | `volume_norm_mode=ReplayGain` 且 `rg_source=RG_Off` 顯示 `0.0 dB (ReplayGain 關閉)` |
| 狀態列反映峰值限制 | AC4 | 前端 | 有峰值限制時顯示「已限制峰值」 |

---

## 變更檔案清單

| 檔案 | 變更類型 | 說明 |
|------|----------|------|
| `src-tauri/src/db.rs` | 修改 | `ensure_song_columns` 加 4 欄（REAL, nullable）、`upsert_song` 參數、`song_from_row` 讀取、**所有歌曲查詢投影同步擴充 4 欄**（`list_songs`、`search_songs`、`get_song`、`smart_playlist_songs`、`recent_played`、`facet` 統計）、**`extras.rs` 第二份映射同步**（`SONG_COLS` 常數、`song_from_row` 建構式、`NewSong` 插入欄位） |
| `src-tauri/src/models.rs` | 修改 | 新增 `ReplayGainMode`、`VolumeNormalization`、`Song` 4 欄位、`AppConfig` 4 欄位、`EngineSnapshot` 6 欄位（`rg_source`、`current_rg_preamp_db`、`rg_track_gain_db`、`rg_album_gain_db`、`rg_track_peak`、`rg_album_peak`） |
| `src-tauri/src/scanner.rs` | 修改 | `process_single_file` 解析 RG 標籤、新增解析輔助函數、MP4 鍵名映射 |
| `src-tauri/src/eq.rs` | 修改 | `EqParams` 新增 RG 欄位、`EqProcessor` 新增欄位與 `refresh`/`set_rg_context` 邏輯、防削波修正 |
| `src-tauri/src/playback_pipeline.rs` | 修改 | `TrackChainItem`、`PreparedTrack`、`TrackData::Memory` 加 RG 欄位 |
| `src-tauri/src/player.rs` | 修改 | `load_at`/`prepare_track` 接收 RG 填入、`sync_identity` 更新 EqProcessor、`AudioEngine::publish` 填入 EngineSnapshot、模式切換觸發更新 |
| `src-tauri/src/commands.rs` | 修改 | 新增 5 個 Tauri 指令（`player_load`/`player_preload`/`player_prepare`/`player_set_next` 皆查 DB 填入 RG 4 欄位到 `PlayerCommand`、`set_album_context`）、註冊；同步更新 `build.rs` 命令清單、`capabilities/default.json` 允許清單、`main.rs` invoke_handler 註冊，限定 `main` webview |
| `src/player/hooks/usePlayer.ts` | 修改 | 新增設定呼叫 hook |
| `src/player/Tools.tsx` | 修改 | ReplayGain 設定 UI（音量正規化 Radio、模式 Select、前級 Slider） |
| `src/player/Shell.tsx` | 修改 | 狀態列顯示套用增益、正規化模式 |
| `src/types.ts` | 修改 | 對應 Rust 端新增 DTO/Enum |

---

## 回寫 Agents/ 文件規劃

交付前需同步更新：

| Agents 檔案 | 更新內容 |
|-------------|----------|
| `Agents/database.md` | `songs` 表新增 4 個 ReplayGain 欄位說明 |
| `Agents/business-logic.md` | 播放品質章節：ReplayGain 模式、前級、防削波、互斥邏輯 |
| `Agents/service-architecture.md` | 掃描服務新增 RG 解析、播放服務新增 RG context 更新 |

---

## 審查記錄區

### 設計審查（實作前）

| 階段 | 結論 | 日期 | 備註 |
|------|------|------|------|
| Spec | 待審查 | — | |
| Code | 待審查 | — | |
| Security | 待審查 | — | |

### 實作審查（實作後）

| 階段 | 結論 | 日期 | 備註 |
|------|------|------|------|
| Spec | 待審查 | — | |
| Code | 待審查 | — | |
| Security | 待審查 | — | |

### 修正追蹤表（§13.2 格式）

| 來源 | 編號 | 修正動作 | Design.md 對應位置 | 狀態 |
|------|------|----------|-------------------|------|
| — | — | — | — | — |

---

## 版本變更摘要

- **v1 (2026-11-25)**：初版建立，依據 Planning 內容與既有程式碼基準設計
- **v2 (2026-11-25)**：Spec 設計審查修正
  - 修正防削波邏輯：先合併 RG 增益與前級，再套用峰值限制（#1）
  - RG 前級脫鉤 EQ 開關，改由正規化模式決定（#2）
  - 新增 VolumeNormalization::Off 分支，三態完整（#3）
  - 模式切換時觸發當前歌曲增益重選（#4）
  - Album/Auto 模式缺值回退曲目增益（#5）
  - Auto 模式判定改為專輯播放上下文，非 PlayMode::All（#6）
  - 狀態列顯示實際套用增益（含防削波後）、Off 模式、峰值限制提示（#7）
  - 前端掛載位置修正為 `src/player/Tools.tsx`、`src/player/Shell.tsx`（#8）
  - Opus R128 峰值欄位移除（RFC 7845 無定義），output_gain 播放層疊加（#9）
  - MP4 freeform 鍵名映射機制補充（#10）
  - Q4 理由修正：既有峰值正規化策略不同，改為明確 RG 缺值策略（#11）
  - 長檔驗收改為驗證實際套用增益（#12）
  - AC 對應追溯修正：R1/R2→AC1、R3→AC2、R4→AC5、R6→AC6、R7→AC7、狀態列→AC4（#13）
  - Q1-Q5 補確認來源、術語統一為「參考播放器」、移除超出範圍的進階設定（#14）
- **v3 (2026-11-25)**：Spec 設計審查複查修正
  - 修正 ReplayGainMode::Off 直接返回單位增益，跳過 RG 前級（#3）
  - Album/Auto 無 RG 時返回單位增益，不落入無標籤前級（#5）
  - Auto 判定邏輯移除簡化判斷，明列上下文來源/傳遞/更新時機（#6）
  - 狀態列新增 Peak/RG Off/無標籤分支，Peak 模式正確顯示（#7）
  - 測試表刪除「非 1.0」；統一依標籤/前級/峰值算預期有效增益（#12）
  - Opus 解碼器名稱修正為 FFmpeg；output_gain 由解碼器套用一次（#9）
  - 文件版本更新為 v3，變更摘要同步
- **v4 (2026-11-25)**：Spec 設計審查複查修正
  - 修正 ReplayGainMode::Off 直接返回單位增益，跳過 RG 前級（#3）
  - Album/Auto 無 RG 時返回單位增益，不落入無標籤前級（#5）
  - Auto 判定邏輯移除簡化判斷，明列上下文來源/傳遞/更新時機（#6）
  - 狀態列新增 Peak/RG Off/無標籤分支，Peak 模式正確顯示（#7）
  - 測試表刪除「非 1.0」；統一依標籤/前級/峰值算預期有效增益（#12）
  - Opus 解碼器名稱修正為 FFmpeg；output_gain 由解碼器套用一次（#9）
  - 文件版本更新為 v4，變更摘要同步
- **v5 (2026-11-25)**：Spec 設計審查複查修正
  - 重構 refresh() 邏輯：has_rg=false 時直接跳過 RG 前級與防削波，返回單位增益（修正 #1、#2）
  - Album/Auto 無 RG 時直接返回單位增益，完全跳過 RG 前級邏輯（修正 #2）
  - IPC 命令補充 isAlbumContext 參數，新增 set_album_context 指令（修正 #3）
  - 狀態列新增 rg_source 欄位，依實際引擎選取結果顯示，修正 Peak/RG Off/無標籤分支（修正 #4）
  - 文件版本更新為 v5，變更摘要同步
- **v6 (2026-11-25)**：Spec 設計審查複查修正
  - 恢復 Track 無標籤套用 rg_preamp_none (-6 dB)，Album/Auto 缺值回退曲目（修正 #1）
  - Album 回退 Track 時狀態列正確顯示 RG_Track_Fallback（修正 #2）
  - 狀態列條件互斥，新增 RG_Track_Fallback 來源，修正重疊（修正 #3）
  - IPC 命令完善 set_album_context 處理邏輯（修正 #4）
  - 文件版本更新為 v6，變更摘要同步
- **v7 (2026-11-25)**：Spec 設計審查複查修正
  - 重構 refresh() 邏輯：統一選取增益/峰值/來源，無標籤時正確套用 rg_preamp_none（修正 #1）
  - 有標籤增益明確加入 rg_preamp_has 再防削波，契約鏈完整（修正 #2）
  - Auto 非專輯情境來源修正為 RG_Track，僅專輯情境缺值標記 fallback（修正 #3）
  - IPC 傳輸參數統一為 isAlbumContext，移除重複指令表（修正 #4）
  - 測試表改用 volume_norm_mode + rg_source 判準，移除 has_rg 重疊（修正 #5）
  - EqProcessor 新增 current_rg_source 欄位，狀態列直接取用（修正 #3）
  - 文件版本更新為 v7，變更摘要同步
- **v8 (2026-11-25)**：Spec 設計審查複查修正
  - 重構 refresh()：三種正規化模式各自分支完整計算並寫回 gain_target、has_rg、current_rg_preamp_db、current_rg_source（修正 #1、#2）
  - ReplayGainMode::Off 正確返回單位增益 + EQ 前級，不套用 rg_preamp_none（修正 #1）
  - AC5 與測試表公式修正為線性增益：db_to_linear(dB) × eq_preamp，含峰值限制步驟（修正 #3）
  - 文件版本更新為 v8，變更摘要同步
- **v9 (2026-11-25)**：Spec 設計審查複查修正
  - ReplayGainMode::Off 提前判斷並直接計算，完全跳過 rg_preamp_none 分支（修正 #1）
  - 防削波測試案例修正：使用 12 dB 確保確實觸發峰值限制（修正 #6）
  - 文件版本更新為 v9，變更摘要同步
- **v10 (2026-11-25)**：Code 設計審查修正
  - 風險表新增：既有曲庫增量掃描不補入 RG 標籤（高風險，提供重掃/全庫補標選項）
  - 風險表新增：Peak 模式 norm_gain 未同步（中風險，set_rg_context/sync_identity 同步更新）
  - set_rg_context 註解補充：Peak 模式需同步 norm_gain，由呼叫者依 volume_norm_mode 更新
  - 文件版本更新為 v10，變更摘要同步
- **v11 (2026-11-25)**：Code 設計審查修正（第 2 輪）
  - 載入路徑完整化：load_at/prepare_track/長檔/自然換軌均在開始輸出前設定 RG context（修正 #1）
  - 跨執行緒資料傳遞：DB→Command→PlayerCommand→AudioEngine→EqProcessor 明確路徑（修正 #2）
  - DB SELECT 投影與第二份映射同步：所有歌曲查詢、extras.rs SONG_COLS/song_from_row/NewSong 全部擴充（修正 #3）
  - Rust 範例修正：R128 nested Option、immutable/mutable、private field accessor、型別一致性（修正 #4）
  - Peak 模式 norm_gain 完整入口：EqProcessor 新增 set_norm_gain、呼叫者同步更新（修正 #5）
  - 設定遷移：舊 normalize→volume_normalization、雙前級持久化、Shell.tsx 啟動恢復邏輯（修正 #6）
  - 既有曲庫補標確定路徑：Tools.tsx 強制重讀、設定頁全庫補標、普通掃描不變（修正 #7）
  - lofty 0.9 四格式 ItemKey 對照表、Unknown 鍵處理、ffprobe 後備觸發條件（修正 #8）
  - 文件版本更新為 v11，變更摘要同步
- **v12 (2026-11-25)**：Code 設計審查修正（第 3 輪）
  - poll_completion 掛點文字勘誤：明確自然換軌在「舊尾音淡出完成、新軌開始輸出前」（修正 #1）
  - 跨執行緒傳遞完整化：Load/Prepare/SetNext/Seek 全部帶入 RG、統一 command 查 DB、Seek 沿用資料（修正 #2）
  - Rust 型別/可變性修正：selected_gain_db 統一 Option<f32>、unwrap_or(0.0)、has_rg 欄位補齊（修正 #4）
  - Peak 模式 norm_gain 同步路徑定案：統一用 set_norm_gain、長檔=1.0、模式切換用保存值、後段不重複乘入（修正 #5）
  - 設定持久化/遷移統一：app_config 獨立 keys、Shell.tsx 恢復邏輯、舊指令轉接三態（修正 #6）
  - lofty 0.9 API 修正：get_string/get_item_ref、Unknown 鍵統一大小寫、ffprobe 後備條件修正（修正 #8）
  - 文件版本更新為 v12，變更摘要同步
- **v13 (2026-11-25)**：Code 設計審查修正（第 3 輪補充）
  - EqProcessor 新增 has_rg 欄位與初始化（修正 #4）
  - Peak 模式 norm_gain 保存值來源明確：載入/交接時保存 PCM norm_gain，切換至 Peak 時用保存值（修正 #5）
  - 設定恢復邏輯修正：從 load_config 讀取、load_config 新增四欄、舊指令轉接三態（修正 #6）
  - lofty 0.9 Unknown 鍵小寫化、ffprobe 後備條件精確化（修正 #8）
  - 文件版本更新為 v13，變更摘要同步
- **v14 (2026-11-25)**：Code 設計審查修正（第 4 輪）
  - poll_completion 掛點文字已修正（修正 #1）
  - 跨執行緒傳遞完整化：command 入口修正為 player_load/player_preload/player_set_next/player_seek，Load/Prepare/SetNext/Seek 全部帶入 RG（修正 #2）
  - Rust 型別/可變性修正：selected_gain_db 統一 Option<f32>、unwrap_or(0.0)、has_rg 欄位與初始化、let mut 補齊（修正 #4）
  - Peak 模式 norm_gain 同步路徑定案：統一用 set_norm_gain、長檔=1.0、模式切換用載入時保存的 PCM norm_gain、後段不重複乘入（修正 #5）
  - 設定持久化/遷移統一：app_config 獨立 keys、load_config 回傳四欄、Shell.tsx 從 load_config 讀取、舊指令轉接三態（修正 #6）
  - lofty 0.9 API 修正：get_string/get_item_ref、Unknown 鍵 ASCII 小寫化、ffprobe 後備條件：讀取失敗才呼叫、預算超限直接拒絕（修正 #8）
  - 文件版本更新為 v14，變更摘要同步
- **v15 (2026-11-25)**：Code 設計審查修正（第 5 輪）
  - DB 查詢責任統一：移除 `load_at`/`prepare_track` 讀 DB 描述、補列 `player_prepare`、Seek 明確不查 DB 並沿用當前軌資料（修正 #2）
  - Rust R128 範例修正：`rg_track_gain`/`rg_album_gain` 改為 `let mut`（修正 #4）
  - Shell.tsx 恢復邏輯修正：使用既有 `loadConfig()` API、回傳型別含四新欄位（修正 #6）
  - lofty 0.9 ffprobe 後備條件修正：移除「檢查四欄全 None」矛盾描述，維持 `!lofty_ok` 分流（修正 #8）
  - 文件版本更新為 v15，變更摘要同步
- **v16 (2026-11-25)**：Code 設計審查修正（第 6 輪）
  - DB 查詢責任統一：R7、Mermaid 架構圖改為 command 查 DB、PlayerCommand 攜帶 RG（修正 #2）
  - AppConfig 定義新增 4 欄位（replaygain_mode、volume_normalization、rg_preamp_has、rg_preamp_none），檔案清單同步改為 4 欄位（修正 #6）
  - 文件版本更新為 v16，變更摘要同步
- **v17 (2026-11-25)**：Code 設計審查修正（第 7 輪）
  - DB 查詢責任全文件統一：AC7、實作順序圖、檔案清單（player.rs、commands.rs）皆改為 command 查 DB、指令攜帶 RG、player.rs 接收並使用 RG（修正 #2）
  - 文件版本更新為 v17，變更摘要同步
  - **Code 設計審查全部通過**，可進入實作階段
- **v18 (2026-11-25)**：三階段完整審查修正（Spec/Code/Security）
  - FLAC 預檢修正：解析 metadata 前定位 offset 4，避免誤拒正常檔案（Code C1）
  - 臨時播放支援：`song_id=0` 時 command 傳四個 `None`，沿用無 RG 前級，不查 DB（Code C2）
  - player_prepare 範例修正：恢復 `PlayerCommand::Prepare` 架構，SetNext 走 NextCoordinator/PrepareRequest 含 generation（Code C3）
  - 解析函數數值驗證：gain/peak 解析檢查有限值與合理範圍，前級限制 −20..+20 dB，防污染 DSP 狀態（Security SE2）
  - Tauri capability 完整：build.rs 命令清單、capabilities/default.json 允許清單、main.rs invoke_handler 同步註冊，限定 main webview（Security SE1）
  - EngineSnapshot 6 欄位、IPC 5 指令、前端 DTO 同步修正（Code C4）
  - 文件版本更新為 v18，變更摘要同步
- **v19 (2026-11-25)**：三階段設計審查全部通過
  - Spec：臨時播放修正不偏離需求、FLAC/前級修正不引入新失敗行為
  - Code：C1 FLAC offset 4、C2 song_id=0 四個 None、C3 Prepare/SetNext 架構全部關閉
  - Security：SE1 capability 註冊完整、SE2 前級驗證與拒絕契約落實
  - 文件版本更新為 v19，變更摘要同步
  - **設計審查三階段全通過，可進入實作階段**