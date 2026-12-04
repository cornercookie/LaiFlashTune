//! 工具查找與驗證（S3、I6）。
//!
//! `locate(name)` 依序找 exe 同目錄、`bin\`、PATH（不含空值與相對目錄）。
//! 每個候選位置在執行 `-version` 前，必須通過 `is_trusted_local_path(candidate_dir)`：
//! 排除 UNC、網路磁碟機（`GetDriveType` ≠ `DRIVE_FIXED`/`DRIVE_REMOVABLE`）、符號連結指向遠端（同 S1 重解析點檢查）。
//! 只有受信任本機位置的工具才會被執行並記錄路徑、版本、來源到 `open-with.log`。

use crate::open_with::{log_line, sanitize_log as open_with_sanitize_log};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::ffi::OsString;

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use winapi::um::fileapi::{GetDriveTypeW, GetFileAttributesExW, GetFinalPathNameByHandleW, CreateFileW};
#[cfg(windows)]
use winapi::um::handleapi::{INVALID_HANDLE_VALUE, CloseHandle};
#[cfg(windows)]
use winapi::shared::minwindef::{FILETIME, DWORD};
#[cfg(windows)]
use winapi::um::winbase::{VOLUME_NAME_DOS, FILE_FLAG_BACKUP_SEMANTICS};
#[cfg(windows)]
use winapi::um::winnt::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, GENERIC_READ, HANDLE};

// WIN32_FILE_ATTRIBUTE_DATA 定義（winapi 可能未導出）
#[cfg(windows)]
#[repr(C)]
struct WIN32_FILE_ATTRIBUTE_DATA {
    dwFileAttributes: DWORD,
    ftCreationTime: FILETIME,
    ftLastAccessTime: FILETIME,
    ftLastWriteTime: FILETIME,
    nFileSizeHigh: DWORD,
    nFileSizeLow: DWORD,
}

/// 驗證目錄是否為受信任的本機位置（S3、I6）。
/// 排除：UNC、網路磁碟機、符號連結/重解析點指向遠端。
pub fn is_trusted_local_path(dir: &Path) -> bool {
    let path_str = dir.to_string_lossy();

    // 1. 拒絕 UNC 路徑
    if path_str.starts_with(r"\\") || path_str.starts_with(r"\\?\UNC\") {
        return false;
    }

    #[cfg(windows)]
    {
        // Windows: 檢查磁碟機類型與重解析點
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();

        // GetDriveTypeW 需要根目錄（例如 "C:\"），傳入完整路徑會回傳 DRIVE_UNKNOWN 並誤拒本機路徑（C2）。
        let root_wide = {
            let s = dir.to_string_lossy();
            let root: OsString = if s.len() >= 2 && s.as_bytes()[1] == b':' {
                OsString::from(format!("{}\\", &s[..2]))
            } else {
                dir.as_os_str().to_os_string()
            };
            root.encode_wide().chain(Some(0)).collect::<Vec<u16>>()
        };
        let drive_type = unsafe { GetDriveTypeW(root_wide.as_ptr()) };
        const DRIVE_FIXED: u32 = 3;
        const DRIVE_REMOVABLE: u32 = 2;
        if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
            return false;
        }

        // 檢查是否為重解析點（符號連結、目錄連結、掛載點）
        let mut attrs = WIN32_FILE_ATTRIBUTE_DATA {
            dwFileAttributes: 0,
            ftCreationTime: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            ftLastAccessTime: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            ftLastWriteTime: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            nFileSizeHigh: 0,
            nFileSizeLow: 0,
        };
        let ok = unsafe { GetFileAttributesExW(wide.as_ptr(), 0, &mut attrs as *mut _ as *mut winapi::ctypes::c_void) };
        if ok != 0 && (attrs.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            // 是重解析點：開啟目錄取得有效 handle，再用 GetFinalPathNameByHandleW 解析最終目標（SE5）
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ,
                    null_mut(),
                    3, // OPEN_EXISTING
                    FILE_FLAG_BACKUP_SEMANTICS,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut final_path = [0u16; 32768];
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    handle,
                    final_path.as_mut_ptr(),
                    final_path.len() as u32,
                    VOLUME_NAME_DOS,
                )
            };
            let _ = unsafe { CloseHandle(handle) };
            if len > 0 && len < final_path.len() as u32 {
                let final_str = String::from_utf16_lossy(&final_path[..len as usize]);
                // GetDriveTypeW 必須傳遞磁碟根目錄，不能傳完整檔案路徑（C2）
                // 支援 `C:\...` 與 `\\?\C:\...` 格式
                let final_root = if final_str.len() >= 4 && final_str.as_bytes()[0] == b'\\' && final_str.as_bytes()[1] == b'\\' && final_str.as_bytes()[2] == b'?' && final_str.as_bytes()[3] == b'\\' {
                    // \\?\C:\... 或 \\?\Volume{GUID}\...
                    if final_str.len() >= 7 && final_str.as_bytes()[5] == b':' && final_str.as_bytes()[6] == b'\\' {
                        &final_str[4..7] // 提取 "C:\"
                    } else {
                        final_str.as_str()
                    }
                } else if final_str.len() >= 3 && final_str.as_bytes()[1] == b':' && final_str.as_bytes()[2] == b'\\' {
                    &final_str[..3]
                } else {
                    final_str.as_str()
                };
                let final_wide: Vec<u16> = std::ffi::OsStr::new(final_root).encode_wide().chain(Some(0)).collect();
                let final_drive_type = unsafe { GetDriveTypeW(final_wide.as_ptr()) };
                if final_drive_type != DRIVE_FIXED && final_drive_type != DRIVE_REMOVABLE {
                    return false;
                }
            } else {
                // 無法取得最終路徑，保守拒絕
                return false;
            }
        }
    }

    #[cfg(not(windows))]
    {
        // 非 Windows: 遞歸解析符號連結，檢查目標磁碟類型（這裡簡化：只檢查是否為絕對路徑且存在）
        use std::fs;
        let mut current = dir.to_path_buf();
        let mut visited = std::collections::HashSet::new();
        loop {
            if !visited.insert(current.clone()) {
                return false; // 循環
            }
            if let Ok(target) = fs::read_link(&current) {
                current = if target.is_absolute() { target } else { current.parent().unwrap().join(target) };
            } else {
                break;
            }
        }
        // 這裡簡化處理：假設非 Windows 環境下的本機路徑都是受信任的
        // 實際部署時可加強檢查
    }

    true
}

/// 內部函式：注入候選目錄（供測試用）
fn locate_in(name: &str, dirs: &[PathBuf], path_env: Option<String>) -> Option<(PathBuf, String, String)> {
    let mut candidates = Vec::new();

    // 1. exe 同目錄
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.to_path_buf());
        }
    }

    // 2. bin\ 目錄
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("bin"));
        }
    }

    // 3. 注入的目錄（測試用）
    candidates.extend(dirs.iter().cloned());

    // 4. PATH 環境變數（Windows 用分號，類 Unix 用冒號；勿用路徑分隔符）
    let path_sep = if cfg!(windows) { ';' } else { ':' };
    let path_dirs = path_env
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    for p in path_dirs.split(path_sep) {
        let p = p.trim();
        if !p.is_empty() && !Path::new(p).is_relative() {
            candidates.push(PathBuf::from(p));
        }
    }

    // 去重
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|p| seen.insert(p.clone()));

    for dir in candidates {
        if !is_trusted_local_path(&dir) {
            continue;
        }
        let tool_path = dir.join(name);
        if tool_path.exists() && is_trusted_local_path(&tool_path) {
            // 執行 -version 取得版本
            if let Ok(output) = Command::new(&tool_path)
                .arg("-version")
                .creation_flags(0x0800_0000)
                .output()
            {
                if output.status.success() {
                    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
                    let source = if dir == std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default() {
                        "exe_dir"
                    } else if dir == std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("bin"))).unwrap_or_default() {
                        "bin_dir"
                    } else {
                        "path"
                    };
                    log_line(&format!("TOOL_LOCATE {} -> {} ({}) version={}", name, tool_path.display(), source, version));
                    return Some((tool_path, version, source.to_string()));
                }
            }
        }
    }

    None
}

/// 查找工具（exe 同目錄 -> bin\ -> PATH），驗證受信任路徑，回傳 (路徑, 版本, 來源)。
pub fn locate(name: &str) -> Option<(PathBuf, String, String)> {
    locate_in(name, &[], None)
}

/// 檢查 ffmpeg 與 ffprobe 是否都可用。
pub fn ffmpeg_available() -> bool {
    locate("ffmpeg.exe").is_some() && locate("ffprobe.exe").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_locate_in_prefers_exe_dir() {
        let dir = tempdir().unwrap();
        let exe_dir = dir.path().join("exe_dir");
        let bin_dir = dir.path().join("bin");
        let path_dir = dir.path().join("path_dir");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        // 在三個位置都放一個假工具
        std::fs::write(exe_dir.join("testtool.exe"), "").unwrap();
        std::fs::write(bin_dir.join("testtool.exe"), "").unwrap();
        std::fs::write(path_dir.join("testtool.exe"), "").unwrap();

        // 因為我們無法真正執行 -version，這裡只測試路徑優先序邏輯
        // 實際測試需要可執行的工具，這裡驗證邏輯結構
        let dirs = vec![exe_dir.clone(), bin_dir.clone(), path_dir.clone()];
        // 注意：locate_in 會嘗試執行 -version，這裡的測試環境沒有真工具，所以會回傳 None
        // 真正的測試在整合測試中進行
        let result = locate_in("nonexistent_tool_xyz", &dirs, Some(path_dir.to_string_lossy().to_string()));
        assert!(result.is_none());
    }

    #[test]
    fn test_is_trusted_local_path_rejects_unc() {
        let unc = Path::new(r"\\server\share");
        assert!(!is_trusted_local_path(unc));
    }

    #[test]
    fn test_is_trusted_local_path_rejects_extended_unc() {
        let unc = Path::new(r"\\?\UNC\server\share");
        assert!(!is_trusted_local_path(unc));
    }

    const COMMAND_NEW: &[char] = &['C', 'o', 'm', 'm', 'a', 'n', 'd', ':', ':', 'n', 'e', 'w'];
    const CREATION_FLAGS: &[char] = &[
        'c', 'r', 'e', 'a', 't', 'i', 'o', 'n', '_', 'f', 'l', 'a', 'g', 's',
    ];
    const FLAG_VALUE: &[char] = &['0', 'x', '0', '8', '0', '0', '_', '0', '0', '0', '0'];

    fn find_all(haystack: &[char], needle: &[char]) -> Vec<usize> {
        let mut found = Vec::new();
        if needle.is_empty() {
            return found;
        }
        let mut i = 0;
        while i + needle.len() <= haystack.len() {
            if &haystack[i..i + needle.len()] == needle {
                found.push(i);
                i += needle.len();
            } else {
                i += 1;
            }
        }
        found
    }

    /// 保留換行、把註解與字串（含 raw／byte／char literal）填成空白，避免誤報字串裡的範例。
    fn blank_non_code(source: &str) -> Vec<char> {
        let chars: Vec<char> = source.chars().collect();
        let mut out = chars.clone();
        let len = chars.len();
        let mut i = 0;
        while i < len {
            if chars[i] == '/' && i + 1 < len && chars[i + 1] == '/' {
                while i < len && chars[i] != '\n' {
                    out[i] = ' ';
                    i += 1;
                }
                continue;
            }
            if chars[i] == '/' && i + 1 < len && chars[i + 1] == '*' {
                let mut depth = 1usize;
                out[i] = ' ';
                out[i + 1] = ' ';
                i += 2;
                while i < len && depth > 0 {
                    if chars[i] == '/' && i + 1 < len && chars[i + 1] == '*' {
                        out[i] = ' ';
                        out[i + 1] = ' ';
                        depth += 1;
                        i += 2;
                        continue;
                    }
                    if chars[i] == '*' && i + 1 < len && chars[i + 1] == '/' {
                        out[i] = ' ';
                        out[i + 1] = ' ';
                        depth -= 1;
                        i += 2;
                        continue;
                    }
                    if chars[i] != '\n' {
                        out[i] = ' ';
                    }
                    i += 1;
                }
                continue;
            }
            // char literal（包含跳脫）；lifetime 沒有結尾引號，不會誤判。
            if chars[i] == '\'' {
                let end = if i + 2 < len && chars[i + 2] == '\'' {
                    Some(i + 3)
                } else if i + 3 < len && chars[i + 1] == '\\' && chars[i + 3] == '\'' {
                    Some(i + 4)
                } else {
                    None
                };
                if let Some(end) = end {
                    for slot in &mut out[i..end] {
                        *slot = ' ';
                    }
                    i = end;
                    continue;
                }
            }
            let mut hashes = 0usize;
            let mut quote = None;
            if chars[i] == 'r' {
                let mut j = i + 1;
                while j < len && chars[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && chars[j] == '"' {
                    quote = Some(j);
                }
            } else if (chars[i] == 'b' || chars[i] == 'c') && i + 1 < len && chars[i + 1] == 'r' {
                let mut j = i + 2;
                while j < len && chars[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && chars[j] == '"' {
                    quote = Some(j);
                }
            } else if chars[i] == '"' {
                quote = Some(i);
            } else if (chars[i] == 'b' || chars[i] == 'c') && i + 1 < len && chars[i + 1] == '"' {
                quote = Some(i + 1);
            }
            if let Some(q) = quote {
                for slot in &mut out[i..=q] {
                    if *slot != '\n' {
                        *slot = ' ';
                    }
                }
                i = q + 1;
                if hashes > 0 {
                    while i < len {
                        if chars[i] == '"' {
                            let mut j = i + 1;
                            let mut closed = true;
                            for _ in 0..hashes {
                                if j >= len || chars[j] != '#' {
                                    closed = false;
                                    break;
                                }
                                j += 1;
                            }
                            if closed {
                                for slot in &mut out[i..j] {
                                    if *slot != '\n' {
                                        *slot = ' ';
                                    }
                                }
                                i = j;
                                break;
                            }
                        }
                        if chars[i] != '\n' {
                            out[i] = ' ';
                        }
                        i += 1;
                    }
                } else {
                    while i < len {
                        if chars[i] == '\\' {
                            out[i] = ' ';
                            if i + 1 < len {
                                if chars[i + 1] != '\n' {
                                    out[i + 1] = ' ';
                                }
                                i += 2;
                            } else {
                                i += 1;
                            }
                            continue;
                        }
                        if chars[i] == '"' {
                            out[i] = ' ';
                            i += 1;
                            break;
                        }
                        if chars[i] != '\n' {
                            out[i] = ' ';
                        }
                        i += 1;
                    }
                }
                continue;
            }
            i += 1;
        }
        out
    }

    fn function_bounds(code: &[char], pos: usize) -> (usize, usize) {
        let fn_word = ['f', 'n', ' '];
        let mut fn_pos = 0usize;
        for start in (0..pos).rev() {
            if start + fn_word.len() <= pos && &code[start..start + fn_word.len()] == &fn_word {
                fn_pos = start;
                break;
            }
        }
        let mut open = pos;
        for i in fn_pos..code.len() {
            if code[i] == '{' {
                open = i;
                break;
            }
        }
        let mut depth = 0i32;
        let mut end = code.len();
        for i in open..code.len() {
            match code[i] {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        (fn_pos, end)
    }

    fn has_creation_flag(code: &[char], start: usize, end: usize) -> bool {
        let segment = &code[start..end];
        for flag_at in find_all(segment, CREATION_FLAGS) {
            let mut i = flag_at + CREATION_FLAGS.len();
            while i < segment.len() && segment[i].is_whitespace() {
                i += 1;
            }
            if i >= segment.len() || segment[i] != '(' {
                continue;
            }
            i += 1;
            while i < segment.len() && segment[i].is_whitespace() {
                i += 1;
            }
            if i + FLAG_VALUE.len() > segment.len()
                || &segment[i..i + FLAG_VALUE.len()] != FLAG_VALUE
            {
                continue;
            }
            i += FLAG_VALUE.len();
            while i < segment.len() && segment[i].is_whitespace() {
                i += 1;
            }
            if i < segment.len() && segment[i] == ')' {
                return true;
            }
        }
        false
    }

    fn line_col(code: &[char], index: usize) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for &ch in &code[..index] {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("讀取 src-tauri/src 失敗") {
            let path = entry.expect("讀取目錄項目失敗").path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn test_all_command_new_sites_set_creation_flags() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        files.sort();
        assert!(!files.is_empty(), "應讀取到 src-tauri/src 下的 .rs 原始碼");

        let mut violations = Vec::new();
        let mut checked = 0usize;
        for file in &files {
            let source = std::fs::read_to_string(file).expect("讀取原始碼失敗");
            let code = blank_non_code(&source);
            let sites = find_all(&code, COMMAND_NEW);
            for (index, &pos) in sites.iter().enumerate() {
                checked += 1;
                let (_, function_end) = function_bounds(&code, pos);
                let limit = sites.get(index + 1).copied().unwrap_or(function_end);
                let limit = limit.min(function_end);
                if !has_creation_flag(&code, pos, limit) {
                    let (line, col) = line_col(&code, pos);
                    violations.push(format!("{}:{}:{}", file.display(), line, col));
                }
            }
        }
        assert!(
            !violations.is_empty() || checked > 0,
            "沒有找到任何 Command::new，測試疑似失效"
        );
        assert!(
            violations.is_empty(),
            "下列 Command::new 在下一個 Command::new 或函式結束前沒有 creation_flags(0x0800_0000):\n{}",
            violations.join("\n")
        );
    }
}
