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

/// 節目幀讀取結果：48 kHz 雙聲道幀、暫缺、或已耗盡（含尾端排空完成）。
/// 不實作 Eq，因為 StereoFrame 含 f32。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ProgramRead {
    Frame(StereoFrame),
    Pending,
    Drained,
}

/// 相位以來源幀為單位，跨裝置時沿用已讀取的樣本和小數部分。
/// 新增有界 FIFO `read_ahead` 保留「已讀未提交」的來源幀，支援暫缺時不前進已提交狀態。
/// `read_ahead_head` 為已提交消耗的前綴長度；FIFO 實際可用資料在 `read_ahead[read_ahead_head..]`。
#[derive(Default)]
pub(crate) struct FrameConverter {
    current: Option<StereoFrame>,
    ahead: Option<StereoFrame>,
    phase: u64,
    // 已讀但尚未提交的來源幀，先進先出。
    // 容量上界由取樣率比決定：48→44.1 kHz 時至多兩個來源幀。
    read_ahead: VecDeque<StereoFrame>,
    // 已提交消耗的 FIFO 前綴長度（避免每次 pop_front 導致重新分配）
    read_ahead_head: usize,
    // 記錄是否已經從來源收到 Drained（對應 ProgramRead::Drained）
    source_drained: bool,
}

impl FrameConverter {
    /// 原有路徑：輸入 48 kHz 雙聲道，輸出裝置格式。保留既有呼叫者行為。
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

    /// 新路徑：具型態的節目幀讀取，支援 Pending/Drained、有界 read_ahead、
    /// 僅在真正產出輸出幀時才提交相位與消耗緩衝。
    /// source 回傳 ProgramRead，呼叫者在 Pending/Drained 時停止本輪。
    ///
    /// 演算法遵循既有 `next` 的順序：
    /// 1. 暫存已提交狀態 (current, ahead, phase, read_ahead_head, source_drained)
    /// 2. 在暫存上跑 while phase>=ONE：消耗 ahead 或讀取新來源幀，phase -= ONE
    /// 3. 確保 current 存在（從 FIFO 或 source 讀取）
    /// 4. 遇 Pending 立即退出，不提交任何狀態變更
    /// 5. 遇 Drained：在 while 循環中若無 current 且 FIFO 耗盡則回 Drained；插值時缺 ahead 則用 current 保持末值
    /// 6. 計算輸出幀（phase==0 用 current；否則與 ahead 插值）
    /// 7. 推進 phase（加上率比）
    /// 8. 成功產出幀才提交：寫回暫存並更新 FIFO 讀頭
    pub(crate) fn try_next(
        &mut self,
        input_rate: u32,
        output_rate: u32,
        mut source: impl FnMut() -> ProgramRead,
    ) -> ProgramRead {
        // 暫存已提交狀態
        let committed_current = self.current;
        let committed_ahead = self.ahead;
        let committed_phase = self.phase;
        let committed_read_ahead_head = self.read_ahead_head;
        let committed_source_drained = self.source_drained;

        // 在暫存上模擬一幀產出
        let mut tmp_current = committed_current;
        let mut tmp_ahead = committed_ahead;
        let mut tmp_phase = committed_phase;
        let mut tmp_read_ahead_head = committed_read_ahead_head;
        let mut tmp_source_drained = committed_source_drained;

        // 輔助：從 FIFO 或 source 取得下一個來源幀
        // 使用短暫借用：每次呼叫傳入可變參照，不捕獲 self
        let mut fetch_next_frame = |read_ahead: &mut VecDeque<StereoFrame>,
                                    read_ahead_head: &mut usize,
                                    source_drained: &mut bool,
                                    source: &mut dyn FnMut() -> ProgramRead|
         -> Option<StereoFrame> {
            // 先看 FIFO 是否有未提交的幀
            if *read_ahead_head < read_ahead.len() {
                let frame = read_ahead[*read_ahead_head];
                *read_ahead_head += 1;
                return Some(frame);
            }
            // FIFO 不足，若已確認 Drained，不再呼叫 source
            if *source_drained {
                return None;
            }
            match source() {
                ProgramRead::Frame(frame) => {
                    read_ahead.push_back(frame);
                    *read_ahead_head += 1;
                    Some(frame)
                }
                ProgramRead::Pending => None,
                ProgramRead::Drained => {
                    *source_drained = true;
                    None
                }
            }
        };

        // 步驟 1: 推進 phase 跨越 ONE 的部分（同 next 的 while phase>=ONE）
        while tmp_phase >= ONE {
            tmp_current = tmp_ahead.take().or_else(|| fetch_next_frame(&mut self.read_ahead, &mut tmp_read_ahead_head, &mut tmp_source_drained, &mut source));
            if tmp_current.is_none() {
                // Pending 或 Drained
                self.source_drained = tmp_source_drained;
                if tmp_source_drained && tmp_read_ahead_head >= self.read_ahead.len() {
                    // 來源確定結束，已無可用幀。
                    self.current = None;
                    self.ahead = None;
                    self.read_ahead.clear();
                    self.read_ahead_head = 0;
                    return ProgramRead::Drained;
                }
                return ProgramRead::Pending;
            }
            tmp_phase -= ONE;
        }

        // 步驟 2: 確保有 current（同 next 的 if current.is_none()）
        if tmp_current.is_none() {
            tmp_current = fetch_next_frame(&mut self.read_ahead, &mut tmp_read_ahead_head, &mut tmp_source_drained, &mut source);
            if tmp_current.is_none() {
                self.source_drained = tmp_source_drained;
                if tmp_source_drained {
                    return ProgramRead::Drained;
                }
                return ProgramRead::Pending;
            }
        }

        // 步驟 3: 此時 tmp_current 必有值
        let first = tmp_current.unwrap();

        // 步驟 4: 計算輸出幀（同 next 的插值邏輯）
        let result = if tmp_phase == 0 {
            first
        } else {
            // 需要 ahead
            if tmp_ahead.is_none() {
                tmp_ahead = fetch_next_frame(&mut self.read_ahead, &mut tmp_read_ahead_head, &mut tmp_source_drained, &mut source);
            }
            if tmp_ahead.is_none() && !tmp_source_drained {
                return ProgramRead::Pending;
            }
            let next = tmp_ahead.unwrap_or(first);
            let fraction = tmp_phase as f64 / ONE as f64;
            std::array::from_fn(|channel| {
                (f64::from(first[channel]) * (1.0 - fraction) + f64::from(next[channel]) * fraction)
                    as f32
            })
        };

        // 步驟 5: 推進 phase（產出一幀後的相位增量，同 next）
        tmp_phase +=
            (u64::from(input_rate) * ONE + u64::from(output_rate) / 2) / u64::from(output_rate);

        // 成功產出一幀：提交暫存狀態
        // 注意：不在這裡預消耗下一幀的來源幀，也不預取 ahead。
        // 下一次呼叫 try_next 時，會在步驟 1 的 while 循環中處理 phase>=ONE 的情況。
        self.current = tmp_current;
        self.ahead = tmp_ahead;
        self.phase = tmp_phase;
        self.read_ahead_head = tmp_read_ahead_head;
        self.source_drained = tmp_source_drained;

        // 清理 FIFO：若頭部累積過多已提交前綴，定期截斷避免無限增長
        if self.read_ahead_head > 16 {
            self.read_ahead.drain(..self.read_ahead_head);
            self.read_ahead_head = 0;
        }

        // 檢查 Drained 結束條件：來源已 Drained、FIFO 已耗盡、且無 current/ahead 可繼續
        if self.source_drained
            && self.read_ahead_head >= self.read_ahead.len()
            && self.current.is_none()
            && self.ahead.is_none()
        {
            return ProgramRead::Drained;
        }

        ProgramRead::Frame(result)
    }

    /// 重設轉換器狀態：seek、停止、或實際換路線時呼叫。
    /// 依既有世代（state_gen/stream_gen 或路由世代）重設。
    /// 淡化切點本身不呼叫此函式。
    pub(crate) fn reset(&mut self) {
        self.current = None;
        self.ahead = None;
        self.phase = 0;
        self.read_ahead.clear();
        self.read_ahead_head = 0;
        self.source_drained = false;
    }

    pub(crate) fn has_pending_frames(&self) -> bool {
        self.read_ahead_head < self.read_ahead.len()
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

    // §7.2 FrameConverter::try_next 定向單元測試
    // 依 Codex I-S04：67 個有限立體聲源幀，對照 legacy next 無欠載輸出，每第 3 次回 Pending
    /// 產生固定的 67 幀測試訊號（有限立體聲）
    fn generate_test_frames() -> Vec<StereoFrame> {
        (0..67)
            .map(|i| {
                let v = (i as f32 * 0.01).sin();
                [v, -v]
            })
            .collect()
    }

    /// 使用 legacy next 產出參考輸出（無 Pending，來源 67 幀後回 None 視為結束）
    fn reference_output(input_rate: u32, output_rate: u32) -> Vec<StereoFrame> {
        let mut converter = FrameConverter::default();
        let frames = generate_test_frames();
        let mut iter = frames.into_iter();
        let mut out = Vec::new();
        while let Some(frame) = converter.next(input_rate, output_rate, || iter.next()) {
            out.push(frame);
        }
        out
    }

    /// 測試輔助：驗證 try_next 對照 legacy next，每第 3 次呼叫回 Pending
    fn test_try_next_against_legacy(input_rate: u32, output_rate: u32, expected_len: usize, test_name: &str) {
        let frames = generate_test_frames();
        let mut call_count = 0;

        let mut converter = FrameConverter::default();
        let mut output = Vec::new();

        let reference = reference_output(input_rate, output_rate);

        // 驗證參考輸出長度
        assert_eq!(reference.len(), expected_len, "{test_name}: 參考輸出長度應為 {expected_len}，實際 {}", reference.len());

        loop {
            let result = converter.try_next(input_rate, output_rate, || {
                call_count += 1;
                // 每第 3 次回 Pending
                if call_count % 3 == 0 {
                    return ProgramRead::Pending;
                }
                // 扣除 Pending 的次數計算實際幀索引
                let frame_idx = call_count - 1 - (call_count / 3);
                frames.get(frame_idx)
                    .map(|f| ProgramRead::Frame(*f))
                    .unwrap_or(ProgramRead::Drained)
            });

            match result {
                ProgramRead::Frame(f) => output.push(f),
                ProgramRead::Pending => {
                    // Pending 時不應改變已提交狀態
                }
                ProgramRead::Drained => break,
            }

            // 防止無限迴圈
            if output.len() > expected_len + 10 {
                panic!("{test_name}: 輸出超過預期長度過多");
            }
        }

        // 驗證輸出長度
        assert_eq!(output.len(), expected_len, "{test_name}: 輸出幀數應為 {expected_len}，實際 {}", output.len());

        // 驗證每幀數值一致（允許微小浮點差異）
        for (i, (a, b)) in output.iter().zip(reference.iter()).enumerate() {
            assert!(
                (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6,
                "{test_name}: 第 {i} 幀不一致: {:?} vs {:?}",
                a, b
            );
        }

        // 驗證最終狀態
        if output.len() == expected_len {
            assert!(converter.source_drained || converter.read_ahead_head >= converter.read_ahead.len(),
                "{test_name}: 結束時應有 source_drained 或 FIFO 已耗盡");
        }
    }

    #[test]
    fn frame_converter_try_next_48_to_44100_pending_every_3rd() {
        // 48k → 44.1k：預期 62 幀（67 * 44100 / 48000 ≈ 61.5 → 62）
        test_try_next_against_legacy(48000, 44100, 62, "48→44.1k");
    }

    #[test]
    fn frame_converter_try_next_48_to_96000_pending_every_3rd() {
        // 48k → 96k：預期 134 幀（67 * 96000 / 48000 = 134）
        test_try_next_against_legacy(48000, 96000, 134, "48→96k");
    }

    #[test]
    fn frame_converter_try_next_48_to_8000_pending_every_3rd() {
        // 48k → 8k：預期 12 幀（67 * 8000 / 48000 ≈ 11.17 → 12）
        test_try_next_against_legacy(48000, 8000, 12, "48→8k");
    }

    #[test]
    fn frame_converter_try_next_48_to_48000_pending_every_3rd() {
        // 48k → 48k：預期 67 幀（同率）
        test_try_next_against_legacy(48000, 48000, 67, "48→48k");
    }

    /// 測試 Pending 時已提交狀態不變：current/ahead/phase/read_ahead_head 維持
    #[test]
    fn frame_converter_try_next_pending_preserves_committed_state() {
        let mut converter = FrameConverter::default();
        let frames = generate_test_frames();
        let mut call_count = 0;

        // 先產出幾幀建立狀態
        for _ in 0..5 {
            let _ = converter.try_next(48000, 44100, || {
                call_count += 1;
                if call_count % 3 == 0 {
                    ProgramRead::Pending
                } else {
                    let frame_idx = call_count - 1 - (call_count / 3);
                    frames.get(frame_idx)
                        .map(|f| ProgramRead::Frame(*f))
                        .unwrap_or(ProgramRead::Drained)
                }
            });
        }

        let committed_phase = converter.phase;
        let committed_current = converter.current;
        let committed_ahead = converter.ahead;
        let committed_read_ahead_head = converter.read_ahead_head;
        let read_ahead_before_pending = converter.read_ahead.clone();

        // 注入一次 Pending
        let result = converter.try_next(48000, 44100, || {
            call_count += 1;
            ProgramRead::Pending
        });
        assert_eq!(result, ProgramRead::Pending);

        // 驗證已提交狀態未變
        assert_eq!(converter.phase, committed_phase, "phase 不應在 Pending 時改變");
        assert_eq!(converter.current, committed_current, "current 不應在 Pending 時改變");
        assert_eq!(converter.ahead, committed_ahead, "ahead 不應在 Pending 時改變");
        assert_eq!(converter.read_ahead_head, committed_read_ahead_head, "read_ahead_head 不應在 Pending 時改變");
        assert_eq!(converter.read_ahead, read_ahead_before_pending, "單獨收到 Pending 時應保留 FIFO");

        // 繼續產出，驗證不跳幀
        let mut output = Vec::new();
        while output.len() < 10 {
            let result = converter.try_next(48000, 44100, || {
                call_count += 1;
                if call_count % 3 == 0 {
                    ProgramRead::Pending
                } else {
                    let frame_idx = call_count - 1 - (call_count / 3);
                    frames.get(frame_idx)
                        .map(|f| ProgramRead::Frame(*f))
                        .unwrap_or(ProgramRead::Drained)
                }
            });
            if let ProgramRead::Frame(f) = result {
                output.push(f);
            }
        }
        assert_eq!(output.len(), 10);
    }

    /// 測試 Drained 收尾：來源回 Drained 時，先耗盡 FIFO，
    /// 缺 ahead 時以 current 完成最後插值，current 消耗完則回 Drained。
    #[test]
    fn frame_converter_try_next_drained_tail() {
        let mut converter = FrameConverter::default();
        let frames = generate_test_frames();
        let mut call_count = 0;
        let mut source_exhausted = false;

        let mut output = Vec::new();

        // 正常產出一些幀
        for _ in 0..20 {
            let result = converter.try_next(48000, 44100, || {
                if source_exhausted {
                    ProgramRead::Drained
                } else {
                    call_count += 1;
                    if call_count % 3 == 0 {
                        ProgramRead::Pending
                    } else {
                        let frame_idx = call_count - 1 - (call_count / 3);
                        frames.get(frame_idx)
                            .map(|f| ProgramRead::Frame(*f))
                            .unwrap_or(ProgramRead::Drained)
                    }
                }
            });
            match result {
                ProgramRead::Frame(f) => output.push(f),
                ProgramRead::Pending => {},
                ProgramRead::Drained => break,
            }
        }

        // 現在讓來源回 Drained
        source_exhausted = true;

        // 繼續呼叫直到 Drained
        let mut drained_count = 0;
        while drained_count < 10 {
            let result = converter.try_next(48000, 44100, || ProgramRead::Drained);
            match result {
                ProgramRead::Frame(f) => output.push(f),
                ProgramRead::Drained => {
                    drained_count += 1;
                }
                ProgramRead::Pending => panic!("Drained 後不應有 Pending"),
            }
        }

        // 驗證最終狀態
        assert!(converter.source_drained, "source_drained 應為 true");
        assert!(converter.read_ahead_head >= converter.read_ahead.len(), "FIFO 應已耗盡");
        assert!(converter.current.is_none() && converter.ahead.is_none(), "current/ahead 應已消耗完");
    }

    /// 測試 reset() 會清空所有狀態包括 read_ahead、phase、source_drained、read_ahead_head
    #[test]
    fn frame_converter_reset_clears_all_state() {
        let mut converter = FrameConverter::default();
        let frames = generate_test_frames();
        let mut call_count = 0;

        // 產出一些幀建立狀態
        for _ in 0..10 {
            let _ = converter.try_next(48000, 44100, || {
                call_count += 1;
                if call_count % 3 == 0 {
                    ProgramRead::Pending
                } else {
                    let frame_idx = call_count - 1 - (call_count / 3);
                    frames.get(frame_idx)
                        .map(|f| ProgramRead::Frame(*f))
                        .unwrap_or(ProgramRead::Drained)
                }
            });
        }

        // 驗證有狀態
        assert!(converter.phase != 0 || converter.current.is_some() || converter.read_ahead_head < converter.read_ahead.len());

        // 重設
        converter.reset();

        // 驗證全清空
        assert_eq!(converter.phase, 0);
        assert!(converter.current.is_none());
        assert!(converter.ahead.is_none());
        assert!(converter.read_ahead.is_empty());
        assert_eq!(converter.read_ahead_head, 0);
        assert!(!converter.source_drained);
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
