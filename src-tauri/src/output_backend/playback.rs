use super::wasapi_exclusive::{self, Mode, WasapiBackend};
use super::{
    frame_queue, AudioFrame, Fault, FaultKind, FrameBoundary, OutputBackend, OutputFormat,
    QueueReader, QueueSignal, QueueWriter, StereoFrame,
};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

const QUEUE_CAPACITY: usize = 4096;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const ONE: u64 = 1 << 32;

/// 相位以來源幀為單位，跨裝置時沿用已讀取的樣本和小數部分。
#[derive(Default)]
pub(crate) struct FrameConverter {
    current: Option<StereoFrame>,
    ahead: Option<StereoFrame>,
    phase: u64,
}

impl FrameConverter {
    pub(crate) fn next(
        &mut self,
        input_rate: u32,
        output_rate: u32,
        mut source: impl FnMut() -> Option<StereoFrame>,
    ) -> Option<StereoFrame> {
        while self.phase >= ONE {
            self.current = self.ahead.take().or_else(&mut source);
            self.phase -= ONE;
            self.current?;
        }
        if self.current.is_none() {
            self.current = source();
        }
        let first = self.current?;
        let result = if self.phase == 0 {
            first
        } else {
            if self.ahead.is_none() {
                self.ahead = source();
            }
            let next = self.ahead.unwrap_or(first);
            let fraction = self.phase as f64 / ONE as f64;
            std::array::from_fn(|channel| {
                (f64::from(first[channel]) * (1.0 - fraction) + f64::from(next[channel]) * fraction)
                    as f32
            })
        };
        self.phase +=
            (u64::from(input_rate) * ONE + u64::from(output_rate) / 2) / u64::from(output_rate);
        Some(result)
    }
}

struct Session {
    backend: Box<dyn OutputBackend + Send>,
    writer: QueueWriter,
    space: Receiver<()>,
    // 此世代的未確認幀。重開同率端點時可從最後確認邊界重送。
    pending: VecDeque<AudioFrame>,
    confirmed: u64,
    endpoint: Option<String>,
    endpoint_id: String,
    format_fallback: bool,
}

enum RouteChange {
    Device(String),
    Exclusive(bool),
    Selection(Option<String>, bool),
}

struct RouteRequest {
    change: RouteChange,
    deadline: Instant,
}

impl Session {
    fn confirmed_delta(&mut self) -> u64 {
        let presented = self.backend.progress().presented.unwrap_or(self.confirmed);
        let advanced = presented
            .saturating_sub(self.confirmed)
            .min(self.pending.len() as u64);
        self.confirmed += advanced;
        advanced
    }
}

pub(crate) struct PlaybackOutput {
    wake: Sender<()>,
    session: Option<Session>,
    generation: u64,
    endpoint: Option<String>,
    exclusive: bool,
    active_exclusive: bool,
    pending_route: Option<RouteRequest>,
    previous_route: Option<(Option<String>, bool)>,
    // 已回到可用串流，但這筆切換尚未套用選擇。
    retained_previous: bool,
    presented_micros: u64,
    fractional_micros: u64,
    last_rate: u32,
    replay: VecDeque<AudioFrame>,
    fallback: bool,
    native_presenting: bool,
    interrupted: bool,
    underruns: u64,
    issue: Option<Fault>,
    unavailable: bool,
    last_format: Option<OutputFormat>,
    #[cfg(test)]
    fake: Option<FakeOutput>,
    #[cfg(test)]
    pub(crate) captured: Option<Vec<StereoFrame>>,
    #[cfg(test)]
    pub(crate) captured_audio: Option<Vec<AudioFrame>>,
}

impl PlaybackOutput {
    pub(crate) fn new(wake: Sender<()>) -> Self {
        Self {
            wake,
            session: None,
            generation: 0,
            endpoint: None,
            exclusive: false,
            active_exclusive: false,
            pending_route: None,
            previous_route: None,
            retained_previous: false,
            presented_micros: 0,
            fractional_micros: 0,
            last_rate: 0,
            replay: VecDeque::new(),
            fallback: false,
            native_presenting: false,
            interrupted: false,
            underruns: 0,
            issue: None,
            unavailable: false,
            last_format: None,
            #[cfg(test)]
            fake: None,
            #[cfg(test)]
            captured: None,
            #[cfg(test)]
            captured_audio: None,
        }
    }

    pub(crate) fn change_device(&mut self, name: &str) -> Result<(), String> {
        let endpoint = wasapi_exclusive::resolve_name(name)?;
        self.pending_route = Some(RouteRequest {
            change: RouteChange::Device(endpoint),
            deadline: Instant::now() + DRAIN_TIMEOUT,
        });
        Ok(())
    }

    fn change_endpoint(&mut self, endpoint: Option<String>) -> Result<(), Fault> {
        self.drain_close()?;
        self.endpoint = endpoint;
        self.fallback = false;
        Ok(())
    }

    pub(crate) fn choose_exclusive(&mut self, exclusive: bool) -> Result<(), Fault> {
        self.pending_route = Some(RouteRequest {
            change: RouteChange::Exclusive(exclusive),
            deadline: Instant::now() + DRAIN_TIMEOUT,
        });
        Ok(())
    }

    pub(crate) fn select(&mut self, endpoint: Option<String>, exclusive: bool, deadline: Instant) {
        self.pending_route = Some(RouteRequest {
            change: RouteChange::Selection(endpoint, exclusive),
            deadline: deadline.min(Instant::now() + DRAIN_TIMEOUT),
        });
    }

    pub(crate) fn restore_preference(&mut self, endpoint: Option<String>, exclusive: bool) {
        self.endpoint = endpoint;
        self.exclusive = exclusive;
    }

    pub(crate) fn take_retained_previous(&mut self) -> bool {
        std::mem::take(&mut self.retained_previous)
    }

    pub(crate) fn clear_fallback(&mut self) {
        self.fallback = false;
    }

    pub(crate) fn active_endpoint(&self) -> Option<&str> {
        self.session
            .as_ref()
            .map(|session| session.endpoint_id.as_str())
    }

    pub(crate) fn format_fallback(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.format_fallback)
    }

    pub(crate) fn mark_issue(&mut self, fault: Fault) {
        self.issue = Some(fault);
    }

    pub(crate) fn cancel_change(&mut self) {
        self.pending_route = None;
    }

    pub(crate) fn route_deadline(&self) -> Option<Instant> {
        self.pending_route.as_ref().map(|request| request.deadline)
    }

    pub(crate) fn pending_route(&self) -> bool {
        self.pending_route.is_some()
    }

    pub(crate) fn advance_route(&mut self) -> Result<bool, Fault> {
        let Some(request) = &self.pending_route else {
            return Ok(true);
        };
        if request.deadline <= Instant::now() {
            self.pending_route = None;
            return Err(Fault::new(FaultKind::StreamTimeout));
        }
        if !self.drained() {
            return Ok(false);
        }
        let Some(request) = self.pending_route.take() else {
            return Ok(true);
        };
        let previous = self
            .session
            .as_ref()
            .map(|session| (session.endpoint.clone(), self.active_exclusive));
        self.close()?;
        self.previous_route = previous;
        self.retained_previous = false;
        match request.change {
            RouteChange::Device(endpoint) => self.endpoint = Some(endpoint),
            RouteChange::Exclusive(exclusive) => self.exclusive = exclusive,
            RouteChange::Selection(endpoint, exclusive) => {
                self.endpoint = endpoint;
                self.exclusive = exclusive;
            }
        }
        self.fallback = false;
        self.issue = None;
        Ok(true)
    }

    pub(crate) fn exclusive_requested(&self) -> bool {
        self.exclusive
    }

    pub(crate) fn state(&self) -> &'static str {
        if self.pending_route.is_some() {
            return "switching";
        }
        if self.session.is_none() {
            if self.unavailable {
                "unavailable"
            } else if self.exclusive {
                "standby"
            } else {
                "idle"
            }
        } else if self.fallback {
            "fallback"
        } else {
            "ready"
        }
    }

    pub(crate) fn ensure(&mut self, format: OutputFormat) -> Result<(), Fault> {
        if self.session.is_some() {
            return Ok(());
        }
        self.unavailable = true;
        let mut mode = Mode::Shared;
        if self.exclusive && !self.fallback {
            mode = Mode::Exclusive(format);
        }
        let endpoint = self.endpoint.clone();
        match self.open(endpoint.clone(), mode) {
            Ok(session) => {
                self.active_exclusive = matches!(mode, Mode::Exclusive(_));
                self.session = Some(session);
                self.unavailable = false;
                self.previous_route = None;
                return Ok(());
            }
            Err(err) => {
                self.issue = Some(err);
                self.fallback = true;
            }
        }
        if let Some((previous, exclusive)) = self.previous_route.take() {
            if previous != endpoint || exclusive != matches!(mode, Mode::Exclusive(_)) {
                let previous_mode = if exclusive {
                    Mode::Exclusive(format)
                } else {
                    Mode::Shared
                };
                if let Ok(session) = self.open(previous.clone(), previous_mode) {
                    self.active_exclusive = exclusive;
                    self.endpoint = previous;
                    self.exclusive = exclusive;
                    self.session = Some(session);
                    self.unavailable = false;
                    self.fallback = false;
                    self.retained_previous = true;
                    return Ok(());
                }
            }
        }
        if matches!(mode, Mode::Exclusive(_)) && endpoint.is_some() {
            if let Ok(session) = self.open(endpoint.clone(), Mode::Shared) {
                self.active_exclusive = false;
                self.session = Some(session);
                self.unavailable = false;
                return Ok(());
            }
        }
        if endpoint.is_none() && matches!(mode, Mode::Shared) {
            return Err(self
                .issue
                .unwrap_or_else(|| Fault::new(FaultKind::BackendUnavailable)));
        }
        let session = self.open(None, Mode::Shared)?;
        self.active_exclusive = false;
        self.session = Some(session);
        self.unavailable = false;
        Ok(())
    }

    fn open(&mut self, endpoint: Option<String>, mode: Mode) -> Result<Session, Fault> {
        self.generation += 1;
        let (space_tx, space) = bounded(1);
        let (writer, reader, signal) =
            frame_queue(QUEUE_CAPACITY, self.generation, self.wake.clone(), space_tx);
        #[cfg(test)]
        let (mut backend, endpoint_id, format_fallback) = if let Some(fake) = &mut self.fake {
            fake.open(endpoint.as_deref(), mode, reader, signal)?
        } else {
            open_wasapi(endpoint.clone(), mode, reader, signal)?
        };
        #[cfg(not(test))]
        let (mut backend, endpoint_id, format_fallback) =
            open_wasapi(endpoint.clone(), mode, reader, signal)?;
        let format = backend.format();
        let rate = format.rate;
        backend.start()?;
        self.prepare_replay(format, mode);
        self.last_format = Some(format);
        self.native_presenting = false;
        self.interrupted = false;
        self.underruns = 0;
        if self.last_rate != rate {
            self.last_rate = rate;
            self.fractional_micros = 0;
        }
        Ok(Session {
            backend,
            writer,
            space,
            pending: VecDeque::with_capacity(QUEUE_CAPACITY),
            confirmed: 0,
            endpoint,
            endpoint_id,
            format_fallback,
        })
    }

    fn prepare_replay(&mut self, new: OutputFormat, mode: Mode) {
        let Some(old) = self.last_format else { return };
        if self.replay.is_empty() || (new == old && matches!(mode, Mode::Exclusive(_))) {
            return;
        }
        let scale = (1_u64 << old.valid_bits.saturating_sub(1)) as f32;
        let mut source = std::mem::take(&mut self.replay)
            .into_iter()
            .map(|frame| match frame {
                AudioFrame::Processed(frame) => frame,
                AudioFrame::Native(frame) => frame.map(|sample| sample as f32 / scale),
            });
        let mut converter = FrameConverter::default();
        while let Some(frame) = converter.next(old.rate, new.rate, || source.next()) {
            self.replay.push_back(AudioFrame::Processed(frame));
        }
    }

    pub(crate) fn rate(&self) -> Option<u32> {
        self.session
            .as_ref()
            .map(|session| session.backend.format().rate)
    }

    pub(crate) fn format(&self) -> Option<OutputFormat> {
        self.session
            .as_ref()
            .map(|session| session.backend.format())
    }

    pub(crate) fn native_presenting(&self) -> bool {
        self.native_presenting
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.interrupted || self.fault().is_some()
    }

    pub(crate) fn active_mode(&self) -> Option<&'static str> {
        self.session.as_ref().map(|_| {
            if self.active_exclusive {
                "wasapi_exclusive"
            } else {
                "wasapi_shared"
            }
        })
    }

    pub(crate) fn slots(&self) -> usize {
        self.session.as_ref().map_or(0, |session| {
            session
                .writer
                .slots()
                .min(QUEUE_CAPACITY - session.pending.len())
        })
    }

    pub(crate) fn push(&mut self, frame: StereoFrame) {
        self.push_frame(AudioFrame::Processed(frame));
    }

    pub(crate) fn push_native(&mut self, frame: [i32; 2]) {
        self.push_frame(AudioFrame::Native(frame));
    }

    fn push_frame(&mut self, frame: AudioFrame) {
        if let Some(session) = &mut self.session {
            if session.writer.push_frame(frame) {
                session.pending.push_back(frame);
            }
        }
    }

    pub(crate) fn expect_audio(&self, expected: bool) {
        if let Some(session) = &self.session {
            session.writer.expect_audio(expected);
        }
    }

    pub(crate) fn replay_pending(&mut self) {
        while self.slots() > 0 {
            let Some(frame) = self.replay.pop_front() else {
                break;
            };
            self.push_frame(frame);
        }
    }

    pub(crate) fn refresh(&mut self) {
        if let Some(session) = &mut self.session {
            let confirmed = session.confirmed_delta();
            if confirmed != 0 {
                self.interrupted = false;
            }
            for frame in session.pending.drain(..confirmed as usize) {
                self.native_presenting = matches!(frame, AudioFrame::Native(_));
                #[cfg(test)]
                if let Some(captured) = &mut self.captured_audio {
                    captured.push(frame);
                }
                #[cfg(test)]
                if let (Some(captured), AudioFrame::Processed(frame)) = (&mut self.captured, frame)
                {
                    captured.push(frame);
                }
            }
            let underruns = session.backend.progress().underruns;
            if underruns != self.underruns {
                self.native_presenting = false;
                self.interrupted = true;
                self.underruns = underruns;
            }
            let num = self.fractional_micros + confirmed * 1_000_000;
            let rate = u64::from(session.backend.format().rate);
            self.presented_micros += num / rate;
            self.fractional_micros = num % rate;
        }
    }

    pub(crate) fn position_ms(&self) -> i64 {
        (self.presented_micros / 1000) as i64
    }

    pub(crate) fn queued_position_ms(&self) -> i64 {
        let queued_micros = self.session.as_ref().map_or(0, |session| {
            (session.pending.len() as u64 * 1_000_000 + self.fractional_micros)
                / u64::from(session.backend.format().rate)
        });
        ((self.presented_micros + queued_micros) / 1000) as i64
    }

    pub(crate) fn drained(&self) -> bool {
        self.session.as_ref().is_none_or(|session| {
            session
                .backend
                .drained(session.writer.pause_at_boundary(None))
        })
    }

    pub(crate) fn boundary(&self, source_frame: Option<u64>) -> FrameBoundary {
        self.session.as_ref().map_or(
            FrameBoundary {
                generation: self.generation,
                queued: 0,
                source_frame,
            },
            |session| session.writer.pause_at_boundary(source_frame),
        )
    }

    pub(crate) fn reached(&self, boundary: FrameBoundary) -> bool {
        self.session
            .as_ref()
            .map_or(boundary.queued == 0, |session| {
                session.backend.drained(boundary)
            })
    }

    pub(crate) fn fault(&self) -> Option<Fault> {
        self.session
            .as_ref()
            .and_then(|session| session.backend.last_fault())
    }

    pub(crate) fn issue(&self) -> Option<Fault> {
        self.issue
    }

    pub(crate) fn recover(&mut self) -> Result<(), Fault> {
        self.issue = self.fault();
        self.refresh();
        if let Some(mut session) = self.session.take() {
            session.pending.append(&mut self.replay);
            self.replay = session.pending;
            session.backend.close()?;
        }
        self.native_presenting = false;
        self.interrupted = true;
        self.fallback = true;
        Ok(())
    }

    pub(crate) fn close(&mut self) -> Result<(), Fault> {
        self.refresh();
        if let Some(mut session) = self.session.take() {
            session.backend.close()?;
        }
        self.native_presenting = false;
        Ok(())
    }

    pub(crate) fn drain_close(&mut self) -> Result<(), Fault> {
        if let Some(session) = &mut self.session {
            let boundary = session.writer.pause_at_boundary(None);
            let deadline = Instant::now() + DRAIN_TIMEOUT;
            while !session.backend.drained(boundary) {
                if let Some(fault) = session.backend.last_fault() {
                    return Err(fault);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(Fault::new(FaultKind::StreamTimeout));
                }
                let _ = session.space.recv_timeout(remaining);
            }
        }
        self.close()
    }

    pub(crate) fn reset(&mut self) -> Result<(), Fault> {
        self.close()?;
        self.presented_micros = 0;
        self.fractional_micros = 0;
        self.replay.clear();
        Ok(())
    }
}

type OpenedBackend = (Box<dyn OutputBackend + Send>, String, bool);

fn open_wasapi(
    endpoint: Option<String>,
    mode: Mode,
    reader: QueueReader,
    signal: Arc<QueueSignal>,
) -> Result<OpenedBackend, Fault> {
    let backend = WasapiBackend::open(endpoint, mode, reader, signal)?;
    let endpoint_id = backend.endpoint_id.clone();
    let format_fallback = backend.negotiated.format_fallback;
    Ok((Box::new(backend), endpoint_id, format_fallback))
}

#[cfg(test)]
struct FakeOutput {
    shared: OutputFormat,
    rejected_endpoint: Option<String>,
    queue: Option<(QueueReader, Arc<QueueSignal>)>,
}

#[cfg(test)]
impl FakeOutput {
    fn open(
        &mut self,
        endpoint: Option<&str>,
        mode: Mode,
        reader: QueueReader,
        signal: Arc<QueueSignal>,
    ) -> Result<OpenedBackend, Fault> {
        if endpoint.is_some() && endpoint == self.rejected_endpoint.as_deref() {
            return Err(Fault::new(FaultKind::DeviceLost));
        }
        let format = match mode {
            Mode::Shared => self.shared,
            Mode::Exclusive(format) => format,
        };
        self.queue = Some((reader, signal.clone()));
        Ok((
            Box::new(FakeSession(format, signal)),
            endpoint.unwrap_or("default").into(),
            false,
        ))
    }
}

#[cfg(test)]
struct FakeSession(OutputFormat, Arc<QueueSignal>);

#[cfg(test)]
impl OutputBackend for FakeSession {
    fn format(&self) -> OutputFormat {
        self.0
    }
    fn progress(&self) -> super::Progress {
        self.1.progress()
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

#[cfg(test)]
impl PlaybackOutput {
    pub(crate) fn with_fake_output(
        mut self,
        shared: OutputFormat,
        rejected_endpoint: Option<&str>,
    ) -> Self {
        self.fake = Some(FakeOutput {
            shared,
            rejected_endpoint: rejected_endpoint.map(str::to_owned),
            queue: None,
        });
        self
    }

    pub(crate) fn present_fake_frames(&mut self) -> Vec<AudioFrame> {
        assert!(self.session.is_some());
        let (reader, signal) = self.fake.as_mut().unwrap().queue.as_mut().unwrap();
        let frames = std::iter::from_fn(|| reader.pop_frame()).collect();
        let presented = reader.finish_batch(false);
        signal.record_submitted(presented);
        signal.record_presented(presented);
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(index: usize) -> StereoFrame {
        let value = index as f32 / 100_000.0;
        [value, -value]
    }

    #[test]
    fn unavailable_exclusive_route_without_previous_reports_fallback() {
        let (wake, _events) = bounded(1);
        let format = OutputFormat::stereo(48_000, super::super::SampleType::Float, 32);
        let mut output = PlaybackOutput::new(wake).with_fake_output(format, Some("missing"));
        output.restore_preference(Some("missing".into()), true);

        output.ensure(format).unwrap();
        assert_eq!(output.state(), "fallback");
        assert_eq!(output.active_mode(), Some("wasapi_shared"));
        assert_eq!(
            output.issue().map(|fault| fault.kind),
            Some(FaultKind::DeviceLost)
        );
        assert!(!output.take_retained_previous());
    }

    #[test]
    fn marked_frames_survive_pause_and_queue_generation_changes() {
        let mut converter = FrameConverter::default();
        let mut source = (0..5000).map(marker);
        let mut captured = Vec::new();
        for generation in 1..=3 {
            let (signal, _) = bounded(1);
            let (space, _) = bounded(1);
            let (mut writer, mut reader, progress) = frame_queue(19, generation, signal, space);
            for _ in 0..12 {
                for _ in 0..17 {
                    assert!(writer.push(converter.next(48000, 48000, || source.next()).unwrap()));
                }
                for _ in 0..17 {
                    captured.push(reader.pop().unwrap());
                }
                progress.record_presented(reader.finish_batch(false));
            }
            assert_eq!(
                progress.progress().presented,
                Some(writer.pause_at_boundary(None).queued)
            );
        }
        assert_eq!(
            captured,
            (0..captured.len()).map(marker).collect::<Vec<_>>()
        );

        // 明確 seek 重設相位，從目標幀開始。
        let mut converter = FrameConverter::default();
        let mut sought = (2400..2500).map(marker);
        assert_eq!(
            converter.next(48000, 48000, || sought.next()),
            Some(marker(2400))
        );
    }

    #[test]
    #[ignore = "需要可用的 Windows 播放端點"]
    fn phase_a_markers_drain_across_shared_endpoint_changes() {
        let (wake, _) = bounded(1);
        let mut output = PlaybackOutput::new(wake);
        output.captured = Some(Vec::new());
        let format = OutputFormat::stereo(48000, super::super::SampleType::Float, 32);
        let endpoints = wasapi_exclusive::enumerate().unwrap();
        let default = endpoints.iter().find(|device| device.is_default).unwrap();
        let mut alternate = None;
        for endpoint in endpoints.iter().filter(|device| !device.is_default) {
            output.change_endpoint(Some(endpoint.id.clone())).unwrap();
            if output.ensure(format).is_ok() && output.rate() == Some(48000) && !output.fallback {
                alternate = Some(endpoint);
                break;
            }
        }
        output.change_endpoint(Some(default.id.clone())).unwrap();
        let mut converter = FrameConverter::default();
        let mut source = (0..1536).map(marker);
        for endpoint in [Some(default), alternate.or(Some(default)), Some(default)]
            .into_iter()
            .flatten()
        {
            output.change_endpoint(Some(endpoint.id.clone())).unwrap();
            output.ensure(format).unwrap();
            assert_eq!(output.rate(), Some(48000));
            let beginning = output.position_ms();
            for _ in 0..512 {
                output.push(converter.next(48000, 48000, || source.next()).unwrap());
            }
            let session = output.session.as_ref().unwrap();
            assert!(
                matches!(session.pending.front(), Some(AudioFrame::Processed(frame))
                if *frame == marker((beginning as usize / 10).min(2) * 512))
            );
            output.drain_close().unwrap();
            assert!(output.rate().is_none());
        }
        assert_eq!(output.position_ms(), 32);
        assert!(source.next().is_none());
        assert_eq!(
            output.captured.take().unwrap(),
            (0..1536).map(marker).collect::<Vec<_>>()
        );

        let folder = tempfile::tempdir().unwrap();
        let wave = folder.path().join("seek-markers.wav");
        let data = (0..960_i32).map(|i| [i, -i]).collect::<Vec<_>>();
        crate::native_pcm::write_marker_wave(&wave, 48000, 16, &data);
        let mut file = std::fs::File::open(&wave).unwrap();
        let mut sought = crate::audio_decode::SymStream::open(&mut file, &wave, 10).unwrap();
        output.reset().unwrap();
        output.captured = Some(Vec::new());
        output.ensure(format).unwrap();
        while let Some(left) = sought.next() {
            output.push([left, sought.next().unwrap()]);
        }
        output.drain_close().unwrap();
        let expected = data[480..]
            .iter()
            .map(|frame| frame.map(|sample| sample as f32 / 32768.0))
            .collect::<Vec<_>>();
        assert_eq!(output.captured.take().unwrap(), expected);
        println!(
            "共享換接確認呈現 1536 個連續標記幀；定位後確認呈現 480 幀；兩個實體端點：{}",
            alternate.is_some()
        );
    }

    #[test]
    #[ignore = "需要可用的 Windows 共享輸出端點"]
    fn phase_b_failed_endpoint_restores_previous_shared_route() {
        let (wake, _) = bounded(1);
        let mut output = PlaybackOutput::new(wake);
        let format = OutputFormat::stereo(48000, super::super::SampleType::Float, 32);
        output.ensure(format).unwrap();
        for index in 0..480 {
            output.push(marker(index));
        }
        output.pending_route = Some(RouteRequest {
            change: RouteChange::Device("sonicledger-test-missing-endpoint".into()),
            deadline: Instant::now() + DRAIN_TIMEOUT,
        });
        while !output.advance_route().unwrap() {
            std::thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(output.position_ms(), 10);
        output.ensure(format).unwrap();
        assert_eq!(output.state(), "ready");
        assert!(output.take_retained_previous());
        assert_eq!(output.active_mode(), Some("wasapi_shared"));
        assert_eq!(
            output.issue().map(|issue| issue.kind),
            Some(FaultKind::DeviceLost)
        );
        for index in 480..960 {
            output.push(marker(index));
        }
        output.drain_close().unwrap();
        assert_eq!(output.position_ms(), 20);
    }
}

pub(crate) fn message(fault: Fault) -> String {
    match fault.kind {
        FaultKind::DeviceBusy => "音訊裝置忙碌",
        FaultKind::ExclusiveDenied => "此端點未允許獨佔播放",
        FaultKind::DeviceLost => "音訊端點已中斷",
        FaultKind::FormatUnsupported => "輸出端點不支援此音訊格式",
        FaultKind::StreamTimeout => "音訊端點回應逾時",
        FaultKind::InvalidBuffer | FaultKind::BackendUnavailable => "音訊輸出暫時無法使用",
    }
    .into()
}
