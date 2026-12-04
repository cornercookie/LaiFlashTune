use super::{
    Fault, FaultKind, OutputBackend, OutputFormat, Progress, QueueReader, QueueSignal, SampleType,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample, StreamInstant};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

/// 保留共享基準及電台的現行控制入口，供回歸及切換測試比對。
pub struct RodioSharedBackend {
    sink: rodio::Sink,
    _stream: rodio::OutputStream,
}

impl RodioSharedBackend {
    pub fn open(device: Option<&cpal::Device>) -> Result<Self, String> {
        let (stream, handle) = match device {
            Some(device) => rodio::OutputStream::try_from_device(device),
            None => rodio::OutputStream::try_default(),
        }
        .map_err(|_| "無法開啟共享音訊輸出")?;
        let sink = rodio::Sink::try_new(&handle).map_err(|_| "無法建立共享音訊串流")?;
        Ok(Self {
            sink,
            _stream: stream,
        })
    }
}

impl std::ops::Deref for RodioSharedBackend {
    type Target = rodio::Sink;
    fn deref(&self) -> &Self::Target {
        &self.sink
    }
}

pub struct SharedDevice {
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
    format: OutputFormat,
}

impl SharedDevice {
    pub fn probe_default() -> Result<Self, Fault> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| Fault::new(FaultKind::DeviceLost))?;
        Self::probe(device)
    }

    pub fn probe(device: cpal::Device) -> Result<Self, Fault> {
        let config = device
            .default_output_config()
            .map_err(|_| Fault::new(FaultKind::FormatUnsupported))?;
        let format = OutputFormat {
            rate: config.sample_rate().0,
            channels: config.channels(),
            channel_mask: match config.channels() {
                1 => Some(4),
                2 => Some(3),
                _ => None,
            },
            sample_type: if config.sample_format().is_float() {
                SampleType::Float
            } else {
                SampleType::Int
            },
            container_bits: (config.sample_format().sample_size() * 8) as u16,
            valid_bits: (config.sample_format().sample_size() * 8) as u16,
        };
        if !format.layout_valid() || format.channels > 2 {
            return Err(Fault::new(FaultKind::FormatUnsupported));
        }
        Ok(Self {
            device,
            config,
            format,
        })
    }

    pub fn label(&self) -> Option<String> {
        self.device
            .name()
            .ok()
            .map(|name| name.chars().filter(|c| !c.is_control()).take(256).collect())
    }

    pub fn format(&self) -> OutputFormat {
        self.format
    }

    pub fn open(
        self,
        reader: QueueReader,
        signal: Arc<QueueSignal>,
    ) -> Result<CpalSharedBackend, Fault> {
        use cpal::SampleFormat::*;
        let stream = match self.config.sample_format() {
            I8 => self.build::<i8>(reader, signal.clone()),
            I16 => self.build::<i16>(reader, signal.clone()),
            I32 => self.build::<i32>(reader, signal.clone()),
            I64 => self.build::<i64>(reader, signal.clone()),
            U8 => self.build::<u8>(reader, signal.clone()),
            U16 => self.build::<u16>(reader, signal.clone()),
            U32 => self.build::<u32>(reader, signal.clone()),
            U64 => self.build::<u64>(reader, signal.clone()),
            F32 => self.build::<f32>(reader, signal.clone()),
            F64 => self.build::<f64>(reader, signal.clone()),
            _ => return Err(Fault::new(FaultKind::FormatUnsupported)),
        }
        .map_err(|_| Fault::new(FaultKind::BackendUnavailable))?;
        Ok(CpalSharedBackend {
            stream: Some(stream),
            format: self.format,
            signal,
        })
    }

    fn build<T: SizedSample + FromSample<f32>>(
        &self,
        mut reader: QueueReader,
        signal: Arc<QueueSignal>,
    ) -> Result<cpal::Stream, cpal::BuildStreamError> {
        let channels = usize::from(self.format.channels);
        let rate = f64::from(self.format.rate);
        let mut estimates = VecDeque::<(StreamInstant, u64)>::with_capacity(64);
        let fault = signal.clone();
        self.device.build_output_stream(
            &self.config.config(),
            move |samples: &mut [T], info: &cpal::OutputCallbackInfo| {
                let timestamp = info.timestamp();
                while estimates
                    .front()
                    .is_some_and(|(end, _)| *end <= timestamp.callback)
                {
                    if let Some((_, frame)) = estimates.pop_front() {
                        signal.record_estimated(frame);
                    }
                }
                let before = reader.taken();
                let mut short = false;
                let mut frames = samples.chunks_exact_mut(channels);
                for dest in &mut frames {
                    let data = if short { None } else { reader.pop() };
                    short |= data.is_none();
                    let [left, right] = data.unwrap_or_default();
                    if channels == 1 {
                        dest[0] = output_sample((left + right) * 0.5);
                    } else {
                        dest[0] = output_sample(left);
                        dest[1] = output_sample(right);
                    }
                }
                frames.into_remainder().fill(T::EQUILIBRIUM);
                let taken = reader.taken();
                let count = taken - before;
                if count != 0 && estimates.len() < estimates.capacity() {
                    let duration =
                        Duration::from_secs_f64(samples.len() as f64 / channels as f64 / rate);
                    if let Some(end) = timestamp.playback.add(duration) {
                        estimates.push_back((end, taken));
                    }
                }
                reader.finish_batch(short);
            },
            move |error| {
                let kind = match error {
                    cpal::StreamError::DeviceNotAvailable => SHARED_DEVICE_LOST,
                    cpal::StreamError::BackendSpecific { .. } => SHARED_BACKEND_FAILED,
                };
                fault.record_fault(kind);
            },
            None,
        )
    }
}

fn output_sample<T: Sample + FromSample<f32>>(value: f32) -> T {
    T::from_sample(super::finite(value).clamp(-1.0, 1.0))
}

const SHARED_DEVICE_LOST: i32 = 1;
const SHARED_BACKEND_FAILED: i32 = 2;

pub struct CpalSharedBackend {
    stream: Option<cpal::Stream>,
    format: OutputFormat,
    signal: Arc<QueueSignal>,
}

impl OutputBackend for CpalSharedBackend {
    fn format(&self) -> OutputFormat {
        self.format
    }
    fn progress(&self) -> Progress {
        self.signal.progress()
    }

    fn start(&mut self) -> Result<(), Fault> {
        self.stream
            .as_ref()
            .ok_or_else(|| Fault::new(FaultKind::DeviceLost))?
            .play()
            .map_err(|_| Fault::new(FaultKind::BackendUnavailable))
    }

    fn pause(&mut self) -> Result<(), Fault> {
        self.stream
            .as_ref()
            .ok_or_else(|| Fault::new(FaultKind::DeviceLost))?
            .pause()
            .map_err(|_| Fault::new(FaultKind::BackendUnavailable))
    }

    fn stop(&mut self) -> Result<(), Fault> {
        self.close()
    }

    fn close(&mut self) -> Result<(), Fault> {
        self.stream.take();
        Ok(())
    }
}
