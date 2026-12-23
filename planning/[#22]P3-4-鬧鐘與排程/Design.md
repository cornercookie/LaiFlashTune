# [#22] P3-4 鬧鐘與排程：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。來源：`planning.md`、`planning/P3-tools/Design.md` 第 4 項、預審 #1、#8、#13。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 基準 | `main@cc3d758` |
| 版本 | v1（2026-12-24） |

## 1. 預審意見怎麼處理

| 預審 # | 意見 | 處理 |
| --- | --- | --- |
| 1 | `shutdown /t 60` 隱含 `/f` | 關機動作：畫面倒數 60 秒（可取消），先寫入工作階段，再 `shutdown /s /t 0`（P3-2 的 `shutdown_now_cmd`） |
| 8 | `SetWaitableTimer` 要用絕對時間；喚醒不支援時仍可能回成功 | 用正數的 FILETIME（UTC 絕對時間）；畫面寫明有些電腦叫不醒，要先試 |
| 13 | 鬧鐘只在程式執行時有效 | 畫面寫明；「程式關掉也會響」要用工作排程器，見 §5 |

## 2. 圖

```mermaid
sequenceDiagram
  participant UI as 鬧鐘與排程畫面
  participant DB as scheduled_tasks
  participant S as 排程執行緒（Rust，每秒）
  participant OS as Windows
  participant SH as Shell（前端）
  UI->>DB: schedule_save_cmd
  S->>DB: tick：算出到期的任務，更新 last_run
  S->>OS: 下一個播放類任務：SetWaitableTimer（絕對時間、可喚醒）
  OS-->>S: 時間到（電腦睡著的話試著喚醒）
  S->>SH: schedule-fire 事件
  SH->>SH: 播放歌單＋音量由 10% 漸增／暫停／關機倒數…
```

## 3. 做法（已實作）

1. `schedule.rs`（新）：`scheduled_tasks(id, name, enabled, trigger_json, action_json, last_run, created_at, note)`，第一次用時建表。
2. 觸發：一次性（本機時間）、每天、每週（可選多天）、每月（沒有那一天的月份在月底）、每年（2 月 29 日只在閏年）、每隔 N 分鐘（可限時段，可以跨午夜）。`next_fire` 是純函式。
3. 錯過：觸發時間已過不到 2 分鐘照樣執行（電腦剛被叫醒）；過更久就跳過，一次性的停用並寫原因。新增或修改任務從那一刻開始算。
4. 動作：下一首、暫停、繼續、播放歌單（可隨機；鬧鐘模式音量從 10% 漸增）、播放一首歌、調音量（可漸變）、開始／停止電台錄音（P3-3）、睡眠、休眠（`SetSuspendState`，先寫入工作階段）、關機（倒數 60 秒可取消）、關閉程式（走一般關閉流程）。
5. 後端排程執行緒自己開一條 SQLite 連線（`busy_timeout` 5 秒），時間到發 `schedule-fire`；播放控制在前端做。
6. 喚醒：下一個播放類任務的時間設成可喚醒的 waitable timer，任務改了就重設。
7. `Cargo.toml` 的 `windows` 加 `Win32_System_Power` feature（同一個套件，沒有加新套件）。
8. 前端：側欄「鬧鐘與排程」；任務清單（下一次、上一次、啟用勾選、改、刪除）與編輯器；`scheduleText.ts` 的說明文字與音量漸變步驟有 node 測試。

## 4. 資料變更

新表 `scheduled_tasks`。

## 5. 待辦

| 項目 | 狀態 | 原因 |
| --- | --- | --- |
| 事件觸發（目前歌單再播 N 首後）、「播完 N 首後回到前一個歌單」 | 待辦 | 要接到播放序號與佇列的狀態，這次沒做 |
| 睡眠計時併進排程 | 待辦 | 原本的睡眠計時（底部按鈕）照舊，沒有改成排程任務 |
| 程式關掉也會響 | 待辦 | 要用 Windows 工作排程器，可能需要權限，先做小實驗 |

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 各種觸發的下一次時間（月底、閏年、時段、跨午夜） | `schedule::tests::next_fire_rules` |
| AC2 | 錯過 2 分鐘內照樣響、錯過太久跳過、一次性停用並寫原因 | `due_grace_and_missed`、`db_round_trip_and_tick` |
| AC3 | 存進資料庫、重開後還在（另開連線讀得到）、同一次不重複觸發、隔天再觸發 | `db_round_trip_and_tick` |
| AC4 | 喚醒計時器用 UTC 絕對時間 | `filetime_is_absolute_utc` |
| AC5 | 2 分鐘後的鬧鐘讓電腦睡眠後被喚醒、音樂由小漸大；關機前 60 秒可以取消 | 實機（沒做） |
| AC6 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |
