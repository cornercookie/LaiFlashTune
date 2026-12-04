use super::asio_probe::{probe_installed, unique_name, ProbeRequest};
use super::{
    Fault, FaultKind, OutputBackend, OutputFormat, Progress, QueueReader, QueueSignal, SampleType,
};
use crate::output_control::OutputError;
use asio_sys::{Asio, AsioStreams, Driver};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample, Stream, StreamConfig};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc, Mutex,
};

#[derive(Default)]
pub(crate) struct DriverCatalog {
    asio: Option<Asio>,
    verified: Vec<String>,
    state: Option<&'static str>,
    request: ProbeRequest,
    release_failed: Arc<AtomicBool>,
}

impl DriverCatalog {
    pub(crate) fn state(&self) -> &'static str {
        self.state.unwrap_or("not_probed")
    }

    pub(crate) fn check_target(&mut self, name: &str) {
        self.state = Some("target_checked");
        let api = self.asio.get_or_insert_with(Asio::new);
        if !self.release_failed.load(Ordering::Acquire)
            && api.loaded_driver().is_none()
            && unique_name(&api.driver_names(), name)
        {
            let (supported, released) = inspect(api, name);
            self.release_failed.store(!released, Ordering::Release);
            if supported && released && !self.verified.iter().any(|item| item == name) {
                self.verified.push(name.to_owned());
            }
        }
    }

    pub(crate) fn probe(&mut self, playing: bool) -> Result<(), OutputError> {
        let api = self.asio.get_or_insert_with(Asio::new);
        if self.release_failed.load(Ordering::Acquire) {
            self.request.ask(false);
            self.state = Some("failed");
            return Err(OutputError::enumeration());
        }
        if !self.request.ask(playing || api.loaded_driver().is_some()) {
            self.state = Some("deferred");
            return Ok(());
        }
        let names = api.driver_names();
        let next = probe_installed(&names, |name| inspect(api, name)).map_err(|()| {
            self.release_failed.store(true, Ordering::Release);
            self.state = Some("failed");
            OutputError::enumeration()
        })?;
        self.verified = next;
        self.state = Some("complete");
        Ok(())
    }

    pub(crate) fn probe_after_release(&mut self, playing: bool) -> Option<Result<(), OutputError>> {
        if self.request.ready(
            playing
                || self
                    .asio
                    .as_ref()
                    .is_some_and(|api| api.loaded_driver().is_some()),
        ) {
            return Some(self.probe(false));
        }
        None
    }

    /// 驗收用串流。CPAL 的回呼交付水位仍需用驅動確認，產品選項沿用共享回退。
    pub(crate) fn open_probe(
        &mut self,
        name: &str,
        reader: QueueReader,
        signal: Arc<QueueSignal>,
    ) -> Result<AsioBackend, Fault> {
        let api = self.asio.get_or_insert_with(Asio::new);
        if self.release_failed.load(Ordering::Acquire) || api.loaded_driver().is_some() {
            return Err(Fault::new(FaultKind::DeviceBusy));
        }
        if !unique_name(&api.driver_names(), name) {
            return Err(Fault::new(FaultKind::DeviceLost));
        }
        let owner = api.load_driver(name).map_err(|_| backend_error())?;
        let device = device(&owner);
        let stream = capability(&owner, &device).and_then(|(config, kind, format)| {
            let stream = match kind {
                SampleFormat::I16 => {
                    stream::<i16>(&device, &config, reader, signal.clone(), convert_i16)
                }
                SampleFormat::I32 => {
                    stream::<i32>(&device, &config, reader, signal.clone(), convert_i32)
                }
                SampleFormat::F32 => {
                    stream::<f32>(&device, &config, reader, signal.clone(), |value| value)
                }
                _ => return Err(unsupported()),
            }?;
            Ok((stream, format))
        });
        match stream {
            Ok((stream, format)) => Ok(AsioBackend {
                stream: Some(stream),
                device: Some(device),
                owner: Some(owner),
                signal,
                format,
                release_failed: self.release_failed.clone(),
            }),
            Err(error) => {
                drop(device);
                self.release_failed
                    .store(!matches!(owner.destroy(), Ok(true)), Ordering::Release);
                Err(error)
            }
        }
    }
}

fn device(owner: &Driver) -> cpal::Device {
    cpal::platform::AsioDevice {
        driver: Arc::new(owner.clone()),
        asio_streams: Arc::new(Mutex::new(AsioStreams {
            input: None,
            output: None,
        })),
        current_buffer_index: Arc::new(AtomicI32::new(-1)),
    }
    .into()
}

fn inspect(api: &Asio, name: &str) -> (bool, bool) {
    let Ok(owner) = api.load_driver(name) else {
        return (false, true);
    };
    let device = device(&owner);
    let supported = capability(&owner, &device).is_ok();
    drop(device);
    (supported, matches!(owner.destroy(), Ok(true)))
}

fn unsupported() -> Fault {
    Fault::new(FaultKind::FormatUnsupported)
}
fn backend_error() -> Fault {
    Fault::new(FaultKind::BackendUnavailable)
}

fn capability(
    owner: &Driver,
    device: &cpal::Device,
) -> Result<(StreamConfig, SampleFormat, OutputFormat), Fault> {
    let (min, max) = owner.buffersize_range().map_err(|_| unsupported())?;
    if !(1..=65536).contains(&min) || !(min..=65536).contains(&max) {
        return Err(unsupported());
    }
    // cpal 0.15.3 對 packed 24-bit 回傳 StreamTypeNotSupported。
    let supported = device.default_output_config().map_err(|_| unsupported())?;
    let kind = supported.sample_format();
    let (sample_type, bits) = match kind {
        SampleFormat::I16 => (SampleType::Int, 16),
        SampleFormat::I32 => (SampleType::Int, 32),
        SampleFormat::F32 => (SampleType::Float, 32),
        _ => return Err(unsupported()),
    };
    let config = supported.config();
    let format = OutputFormat {
        rate: config.sample_rate.0,
        channels: config.channels,
        channel_mask: None,
        sample_type,
        container_bits: bits,
        valid_bits: bits,
    };
    if !format.layout_valid() {
        return Err(unsupported());
    }
    let first = owner.output_data_type().map_err(|_| unsupported())?;
    for channel in 1..i32::from(config.channels) {
        if owner
            .output_channel_data_type(channel)
            .map_err(|_| unsupported())?
            != first
        {
            return Err(unsupported());
        }
    }
    Ok((config, kind, format))
}

fn stream<T: SizedSample + Default>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut reader: QueueReader,
    signal: Arc<QueueSignal>,
    convert: fn(f32) -> T,
) -> Result<Stream, Fault> {
    let channels = usize::from(config.channels);
    let callback = signal.clone();
    device
        .build_output_stream(
            config,
            move |samples: &mut [T], _| {
                let mut frames = samples.chunks_exact_mut(channels);
                let mut short = false;
                for frame in &mut frames {
                    let next = reader.pop();
                    short |= next.is_none();
                    let next = next.unwrap_or_default();
                    frame[0] = convert(if channels == 1 {
                        (next[0] + next[1]) * 0.5
                    } else {
                        next[0]
                    });
                    if channels > 1 {
                        frame[1] = convert(next[1]);
                    }
                    for extra in &mut frame[channels.min(2)..] {
                        *extra = T::default();
                    }
                }
                for extra in frames.into_remainder() {
                    *extra = T::default();
                }
                let submitted = reader.finish_batch(short);
                callback.record_submitted(submitted);
            },
            move |_| signal.record_fault(-1),
            None,
        )
        .map_err(|_| backend_error())
}

fn convert_i16(value: f32) -> i16 {
    (f64::from(value) * 32768.0).round() as i16
}
fn convert_i32(value: f32) -> i32 {
    (f64::from(value) * 2147483648.0).round() as i32
}

pub(crate) struct AsioBackend {
    stream: Option<Stream>,
    device: Option<cpal::Device>,
    owner: Option<Driver>,
    signal: Arc<QueueSignal>,
    format: OutputFormat,
    release_failed: Arc<AtomicBool>,
}

impl OutputBackend for AsioBackend {
    fn format(&self) -> OutputFormat {
        self.format
    }
    fn progress(&self) -> Progress {
        self.signal.progress()
    }
    fn start(&mut self) -> Result<(), Fault> {
        self.stream
            .as_ref()
            .ok_or_else(backend_error)?
            .play()
            .map_err(|_| backend_error())
    }
    fn pause(&mut self) -> Result<(), Fault> {
        self.stream
            .as_ref()
            .ok_or_else(backend_error)?
            .pause()
            .map_err(|_| backend_error())
    }
    fn stop(&mut self) -> Result<(), Fault> {
        self.close()
    }
    fn close(&mut self) -> Result<(), Fault> {
        drop(self.stream.take());
        drop(self.device.take());
        let Some(owner) = self.owner.take() else {
            return Ok(());
        };
        if matches!(owner.destroy(), Ok(true)) {
            Ok(())
        } else {
            self.release_failed.store(true, Ordering::Release);
            Err(backend_error())
        }
    }
}

impl Drop for AsioBackend {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
#[test]
#[ignore = "需合法 ASIO SDK 與已安裝的實體驅動，使用 SONICLEDGER_ASIO_TEST_DRIVER 指定名稱"]
fn phase_c_asio_selected_driver_spsc_and_release() {
    use std::time::{Duration, Instant};
    let name = std::env::var("SONICLEDGER_ASIO_TEST_DRIVER").expect("請指定受測 ASIO 驅動");
    let mut drivers = DriverCatalog::default();
    assert_eq!(drivers.state(), "not_probed");
    assert!(drivers.asio.is_none());
    drivers.check_target(&name);
    assert_eq!(drivers.verified, [name.clone()]);
    let (wake, _wakes) = crossbeam_channel::bounded(1);
    let (space, space_rx) = crossbeam_channel::bounded(1);
    let (mut writer, reader, signal) = super::frame_queue(1024, 1, wake, space);
    for i in 0..256 {
        assert!(writer.push([i as f32 / 32768.0; 2]));
    }
    let mut backend = drivers.open_probe(&name, reader, signal).unwrap();
    drivers.probe(false).unwrap();
    assert_eq!(drivers.state(), "deferred");
    assert_eq!(drivers.verified, [name]);
    assert!(drivers.probe_after_release(false).is_none());
    backend.start().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while backend.progress().submitted != Some(256) {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "ASIO 回呼沒有交付測試幀");
        let _ = space_rx.recv_timeout(left);
    }
    assert_eq!(backend.progress().presented, None);
    backend.close().unwrap();
    assert!(drivers.probe_after_release(false).unwrap().is_ok());
    assert_eq!(drivers.state(), "complete");
}
