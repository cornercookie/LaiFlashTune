# P3 Review

審查者：Codex（OpenAI，`codex exec --sandbox read-only`，簡稱 C）。預審另有 OpenCode + Nvidia Nemotron 3 Ultra（簡稱 O）；之後 OpenCode 只負責實作。作者不審自己的文件。

狀態：**已修**｜**成立**（待改 Design.md）｜**不成立**（附核對依據）｜**已涵蓋**（Design 已有）｜**待核對**（還沒拿原始資料驗證）｜**待決定**（需要使用者選）

## Design 審查

### 預審（2026-11-22，對象是改名前的 planning.md，Spec 與 Code 混在一起）

| # | 來源 | 嚴重度 | 問題 | 核對 | 狀態 |
|---|---|---|---|---|---|
| 1 | C#9 | 阻擋 | `shutdown /s /t 60` 隱含 `/f`，會強制關閉其他程式並遺失未存的資料 | Microsoft 官方文件：`/t` 大於 0 時隱含 `/f` | 成立 |
| 2 | C#10 | 阻擋 | 「ffmpeg 在 Windows 不能讀 CD」不成立：ffmpeg 有 libcdio | 本機 `ffmpeg -devices` 列出 libcdio；光碟機實測未做 | 成立 |
| 3 | C#20 | 重要 | ReplayGain 計算規格不足（參考響度、峰值種類、比較基準） | — | 成立 |
| 4 | C#21、O#33 | 重要 | `loudnorm` 要指定線性或動態、單次或雙次；動態模式會升頻到 192k | FFmpeg 官方文件 | 成立 |
| 5 | C#22 | 重要 | 改檔名或搬檔沒有部分失敗的回復；漏了 CUE 與綁定檔案的預設 | — | 成立 |
| 6 | C#23 | 重要 | MIDI 需要能載入 SoundFont 的合成後端，ffmpeg 沒有這個參數 | — | 成立 |
| 7 | C#24、O#21 | 重要 | 「tee」無法同時得到播放用的 PCM 與原樣保存的壓縮串流 | FFmpeg tee 文件 | 成立 |
| 8 | C#25 | 重要 | `SetWaitableTimer` 要用絕對時間；喚醒可能不受支援，卻仍回傳成功 | Microsoft 官方文件 | 成立 |
| 9 | C#32 | 重要 | 轉寫、轉檔時的峰值正規化、錄音成 APE／WMA、編碼成 WMA Pro 都沒排進任何一期 | 對照官方功能表；本機 ffmpeg 有 `wmapro` 解碼器，編碼器待查 | 成立 |
| 10 | C#33 | 重要 | 「做不到就不做」會刪掉功能差距，應改成「受阻」並保留待辦 | — | 成立 |
| 11 | C#34、O#38 | 重要 | 完成條件不可重現（CPU 吃滿、約 2%、BPM 誤差沒有定值） | — | 成立 |
| 12 | O#8 | 重要 | CD 抓軌需要系統管理員權限 | 跟 C#10 的 libcdio 路線矛盾，要等光碟機實測 | 待核對 |
| 13 | O#9 | 重要 | 鬧鐘只在程式執行時有效 | Design 已寫明 | 已涵蓋 |
| 14 | O#16 | 次要 | 頻譜要在區塊層級取樣，不是逐樣本 | Design 的圖已畫在 `DspSource.fill()` | 已涵蓋 |
| 15 | O#25 | 次要 | 要先確認 ffmpeg 有沒有 libopenmpt | 本機 `ffmpeg -demuxers` 有 libopenmpt 與 libmodplug | 成立（現況可更新為有） |
| 16 | O#37 | 次要 | 簡繁轉換需要詞彙級對照（OpenCC），單字對照會出錯 | — | 成立 |

### Spec

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

### Code

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

### Security

沒有另外做。這一輪是先實作完，再做下面的實作審查；實作審查的 Spec 階段直接對照 Design.md 與 Spec.md，Design 本身的缺漏一併記在那裡。

## 實作審查

### Spec

審查者：Claude 子代理（general-purpose），每組只開唯讀工具（git log/show/diff、grep、sed、cat），在獨立的 git worktree 審查，不跑 cargo／npm、不連網。AGENTS.md 預設的 Codex、OpenCode 在這台機器上沒有安裝，所以沒用。每條發現都由實作者回到原始碼核對後才處理。

2026-12-24，3 組審查者，審查副本 @c3a36da，三組合計 71 條（P2、P3 一起審），P3 的阻擋 2 條。

| 發現 | 處理 |
| --- | --- |
| 阻擋：ReplayGain 執行鍵永遠停用 | 已修（41ca29a） |
| 阻擋：轉檔範本的子資料夾沒建 | 已修（41ca29a）：先 `create_dir_all` |
| ffmpeg 後備路徑讓單聲道響度多 3 dB | 已修：保留單聲道 |
| 寫標籤時重寫全部欄位、年份掉精度 | 已修：只寫有變的欄位；測試 `untouched_fields_keep_their_original_form` |
| 測試檔缺了就跳過 | 已修：改成斷言 |
| 簡繁轉換測試不足 | 已修：補測試 |
| 切換批次工具欄位沒重設 | 已修 |
| 換畫面後轉檔進度與關機倒數不見 | 已修：批次轉檔畫面一直掛著，倒數固定在最上層 |
| 關機前沒先存資料 | 已修 |
| Ogg／FLAC／WAV 原樣切檔會壞 | 已修：只有 MP3／AAC 依曲目切；測試 `ogg_flac_wav_streams_are_not_split` |
| 關閉程式時錄音不收尾 | 已修：`stop_for_exit` |
| 依曲目分檔但電台沒標題 | 只改說明文字 |
| 喚醒計時器不取消 | 已修：`CancelWaitableTimer` |
| MIDI 整首留在記憶體 | 已修：邊算邊寫 WAV；測試 `streamed_wav_matches_in_memory_render` |

其餘 P3 項目當時逐條核對為小問題、只改文件或不修，但逐條處理清單沒有留存下來，這是這次紀錄的缺口。

### Code

2026-12-26，3 組審查者，審查副本 @41ca29a，P3 共 36 條，阻擋 9 條。修正在 321f037。

| 範圍 | 阻擋 | 已修 | 待做 |
| --- | --- | --- | --- |
| P3-1 標籤編輯（17 條） | #1–#7：ID3v2 有 RG TXXX 時改不了、其他 TXXX 丟掉、「3/12」沒改也壞、「/」被切開、年份在 ID3v2／MP4／RIFF 沒對應但資料庫照改、M4A 換封面沒換、CUE 第 2 軌之後加不了分軌點 | #1–#9、#11–#13、#16（部分）、#17：ID3v2 改走 `id3edit`；年份依格式用對的鍵；CUE 存檔用相對路徑、多 FILE 拒絕、MSF 四捨五入；切歌競態；解碼錯誤不當成結尾；改成 async | #10 就地覆寫沒備份（Security 階段已修）、#14 BPM 偶爾抓成兩倍、#15 M4A／OGG 往返測試 |
| P3-2～6（19 條） | #1 電台 302 轉址時標頭邊界、#2 轉檔事件比回傳先到會卡住 | #1–#7、#9–#11、#13、#14、#16、#17 | #8 獨佔模式沒有頻譜、#12 轉檔與 ReplayGain 不吃 MIDI、#15 夏令時（台灣不用）、#18 合併轉檔的 CUE 起點、#19 部分測試斷言太寬 |

修正後：cargo test（Wine）421 passed，失敗只有 4 個 junction 與偶發的交叉淡化測試；node 17 檔全過；release exe 建置成功；名稱檢查空的。

### Security

2026-12-26，2 組審查者，審查副本 @321f037，P3-2～6 共 16 條（A 組），阻擋 1 條；P3-1 的項目見 P2 Review.md 的 B 組。

| # | 發現 | 處理 |
| --- | --- | --- |
| A1 | 阻擋：前端可把外部編碼器設成任意程式（cmd.exe、UNC 路徑） | 已修：只接受已存過或這次用對話框選的路徑；本機路徑；拒絕 cmd、powershell、wscript、mshta、rundll32 等；新 command `pick_external_encoder_cmd` |
| A2 | 合併轉檔只有第一個 `-i` 有協定白名單（審查者用 ffmpeg 6.1.1 實測） | 已修：每個 `-i` 前都加；測試逐一檢查 |
| A3 | 關機、睡眠可被任何 invoke 觸發 | 已修：`power` 模組，轉檔完成或排程到點才由後端開一次性許可（10 分鐘、用一次）；`power_cancel_cmd` |
| A4 | 錄音資料夾沒驗本機 | 已修：`validate_local_path` |
| A5 | 惡意 .mid 讓 rustysynth panic（0 軌、負長度） | 已修：先檢查區塊長度，再包 `catch_unwind`；測試 `malicious_files_are_rejected_without_panicking` |
| A6 | .sf2／.mid 依宣告長度配置記憶體 | 已修：每個宣告長度都要在檔案範圍內（同 A5） |
| A7 | 播放清單轉到內網 | 部分修：外網清單不能指向本機或區網位址（只看網址字面）；DNS 解析到內網沒擋 |
| A8 | ICY 標題變化切出大量小檔 | 已修：每檔至少 10 秒、最多 500 檔 |
| A9 | MIDI 快取沒總量上限、清理會刪別的 .wav | 已修：總量 2 GB、只清自己產生的檔名 |
| A10 | shutdown、powershell 用裸名執行 | 已修：用 `%SystemRoot%\System32` 下的完整路徑 |
| A11 | 不覆蓋的檢查與寫入之間有空檔；轉檔失敗會刪掉別人剛放的同名檔 | 已修：電台轉檔先佔住輸出檔名、CUE 暫存檔只建新檔、改名用系統不覆蓋的搬移 |
| A12 | 排程的錄音動作存檔時沒驗 | 已修 |
| A13 | Windows 保留檔名 | 已修（同 B14） |
| A14 | `SetSuspendState` 是否要額外權限 | 待確認：要在實機上試 |
| A15 | permissions.md 跟程式不一致 | 已修：同步 |
| A16 | 錯誤訊息帶完整路徑 | 部分修（同 B8） |

修正後：cargo test（Wine）427 passed、4 failed（junction）；node 17 檔全過。
