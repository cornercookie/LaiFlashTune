use crossbeam_channel::Sender;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;

pub mod playback;
#[cfg(all(target_os = "windows", feature = "asio"))]
pub(crate) mod asio;
#[cfg(any(test, all(target_os = "windows", feature = "asio")))]
mod asio_probe;
#[cfg(test)]
pub mod producer;
#[cfg(test)]
pub mod shared;
pub mod wasapi_exclusive;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SampleType {
    Int,
    Float,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct OutputFormat {
    pub rate: u32,
    pub channels: u16,
    pub channel_mask: Option<u32>,
    pub sample_type: SampleType,
    pub container_bits: u16,
    pub valid_bits: u16,
}

impl OutputFormat {
    pub fn stereo(rate: u32, sample_type: SampleType, bits: u16) -> Self {
        Self {
            rate,
            channels: 2,
            channel_mask: Some(3),
            sample_type,
            container_bits: bits,
            valid_bits: bits,
        }
    }

    pub fn layout_valid(self) -> bool {
        (8000..=384000).contains(&self.rate)
            && (1..=8).contains(&self.channels)
            && self.channel_mask.is_none_or(|mask| {
                mask != 0 && mask <= 0x3ffff && mask.count_ones() == u32::from(self.channels)
            })
    }

    pub fn block_align(self) -> Option<usize> {
        if !self.layout_valid() || !(1..=self.container_bits).contains(&self.valid_bits) {
            return None;
        }
        let bytes = match (self.sample_type, self.container_bits, self.valid_bits) {
            (SampleType::Int, 16 | 24 | 32, _) | (SampleType::Float, 32, 32) => {
                self.container_bits / 8
            }
            _ => return None,
        };
        let align = self.channels.checked_mul(bytes)?;
        self.rate.checked_mul(u32::from(align))?;
        Some(usize::from(align))
    }

    pub fn requires_conversion_from(self, source: Self) -> bool {
        self.rate != source.rate
            || self.channels != source.channels
            || self.channel_mask != source.channel_mask
            || self.sample_type != source.sample_type
            || self.valid_bits != source.valid_bits
    }
}

pub fn exclusive_candidates(source: OutputFormat, mix: Option<OutputFormat>) -> Vec<OutputFormat> {
    if !source.layout_valid() {
        return Vec::new();
    }
    let mut rates = vec![source.rate, 44100, 48000, 88200, 96000, 176400, 192000];
    rates.extend(mix.map(|format| format.rate));
    rates.sort_unstable();
    rates.dedup();

    let mut candidates = vec![source];
    if source.sample_type == SampleType::Int && source.container_bits < 32 {
        candidates.push(OutputFormat {
            container_bits: 32,
            ..source
        });
    }
    candidates.extend(mix);
    for rate in rates {
        for (channels, mask) in [
            (source.channels, source.channel_mask),
            (2, Some(3)),
            (1, Some(4)),
        ] {
            for (sample_type, container_bits, valid_bits) in [
                (SampleType::Int, 16, 16),
                (SampleType::Int, 24, 24),
                (SampleType::Int, 32, 24),
                (SampleType::Int, 32, 32),
                (SampleType::Float, 32, 32),
            ] {
                candidates.push(OutputFormat {
                    rate,
                    channels,
                    channel_mask: mask,
                    sample_type,
                    container_bits,
                    valid_bits,
                });
            }
        }
    }
    // 生產端目前只提供立體聲及明確的單聲道下混。
    candidates.retain(|format| {
        format.block_align().is_some()
            && matches!(
                (format.channels, format.channel_mask),
                (1, None | Some(4)) | (2, None | Some(3))
            )
    });
    candidates.sort_by_key(|format| {
        (
            *format != source,
            format.requires_conversion_from(source),
            (
                format.channels != source.channels,
                format.channel_mask != source.channel_mask,
            ),
            format.rate.abs_diff(source.rate),
            std::cmp::Reverse(format.rate),
            format.sample_type != source.sample_type,
            std::cmp::Reverse(format.valid_bits.min(source.valid_bits)),
            format.valid_bits.abs_diff(source.valid_bits),
            format.container_bits,
        )
    });
    candidates.dedup();
    candidates
}

pub fn validate_buffer(
    frames: usize,
    capacity: usize,
    align: usize,
    len: usize,
) -> Result<(), Fault> {
    if frames > capacity
        || align == 0
        || frames.checked_mul(align) != Some(len)
        || len > isize::MAX as usize
    {
        return Err(Fault::new(FaultKind::InvalidBuffer));
    }
    Ok(())
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

pub fn encode_sample(format: OutputFormat, sample: f32, bytes: &mut [u8]) {
    let sample = finite(sample);
    match format.sample_type {
        SampleType::Float => bytes.copy_from_slice(&sample.clamp(-1.0, 1.0).to_le_bytes()),
        SampleType::Int => {
            let scale = 1_i64 << (format.valid_bits - 1);
            let value = (f64::from(sample) * scale as f64).round() as i64;
            let packed =
                value.clamp(-scale, scale - 1) << (format.container_bits - format.valid_bits);
            bytes.copy_from_slice(&packed.to_le_bytes()[..bytes.len()]);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultKind {
    DeviceBusy,
    ExclusiveDenied,
    DeviceLost,
    FormatUnsupported,
    StreamTimeout,
    InvalidBuffer,
    BackendUnavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fault {
    pub kind: FaultKind,
    pub hresult: Option<i32>,
}

impl Fault {
    pub fn new(kind: FaultKind) -> Self {
        Self {
            kind,
            hresult: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    pub generation: u64,
    pub taken: u64,
    pub submitted: Option<u64>,
    pub estimated_presented: u64,
    pub presented: Option<u64>,
    pub underruns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameBoundary {
    pub generation: u64,
    pub queued: u64,
    pub source_frame: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackBoundary {
    pub track_token: u64,
    pub next_token: Option<u64>,
    pub next_format: Option<OutputFormat>,
    pub tail: FrameBoundary,
}

pub trait OutputBackend {
    fn format(&self) -> OutputFormat;
    fn progress(&self) -> Progress;
    fn start(&mut self) -> Result<(), Fault>;
    fn pause(&mut self) -> Result<(), Fault>;
    fn resume(&mut self) -> Result<(), Fault> {
        self.start()
    }
    fn stop(&mut self) -> Result<(), Fault>;
    fn close(&mut self) -> Result<(), Fault>;
    fn last_fault(&self) -> Option<Fault> { None }

    /// 由事件迴圈重查，裝置或回呼不在此處等待。
    fn drained(&self, boundary: FrameBoundary) -> bool {
        let progress = self.progress();
        progress.generation == boundary.generation
            && (boundary.queued == 0
                || progress
                    .presented
                    .is_some_and(|frame| frame >= boundary.queued))
    }
}

pub type StereoFrame = [f32; 2];

#[derive(Clone, Copy)]
pub(crate) enum AudioFrame {
    Processed(StereoFrame),
    Native([i32; 2]),
}

pub struct QueueWriter {
    ring: Producer<AudioFrame>,
    signal: Arc<QueueSignal>,
    queued: u64,
}

pub struct QueueReader {
    ring: Consumer<AudioFrame>,
    signal: Arc<QueueSignal>,
    taken: u64,
}

pub struct QueueSignal {
    generation: u64,
    expected: AtomicBool,
    taken: AtomicU64,
    submitted: AtomicU64,
    estimated: AtomicU64,
    presented: AtomicU64,
    underruns: AtomicU64,
    fault: AtomicI32,
    wake: Sender<()>,
    space: Sender<()>,
}

const UNKNOWN: u64 = u64::MAX;

pub fn frame_queue(
    capacity: usize,
    generation: u64,
    wake: Sender<()>,
    space: Sender<()>,
) -> (QueueWriter, QueueReader, Arc<QueueSignal>) {
    let (writer, reader) = RingBuffer::new(capacity);
    let signal = Arc::new(QueueSignal {
        generation,
        wake,
        space,
        expected: AtomicBool::new(false),
        taken: AtomicU64::new(0),
        submitted: AtomicU64::new(UNKNOWN),
        estimated: AtomicU64::new(0),
        presented: AtomicU64::new(UNKNOWN),
        underruns: AtomicU64::new(0),
        fault: AtomicI32::new(0),
    });
    (
        QueueWriter {
            ring: writer,
            signal: signal.clone(),
            queued: 0,
        },
        QueueReader {
            ring: reader,
            signal: signal.clone(),
            taken: 0,
        },
        signal,
    )
}

impl QueueWriter {
    pub(crate) fn expect_audio(&self, expected: bool) {
        self.signal.expect_audio(expected);
    }

    pub fn slots(&self) -> usize {
        self.ring.slots()
    }

    pub fn push(&mut self, frame: StereoFrame) -> bool {
        self.push_frame(AudioFrame::Processed(frame))
    }

    pub(crate) fn push_frame(&mut self, frame: AudioFrame) -> bool {
        if self.ring.push(frame).is_err() {
            return false;
        }
        self.queued += 1;
        true
    }

    pub fn pause_at_boundary(&self, source_frame: Option<u64>) -> FrameBoundary {
        self.signal.expect_audio(false);
        FrameBoundary {
            generation: self.signal.generation,
            queued: self.queued,
            source_frame,
        }
    }
}

impl QueueReader {
    pub fn pop(&mut self) -> Option<StereoFrame> {
        match self.pop_frame()? {
            AudioFrame::Processed(frame) => Some(frame),
            AudioFrame::Native(_) => None,
        }
    }

    pub(crate) fn pop_frame(&mut self) -> Option<AudioFrame> {
        let frame = self.ring.pop().ok()?;
        self.taken += 1;
        Some(frame)
    }

    pub fn finish_batch(&self, short: bool) -> u64 {
        self.signal.taken.store(self.taken, Ordering::Release);
        if short && self.signal.expected.load(Ordering::Acquire) {
            self.signal.underruns.fetch_add(1, Ordering::Relaxed);
        }
        self.signal.notify();
        let _ = self.signal.space.try_send(());
        self.taken
    }

    pub fn taken(&self) -> u64 {
        self.taken
    }
}

impl QueueSignal {
    pub fn expect_audio(&self, expected: bool) {
        self.expected.store(expected, Ordering::Release);
    }

    pub fn notify(&self) {
        let _ = self.wake.try_send(());
    }

    pub fn record_estimated(&self, frame: u64) {
        self.estimated.fetch_max(frame, Ordering::Release);
    }

    pub fn record_submitted(&self, frame: u64) {
        self.submitted.store(frame, Ordering::Release);
        self.notify();
    }

    pub fn record_presented(&self, frame: u64) {
        self.presented.store(frame, Ordering::Release);
        self.notify();
    }

    pub fn record_fault(&self, hresult: i32) {
        let _ = self
            .fault
            .compare_exchange(0, hresult, Ordering::AcqRel, Ordering::Acquire);
        self.notify();
    }

    pub fn fault(&self) -> Option<i32> {
        let code = self.fault.load(Ordering::Acquire);
        (code != 0).then_some(code)
    }

    pub fn progress(&self) -> Progress {
        let submitted = self.submitted.load(Ordering::Acquire);
        let presented = self.presented.load(Ordering::Acquire);
        Progress {
            generation: self.generation,
            taken: self.taken.load(Ordering::Acquire),
            submitted: (submitted != UNKNOWN).then_some(submitted),
            estimated_presented: self.estimated.load(Ordering::Acquire),
            presented: (presented != UNKNOWN).then_some(presented),
            underruns: self.underruns.load(Ordering::Acquire),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::bounded;
    use std::time::{Duration, Instant};

    fn empty_wasapi(
        mode: wasapi_exclusive::Mode,
    ) -> Result<wasapi_exclusive::WasapiBackend, Fault> {
        let (wake, _) = bounded(1);
        let (space, _) = bounded(1);
        let (_, reader, signal) = frame_queue(8, 1, wake, space);
        wasapi_exclusive::WasapiBackend::open(None, mode, reader, signal)
    }

    #[test]
    fn ring_drain_and_underrun_are_distinct() {
        let (wake, _) = bounded(1);
        let (space, _) = bounded(1);
        let (mut writer, mut reader, signal) = frame_queue(2, 12, wake, space);
        signal.expect_audio(true);
        assert!(writer.push([0.1, 0.2]));
        assert!(writer.push([0.3, 0.4]));
        assert!(!writer.push([0.5, 0.6]));
        assert_eq!(reader.pop(), Some([0.1, 0.2]));
        assert_eq!(reader.pop(), Some([0.3, 0.4]));
        assert_eq!(reader.pop(), None);
        reader.finish_batch(true);
        assert_eq!(signal.progress().underruns, 1);
        assert_eq!(
            writer.pause_at_boundary(Some(7)),
            FrameBoundary {
                generation: 12,
                queued: 2,
                source_frame: Some(7),
            }
        );
        reader.finish_batch(true);
        assert_eq!(signal.progress().taken, 2);
        assert_eq!(signal.progress().underruns, 1);
        assert_eq!(signal.progress().presented, None);
    }

    #[test]
    fn candidates_prefer_native_then_equivalent_container_and_higher_rate_on_tie() {
        let source = OutputFormat::stereo(46050, SampleType::Int, 24);
        let list = exclusive_candidates(source, None);
        assert_eq!(list[0], source);
        assert_eq!(
            list[1],
            OutputFormat {
                container_bits: 32,
                ..source
            }
        );
        let first_changed_rate = list.iter().find(|f| f.rate != source.rate).unwrap();
        assert_eq!(first_changed_rate.rate, 48000);
        assert!(exclusive_candidates(
            OutputFormat {
                rate: 384001,
                ..source
            },
            None
        )
        .is_empty());
    }

    #[test]
    fn encodes_packed_and_left_aligned_pcm() {
        let packed = OutputFormat::stereo(96000, SampleType::Int, 24);
        let aligned = OutputFormat {
            container_bits: 32,
            ..packed
        };
        let mut bytes = [0; 4];
        encode_sample(packed, 1.0, &mut bytes[..3]);
        assert_eq!(bytes[..3], [0xff, 0xff, 0x7f]);
        encode_sample(aligned, -1.0, &mut bytes);
        assert_eq!(bytes, [0, 0, 0, 0x80]);
        encode_sample(aligned, f32::NAN, &mut bytes);
        assert_eq!(bytes, [0; 4]);
        encode_sample(aligned, 1.0 / 8_388_608.0, &mut bytes);
        assert_eq!(bytes, [0, 1, 0, 0]);
    }

    #[test]
    fn rejects_oversized_and_misaligned_render_buffers() {
        assert!(validate_buffer(2, 2, 8, 16).is_ok());
        assert!(validate_buffer(3, 2, 8, 24).is_err());
        assert!(validate_buffer(2, 2, 8, 15).is_err());
        assert!(validate_buffer(usize::MAX, usize::MAX, 8, 0).is_err());
    }

    struct FakeBackend(Progress);

    impl OutputBackend for FakeBackend {
        fn format(&self) -> OutputFormat {
            OutputFormat::stereo(48000, SampleType::Float, 32)
        }
        fn progress(&self) -> Progress {
            self.0
        }
        fn start(&mut self) -> Result<(), Fault> {
            Ok(())
        }
        fn pause(&mut self) -> Result<(), Fault> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), Fault> {
            Ok(())
        }
        fn close(&mut self) -> Result<(), Fault> {
            Ok(())
        }
    }

    #[test]
    fn drain_requires_confirmed_presentation_for_current_generation() {
        let mut fake = FakeBackend(Progress {
            generation: 9,
            taken: 5,
            submitted: Some(5),
            estimated_presented: 5,
            ..Progress::default()
        });
        let tail = FrameBoundary {
            generation: 9,
            queued: 5,
            source_frame: None,
        };
        assert!(!fake.drained(tail));
        fake.0.presented = Some(5);
        assert!(fake.drained(tail));
        assert!(!fake.drained(FrameBoundary {
            generation: 8,
            ..tail
        }));
    }

    #[test]
    #[ignore = "需要一般使用者工作階段的 Windows 實際播放端點"]
    fn phase_a_shared_endpoint_probe() {
        let device = shared::SharedDevice::probe_default().unwrap();
        let name = device.label();
        let format = device.format();
        let (wake, progress) = bounded(1);
        let (space, space_rx) = bounded(1);
        let (writer, reader, signal) = frame_queue(16_384, 1, wake, space);
        let (done, eof) = bounded(1);
        let worker = producer::SourceWorker::spawn(
            (0..8192).map(|frame| {
                if frame == 0 || frame == 8191 {
                    [0.005, -0.005]
                } else {
                    [0.0; 2]
                }
            }),
            writer,
            space_rx,
            done,
        )
        .unwrap();
        let mut backend = device.open(reader, signal).unwrap();
        worker.resume().unwrap();
        let tail = eof.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        backend.start().unwrap();
        while backend.progress().estimated_presented < tail.queued
            && started.elapsed() < Duration::from_secs(3)
        {
            let _ = progress.recv_timeout(Duration::from_millis(100));
        }
        let result = backend.progress();
        backend.close().unwrap();
        println!(
            "共享　{name:?}　{format:?}　{result:?}　{:?}",
            started.elapsed()
        );
        assert_eq!(result.taken, tail.queued);
        assert_eq!(result.estimated_presented, tail.queued);
        assert_eq!(result.presented, None);
    }

    #[test]
    #[ignore = "會短暫占用預設 Windows 端點，須於一般使用者工作階段驗證"]
    fn phase_a_exclusive_endpoint_probe() {
        let endpoints = std::thread::spawn(wasapi_exclusive::enumerate)
            .join()
            .unwrap()
            .unwrap();
        assert!(endpoints.iter().any(|endpoint| endpoint.is_default));
        println!("可列舉播放端點 {} 個", endpoints.len());
        let mut passed = 0;
        for rate in [48000, 96000] {
            let (wake, progress) = bounded(1);
            let (space, space_rx) = bounded(1);
            let (writer, reader, signal) = frame_queue(16_384, u64::from(rate), wake, space);
            let (done, eof) = bounded(1);
            let worker = producer::SourceWorker::spawn(
                std::iter::repeat_n([0.0; 2], 8192),
                writer,
                space_rx,
                done,
            )
            .unwrap();
            let source = OutputFormat::stereo(rate, SampleType::Int, 24);
            let mut backend = match wasapi_exclusive::WasapiBackend::open(
                None,
                wasapi_exclusive::Mode::Exclusive(source),
                reader,
                signal,
            ) {
                Ok(backend) => backend,
                Err(fault) => {
                    println!(
                        "獨佔 {rate} Hz：{:?} HRESULT={:08X?}",
                        fault.kind,
                        fault.hresult.map(|code| code as u32)
                    );
                    continue;
                }
            };
            worker.resume().unwrap();
            let tail = eof.recv_timeout(Duration::from_secs(2)).unwrap();
            let started = Instant::now();
            backend.start().unwrap();
            let shared_during_exclusive = empty_wasapi(wasapi_exclusive::Mode::Shared);
            let mutual_exclusion = match shared_during_exclusive {
                Err(fault) => {
                    println!(
                        "獨佔期間共享開流：{:?} HRESULT={:08X?}",
                        fault.kind,
                        fault.hresult.map(|code| code as u32)
                    );
                    fault.kind == FaultKind::DeviceBusy
                }
                Ok(mut shared) => {
                    shared.close().unwrap();
                    false
                }
            };
            while !backend.drained(tail)
                && backend.last_fault().is_none()
                && started.elapsed() < Duration::from_secs(3)
            {
                let _ = progress.recv_timeout(Duration::from_millis(100));
            }
            let drained = backend.drained(tail);
            println!(
                "獨佔 {rate} Hz　{:?}　{:?}　{:?}　{:?}",
                backend.negotiated,
                backend.progress(),
                backend.last_fault(),
                started.elapsed()
            );
            backend.pause().unwrap();
            let mut shared_after_pause = empty_wasapi(wasapi_exclusive::Mode::Shared).unwrap();
            shared_after_pause.close().unwrap();
            assert!(mutual_exclusion);
            assert!(drained);
            passed += 1;
        }
        assert_eq!(
            passed, 2,
            "兩個要求皆應成功開啟及排空，格式是否降級另見實際配置"
        );

        let unusual = OutputFormat::stereo(88_111, SampleType::Int, 24);
        let mut backend = empty_wasapi(wasapi_exclusive::Mode::Exclusive(unusual)).unwrap();
        println!("獨佔不常用率 {} Hz　{:?}", unusual.rate, backend.negotiated);
        assert_eq!(
            backend.negotiated.format_fallback,
            backend.format().requires_conversion_from(unusual)
        );
        backend.close().unwrap();
    }

    #[test]
    #[ignore = "需要一般使用者工作階段的 Windows 實際播放端點"]
    fn phase_a_direct_shared_endpoint_probe() {
        let (wake, progress) = bounded(1);
        let (space, space_rx) = bounded(1);
        let (writer, reader, signal) = frame_queue(16_384, 3, wake, space);
        let (done, eof) = bounded(1);
        let mut backend = wasapi_exclusive::WasapiBackend::open(
            None,
            wasapi_exclusive::Mode::Shared,
            reader,
            signal,
        )
        .unwrap();
        let worker = producer::SourceWorker::spawn(
            std::iter::repeat_n([0.0; 2], 8192),
            writer,
            space_rx,
            done,
        )
        .unwrap();
        worker.resume().unwrap();
        let tail = eof.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        backend.start().unwrap();
        while !backend.drained(tail)
            && backend.last_fault().is_none()
            && started.elapsed() < Duration::from_secs(3)
        {
            let _ = progress.recv_timeout(Duration::from_millis(100));
        }
        let drained = backend.drained(tail);
        println!(
            "直接共享　{:?}　{:?}　{:?}　{:?}",
            backend.negotiated,
            backend.progress(),
            backend.last_fault(),
            started.elapsed()
        );
        backend.close().unwrap();
        assert!(drained);
    }

    #[test]
    #[ignore = "需要一般使用者工作階段的 Windows 實際播放端點"]
    fn phase_a_rodio_baseline_probe() {
        use cpal::traits::HostTrait;
        let device = cpal::default_host().default_output_device().unwrap();
        let baseline = shared::RodioSharedBackend::open(Some(&device)).unwrap();
        baseline.set_volume(0.4);
        assert!((baseline.volume() - 0.4).abs() < f32::EPSILON);
        baseline.pause();
        baseline.append(rodio::buffer::SamplesBuffer::new(
            2,
            48000,
            vec![0.0; 24_000],
        ));
        let paused = baseline.get_pos();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(baseline.get_pos(), paused);
        let replacement = shared::RodioSharedBackend::open(Some(&device)).unwrap();
        drop(replacement);
        baseline.play();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !baseline.empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        println!(
            "rodio 基準　音量 {}　暫停游標 {paused:?}　同端點再開成功　節目幀已拉完 {}",
            baseline.volume(),
            baseline.empty()
        );
        assert!(baseline.empty());
    }
}
