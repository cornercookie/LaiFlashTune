use crate::output_backend::{wasapi_exclusive, Fault, FaultKind, OutputFormat, SampleType};
use serde::{Deserialize, Serialize};

pub(crate) const PREF_KEY: &str = "audio_output";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputMode {
    #[default]
    WasapiShared,
    WasapiExclusive,
    Asio,
}

impl OutputMode {
    pub(crate) fn parse(value: &str) -> Result<Self, OutputError> {
        match value {
            "wasapi_shared" => Ok(Self::WasapiShared),
            "wasapi_exclusive" => Ok(Self::WasapiExclusive),
            "asio" => Ok(Self::Asio),
            _ => Err(OutputError::new("invalid_mode", "音訊輸出模式無效")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AudioOutputPref {
    pub(crate) version: u8,
    pub(crate) mode: OutputMode,
    pub(crate) device_ref: Option<String>,
}

impl AudioOutputPref {
    pub(crate) fn new(mode: OutputMode, device_ref: Option<String>) -> Self {
        Self {
            version: 1,
            mode,
            device_ref,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        self.version == 1
            && match &self.device_ref {
                Some(value) => valid_name(value, 512),
                None => self.mode != OutputMode::Asio,
            }
    }
}

impl Default for AudioOutputPref {
    fn default() -> Self {
        Self::new(OutputMode::default(), None)
    }
}

pub(crate) fn valid_name(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().take(max + 1).count() <= max
        && !value.chars().any(char::is_control)
}

pub(crate) fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputError {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl OutputError {
    pub(crate) fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub(crate) fn invalid_device() -> Self {
        Self::new("invalid_device", "輸出裝置無效或已不在清單中")
    }
    pub(crate) fn mode_unavailable() -> Self {
        Self::new("mode_unavailable", "這個輸出模式目前無法使用")
    }
    pub(crate) fn enumeration() -> Self {
        Self::new("enumeration_failed", "無法列出輸出裝置")
    }
    pub(crate) fn engine() -> Self {
        Self::new("engine_unavailable", "無法聯絡音訊引擎")
    }
    pub(crate) fn timeout() -> Self {
        Self::new("stream_timeout", "等候音訊輸出逾時")
    }
    pub(crate) fn format_fallback(format: OutputFormat) -> Self {
        let rate = f64::from(format.rate) / 1000.0;
        let sample_type = if format.sample_type == SampleType::Int { "整數" } else { "浮點" };
        let mut error = Self::new("format_fallback", "");
        error.message = format!("裝置不支援來源格式，已改用 {rate} kHz／{} 位元{sample_type}", format.valid_bits);
        error
    }
    pub(crate) fn config_write_failed() -> Self {
        Self::new("config_write_failed", "已套用輸出，但無法儲存偏好")
    }
    pub(crate) fn from_fault(fault: Fault) -> Self {
        match fault.kind {
            FaultKind::DeviceBusy => Self::new("device_busy", "裝置正由其他程式使用"),
            FaultKind::ExclusiveDenied => Self::new("exclusive_denied", "系統或裝置拒絕獨佔播放"),
            FaultKind::DeviceLost => Self::new("device_lost", "輸出裝置已中斷"),
            FaultKind::FormatUnsupported => Self::new("format_unsupported", "裝置不支援要求的格式"),
            FaultKind::StreamTimeout => Self::timeout(),
            FaultKind::InvalidBuffer | FaultKind::BackendUnavailable => {
                Self::new("no_output", "無法開啟音訊輸出")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FormatStatus {
    sample_rate_hz: u32,
    channels: u16,
    channel_mask: Option<u32>,
    sample_type: String,
    container_bits: Option<u16>,
    valid_bits: Option<u16>,
}

impl From<OutputFormat> for FormatStatus {
    fn from(value: OutputFormat) -> Self {
        Self {
            sample_rate_hz: value.rate,
            channels: value.channels,
            channel_mask: value.channel_mask,
            sample_type: if value.sample_type == SampleType::Int {
                "pcm_int"
            } else {
                "pcm_float"
            }
            .into(),
            container_bits: Some(value.container_bits),
            valid_bits: Some(value.valid_bits),
        }
    }
}

impl FormatStatus {
    pub(crate) fn decoded(rate: u32, channels: u16) -> Self {
        Self {
            sample_rate_hz: rate,
            channels,
            channel_mask: None,
            sample_type: "pcm_float".into(),
            container_bits: None,
            valid_bits: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputStatus {
    pub(crate) requested_mode: OutputMode,
    pub(crate) requested_device_id: Option<String>,
    pub(crate) active_mode: Option<OutputMode>,
    pub(crate) active_device_id: Option<String>,
    pub(crate) active_device_label: Option<String>,
    pub(crate) state: String,
    pub(crate) source_format: Option<FormatStatus>,
    pub(crate) active_format: Option<FormatStatus>,
    pub(crate) bit_perfect: bool,
    pub(crate) bit_perfect_reason: Option<OutputError>,
    pub(crate) issue: Option<OutputError>,
    pub(crate) revision: u64,
}

impl Default for OutputStatus {
    fn default() -> Self {
        Self {
            requested_mode: OutputMode::default(),
            requested_device_id: None,
            active_mode: None,
            active_device_id: None,
            active_device_label: None,
            state: "idle".into(),
            source_format: None,
            active_format: None,
            bit_perfect: false,
            bit_perfect_reason: Some(bit_perfect_reason("not_playing")),
            issue: None,
            revision: 0,
        }
    }
}

impl OutputStatus {
    pub(crate) fn publish(&mut self, mut next: Self, catalog_changed: bool) {
        next.revision = self.revision;
        if *self != next || catalog_changed {
            next.revision = next.revision.saturating_add(1).min((1_u64 << 53) - 1);
            *self = next;
        }
    }
}

pub(crate) fn bit_perfect_reason(code: &'static str) -> OutputError {
    let message = match code {
        "not_playing" => "目前沒有播放音訊",
        "switching" => "正在切換音訊輸出",
        "output_mode" => "目前使用的輸出模式不提供原生直通",
        "source_format" => "來源格式未取得原生直通資格",
        "active_format" => "實際輸出格式與原生音訊不相容",
        "processing_transition" => "正在淡化或使用既有處理路徑",
        "output_interrupted" => "輸出供應中斷",
        "awaiting_native_frames" => "等待裝置呈現原生音訊",
        "software_volume" | "volume" => "軟體音量或靜音正在生效",
        "eq" | "eq_enabled" => "等化器正在生效",
        "preamp" => "等化器前級正在生效",
        "fx" | "effects_enabled" => "音效正在生效",
        "normalization" | "normalization_enabled" => "正規化或 ReplayGain 正在生效",
        "loudness_compensation" | "loudness_enabled" => "響度補償已啟用",
        "crossfade" | "crossfade_enabled" => "曲間交叉淡化已啟用",
        "silence_removal" => "去除靜音已啟用或來源已修剪",
        _ => "音訊處理正在生效",
    };
    OutputError::new(code, message)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputDevice {
    pub(crate) device_id: String,
    pub(crate) label: String,
    pub(crate) is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputOption {
    pub(crate) mode: OutputMode,
    pub(crate) devices: Vec<OutputDevice>,
    pub(crate) allows_default: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputOptions {
    pub(crate) options: Vec<OutputOption>,
    pub(crate) asio_probe_state: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputOutcome {
    Applied,
    RetainedPrevious,
    FallbackShared,
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputReply {
    pub(crate) outcome: OutputOutcome,
    pub(crate) output: OutputStatus,
    pub(crate) persisted: bool,
}

struct Entry {
    mode: OutputMode,
    native: String,
    device: OutputDevice,
    offered: bool,
}

#[derive(Default)]
pub(crate) struct Catalog {
    entries: Vec<Entry>,
}

impl Catalog {
    pub(crate) fn refresh(&mut self) -> Result<(), OutputError> {
        let endpoints = wasapi_exclusive::enumerate().map_err(|_| OutputError::enumeration())?;
        let mut next = Vec::new();
        for endpoint in endpoints {
            if !valid_name(&endpoint.id, 512) {
                continue;
            }
            let label: String = endpoint
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(256)
                .collect();
            let label = if label.trim().is_empty() {
                "音訊裝置".into()
            } else {
                label
            };
            let shared =
                endpoint.is_default || !MONITOR_KEYWORDS.iter().any(|word| label.contains(word));
            let mut entry = self.entry(
                OutputMode::WasapiShared,
                &endpoint.id,
                &label,
                endpoint.is_default,
            );
            entry.offered = shared;
            next.push(entry);
            if wasapi_exclusive::exclusive_capable(&endpoint.id) {
                next.push(self.entry(
                    OutputMode::WasapiExclusive,
                    &endpoint.id,
                    &label,
                    endpoint.is_default,
                ));
            }
        }
        self.entries = next;
        Ok(())
    }

    fn entry(&self, mode: OutputMode, native: &str, label: &str, is_default: bool) -> Entry {
        Entry {
            mode,
            native: native.into(),
            offered: true,
            device: OutputDevice {
                device_id: self
                    .device(mode, native)
                    .map(|d| d.device_id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
                label: label.into(),
                is_default,
            },
        }
    }

    pub(crate) fn device(&self, mode: OutputMode, native: &str) -> Option<&OutputDevice> {
        self.entries
            .iter()
            .find(|e| e.mode == mode && e.native == native)
            .map(|e| &e.device)
    }

    pub(crate) fn has_default(&self, mode: OutputMode) -> bool {
        self.entries
            .iter()
            .any(|e| e.offered && e.mode == mode && e.device.is_default)
    }

    pub(crate) fn resolve(
        &self,
        mode: OutputMode,
        id: Option<&str>,
    ) -> Result<AudioOutputPref, OutputError> {
        if !self.entries.iter().any(|e| e.offered && e.mode == mode) {
            return Err(OutputError::mode_unavailable());
        }
        let native = match id {
            Some(id) => Some(
                self.entries
                    .iter()
                    .find(|e| e.offered && e.mode == mode && e.device.device_id == id)
                    .ok_or_else(OutputError::invalid_device)?
                    .native
                    .clone(),
            ),
            None if self.has_default(mode) => None,
            None => return Err(OutputError::invalid_device()),
        };
        Ok(AudioOutputPref::new(mode, native))
    }

    pub(crate) fn legacy(&self, name: &str) -> Result<AudioOutputPref, OutputError> {
        let mut matches = self
            .entries
            .iter()
            .filter(|e| e.offered && e.mode == OutputMode::WasapiShared && e.device.label == name);
        let entry = matches.next().ok_or_else(OutputError::invalid_device)?;
        if matches.next().is_some() {
            return Err(OutputError::invalid_device());
        }
        Ok(AudioOutputPref::new(
            OutputMode::WasapiShared,
            Some(entry.native.clone()),
        ))
    }

    pub(crate) fn options(&self, asio_probe_state: &'static str) -> OutputOptions {
        let options = [
            OutputMode::WasapiShared,
            OutputMode::WasapiExclusive,
            OutputMode::Asio,
        ]
        .into_iter()
        .filter_map(|mode| {
            let devices: Vec<_> = self
                .entries
                .iter()
                .filter(|e| e.offered && e.mode == mode)
                .map(|e| e.device.clone())
                .collect();
            (!devices.is_empty()).then(|| OutputOption {
                mode,
                devices,
                allows_default: self.has_default(mode),
            })
        })
        .collect();
        OutputOptions {
            options,
            asio_probe_state,
        }
    }
}

const MONITOR_KEYWORDS: &[&str] = &[
    "NVIDIA High Definition Audio",
    "Intel(R) Display Audio",
    "Intel Display Audio",
    "AMD High Definition Audio Device",
    "Microsoft LifeCam",
];

pub(crate) fn log_status(
    id: Option<&str>,
    issue: Option<&OutputError>,
    fault: Option<Fault>,
    format: Option<OutputFormat>,
) {
    crate::open_with::log_line_raw(&status_log(id, issue, fault, format));
}

fn status_log(
    id: Option<&str>,
    issue: Option<&OutputError>,
    fault: Option<Fault>,
    format: Option<OutputFormat>,
) -> String {
    use std::fmt::Write as _;
    let mut line = String::from("AUDIO_OUTPUT_STATUS");
    if let Some(id) = id.filter(|id| valid_id(id)) {
        let _ = write!(line, " deviceId={id}");
    }
    if let Some(issue) = issue {
        let code = match issue.code.as_str() {
            code @ ("invalid_mode"
            | "invalid_device"
            | "mode_unavailable"
            | "enumeration_failed"
            | "device_busy"
            | "exclusive_denied"
            | "format_fallback"
            | "format_unsupported"
            | "device_lost"
            | "stream_timeout"
            | "engine_unavailable"
            | "config_write_failed"
            | "no_output") => code,
            _ => "no_output",
        };
        let _ = write!(line, " code={code}");
    }
    if let Some(hresult) = fault.and_then(|fault| fault.hresult) {
        let _ = write!(line, " hresult=0x{:08X}", hresult as u32);
    }
    if let Some(format) = format {
        let _ = write!(
            line,
            " hz={} channels={} containerBits={} validBits={}",
            format.rate, format.channels, format.container_bits, format.valid_bits
        );
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec3_only_accepts_mode_and_device_whitelists_and_bounds() {
        for mode in ["wasapi_shared", "wasapi_exclusive", "asio"] {
            assert!(OutputMode::parse(mode).is_ok());
        }
        for mode in ["ASIO", " asio", "secret\n"] {
            let error = OutputMode::parse(mode).unwrap_err();
            assert_eq!(error.code, "invalid_mode");
            assert!(!error.message.contains(mode));
        }
        assert!(valid_id("a-_Z4"));
        assert!(valid_id(&"a".repeat(64)));
        for invalid in ["", &"a".repeat(65), "聲", "a/b", "a.b", "a\r\n"] {
            assert!(!valid_id(invalid));
        }
        for max in [256, 512] {
            assert!(valid_name(&"聲".repeat(max), max));
            assert!(!valid_name(&"聲".repeat(max + 1), max));
            assert!(!valid_name("a\r\nb\0", max));
        }
        let mut catalog = Catalog::default();
        catalog
            .entries
            .push(catalog.entry(OutputMode::WasapiShared, "private", "裝置", true));
        catalog
            .entries
            .push(catalog.entry(OutputMode::WasapiExclusive, "private", "裝置", true));
        let shared_id = &catalog.entries[0].device.device_id;
        assert!(catalog
            .resolve(OutputMode::WasapiShared, Some(shared_id))
            .is_ok());
        assert_eq!(
            catalog
                .resolve(OutputMode::WasapiExclusive, Some(shared_id))
                .unwrap_err()
                .code,
            "invalid_device"
        );
        assert_eq!(
            catalog.resolve(OutputMode::Asio, None).unwrap_err().code,
            "mode_unavailable"
        );
        catalog
            .entries
            .push(catalog.entry(OutputMode::WasapiShared, "other", "裝置", false));
        assert_eq!(catalog.legacy("裝置").unwrap_err().code, "invalid_device");
    }

    #[test]
    fn sec3_output_log_does_not_include_raw_values_or_any_line_break() {
        let secret = "\\\\?\\SWD#GUID\r\nC:\\私人路徑\nhttps://radio.invalid/?token=secret";
        let issue = OutputError {
            code: secret.into(),
            message: secret.into(),
        };
        let format = OutputFormat::stereo(96000, SampleType::Int, 24);
        assert_eq!(
            status_log(Some(secret), Some(&issue), None, None),
            "AUDIO_OUTPUT_STATUS code=no_output"
        );
        assert_eq!(status_log(Some("out-2"), Some(&OutputError::format_fallback(format)), Some(Fault {
            kind: FaultKind::DeviceBusy, hresult: Some(0x8889000a_u32 as i32),
        }), Some(format)), "AUDIO_OUTPUT_STATUS deviceId=out-2 code=format_fallback hresult=0x8889000A hz=96000 channels=2 containerBits=24 validBits=24");
    }

    #[test]
    fn format_fallback_mentions_negotiated_rate_bits_and_sample_type() {
        let int = OutputFormat::stereo(88_200, SampleType::Int, 24);
        assert_eq!(OutputError::format_fallback(int).message, "裝置不支援來源格式，已改用 88.2 kHz／24 位元整數");
        let float = OutputFormat::stereo(48_000, SampleType::Float, 32);
        assert!(OutputError::format_fallback(float).message.ends_with("48 kHz／32 位元浮點"));
    }

    #[test]
    fn sec3_reserved_output_pref_validates_the_sql_row_before_deserializing() {
        use crate::db::{
            check_public_config_key, get_config_value, init_db, load_audio_output_pref,
            load_config, save_audio_output_pref, save_config_kv,
        };
        let db = rusqlite::Connection::open_in_memory().unwrap();
        init_db(&db).unwrap();
        assert_eq!(load_audio_output_pref(&db).unwrap(), None);
        let pref = AudioOutputPref::new(OutputMode::WasapiExclusive, Some("聲".repeat(512)));
        save_audio_output_pref(&db, &pref).unwrap();
        let raw = get_config_value(&db, PREF_KEY).unwrap().unwrap();
        assert_eq!(load_audio_output_pref(&db).unwrap(), Some(pref.clone()));
        let config = serde_json::to_string(&load_config(&db).unwrap()).unwrap();
        assert!(
            !config.contains("audio_output")
                && !config.contains("deviceRef")
                && !config.contains("聲")
        );
        for key in [
            PREF_KEY,
            " audio_output ",
            "\taudio_output\n",
            "\u{3000}audio_output",
        ] {
            assert_eq!(
                check_public_config_key(key),
                Err("reserved_config_key".into())
            );
            assert_eq!(
                get_config_value(&db, PREF_KEY).unwrap().as_deref(),
                Some(raw.as_str())
            );
        }
        assert!(check_public_config_key(" audio_output_other ").is_ok());
        assert!(
            save_audio_output_pref(&db, &AudioOutputPref::new(OutputMode::Asio, None)).is_err()
        );
        assert!(save_audio_output_pref(
            &db,
            &AudioOutputPref::new(OutputMode::WasapiShared, Some("x".repeat(513)))
        )
        .is_err());
        let exact = format!("{raw}{}", " ".repeat(4096 - raw.len()));
        save_config_kv(&db, PREF_KEY, &exact).unwrap();
        assert_eq!(load_audio_output_pref(&db).unwrap(), Some(pref));
        save_config_kv(&db, PREF_KEY, &(exact + " ")).unwrap();
        assert_eq!(load_audio_output_pref(&db).unwrap(), None);
        for bad in [
            r#"{"version":2,"mode":"wasapi_shared","deviceRef":null}"#,
            r#"{"version":1,"mode":"asio","deviceRef":"bad\u0000"}"#,
        ] {
            save_config_kv(&db, PREF_KEY, bad).unwrap();
            assert_eq!(load_audio_output_pref(&db).unwrap(), None);
            assert_eq!(
                get_config_value(&db, PREF_KEY).unwrap().as_deref(),
                Some(bad)
            );
        }
        db.execute(
            "UPDATE app_config SET value = x'ff' WHERE key = ?1",
            [PREF_KEY],
        )
        .unwrap();
        assert_eq!(load_audio_output_pref(&db).unwrap(), None);
    }

    #[test]
    fn output_snapshot_serializes_camel_case_and_monotonic_revision() {
        let mut snapshot = crate::models::EngineSnapshot {
            position_ms: 1240,
            now_token: 7,
            next_token: 10,
            next_clear_epoch: 2,
            play_seq: 3,
            is_playing: true,
            manual_load_token_high_water: 7,
            last_manual_load_result: Some(crate::models::ManualLoadResult {
                token: 7,
                outcome: crate::models::ManualLoadOutcome::Loaded,
            }),
            next_request_result: Some(crate::models::NextRequestResult {
                token: 10,
                state: crate::models::NextRequestState::Ready,
            }),
            ..Default::default()
        };
        let next = OutputStatus {
            requested_mode: OutputMode::WasapiExclusive,
            active_mode: Some(OutputMode::WasapiShared),
            active_format: Some(OutputFormat::stereo(48000, SampleType::Float, 32).into()),
            state: "fallback".into(),
            issue: Some(OutputError::new("device_busy", "裝置正由其他程式使用")),
            ..OutputStatus::default()
        };
        snapshot.output.publish(next.clone(), false);
        snapshot.output.publish(next, false);
        assert_eq!(snapshot.output.revision, 1);
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["positionMs"], 1240);
        assert_eq!(json["nowToken"], 7);
        assert_eq!(json["nextClearEpoch"], 2);
        assert_eq!(json["nextRequestResult"], serde_json::json!({"token": 10, "state": "ready"}));
        assert_eq!(json["lastManualLoadResult"], serde_json::json!({"token": 7, "outcome": "loaded"}));
        assert_eq!(json["manualLoadTokenHighWater"], 7);
        assert_eq!(json["output"]["requestedMode"], "wasapi_exclusive");
        assert_eq!(json["output"]["activeFormat"]["sampleType"], "pcm_float");
        assert!(json["output"]["requestedDeviceId"].is_null());
        let json_text = serde_json::to_string_pretty(&json).unwrap();
        assert!(!json_text.contains("deviceRef"));
        if let Some(path) = std::env::var_os("SONICLEDGER_OUTPUT_TEST_FIXTURE") {
            std::fs::write(path, json_text).unwrap();
        }
    }
}
