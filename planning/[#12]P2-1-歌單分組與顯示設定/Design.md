# [#12] P2-1 歌單分組與顯示設定：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見同資料夾的 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#12] P2-1；`planning.md`；`planning/P2-library-playlists/Design.md` 第 1 項 |
| 預審處理 | P2 預審 #3（歌單同一首出現多次）、#6（使用者自訂分組範本）、#7（10 萬首）、#8（兩種列高）、#11（`playlist_view:<id>` 放在 key-value 表，維持設計，見 §6） |
| 基準 | `main@709adbc`，產品 0.2.5 |
| 角色 | 設計與實作：Claude（本次工作階段）。OpenCode 與 Codex 在這個工作環境裡沒有，實作改由主導 agent 直接寫，審查改由獨立的 Claude 子 agent 唯讀進行，見 `Review.md`。 |
| 版本 | v1（2026-12-23） |

## 1. 目標與範圍

- 目標：清單可以依範本分組、單行或雙行、自選欄位並拖曳欄寬；每個歌單的設定各自保存，其他清單用全域預設；10 萬首仍然只畫可見範圍。
- 範圍：`src/player/listView.ts`（新，純函式）、`src/player/TrackTable.tsx`（改寫）、`src/player/ViewSettings.tsx`（新）、`src/player/Shell.tsx`（接線）、`src-tauri/src/extras.rs`／`commands.rs`（組標題封面縮圖）、`db.rs`（排序白名單）、command 登錄（`build.rs`、`capabilities/default.json`、`main.rs`）。
- 非本期：評分欄（P2-4 加入，因為評分還沒有引擎可驅動）；組的收合狀態不寫入資料庫（只在這次執行期間保留）。

## 2. 圖

```mermaid
flowchart LR
  D["清單資料<br/>songs／playlist_items（帶 item_id）"] --> S["前端排序<br/>sortSongs（全部歌曲由後端排）"]
  S --> G["buildRows：依範本分桶<br/>組順序＝第一首出現的順序"]
  C["收合中的組（記憶體）"] --> G
  V["playlist_view:&lt;id&gt; 或 playlist_view:default"] --> G
  G --> R["rows：組標題列＋曲目列"]
  G --> O["ordered：全部展開的曲目順序<br/>播放、選取範圍、拖曳都用它"]
  R --> T["TrackTable：react-virtual<br/>estimateSize(index) 依列種類回傳 52／30／46px"]
  V --> L["layoutColumns：量到的寬度 → gridTemplateColumns<br/>表頭與列共用"]
  L --> T
```

## 3. 現況（`709adbc`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 清單 | `TrackTable.tsx` 固定 8 欄，依寬度藏日期、軌號、次數、專輯（舊檔 :49–64） | 改成依設定產生欄位 |
| 虛擬捲動 | `estimateSize: () => 30`（舊檔 :65–70） | 改成依列種類回傳 |
| 歌單列的身分 | `Shell.tsx` 用 `itemIds: Record<song.id, item.id>`（舊檔 :114、:335–352）；同一首出現兩次時後一筆蓋掉前一筆，選取、移除、拖曳都會錯 | 每一列帶 `item_id`，選取用 `rowKey`（預審 #3） |
| 排序 | 前端只認 6 個鍵（舊檔 :276–283）；後端 `list_songs` 白名單沒有 album_artist、format、bitrate、sample_rate、track_number（`db.rs:485`） | 改用 `sortSongs`，白名單補上 |
| 封面 | `cover_path` 只有 CUE 整軌的側載圖（`scanner.rs:843,968`），一般歌曲是 NULL（SE7 不讀內嵌封面）；畫面上目前沒有任何地方顯示封面；CSP 的 `img-src` 只允許 `'self' data: blob:` | 新增 `cover_thumb_cmd` 回傳 data URL，不開 asset protocol、不改 CSP |

## 4. 做法與實作步驟

1. **`listView.ts`（純函式，有 node 測試）**
   - `ViewConfig { group, template, twoLine, columns, widths }`；`parseViewConfig` 壞資料退回預設、丟掉不認得的欄位、欄寬夾在 32–240px（固定欄）或 40–600（文字欄）。
   - 分組範本：無／專輯／專輯歌手＋專輯／資料夾／年份／曲風／自訂。自訂範本用變數 `%album% %artist% %albumartist% %genre% %year% %folder% %format%`（預審 #6）。CUE 虛擬曲目（`路徑#曲號`）歸到實體檔所在資料夾。
   - `buildRows(songs, view, collapsed)`：一次 Map 分桶加一次輸出，O(n)。組順序是組內第一首在原清單出現的順序，組內維持原順序。組資訊：標題、副標、年份、首數、總長度、第一首有封面的歌曲 id。收合的組只出標題列。
   - `layoutColumns(view, width)`：文字欄是 `minmax(0, Nfr)` 會縮；固定欄是 px。所需寬度超過可用寬度時，先依 priority 由低到高藏固定欄，再藏文字欄，歌名永遠保留，所以不會出現水平捲軸。
   - `canReorder`：不分組可以拖；依專輯分組只能在同一組內；其他分組不能拖。
   - `rowKey(song)`：有 `item_id` 用 `item_id`，否則用 `song.id`。
2. **`TrackTable.tsx`**：吃 `rows`；`estimateSize(index)` 依 `rows[index]` 的種類回傳 52（組標題）、30（單行）、46（雙行）；切換雙行或收合時 `virtualizer.measure()`。表頭每欄右緣有拖曳把手，拖曳時呼叫 `onResize`。組標題列整列是按鈕，點了收合或展開，顯示封面縮圖（沒有就畫空框）、專輯、歌手、年份、首數、總長度。拖曳排序的 from／to 是攤平後的曲目位置，拖到不允許的組時不顯示落點也不觸發。
3. **`ViewSettings.tsx`**：工具列「顯示」按鈕打開；分組、自訂範本、雙行、欄位勾選；「設為所有清單的預設」「恢復預設」。
4. **`Shell.tsx`**
   - 歌單項目載入時每一列帶 `item_id`；刪除鍵、右鍵「從歌單移除」、拖曳排序都改用 `item_id`；選取用 `rowKey`。
   - `shown`（篩選＋排序）→ `buildRows` → `tableRows`、`ordered`。播放、Enter、Shift 範圍選取、批次動作都用 `ordered`，所以分組時「下一首」照畫面上的順序走。
   - 切換清單時讀 `playlist_view:<id>`（歌單）或 `playlist_view:default`（其他），讀不到用預設；改動立即寫入，拖欄寬等手停 500ms 再寫，不密集寫隨身碟。切換清單時清掉選取。
   - 歌單依專輯分組時拖曳，寫回的順序就是畫面上的順序（同一張專輯的歌會被排在一起）。佇列只有不分組時能拖。
5. **封面縮圖**：`extras::cover_thumb(song_id)` 讀 `songs.cover_path`，再用 `validate_local_path` 驗一次是本機檔案；超過 16 MiB、讀不到、不是圖都回傳 `None`；縮成 64px JPEG 後回傳 `data:image/jpeg;base64,…`。base64 自己寫（RFC 4648 測試向量），不新增套件。command `cover_thumb_cmd` 登錄到 `build.rs`、`capabilities/default.json`、`main.rs`。
6. **後端排序白名單**：`list_songs` 補 `album_artist`、`format`、`bitrate`、`sample_rate`、`track_number`。

## 5. 資料變更

- 新的 `app_config` key：`playlist_view:<歌單 id>`、`playlist_view:default`，值是 JSON `{ group, template, twoLine, columns, widths }`。寫入時機：改設定時；拖欄寬停 500ms 後。
- 不改資料表。

## 6. 決定

- 預審 #11（`playlist_view:<id>` 放在 key-value 表不好維護）：維持原設計。理由：每個值是一小段 JSON，只有前端讀寫，刪掉歌單時殘留一筆不影響行為；另開資料表要多一組 CRUD command。歌單刪除時順便刪除這個 key 留到 P2-2 一起做（P2-2 本來就要改歌單的刪改流程）。
- 「全部歌曲」是分頁載入（每次 400 首，捲到底再載）：分組只對已載入的部分分組，捲到底時新的歌會併入既有的組。這跟目前的分頁行為一致，畫面上沒有另外標示。

## 7. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 10 萬首、1 萬組依專輯分組，攤平在一次 render 內完成 | node 測試：`buildRows` 10 萬首 < 400ms（Docker 內實測約 70ms） |
| AC2 | 收合一組之後其他組的列與位置正確 | node 測試：收合後剩下的列與 `index` |
| AC3 | 欄位設定關掉重開還在 | 設定寫入 `app_config`（`saveConfig`），開啟清單時讀回；`parseViewConfig` 測試 |
| AC4 | 900px 寬時不會出現水平捲軸 | node 測試：432px（900 − 側欄 208 − 歌詞 260）與 300px 時固定欄總寬加文字欄最小寬度不超過可用寬度；清單容器 `overflow-x-hidden` |
| AC5 | 同一首在歌單出現兩次，選取、移除、拖曳各自獨立 | `rowKey` 測試；移除與拖曳改用 `item_id` |
| AC6 | `cargo test --release`、node 測試全過 | Docker 內交叉編譯 Windows 版、用 Wine 執行（見 Review.md 的環境說明） |
| AC7 | release exe 建置成功，新的 `index-*.js` 檔名在 exe 裡 | Docker 內 `cargo build --release --target x86_64-pc-windows-gnu` 後比對 |

實機項目（要在 Windows 上由使用者確認）：1 萬首的歌單依專輯分組後實際捲動的流暢度；拖曳欄寬的手感；組標題封面顯示。

## 8. 風險

- `estimateSize` 是固定值，沒有逐列量測；列高只有三種，所以不會跳動。
- 依專輯分組拖曳會把歌單順序整理成分組後的順序，這是刻意的（不然畫面順序和寫回的順序對不上），畫面提示「拖曳列可調整順序」沒有改。
- 封面縮圖每組第一次出現時讀一次檔，之後快取在前端記憶體；沒有封面的組（大多數）不會讀檔。
