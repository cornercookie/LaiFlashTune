//! 鬧鐘與排程（P3-4）。
//!
//! - 任務存在 `scheduled_tasks`，重開程式還在。
//! - 觸發：一次性、每天、每週、每月、每年、一天內每隔 N 分鐘（可以限時段）。
//! - 後端排程執行緒每秒看一次，時間到就發 `schedule-fire` 事件給前端執行動作（播放控制都在前端）。
//!   錯過不到 2 分鐘的照樣觸發（電腦剛醒來）；錯過更久的跳到下一次，一次性的就停用，不會半夜補響。
//! - 鬧鐘喚醒：有「播放」類動作的下一個任務設一個可喚醒的 `SetWaitableTimer`（絕對時間，預審 #8）；
//!   電腦或驅動不支援喚醒時，系統可能回成功卻不會醒，畫面寫明。程式關掉就不會響。
//! - 動作只能從固定清單選（下一首、播放歌單、暫停、繼續、開始／停止錄音、調音量、睡眠、休眠、關機、關閉程式）。

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Trigger {
    /// 本機時間 "YYYY-MM-DDTHH:MM"
    Once { at: String },
    /// "HH:MM"
    Daily { time: String },
    /// days：0＝星期日 … 6＝星期六
    Weekly { days: Vec<u8>, time: String },
    /// 這個月沒有這一天（例如 31 號）就在月底那天
    Monthly { day: u8, time: String },
    Yearly { month: u8, day: u8, time: String },
    /// 每隔 N 分鐘；from／to 是一天內的時段（"HH:MM"），空的＝整天
    #[serde(rename_all = "camelCase")]
    Interval { minutes: u32, #[serde(default)] from: Option<String>, #[serde(default)] to: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    Next,
    Pause,
    Resume,
    /// 播放歌單；alarm 為 true 時音量從 10% 在 rampSeconds 秒內漸增到 volume
    #[serde(rename_all = "camelCase")]
    PlayPlaylist { playlist_id: i64, #[serde(default)] shuffle: bool, #[serde(default)] alarm: bool, #[serde(default)] volume: Option<f32>, #[serde(default)] ramp_seconds: Option<u32> },
    #[serde(rename_all = "camelCase")]
    PlaySong { song_id: i64, #[serde(default)] alarm: bool, #[serde(default)] volume: Option<f32>, #[serde(default)] ramp_seconds: Option<u32> },
    /// 調音量（0–1），fadeSeconds 秒內漸變
    #[serde(rename_all = "camelCase")]
    Volume { volume: f32, #[serde(default)] fade_seconds: Option<u32> },
    #[serde(rename_all = "camelCase")]
    RecordStart { options: crate::radiorec::RecordOptions },
    RecordStop,
    Sleep,
    Hibernate,
    /// 前端先倒數 60 秒（可以取消）才關機
    Shutdown,
    Quit,
}

impl Action {
    pub fn plays(&self) -> bool {
        matches!(self, Action::PlayPlaylist { .. } | Action::PlaySong { .. } | Action::Resume)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    pub action: Action,
    #[serde(default)]
    pub last_run: Option<String>,
    #[serde(default)]
    pub next_run: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

fn time(s: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").map_err(|_| format!("時間要寫成 HH:MM：{s}"))
}

pub fn validate(t: &Task) -> Result<(), String> {
    if t.name.trim().is_empty() || t.name.len() > 100 {
        return Err("名稱要填，最多 100 個字元".into());
    }
    match &t.trigger {
        Trigger::Once { at } => { NaiveDateTime::parse_from_str(at.trim(), "%Y-%m-%dT%H:%M").map_err(|_| format!("時間要寫成 YYYY-MM-DDTHH:MM：{at}"))?; }
        Trigger::Daily { time: s } => { time(s)?; }
        Trigger::Weekly { days, time: s } => {
            time(s)?;
            if days.is_empty() || days.iter().any(|d| *d > 6) { return Err("每週要選至少一天".into()); }
        }
        Trigger::Monthly { day, time: s } => { time(s)?; if !(1..=31).contains(day) { return Err("日期要在 1 到 31".into()); } }
        Trigger::Yearly { month, day, time: s } => {
            time(s)?;
            if !(1..=12).contains(month) || !(1..=31).contains(day) || NaiveDate::from_ymd_opt(2024, *month as u32, *day as u32).is_none() {
                return Err("月日不正確".into());
            }
        }
        Trigger::Interval { minutes, from, to } => {
            if !(1..=1440).contains(minutes) { return Err("間隔要在 1 到 1440 分鐘".into()); }
            if let Some(f) = from { time(f)?; }
            if let Some(f) = to { time(f)?; }
        }
    }
    match &t.action {
        Action::Volume { volume, fade_seconds } => {
            if !(0.0..=1.0).contains(volume) { return Err("音量要在 0 到 100%".into()); }
            if fade_seconds.unwrap_or(0) > 3600 { return Err("漸變最多 3600 秒".into()); }
        }
        Action::PlayPlaylist { playlist_id, .. } if *playlist_id <= 0 => return Err("要選一個歌單".into()),
        Action::PlaySong { song_id, .. } if *song_id <= 0 => return Err("要選一首歌".into()),
        Action::PlayPlaylist { volume, ramp_seconds, .. } | Action::PlaySong { volume, ramp_seconds, .. } => {
            if let Some(v) = volume { if !(0.0..=1.0).contains(v) { return Err("音量要在 0 到 100%".into()); } }
            if ramp_seconds.unwrap_or(0) > 3600 { return Err("漸增最多 3600 秒".into()); }
        }
        Action::RecordStart { options } => {
            if options.output_dir.trim().is_empty() { return Err("錄音要選資料夾".into()); }
            // 存檔時就用錄音本身的檢查（分檔方式、格式、本機資料夾），不要等到時間到才失敗
            crate::radiorec::check_options(options)?;
        }
        _ => {}
    }
    Ok(())
}

fn last_day(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).unwrap().pred_opt().unwrap().day()
}

/// 嚴格在 `after` 之後的下一次觸發時間（本機時間）。一次性的時間已過就回 None。
pub fn next_fire(trigger: &Trigger, after: NaiveDateTime) -> Option<NaiveDateTime> {
    let day_at = |d: NaiveDate, t: NaiveTime| d.and_time(t);
    match trigger {
        Trigger::Once { at } => {
            let at = NaiveDateTime::parse_from_str(at.trim(), "%Y-%m-%dT%H:%M").ok()?;
            (at > after).then_some(at)
        }
        Trigger::Daily { time: s } => {
            let t = time(s).ok()?;
            let today = day_at(after.date(), t);
            Some(if today > after { today } else { today + Duration::days(1) })
        }
        Trigger::Weekly { days, time: s } => {
            let t = time(s).ok()?;
            (0..=7).map(|k| after.date() + Duration::days(k))
                .filter(|d| days.contains(&(d.weekday().num_days_from_sunday() as u8)))
                .map(|d| day_at(d, t))
                .find(|dt| *dt > after)
        }
        Trigger::Monthly { day, time: s } => {
            let t = time(s).ok()?;
            let (mut y, mut m) = (after.year(), after.month());
            for _ in 0..3 {
                let d = (*day as u32).min(last_day(y, m));
                let dt = day_at(NaiveDate::from_ymd_opt(y, m, d)?, t);
                if dt > after { return Some(dt); }
                if m == 12 { y += 1; m = 1; } else { m += 1; }
            }
            None
        }
        Trigger::Yearly { month, day, time: s } => {
            let t = time(s).ok()?;
            for y in after.year()..after.year() + 9 {
                // 2 月 29 日只在閏年
                if let Some(d) = NaiveDate::from_ymd_opt(y, *month as u32, *day as u32) {
                    let dt = day_at(d, t);
                    if dt > after { return Some(dt); }
                }
            }
            None
        }
        Trigger::Interval { minutes, from, to } => {
            let step = Duration::minutes(*minutes as i64);
            let start_t = from.as_deref().and_then(|f| time(f).ok()).unwrap_or(NaiveTime::from_hms_opt(0, 0, 0)?);
            let end_t = to.as_deref().and_then(|f| time(f).ok());
            // 從前一天的時段開始找：23:00～01:00 這種跨午夜的時段，00:30 時還在「前一天」那一段裡
            for k in -1..=2 {
                let d = after.date() + Duration::days(k);
                let start = day_at(d, start_t);
                let end = match end_t {
                    Some(e) if e > start_t => day_at(d, e),
                    Some(e) => day_at(d + Duration::days(1), e), // 跨午夜
                    None => day_at(d + Duration::days(1), start_t) - Duration::seconds(1),
                };
                let mut at = start;
                if at <= after {
                    let n = ((after - start).num_seconds() / step.num_seconds()) + 1;
                    at = start + step * n as i32;
                }
                if at <= end && at > after { return Some(at); }
            }
            None
        }
    }
}

/// 錯過多久以內照樣觸發。
pub const GRACE_SECS: i64 = 120;

/// 這個任務現在要不要觸發：依上一次執行（沒有就用建立時間）算出的觸發時間已經到了，而且錯過不到 GRACE_SECS。
/// 回傳 (要觸發, 要不要停用)；一次性錯過太久會停用。
pub fn due(trigger: &Trigger, since: NaiveDateTime, now: NaiveDateTime) -> (bool, bool) {
    match next_fire(trigger, since) {
        Some(at) if at <= now => {
            let late = (now - at).num_seconds();
            let once = matches!(trigger, Trigger::Once { .. });
            if late <= GRACE_SECS { (true, false) } else { (false, once) }
        }
        Some(_) => (false, false),
        None => (false, matches!(trigger, Trigger::Once { .. })),
    }
}

pub fn fmt(dt: NaiveDateTime) -> String { dt.format("%Y-%m-%dT%H:%M:%S").to_string() }
fn parse(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok().or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").ok())
}

// ---------------- 資料庫 ----------------

pub fn ensure_table(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS scheduled_tasks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            trigger_json TEXT NOT NULL,
            action_json TEXT NOT NULL,
            last_run TEXT,
            created_at TEXT NOT NULL,
            note TEXT
        );",
    )
}

pub fn list(conn: &rusqlite::Connection) -> Result<Vec<Task>, String> {
    ensure_table(conn).map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT id, name, enabled, trigger_json, action_json, last_run, created_at, note FROM scheduled_tasks ORDER BY id").map_err(|e| e.to_string())?;
    let now = Local::now().naive_local();
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, String>(6)?, r.get::<_, Option<String>>(7)?))
    }).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, enabled, tj, aj, last_run, _created, note) = row.map_err(|e| e.to_string())?;
        // 讀不懂的列（例如之後的版本寫的）略過，不讓整個清單壞掉
        let (Ok(trigger), Ok(action)) = (serde_json::from_str::<Trigger>(&tj), serde_json::from_str::<Action>(&aj)) else { continue };
        let next_run = if enabled { next_fire(&trigger, now).map(fmt) } else { None };
        out.push(Task { id, name, enabled, trigger, action, last_run, next_run, note });
    }
    Ok(out)
}

pub fn save(conn: &rusqlite::Connection, t: &Task) -> Result<i64, String> {
    validate(t)?;
    ensure_table(conn).map_err(|e| e.to_string())?;
    let tj = serde_json::to_string(&t.trigger).map_err(|e| e.to_string())?;
    let aj = serde_json::to_string(&t.action).map_err(|e| e.to_string())?;
    // 建立或修改都從現在開始算，不補之前錯過的
    let now = fmt(Local::now().naive_local());
    if t.id > 0 {
        let n = conn.execute("UPDATE scheduled_tasks SET name=?1, enabled=?2, trigger_json=?3, action_json=?4, created_at=?5, last_run=NULL, note=NULL WHERE id=?6",
            rusqlite::params![t.name.trim(), t.enabled, tj, aj, now, t.id]).map_err(|e| e.to_string())?;
        if n == 0 { return Err("找不到這個任務".into()); }
        Ok(t.id)
    } else {
        conn.execute("INSERT INTO scheduled_tasks (name, enabled, trigger_json, action_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![t.name.trim(), t.enabled, tj, aj, now]).map_err(|e| e.to_string())?;
        Ok(conn.last_insert_rowid())
    }
}

pub fn delete(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    ensure_table(conn).map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM scheduled_tasks WHERE id=?1", [id]).map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fire {
    pub task_id: i64,
    pub name: String,
    pub action: Action,
}

/// 看一次哪些任務要觸發，更新 last_run；錯過太久的一次性任務停用並寫原因。
pub fn tick(conn: &rusqlite::Connection, now: NaiveDateTime) -> Result<Vec<Fire>, String> {
    ensure_table(conn).map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT id, name, trigger_json, action_json, last_run, created_at FROM scheduled_tasks WHERE enabled=1").map_err(|e| e.to_string())?;
    let rows: Vec<(i64, String, String, String, Option<String>, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    drop(stmt);
    let mut fires = Vec::new();
    for (id, name, tj, aj, last_run, created) in rows {
        let (Ok(trigger), Ok(action)) = (serde_json::from_str::<Trigger>(&tj), serde_json::from_str::<Action>(&aj)) else { continue };
        let since = last_run.as_deref().and_then(parse).or_else(|| parse(&created)).unwrap_or(now);
        let (fire, disable) = due(&trigger, since, now);
        if fire {
            let once = matches!(trigger, Trigger::Once { .. });
            conn.execute("UPDATE scheduled_tasks SET last_run=?1, enabled=?2 WHERE id=?3", rusqlite::params![fmt(now), !once, id]).map_err(|e| e.to_string())?;
            fires.push(Fire { task_id: id, name, action });
        } else if disable {
            conn.execute("UPDATE scheduled_tasks SET enabled=0, note='時間過了的時候程式沒開或電腦在睡，沒有執行' WHERE id=?1", [id]).map_err(|e| e.to_string())?;
        } else if let Some(at) = next_fire(&trigger, since).filter(|at| *at <= now) {
            // 週期任務錯過太久：跳過這一次，從現在重算
            let _ = at;
            conn.execute("UPDATE scheduled_tasks SET last_run=?1 WHERE id=?2", rusqlite::params![fmt(now), id]).map_err(|e| e.to_string())?;
        }
    }
    Ok(fires)
}

/// 下一個會播放的任務的時間（給喚醒計時器）。
pub fn next_wake(conn: &rusqlite::Connection, now: NaiveDateTime) -> Option<NaiveDateTime> {
    list(conn).ok()?.into_iter().filter(|t| t.enabled && t.action.plays())
        .filter_map(|t| next_fire(&t.trigger, now)).min()
}

/// 本機時間換成 FILETIME（UTC，100 ns，從 1601 年起）。SetWaitableTimer 用正數＝絕對時間。
pub fn filetime(local: NaiveDateTime) -> Option<i64> {
    let utc = Local.from_local_datetime(&local).earliest()?.timestamp();
    Some((utc + 11_644_473_600) * 10_000_000)
}

#[cfg(windows)]
pub fn start(app: tauri::AppHandle, db: std::path::PathBuf) {
    use tauri::Emitter;
    std::thread::Builder::new().name("scheduler".into()).spawn(move || {
        use windows::Win32::System::Threading::{CancelWaitableTimer, CreateWaitableTimerW, SetWaitableTimer};
        let timer = unsafe { CreateWaitableTimerW(None, false, windows::core::PCWSTR::null()) }.ok();
        let mut armed: Option<NaiveDateTime> = None;
        let Ok(conn) = rusqlite::Connection::open(&db) else { return };
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        loop {
            let now = Local::now().naive_local().with_nanosecond(0).unwrap_or_else(|| Local::now().naive_local());
            if let Ok(fires) = tick(&conn, now) {
                for f in fires {
                    // 關機、睡眠、休眠：後端允許一次，前端倒數（或寫好狀態）後才呼叫得了（見 power.rs）
                    match f.action {
                        Action::Shutdown => crate::power::arm(crate::power::Kind::Shutdown),
                        Action::Sleep => crate::power::arm(crate::power::Kind::Sleep),
                        Action::Hibernate => crate::power::arm(crate::power::Kind::Hibernate),
                        _ => {}
                    }
                    let _ = app.emit("schedule-fire", f);
                }
            }
            let wake = next_wake(&conn, now);
            if wake != armed {
                if let Some(t) = timer {
                    match wake.and_then(filetime) {
                        Some(due) => { let _ = unsafe { SetWaitableTimer(t, &due, 0, None, None, true) }; }
                        // 沒有要叫醒的任務了（刪掉、停用、改成不播放的動作）：取消舊的計時器，不然電腦照樣會被叫醒。
                        None => { let _ = unsafe { CancelWaitableTimer(t) }; }
                    }
                }
                armed = wake;
            }
            std::thread::sleep(std::time::Duration::from_millis(1000 - (Local::now().timestamp_subsec_millis() as u64).min(999)));
        }
    }).ok();
}

/// 讓電腦睡眠或休眠（P3-4）。
pub fn suspend(hibernate: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let ok = unsafe { windows::Win32::System::Power::SetSuspendState(hibernate, false, false) };
        if ok { Ok(()) } else { Err(if hibernate { "電腦沒有進入休眠（可能沒有開啟休眠功能）".into() } else { "電腦沒有進入睡眠".into() }) }
    }
    #[cfg(not(windows))]
    { let _ = hibernate; Err("只支援 Windows".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> NaiveDateTime { NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap() }

    #[test]
    fn next_fire_rules() {
        let now = dt("2026-01-30 08:00:00"); // 星期五
        assert_eq!(next_fire(&Trigger::Once { at: "2026-01-30T08:01".into() }, now), Some(dt("2026-01-30 08:01:00")));
        assert_eq!(next_fire(&Trigger::Once { at: "2026-01-30T08:00".into() }, now), None, "嚴格之後");
        assert_eq!(next_fire(&Trigger::Daily { time: "07:00".into() }, now), Some(dt("2026-01-31 07:00:00")));
        assert_eq!(next_fire(&Trigger::Daily { time: "09:30".into() }, now), Some(dt("2026-01-30 09:30:00")));
        assert_eq!(next_fire(&Trigger::Weekly { days: vec![1, 3], time: "07:00".into() }, now), Some(dt("2026-02-02 07:00:00")), "下個星期一");
        assert_eq!(next_fire(&Trigger::Weekly { days: vec![5], time: "07:00".into() }, now), Some(dt("2026-02-06 07:00:00")), "今天已過，下週五");
        assert_eq!(next_fire(&Trigger::Monthly { day: 31, time: "07:00".into() }, now), Some(dt("2026-01-31 07:00:00")));
        assert_eq!(next_fire(&Trigger::Monthly { day: 31, time: "07:00".into() }, dt("2026-02-01 00:00:00")), Some(dt("2026-02-28 07:00:00")), "二月沒有 31 號就在月底");
        assert_eq!(next_fire(&Trigger::Yearly { month: 2, day: 29, time: "07:00".into() }, now), Some(dt("2028-02-29 07:00:00")), "閏年");
        let every = Trigger::Interval { minutes: 15, from: Some("09:00".into()), to: Some("10:00".into()) };
        assert_eq!(next_fire(&every, now), Some(dt("2026-01-30 09:00:00")));
        assert_eq!(next_fire(&every, dt("2026-01-30 09:07:00")), Some(dt("2026-01-30 09:15:00")));
        assert_eq!(next_fire(&every, dt("2026-01-30 10:00:00")), Some(dt("2026-01-31 09:00:00")), "時段過了等明天");
        let night = Trigger::Interval { minutes: 60, from: Some("23:00".into()), to: Some("01:00".into()) };
        assert_eq!(next_fire(&night, dt("2026-01-30 23:30:00")), Some(dt("2026-01-31 00:00:00")), "跨午夜");
        assert_eq!(next_fire(&night, dt("2026-01-31 00:00:00")), Some(dt("2026-01-31 01:00:00")), "午夜之後那段也要響");
        assert_eq!(next_fire(&night, dt("2026-01-31 00:30:00")), Some(dt("2026-01-31 01:00:00")));
        assert_eq!(next_fire(&night, dt("2026-01-31 01:00:00")), Some(dt("2026-01-31 23:00:00")), "時段結束等晚上");
        assert_eq!(next_fire(&Trigger::Interval { minutes: 7, from: None, to: None }, dt("2026-01-30 00:06:00")), Some(dt("2026-01-30 00:07:00")));
    }

    #[test]
    fn due_grace_and_missed() {
        let t = Trigger::Once { at: "2026-01-30T08:00".into() };
        let since = dt("2026-01-30 07:00:00");
        assert_eq!(due(&t, since, dt("2026-01-30 07:59:59")), (false, false));
        assert_eq!(due(&t, since, dt("2026-01-30 08:01:30")), (true, false), "剛醒來，晚 90 秒還是響");
        assert_eq!(due(&t, since, dt("2026-01-30 11:00:00")), (false, true), "錯過太久：不響，停用");
        let d = Trigger::Daily { time: "08:00".into() };
        assert_eq!(due(&d, since, dt("2026-01-30 11:00:00")), (false, false), "每天的錯過就等下一次");
    }

    #[test]
    fn db_round_trip_and_tick() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let mut t = Task { id: 0, name: "起床".into(), enabled: true, trigger: Trigger::Daily { time: "07:00".into() },
            action: Action::PlayPlaylist { playlist_id: 3, shuffle: false, alarm: true, volume: Some(0.6), ramp_seconds: Some(60) }, last_run: None, next_run: None, note: None };
        let id = save(&conn, &t).unwrap();
        // 把建立時間改到昨天，模擬重開程式
        conn.execute("UPDATE scheduled_tasks SET created_at='2026-01-29T12:00:00'", []).unwrap();
        let fires = tick(&conn, dt("2026-01-30 07:00:30")).unwrap();
        assert_eq!(fires.len(), 1);
        assert_eq!(fires[0].task_id, id);
        assert!(tick(&conn, dt("2026-01-30 07:00:40")).unwrap().is_empty(), "同一次不重複觸發");
        assert_eq!(tick(&conn, dt("2026-01-31 07:00:00")).unwrap().len(), 1, "隔天再觸發");
        let listed = list(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].action, t.action);
        assert_eq!(next_wake(&conn, dt("2026-01-31 08:00:00")), Some(dt("2026-02-01 07:00:00")));
        // 一次性錯過太久
        t.id = 0; t.name = "一次".into(); t.trigger = Trigger::Once { at: "2026-01-30T05:00".into() }; t.action = Action::Pause;
        let once = save(&conn, &t).unwrap();
        conn.execute("UPDATE scheduled_tasks SET created_at='2026-01-29T12:00:00' WHERE id=?1", [once]).unwrap();
        tick(&conn, dt("2026-01-31 09:00:00")).unwrap();
        let l = list(&conn).unwrap();
        let o = l.iter().find(|x| x.id == once).unwrap();
        assert!(!o.enabled && o.note.is_some());
        delete(&conn, once).unwrap();
        assert_eq!(list(&conn).unwrap().len(), 1);
        // 檢查
        t.trigger = Trigger::Weekly { days: vec![], time: "07:00".into() };
        assert!(save(&conn, &t).is_err());
        t.trigger = Trigger::Daily { time: "25:00".into() };
        assert!(save(&conn, &t).is_err());
        t.trigger = Trigger::Daily { time: "07:00".into() }; t.action = Action::Volume { volume: 2.0, fade_seconds: None };
        assert!(save(&conn, &t).is_err());
    }

    #[test]
    fn filetime_is_absolute_utc() {
        // 1970-01-01 00:00 UTC 是 116444736000000000
        let local = Local.timestamp_opt(0, 0).unwrap().naive_local();
        assert_eq!(filetime(local), Some(116_444_736_000_000_000));
    }
}
