//! 關機、睡眠、休眠的後端把關（實作審查 Security 階段）。
//!
//! 這些 command 不能讓網頁內容隨時叫用。只有後端自己知道「該關機了」的時候才會「上膛」一次：
//! - 排程執行緒觸發了關機／睡眠／休眠任務；
//! - 勾了「完成後關機」的批次轉檔做完（沒有被取消）。
//! 前端顯示 60 秒可以取消的倒數，倒數完呼叫 command，command 用掉這次上膛。沒有上膛就拒絕。
//! 上膛 10 分鐘內沒用就失效；使用者按「取消關機」也會清掉。

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Shutdown,
    Sleep,
    Hibernate,
}

const VALID: Duration = Duration::from_secs(10 * 60);

fn armed() -> &'static Mutex<Vec<(Kind, Instant)>> {
    static CELL: Mutex<Vec<(Kind, Instant)>> = Mutex::new(Vec::new());
    &CELL
}

pub fn arm(kind: Kind) {
    let mut a = armed().lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|(_, at)| at.elapsed() < VALID);
    a.push((kind, Instant::now()));
}

/// 用掉一次上膛；沒有（或過期）就回 false。
pub fn take(kind: Kind) -> bool {
    let mut a = armed().lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|(_, at)| at.elapsed() < VALID);
    match a.iter().position(|(k, _)| *k == kind) {
        Some(i) => { a.remove(i); true }
        None => false,
    }
}

pub fn disarm_all() {
    armed().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_armed_once() {
        disarm_all();
        assert!(!take(Kind::Shutdown), "沒上膛不能關機");
        arm(Kind::Shutdown);
        assert!(!take(Kind::Sleep), "種類要對");
        assert!(take(Kind::Shutdown));
        assert!(!take(Kind::Shutdown), "只能用一次");
        arm(Kind::Hibernate);
        disarm_all();
        assert!(!take(Kind::Hibernate));
    }
}
