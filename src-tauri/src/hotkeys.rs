//! 全域快捷鍵（P2-6）：視窗不在前景、縮到系統匣時也有效。
//!
//! 用 Win32 `RegisterHotKey`，在一條專用執行緒上註冊並跑訊息迴圈；按下時發 `hotkey` 事件給前端，
//! 「顯示或隱藏視窗」直接在這裡處理（視窗藏起來時也要能叫回來）。
//! 沒有另外加 `tauri-plugin-global-shortcut`：`windows` crate 本來就是相依套件，只多開一個 feature，不必新增套件。
//!
//! 按鍵字串跟前端 `hotkeys.ts` 相同：`Ctrl+Alt+Shift+Win+<KeyboardEvent.code>`，修飾鍵順序固定。
//! 不接受媒體鍵（交給 SMTC，搶走會跟其他播放器衝突），也不接受沒有 Ctrl／Alt／Win 的一般按鍵（會吃掉所有程式的打字）。

use serde::{Deserialize, Serialize};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

/// 可以綁的動作。跟前端 `hotkeys.ts` 的 ACTIONS 一致（node 測試會比對）。
pub const ACTIONS: &[&str] = &[
    "play_pause", "stop", "prev", "next", "volume_up", "volume_down", "mute", "seek_forward", "seek_back",
    "cycle_mode", "add_bookmark", "rate_1", "rate_2", "rate_3", "rate_4", "rate_5", "toggle_eq", "toggle_mini",
    "show_hide",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Binding {
    pub action: String,
    pub combo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RegisterResult {
    /// 註冊成功的動作。
    pub registered: Vec<String>,
    /// 「動作：原因」，例如按鍵被別的程式佔走。
    pub failed: Vec<String>,
}

fn vk_of(code: &str) -> Option<u32> {
    if let Some(c) = code.strip_prefix("Key") {
        let b = c.as_bytes();
        if b.len() == 1 && b[0].is_ascii_uppercase() { return Some(b[0] as u32); }
        return None;
    }
    if let Some(d) = code.strip_prefix("Digit") {
        let b = d.as_bytes();
        if b.len() == 1 && b[0].is_ascii_digit() { return Some(b[0] as u32); }
        return None;
    }
    if let Some(n) = code.strip_prefix("Numpad") {
        if let Ok(d) = n.parse::<u32>() { return (d <= 9).then_some(0x60 + d); }
        return match n {
            "Multiply" => Some(0x6A), "Add" => Some(0x6B), "Subtract" => Some(0x6D),
            "Decimal" => Some(0x6E), "Divide" => Some(0x6F), _ => None,
        };
    }
    if let Some(n) = code.strip_prefix('F') {
        if let Ok(d) = n.parse::<u32>() { return (1..=24).contains(&d).then_some(0x6F + d); }
    }
    Some(match code {
        "Space" => 0x20, "Enter" => 0x0D, "Tab" => 0x09, "Escape" => 0x1B, "Backspace" => 0x08,
        "PageUp" => 0x21, "PageDown" => 0x22, "End" => 0x23, "Home" => 0x24,
        "ArrowLeft" => 0x25, "ArrowUp" => 0x26, "ArrowRight" => 0x27, "ArrowDown" => 0x28,
        "Insert" => 0x2D, "Delete" => 0x2E,
        "Semicolon" => 0xBA, "Equal" => 0xBB, "Comma" => 0xBC, "Minus" => 0xBD, "Period" => 0xBE,
        "Slash" => 0xBF, "Backquote" => 0xC0, "BracketLeft" => 0xDB, "Backslash" => 0xDC,
        "BracketRight" => 0xDD, "Quote" => 0xDE,
        _ => return None,
    })
}

/// 解析成 (修飾鍵, 虛擬鍵碼)。格式不對、媒體鍵、全域卻沒有 Ctrl／Alt／Win（F 鍵除外）都回錯誤。
pub fn parse_global(combo: &str) -> Result<(u32, u32), String> {
    let parts: Vec<&str> = combo.split('+').collect();
    let (key, mods) = parts.split_last().ok_or("按鍵是空的")?;
    let mut m = 0u32;
    let order = ["Ctrl", "Alt", "Shift", "Win"];
    let mut last: Option<usize> = None;
    for p in mods {
        let idx = order.iter().position(|o| o == p).ok_or_else(|| format!("不認得的修飾鍵：{p}"))?;
        if last.map(|l| idx <= l).unwrap_or(false) { return Err("修飾鍵的順序要是 Ctrl、Alt、Shift、Win，而且不能重複".into()); }
        last = Some(idx);
        m |= match idx { 0 => MOD_CONTROL, 1 => MOD_ALT, 2 => MOD_SHIFT, _ => MOD_WIN };
    }
    if key.starts_with("Media") || key.starts_with("AudioVolume") || key.starts_with("Launch") {
        return Err("媒體鍵交給系統媒體控制處理，不能設成快捷鍵".into());
    }
    let vk = vk_of(key).ok_or_else(|| format!("這個按鍵不能設成全域快捷鍵：{key}"))?;
    let is_f_key = (0x70..=0x87).contains(&vk);
    if m & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 && !is_f_key {
        return Err("全域快捷鍵要加上 Ctrl、Alt 或 Win，不然會吃掉其他程式的打字".into());
    }
    Ok((m, vk))
}

/// 不能設成全域快捷鍵的常用組合（複製、貼上、剪下、復原、全選、存檔、關閉視窗、切換視窗）。
const RESERVED_GLOBAL: &[&str] = &[
    "Ctrl+KeyC", "Ctrl+KeyV", "Ctrl+KeyX", "Ctrl+KeyZ", "Ctrl+KeyY", "Ctrl+KeyA", "Ctrl+KeyS", "Ctrl+KeyF", "Ctrl+KeyP",
    "Ctrl+KeyW", "Ctrl+KeyT", "Ctrl+KeyN", "Alt+F4", "Alt+Tab", "Ctrl+Tab", "Ctrl+Escape", "Win+KeyL", "Win+KeyD", "Win+KeyE", "Win+KeyR",
];

/// 驗證一組全域綁定：動作要在清單裡、按鍵要合法、同一個按鍵不能綁兩個動作。
pub fn validate(bindings: &[Binding]) -> (Vec<(String, u32, u32)>, Vec<String>) {
    let mut ok = Vec::new();
    let mut failed = Vec::new();
    let mut seen = std::collections::HashMap::new();
    let mut per_action = std::collections::HashSet::new();
    for b in bindings {
        if !ACTIONS.contains(&b.action.as_str()) {
            failed.push(format!("{}：不認得的動作", b.action));
            continue;
        }
        // 每個動作最多一個全域鍵（總數因此不會超過動作數），常用的系統組合鍵不能搶
        if !per_action.insert(b.action.clone()) {
            failed.push(format!("{}：每個動作只能有一個全域快捷鍵", b.action));
            continue;
        }
        if RESERVED_GLOBAL.iter().any(|r| r.eq_ignore_ascii_case(b.combo.trim())) {
            failed.push(format!("{}：{} 是系統或其他程式常用的組合鍵，不能設成全域快捷鍵", b.action, b.combo));
            continue;
        }
        match parse_global(&b.combo) {
            Err(e) => failed.push(format!("{}：{e}", b.action)),
            Ok(key) => {
                if let Some(other) = seen.insert(key, b.action.clone()) {
                    failed.push(format!("{}：跟「{other}」用同一個按鍵", b.action));
                    seen.insert(key, other);
                    continue;
                }
                ok.push((b.action.clone(), key.0, key.1));
            }
        }
    }
    (ok, failed)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use tauri::{AppHandle, Emitter, Manager};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY, WM_USER};

    const WM_REBIND: u32 = WM_APP + 1;

    struct Shared {
        thread_id: u32,
        pending: Vec<(String, u32, u32)>,
        reply: Option<std::sync::mpsc::Sender<RegisterResult>>,
    }

    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();

    pub fn start(app: AppHandle) {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("global-hotkeys".into()).spawn(move || {
            let tid = unsafe { GetCurrentThreadId() };
            // 執行緒第一次取訊息時才有訊息佇列；先建好再通知可以開始，否則太早的 PostThreadMessageW 會失敗。
            let mut warm = MSG::default();
            let _ = unsafe { PeekMessageW(&mut warm, None, WM_USER, WM_USER, PM_NOREMOVE) };
            let _ = SHARED.set(Mutex::new(Shared { thread_id: tid, pending: Vec::new(), reply: None }));
            let _ = ready_tx.send(());
            let mut active: Vec<String> = Vec::new();
            let mut msg = MSG::default();
            loop {
                let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                if got.0 <= 0 { break; }
                if msg.message == WM_REBIND {
                    let (wanted, reply) = {
                        let Some(shared) = SHARED.get() else { continue };
                        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                        (std::mem::take(&mut s.pending), s.reply.take())
                    };
                    for i in 0..active.len() {
                        let _ = unsafe { UnregisterHotKey(None, i as i32 + 1) };
                    }
                    active.clear();
                    let mut result = RegisterResult::default();
                    for (action, mods, vk) in wanted {
                        let id = active.len() as i32 + 1;
                        match unsafe { RegisterHotKey(None, id, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk) } {
                            Ok(()) => { result.registered.push(action.clone()); active.push(action); }
                            Err(_) => result.failed.push(format!("{action}：這個按鍵已經被其他程式用了")),
                        }
                    }
                    if let Some(tx) = reply { let _ = tx.send(result); }
                } else if msg.message == WM_HOTKEY {
                    let idx = msg.wParam.0 as usize;
                    if idx >= 1 && idx <= active.len() {
                        let action = active[idx - 1].clone();
                        if action == "show_hide" {
                            if let Some(w) = app.get_webview_window("main") {
                                let visible = w.is_visible().unwrap_or(true) && !w.is_minimized().unwrap_or(false);
                                if visible { let _ = w.hide(); } else { let _ = w.show(); let _ = w.unminimize(); let _ = w.set_focus(); }
                            }
                        } else {
                            let _ = app.emit("hotkey", action);
                        }
                    }
                }
            }
        }).ok();
        let _ = ready_rx.recv_timeout(std::time::Duration::from_secs(2));
    }

    pub fn set(bindings: Vec<(String, u32, u32)>) -> Result<RegisterResult, String> {
        let shared = SHARED.get().ok_or("全域快捷鍵的執行緒沒有啟動")?;
        let (tx, rx) = std::sync::mpsc::channel();
        let tid = {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            s.pending = bindings;
            s.reply = Some(tx);
            s.thread_id
        };
        unsafe { PostThreadMessageW(tid, WM_REBIND, WPARAM(0), LPARAM(0)) }.map_err(|e| format!("通知快捷鍵執行緒失敗：{e}"))?;
        rx.recv_timeout(std::time::Duration::from_secs(3)).map_err(|_| "快捷鍵執行緒沒有回應".to_string())
    }
}

#[cfg(windows)]
pub use platform::start;

/// 換掉全部的全域快捷鍵。不合法的先列為失敗，其餘交給系統註冊。
pub fn set_global(bindings: &[Binding]) -> Result<RegisterResult, String> {
    let (ok, mut failed) = validate(bindings);
    #[cfg(windows)]
    {
        let mut result = platform::set(ok)?;
        failed.append(&mut result.failed);
        result.failed = failed;
        Ok(result)
    }
    #[cfg(not(windows))]
    {
        let _ = ok;
        failed.push("全域快捷鍵只支援 Windows".into());
        Ok(RegisterResult { registered: Vec::new(), failed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_global_accepts_modified_keys_and_rejects_media_and_bare_keys() {
        assert_eq!(parse_global("Ctrl+Alt+KeyP").unwrap(), (MOD_CONTROL | MOD_ALT, 0x50));
        assert_eq!(parse_global("Win+ArrowRight").unwrap(), (MOD_WIN, 0x27));
        assert_eq!(parse_global("Ctrl+Shift+Digit5").unwrap(), (MOD_CONTROL | MOD_SHIFT, 0x35));
        assert_eq!(parse_global("F9").unwrap(), (0, 0x78), "F 鍵可以不加修飾鍵");
        assert_eq!(parse_global("Alt+Numpad3").unwrap(), (MOD_ALT, 0x63));
        assert!(parse_global("KeyP").is_err(), "沒有修飾鍵會吃掉打字");
        assert!(parse_global("Shift+KeyP").is_err(), "只有 Shift 也不行");
        assert!(parse_global("Ctrl+MediaPlayPause").is_err(), "媒體鍵交給 SMTC");
        assert!(parse_global("Ctrl+AudioVolumeUp").is_err());
        assert!(parse_global("Alt+Ctrl+KeyP").is_err(), "修飾鍵順序固定");
        assert!(parse_global("Hyper+KeyP").is_err());
        assert!(parse_global("Ctrl+Ctrl+KeyP").is_err());
        assert!(parse_global("Ctrl+Fn").is_err());
        assert!(parse_global("").is_err());
    }

    #[test]
    fn validate_reports_unknown_actions_and_duplicate_keys() {
        let b = |a: &str, c: &str| Binding { action: a.into(), combo: c.into() };
        let (ok, failed) = validate(&[b("play_pause", "Ctrl+Alt+KeyP"), b("next", "Ctrl+Alt+KeyP"), b("bogus", "Ctrl+KeyB"), b("stop", "KeyS")]);
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].0, "play_pause");
        assert_eq!(failed.len(), 3, "{failed:?}");
        assert!(failed[0].contains("play_pause"), "同一個按鍵要點名衝突的動作：{failed:?}");
        let (ok, failed) = validate(&[b("play_pause", "Ctrl+Alt+KeyP"), b("play_pause", "Ctrl+Alt+KeyO"), b("next", "Ctrl+KeyC")]);
        assert_eq!(ok.len(), 1);
        assert!(failed.iter().any(|f| f.contains("只能有一個")), "{failed:?}");
        assert!(failed.iter().any(|f| f.contains("Ctrl+KeyC")), "複製鍵不能搶：{failed:?}");
    }
}
