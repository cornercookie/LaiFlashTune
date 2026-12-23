# [#16] P2-5 智慧歌單規則編輯器：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#16] P2-5；`planning.md`；`planning/P2-library-playlists/Design.md` 第 5 項 |
| 預審處理 | P2 預審 #2（AND／OR、介於、排序、上限要擴充規則模型與查詢）、#9（以資料夾為來源需要 `path`） |
| 順序 | 依 P2 預審 #5 改成 1 → 2 → 5 → 3 → 4 → 6 → 7（快捷鍵依賴書籤與評分，排到它們後面） |
| 基準 | `main@48757b4` |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：智慧歌單可以設多條規則、全部或任一符合；欄位只能從白名單選，運算子依欄位型別給；可以設排序與上限；可以限定資料夾；結果可以套用 P2-1 的分組。
- 範圍：`src-tauri/src/smart.rs`（新）、`db.rs`（`playlists.smart_json` 欄、`song_from_row_pub`）、`commands.rs`（`get_smart_spec_cmd`、`save_smart_spec_cmd`，`smart_playlist_songs_cmd` 改走新規格）、`src/player/smartSpec.ts`、`SmartEditor.tsx`、`Shell.tsx`。
- 非本期：評分與略過次數當條件（P2-4 加欄位後再加進白名單）。

## 2. 圖

```mermaid
flowchart LR
  E["SmartEditor<br/>欄位下拉（白名單）、運算子依型別"] --> V1["checkSpec（前端先擋）"]
  V1 --> C["save_smart_spec_cmd"]
  C --> V2["smart::validate（後端白名單與型別）"]
  V2 --> J["playlists.smart_json、is_smart=1<br/>清掉舊版 smart_playlist_rules"]
  O["開歌單"] --> Q["smart_playlist_songs_cmd"]
  Q --> S["smart::spec_for：新版 JSON，沒有就換算舊版規則"]
  S --> W["build_where：欄名只來自白名單，值全部綁定<br/>AND／OR、資料夾前綴、排除被 CUE 引用的整軌"]
  W --> L["子查詢 ORDER BY … LIMIT 上限 → 外層分頁"]
```

## 3. 現況（`48757b4`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 規則模型 | `smart_playlist_rules(field, operator, value)`；`query_smart_playlist_songs` 全部 AND（`db.rs`） | 不能表達 OR、介於、上限、資料夾 |
| 排序 | 有播放次數規則就依播放次數，否則依加入時間（寫死） | 改成可選；舊歌單換算時保留這個順序 |
| 畫面 | 側欄四個固定選項（播放次數最多、最近加入、最近 30 天、指定曲風） | 換成編輯器 |
| 智慧歌單判斷 | 前端看 `listSmartRules(id).length` | 新版可能沒有舊規則，改成也看 `is_smart` |

## 4. 做法與實作步驟

1. **規格**（`smart.rs` `SmartSpec`，camelCase 序列化）：`matchMode`（all／any）、`rules[{ field, op, value, value2? }]`、`folders[]`、`sort { field, dir }`（欄位或 `random`）、`limit`（1–100000 或不限）。
2. **白名單**：文字欄 title、artist、album、album_artist、genre、format、path（運算子 contains／eq／neq，不分大小寫）；數字欄 play_count、year、duration_ms、bitrate、sample_rate、channels、track_number（gt／lt／between）；日期欄 added_at、last_played_at（gt／lt／between，值是 YYYY-MM-DD，比 `date(欄)`，介於含頭尾兩天）。前端 `smartSpec.ts` 有同一份表，node 測試會讀 `smart.rs` 比對兩邊一致。
3. **驗證**（`validate`）：欄位、運算子、排序欄不在白名單就拒絕；數字要能轉成有限的數，日期要是合法的 YYYY-MM-DD；介於要兩個值；規則最多 50 條、資料夾最多 50 個、值最長 1024 字元。存檔前與讀取後都驗。
4. **查詢**（`build_where`、`query`）：欄名只從白名單取，值全部用參數綁定；`contains` 的 `% _ \` 跳脫；資料夾用「資料夾＋分隔符」當前綴，`C:\Music` 不會吃到 `C:\Music2`；排除被 CUE 引用的整軌（跟清單、搜尋一致）。上限套在子查詢的 `ORDER BY … LIMIT`，外層再分頁，所以「前 50 首」翻頁不會跑出第 51 首。排序空值排在最後，同值依曲名、id，結果每次一樣。
5. **舊資料**：`smart_json` 是 NULL 的歌單由 `from_legacy` 換算（> < = like != 對到 gt lt eq contains neq，日期取前 10 字，`added_at > ''` 視為全部），排序沿用舊規則。存新規格時清掉該歌單的舊規則列。
6. **畫面**：側欄「新增智慧歌單」打開編輯器；智慧歌單頁籤的工具列有「編輯規則」。存檔後重新讀歌單並重算。新建時規格存不進去就刪掉剛建的歌單。一次載入 5000 首（原本 500）。分組沿用 P2-1，智慧歌單也有自己的 `playlist_view:<id>`。

## 5. 資料變更

- `playlists.smart_json TEXT`（新欄，舊資料庫補欄）。
- 存新規格時刪除該歌單在 `smart_playlist_rules` 的列（已換算進 `smart_json`）。

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 「曲風包含 Rock、而且年份大於 2000、依播放次數取前 50 首」結果正確 | `smart::tests::acceptance_rock_after_2000_top50_by_plays_and_reload`：300 首資料，結果跟手算的一致，不分大小寫 |
| AC2 | 關掉重開後重算結果一致 | 同一測試：存檔 → `spec_for` 讀回 → 規格相同、兩次查詢的 id 順序相同 |
| AC3 | 只能用白名單組合 | `validation_rejects_anything_outside_whitelist`：注入欄名、錯型別、錯日期、值裡的 SQL 字元 |
| AC4 | AND／OR、介於、資料夾 | `any_match_between_and_folders` |
| AC5 | 舊歌單照舊可用 | `legacy_rules_convert_and_keep_old_order` |
| AC6 | 前後端欄位表一致 | `smartSpec.test.mjs` 讀 `smart.rs` 比對 |

## 7. 風險

- 智慧歌單一次最多載入 5000 首；規格上限更大時，畫面只顯示前 5000 首（分頁載入留待之後）。
- 隨機排序每次開頁籤結果都不同，這是隨機的本意。
