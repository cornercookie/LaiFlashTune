# [#17] P2-6 快捷鍵：Design

> 依根目錄 `AGENTS.md` 記錄設計與實作步驟。審查紀錄見 `Review.md`。

## 0. 基本資訊

| 項目 | 內容 |
| --- | --- |
| 任務／來源 | [#17] P2-6；`planning.md`；`planning/P2-library-playlists/Design.md` 第 6 項 |
| 預審處理 | #4（Tauri ACL 描述）、#5（快捷鍵依賴書籤與評分，排到它們後面）、#12（「顯示或隱藏視窗」沒有對應的 command：本機用 `core:window:allow-hide`，全域在 Rust 端直接處理） |
| 基準 | `main@e7f73bc` |
| 版本 | v1（2026-12-24） |

## 1. 目標與範圍

- 目標：動作 → 按鍵的對照表存在 `app_config.hotkeys`；本機快捷鍵在視窗前景時生效，改了立刻生效；全域快捷鍵在視窗縮到系統匣時也能用，預設全部不綁；不綁媒體鍵；設定成跟已有的相同時提示衝突。
- 範圍：`src/player/hotkeys.ts`（按鍵表、衝突檢查）、`HotkeySettings.tsx`、`Shell.tsx`（本機處理、`hotkey` 事件）、`src-tauri/src/hotkeys.rs`（全域註冊）、`Cargo.toml`（`windows` crate 多開 `Win32_UI_Input_KeyboardAndMouse`）、command 登錄。
- 可設定的動作（19 個）：播放／暫停、停止、上一首、下一首、音量加減（每次 5%）、靜音、快轉與倒退 N 秒（N 可設 1–600，預設 5）、切換播放模式、加書籤（P2-3）、評分 1–5（P2-4）、開關等化器、開關迷你模式、顯示或隱藏視窗。

## 2. 與原規劃不同的地方

原規劃寫「要加 `tauri-plugin-global-shortcut`（crate、npm 套件、capability）」。實作改用 Win32 `RegisterHotKey`：

- `windows` crate（=0.62.2）本來就是相依套件，只多開一個 feature，不必新增 crate 與 npm 套件，也不用加 plugin 的 capability；新增套件需要使用者另外同意，這樣可以不卡在那一步。
- 註冊、取消與 `WM_HOTKEY` 都在同一條專用執行緒（`global-hotkeys`）上，跟 Win32 的規定一致；不經過 WebView，所以視窗藏起來時「顯示或隱藏視窗」也叫得回來。
- 如果之後還是想換成 plugin，前端的按鍵字串格式可以沿用。

## 3. 圖

```mermaid
flowchart LR
  K["keydown（視窗在前景）"] --> C["comboFromEvent → Ctrl+Alt+Shift+Win+code"]
  C --> M{"hotkeys.local 有這個按鍵？"}
  M -- 有 --> A["actionRef(action)"]
  M -- 沒有 --> F["固定鍵：Enter／Delete／Ctrl+F"]
  S["設定頁改全域快捷鍵"] --> R["set_global_hotkeys_cmd"]
  R --> V["hotkeys::validate<br/>動作白名單、媒體鍵、要有 Ctrl／Alt／Win、不能重複"]
  V --> T["global-hotkeys 執行緒<br/>UnregisterHotKey 全部 → RegisterHotKey"]
  T -- "WM_HOTKEY" --> E{"show_hide？"}
  E -- 是 --> W["Rust 直接 show／hide 主視窗"]
  E -- 否 --> H["emit('hotkey', action)"] --> A
```

## 4. 現況（`e7f73bc`）

| 項目 | 證據 | 結論 |
| --- | --- | --- |
| 本機快捷鍵 | `Shell.tsx` keydown：Space、Enter、Delete、Alt+←／→、Ctrl+F 寫死 | Space、Alt+←／→ 變成可改的預設值；Enter、Delete、Ctrl+F 固定 |
| 媒體鍵 | `transport.rs` 用 SMTC（souvlaki）接媒體鍵 | 快捷鍵一律拒絕 `Media*`、`AudioVolume*`、`Launch*` |
| 隱藏視窗 | capability 已有 `core:window:allow-hide`、`allow-show` | 本機「顯示或隱藏」用前端 window API 藏起來 |

## 5. 做法與實作步驟

1. `hotkeys.ts`：`ACTIONS`、`DEFAULT_HOTKEYS`（本機 Space／Alt+→／Alt+←，全域空的）、`comboFromEvent`、`parseHotkeys`（壞資料用預設、丟掉不認得的動作與媒體鍵、秒數夾 1–600）、`findConflicts`（同範圍重複、撞到固定鍵、全域跟本機同鍵、全域沒有修飾鍵）。動作清單由 node 測試跟 `hotkeys.rs` 比對一致。
2. `HotkeySettings.tsx`：每個動作兩欄（本機、全域），「設定」之後按下組合鍵（capture 階段接住，Shell 不會把這一下當動作），Esc 取消，可清除；衝突與註冊失敗都列出來。改了立刻存 `hotkeys` 並生效。
3. `Shell.tsx`：keydown 先查本機表，命中就執行動作（按鈕上的空白鍵照舊按按鈕）；監聽 `hotkey` 事件；`actionRef` 每次 render 更新。啟動時讀設定並註冊全域快捷鍵。
4. `hotkeys.rs`：`parse_global` 把按鍵字串轉成修飾鍵與虛擬鍵碼；`validate`；Windows 上 `start` 開執行緒（`setup` 時呼叫），`set` 用 `PostThreadMessageW` 通知該執行緒重新註冊並等結果；註冊時加 `MOD_NOREPEAT`。
5. command：`set_global_hotkeys_cmd(bindings)`，回傳註冊成功的動作與「動作：原因」。

## 6. 資料變更

- `app_config.hotkeys`：`{ local: {動作: 按鍵}, global: {動作: 按鍵}, seekSeconds }`。

## 7. 完成條件

| 編號 | 條件 | 驗證方式 |
| --- | --- | --- |
| AC1 | 改一個本機快捷鍵後立刻生效，關掉重開還在 | 改動直接寫進 `hotkeysRef` 與 `app_config.hotkeys`；啟動時 `parseHotkeys` 讀回（`hotkeys.test.mjs`）。實際按鍵要在 Windows 上確認 |
| AC2 | 全域快捷鍵在視窗縮到系統匣時也能用 | 用 `RegisterHotKey`（系統層級，不依賴視窗焦點），顯示／隱藏在 Rust 端處理。**要使用者在 Windows 上確認**：Wine 沒有可測的桌面工作階段 |
| AC3 | 設定成跟已有的相同時提示衝突 | `findConflicts` 測試；後端 `validate` 也擋同一鍵兩個動作（`validate_reports_unknown_actions_and_duplicate_keys`） |
| AC4 | 不綁媒體鍵；全域預設全部不綁 | `parse_global_accepts_modified_keys_and_rejects_media_and_bare_keys`；`DEFAULT_HOTKEYS.global` 是空的 |
| AC5 | cargo test、node 測試全過；release exe 建置 | Docker（Review.md） |

## 8. 風險

- 別的程式已經註冊同一個全域組合鍵時，`RegisterHotKey` 會失敗，畫面列出「已經被其他程式用了」。
- 視窗縮到系統匣時，WebView 的 JS 仍在跑，所以除了顯示／隱藏以外的動作走前端事件；如果日後 WebView 在隱藏時被暫停，要把播放控制也搬到 Rust 端。
