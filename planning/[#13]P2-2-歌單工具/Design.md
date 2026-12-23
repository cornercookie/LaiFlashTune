# [#13] P2-2 歌單工具：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#13] P2-2；`planning.md`；`planning/P2-library-playlists/Design.md` 第 2 項 |
| 預審處理 | P2 預審 #6 的「搜尋所有已開歌單」併入本項 |
| 基準 | `main@7a3293d`（P2-1 之後） |
| 角色 | 同 P2-1：主導 agent 直接實作，獨立子 agent 審查 |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：歌單可以移除重複、列出疑似重複讓使用者勾選、移除缺檔、鎖定、整單排序／打亂／反轉；篩選可以只作用於目前歌單，也可以作用於所有開著的歌單。
- 範圍：`db.rs`（`locked` 欄、去重、疑似重複、移除缺檔、鎖定檢查、刪歌單時一併刪顯示設定）、`commands.rs`（4 個新 command，既有的加入／移除／排序 command 加鎖定檢查）、`models.rs`（`Playlist.locked`）、`src/player/playlistTools.ts`（純函式）、`src/player/PlaylistTools.tsx`（面板）、`Shell.tsx`（接線）。
- 非本期：鎖定的歌單仍然可以改名與刪除（規格只要求不能改內容）；智慧歌單不顯示這些工具。

## 2. 圖

```mermaid
flowchart LR
  UI["歌單工具面板<br/>（智慧歌單不顯示）"] --> L["set_playlist_locked_cmd"]
  UI --> D["dedupe_playlist_cmd<br/>同 song_id 第二筆以後移除"]
  UI --> S["similar_playlist_items_cmd<br/>只列出，不刪"]
  S --> P["使用者勾選 → remove_from_playlist_cmd"]
  UI --> M["remove_missing_from_playlist_cmd<br/>只動 playlist_items"]
  UI --> O["reorderItems（前端）→ update_playlist_order_cmd"]
  subgraph G["鎖定檢查 ensure_unlocked（後端）"]
    A1["add_song_to_playlist_cmd"]
    A2["remove_from_playlist_cmd"]
    A3["update_playlist_order_cmd"]
    D
    M
  end
```

## 3. 現況（`7a3293d`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 歌單表 | `db.rs` `playlists` 只有 id、name、sort_order、created_at、is_smart | 補 `locked` 欄，舊資料庫用 `ALTER TABLE` |
| 改內容的入口 | 前端只透過 `add_song_to_playlist_cmd`、`remove_from_playlist_cmd`、`update_playlist_order_cmd`（右鍵加入、拖放檔案、存佇列、Delete 鍵、拖曳排序、m3u 匯入） | 三個 command 進來先檢查鎖定，前端任何入口都擋得住 |
| m3u 匯入 | `import_m3u_cmd` 一律建新歌單 | 不會寫進既有（含已鎖定）的歌單，不用擋 |
| 在歌單中尋找 | `Shell.tsx` 的 `shown`：不是「全部歌曲」時，篩選框只過濾目前清單 | 已經只作用於目前歌單；另加「篩選所有開著的歌單」 |

## 4. 做法與實作步驟

1. `db.rs`
   - `ensure_playlist_columns`：缺 `locked` 就 `ALTER TABLE playlists ADD COLUMN locked INTEGER DEFAULT 0`。`list_playlists` 回傳 `locked`。
   - `ensure_unlocked(playlist_id)`：鎖定時回傳「這個歌單已鎖定，先解鎖才能改內容」。`item_playlist(item_id)` 查項目屬於哪個歌單。
   - `remove_exact_duplicates`：同一個交易裡，依 position、id 走一遍，同一個 `song_id`（就是同一個路徑，`songs.path` 是 UNIQUE）第二次以後出現的刪掉，保留最前面那筆。
   - `similar_playlist_items`：曲名去頭尾空白、不分大小寫，加上歌手，分桶；桶內依長度排序後串成叢集（相鄰差 ≤ 2000ms），叢集內至少有兩個不同的 `song_id` 才列出。只回傳，不刪。
   - `remove_missing_items`：`DELETE FROM playlist_items WHERE playlist_id = ? AND song_id IN (SELECT id FROM songs WHERE missing = 1)`，曲庫不動。
   - `delete_playlist` 一併刪 `app_config` 的 `playlist_view:<id>`（P2-1 留下的決定）。
2. `commands.rs`：`set_playlist_locked_cmd`、`dedupe_playlist_cmd`、`similar_playlist_items_cmd`、`remove_missing_from_playlist_cmd`；登錄到 `build.rs`、`capabilities/default.json`、`main.rs`。
3. 前端
   - `playlistTools.ts`：`reorderItems(rows, sort|shuffle|reverse)` 回傳 `item_id` 的新順序（打亂用 Fisher–Yates）；`filterAcross` 在多個歌單的列裡比對篩選字。
   - `PlaylistTools.tsx`：鎖定／解鎖；移除重複；找疑似重複（列出每組，勾選後「移除勾選的 N 筆」）；移除缺檔；整單排序（12 個欄位、方向）、打亂、反轉。鎖定時其他按鈕停用。每個動作完成後重新讀歌單，狀態列寫結果與筆數。
   - `Shell.tsx`：工具列「歌單工具」（智慧歌單不顯示）；頁籤在鎖定時顯示鎖頭；鎖定時不能拖曳、右鍵沒有「從歌單移除」、右鍵「加入「X」」不列已鎖定的歌單；「篩選所有開著的歌單」勾選後，篩選結果是所有開著的（非智慧）歌單裡符合的列。

## 5. 資料變更

- `playlists.locked INTEGER DEFAULT 0`（新欄，舊資料庫補欄）。
- 刪除歌單時刪除 `app_config` 的 `playlist_view:<id>`。

## 6. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 每個動作執行完、關掉重開結果還在 | 全部寫入 SQLite；`p22_dedupe_keeps_first_and_similar_only_lists`、`p22_remove_missing_only_touches_playlist` 讀回驗證 |
| AC2 | 鎖定的歌單從任何入口都改不動 | 三個改內容的 command 與兩個新工具都先呼叫 `ensure_unlocked`；`p22_lock_and_view_key_cleanup_and_migration` |
| AC3 | 智慧歌單沒有這些選項 | 工具按鈕與「篩選所有開著的歌單」只在 `!smartList` 時出現 |
| AC4 | 疑似重複不會自動刪 | 測試確認 `similar_playlist_items` 之後項目數不變 |
| AC5 | 排序、打亂、反轉寫回的是 `playlist_items.id` | `playlistTools.test.mjs` |
| AC6 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

實機項目：在 Windows 上點過每個按鈕並重開確認（需要使用者）。

## 7. 風險

- 「移除勾選的」是逐筆呼叫 `remove_from_playlist_cmd`，中途失敗時已刪的不會回復；狀態列會顯示錯誤，重新讀歌單後看得到實際結果。
- 「篩選所有開著的歌單」每次改篩選字都重新讀每個開著的歌單；歌單很多很大時會慢一點，但只讀不寫。
