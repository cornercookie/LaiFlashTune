//! 改使用者檔案時用的安全寫法（實作審查 Security 階段）。
//!
//! - `edit_in_copy`：lofty 寫標籤是「截斷原檔再整份寫回」，寫到一半失敗（磁碟滿、當機、拔隨身碟）音檔就毀了。
//!   改成先複製到同一個資料夾的暫存檔、在暫存檔上改，成功後才換掉原檔。複製失敗（例如空間不夠）時原檔完全沒動。
//! - `move_no_replace`：Windows 的 `std::fs::rename` 會直接蓋掉已存在的目的檔；改名要用不覆蓋的系統呼叫，
//!   讓「目的地已經有檔案」由系統判斷，不靠先查再改（中間有空檔）。
//! - `same_file`：判斷兩個路徑是不是同一個檔案（只差大小寫的改名），用系統正規化後的路徑，不用自己轉小寫。

use std::path::{Path, PathBuf};

/// 標籤寫入的檔案大小上限：lofty 會把檔案整份讀進記憶體再寫，太大的檔案不寫。
pub const TAG_WRITE_MAX: u64 = 1024 * 1024 * 1024;

/// 在同一個資料夾複製一份暫存檔，交給 `f` 改，成功後換掉原檔。失敗時刪掉暫存檔，原檔不動。
pub fn edit_in_copy<T>(path: &Path, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("讀不到檔案：{e}"))?;
    if meta.len() > TAG_WRITE_MAX {
        return Err(format!("檔案超過 {} MB，不寫標籤（寫入時要整份讀進記憶體）", TAG_WRITE_MAX / 1024 / 1024));
    }
    let dir = path.parent().ok_or("找不到檔案所在的資料夾")?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = unique_temp(dir, &name)?;
    if let Err(e) = std::fs::copy(path, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("先複製一份再改，但複製失敗（原檔沒有動）：{e}"));
    }
    let out = match f(&tmp) {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::OpenOptions::new().write(true).open(&tmp).and_then(|f| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("寫入暫存檔失敗（原檔沒有動）：{e}"));
    }
    // 這裡要蓋掉原檔，是刻意的
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("換掉原檔失敗（原檔沒有動）：{e}"));
    }
    Ok(out)
}

/// 在 `dir` 建一個還不存在的暫存檔名（建好空檔佔位，避免跟別的程式撞名）。
fn unique_temp(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let pid = std::process::id();
    for n in 0..1000u32 {
        let p = dir.join(format!(".{name}.sonicledger-{pid}-{n}.tmp"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("建不了暫存檔：{e}")),
        }
    }
    Err("建不了暫存檔".into())
}

/// 改名或搬移；目的地已經有檔案就失敗（不覆蓋）。可以跨磁碟（會先複製再刪原檔）。
pub fn move_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let w = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (a, b) = (w(from), w(to));
        // MOVEFILE_COPY_ALLOWED = 0x2；沒有 MOVEFILE_REPLACE_EXISTING，目的地有檔案時系統會拒絕
        let ok = unsafe { winapi::um::winbase::MoveFileExW(a.as_ptr(), b.as_ptr(), 0x2) };
        if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
    #[cfg(not(windows))]
    {
        if to.exists() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "目的地已經有檔案"));
        }
        std::fs::rename(from, to)
    }
}

/// 兩個路徑是不是同一個檔案（例如只差大小寫）。用系統正規化的結果比，不自己轉小寫：
/// Rust 跟 NTFS 的大小寫對照不完全一樣，自己轉可能把另一個檔當成同一個。
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// 不跟隨既有的檔案或連結：檔案已經存在就失敗。
pub fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_in_copy_keeps_original_on_failure_and_replaces_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.bin");
        std::fs::write(&p, b"original").unwrap();
        let err = edit_in_copy(&p, |tmp| { std::fs::write(tmp, b"half").unwrap(); Err::<(), _>("壞了".to_string()) }).unwrap_err();
        assert_eq!(err, "壞了");
        assert_eq!(std::fs::read(&p).unwrap(), b"original", "失敗時原檔不動");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "暫存檔清掉了");
        edit_in_copy(&p, |tmp| { assert_eq!(std::fs::read(tmp).unwrap(), b"original"); std::fs::write(tmp, b"new").map_err(|e| e.to_string()) }).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn move_no_replace_refuses_existing_target() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        std::fs::write(&a, b"A").unwrap();
        std::fs::write(&b, b"B").unwrap();
        assert!(move_no_replace(&a, &b).is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"B", "目的地的檔案沒被蓋掉");
        let c = dir.path().join("sub").join("c.txt");
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        move_no_replace(&a, &c).unwrap();
        assert!(!a.exists() && c.exists());
        assert!(write_new(&b, b"x").is_err(), "write_new 不覆蓋");
        assert!(same_file(&b, &b) && !same_file(&b, &c));
    }
}
