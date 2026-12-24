# [#24] P3-6 延伸格式：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 6 項、預審 #6、#15。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@fa0ebb4` |
| 版本 | v2（2026-12-24：加 MIDI） |

## 1. 每一項的狀態

| 項目 | 狀態 | 證據與原因 |
| --- | --- | --- |
| 模組音樂（mod、xm、it、s3m、mtm、umx、mo3 與壓縮的 mdz、s3z、xmz、itz） | 已經有 | `scanner.rs` 的 `FORMAT_MATRIX` 在 P0 就把這些列成 ffmpeg 播放、ffprobe 讀資訊；Docker 裡的 ffmpeg 6.1.1 有 `libopenmpt` 解碼器（預審 #15）。使用者電腦上的 ffmpeg 有沒有 libopenmpt 沒有實測 |
| MIDI（mid、midi） | 已實作（v2） | 使用者 2026-12-24 同意加 `rustysynth`（=1.3.8，MIT，純 Rust 的 SoundFont 合成器）。音色檔由使用者在設定頁選，程式不附 |
| 音樂 CD 直接播放（.cda） | 受阻 | 跟 P3-2 的 CD 抓軌一起，要光碟機實測（Docker 的 ffmpeg 有 `libcdio`，Windows 版沒確認） |
| MPEG-DASH 等串流網址 | 不在本期 | 要連網，歸 P4，預設關 |

## 2. 這次的改動

v1 沒有程式改動。v2 加 MIDI：

### 2.1 做法：先合成成 WAV，再走既有的 symphonia 路徑

播放管線（預載、交叉淡化、seek、ReplayGain、頻譜）都以「開一個音訊檔」為單位，有三個開檔點（`player.rs` 的 `open_source_handle_for_decode`、`playback_pipeline.rs` 的 `prepare_track_for_request`、`next_track.rs` 的 `prepare_track`）。另外做一個 MIDI 解碼後端要改三個地方的分支，風險大；改成在開檔前把 .mid 換成合成好的 WAV，三個地方各加一行。

- `midi.rs`：`render` 用 rustysynth 合成成 44.1 kHz 雙聲道，樂曲結束後多算最多 3 秒殘響，再把尾端靜音裁掉；`write_wav` 寫 16-bit PCM（超過 ±1 夾住）。
- 快取在 `data/midi-cache/`，檔名是 MIDI 路徑、大小、修改時間加上音色檔路徑、大小、修改時間的雜湊，任何一個變了就重新合成。先寫 `.tmp` 再改名。最多留 64 首，多的刪最舊的。同一時間只合成一首（預載和正式播放可能同時要）。
- 識別路徑（快照、seek 重建用）仍是原本的 .mid，所以 seek 重建會再走一次換檔（命中快取）。
- 掃描：`FORMAT_MATRIX` 加 `mid`、`midi`，新的 `MetaBackend::Midi` 只用 rustysynth 讀長度，不用音色檔；歌名用檔名。超過 8 MB 或長度超過 30 分鐘拒絕入庫。
- 音色檔：設定鍵 `midi_soundfont` 是保留鍵，只能從 `midi_set_soundfont_cmd` 設（會先讀一次檢查格式）。要是本機磁碟上的 .sf2、完整路徑、1 GB 以內。啟動時只記路徑，第一次播 MIDI 才讀進記憶體，之後重用（路徑或修改時間變了才重讀）。
- 沒選音色檔時，播 MIDI 會回「播 MIDI 要先在「設定」選一個音色檔（.sf2）」。
- 新 command：`midi_info_cmd`、`midi_set_soundfont_cmd`（async）、`pick_soundfont_cmd`。設定頁多一區「MIDI 音色檔」。

### 2.2 限制

- 第一次播一首 MIDI 要等合成完才會出聲；預載下一首時也會合成，所以接著播時通常已經好了。合成速度沒在 Windows 實測。
- 只合成一次固定的結果，播放時改音色檔要重新播才會換。
- 測試用的音色檔與 MIDI 是程式裡產生的最小檔案（一個 441 Hz 正弦波音色、一個音符），沒有用真正的 GM 音色檔測。

## 3. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 支援清單裡沒有播不了的格式 | 既有的 scanner 測試（`cda` 不在清單；v2 起 `mid` 在清單） |
| AC2 | 模組音樂在 Windows 上播得出來 | 實機（沒做） |
| AC3 | MIDI 合成出來的音高與長度對（A4 約 440 Hz、0.5 秒的音符） | `midi::tests::renders_a_note_at_the_right_pitch_and_length` |
| AC4 | 壞掉的 MIDI、音色檔拒絕；沒選音色檔有看得懂的錯誤；快取第二次直接用；合成的 WAV 用 symphonia 讀得回來 | `midi::tests::rejects_garbage_and_empty`、`probe_and_cache_and_wav`、`prune_keeps_newest` |
| AC5 | .mid 掃描入庫有長度、歌名用檔名；壞檔拒絕 | `scanner::tests::midi_scans_with_duration_and_filename_title` |
| AC6 | .mid 走播放管線由 symphonia 解碼，識別路徑仍是 .mid | `playback_pipeline::midi_tests::midi_is_rendered_then_decoded_by_symphonia` |
| AC7 | 在 Windows 上用真正的 GM 音色檔播 MIDI、seek、接下一首 | 實機（沒做） |
