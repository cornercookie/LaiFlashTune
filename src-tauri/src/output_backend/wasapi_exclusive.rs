use super::{
    encode_sample, exclusive_candidates, validate_buffer, AudioFrame, Fault, FaultKind,
    OutputBackend, OutputFormat, Progress, QueueReader, QueueSignal, SampleType,
};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::collections::VecDeque;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wasapi::{SampleType as WaveSampleType, WaveFormat};
use windows::core::{Error, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WM_QUIT,
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, Fault> {
        wasapi::initialize_sta().ok().map_err(windows_error)?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        wasapi::deinitialize();
    }
}

fn classify(code: i32) -> Fault {
    let kind = match windows::core::HRESULT(code) {
        AUDCLNT_E_DEVICE_IN_USE => FaultKind::DeviceBusy,
        AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => FaultKind::ExclusiveDenied,
        AUDCLNT_E_DEVICE_INVALIDATED
        | AUDCLNT_E_RESOURCES_INVALIDATED
        | AUDCLNT_E_ENDPOINT_CREATE_FAILED
        | AUDCLNT_E_SERVICE_NOT_RUNNING
        | windows::Win32::Foundation::RPC_E_DISCONNECTED => FaultKind::DeviceLost,
        AUDCLNT_E_UNSUPPORTED_FORMAT | windows::Win32::Foundation::E_INVALIDARG => {
            FaultKind::FormatUnsupported
        }
        AUDCLNT_E_BUFFER_TOO_LARGE | AUDCLNT_E_INCORRECT_BUFFER_SIZE | AUDCLNT_E_INVALID_SIZE => {
            FaultKind::InvalidBuffer
        }
        _ if code as u32 == 0x80070490 => FaultKind::DeviceLost,
        _ => FaultKind::BackendUnavailable,
    };
    Fault {
        kind,
        hresult: Some(code),
    }
}

fn windows_error(error: Error) -> Fault {
    classify(error.code().0)
}

fn event() -> Result<OwnedHandle, Fault> {
    // CreateEventW 交付一個擁有的 handle，OwnedHandle 會在串流釋放後關閉。
    unsafe {
        let handle = CreateEventW(None, false, false, PCWSTR::null()).map_err(windows_error)?;
        Ok(OwnedHandle::from_raw_handle(handle.0))
    }
}

fn handle(event: &OwnedHandle) -> HANDLE {
    HANDLE(event.as_raw_handle())
}

fn enumerator() -> Result<IMMDeviceEnumerator, Fault> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(windows_error)
}

fn device_id(device: &IMMDevice) -> Result<String, Fault> {
    unsafe {
        let id = device.GetId().map_err(windows_error)?;
        let text = id
            .to_string()
            .map_err(|_| Fault::new(FaultKind::DeviceLost));
        CoTaskMemFree(Some(id.0.cast()));
        text
    }
}

pub struct Endpoint {
    // 程序內原生參照，禁止序列化或寫入日誌。
    pub id: String,
    pub is_default: bool,
    pub name: String,
}

fn device_name(device: &IMMDevice) -> Result<String, Fault> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).map_err(windows_error)?;
        let mut property = store
            .GetValue(&PKEY_Device_FriendlyName)
            .map_err(windows_error)?;
        let value = PropVariantToStringAlloc(&property);
        let _ = PropVariantClear(&mut property);
        let value = value.map_err(windows_error)?;
        let name = value
            .to_string()
            .map_err(|_| Fault::new(FaultKind::DeviceLost));
        CoTaskMemFree(Some(value.0.cast()));
        name
    }
}

/// 呼叫方應在短命的背景工作者執行列舉，回傳資料不持有 COM 物件。
pub fn enumerate() -> Result<Vec<Endpoint>, Fault> {
    let _apartment = Apartment::enter()?;
    let devices = enumerator()?;
    let default = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }
        .ok()
        .and_then(|device| device_id(&device).ok());
    let active = unsafe { devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(windows_error)?;
    let count = unsafe { active.GetCount() }.map_err(windows_error)?;
    let mut endpoints = Vec::new();
    for index in 0..count.min(256) {
        let device = unsafe { active.Item(index) }.map_err(windows_error)?;
        let Ok(name) = device_name(&device) else {
            continue;
        };
        let id = device_id(&device)?;
        endpoints.push(Endpoint {
            is_default: Some(&id) == default.as_ref(),
            id,
            name,
        });
    }
    endpoints.sort_by_key(|endpoint| !endpoint.is_default);
    Ok(endpoints)
}

pub fn resolve_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name.chars().take(257).count() > 256 || name.chars().any(char::is_control)
    {
        return Err("輸出裝置名稱無效".into());
    }
    let mut endpoints = enumerate()
        .map_err(super::playback::message)?
        .into_iter()
        .filter(|endpoint| endpoint.name == name);
    let endpoint = endpoints.next().ok_or("找不到輸出裝置")?;
    if endpoints.next().is_some() {
        return Err("輸出裝置名稱重複".into());
    }
    Ok(endpoint.id)
}

pub(crate) fn exclusive_capable(id: &str) -> bool {
    let supported = || -> Result<bool, Fault> {
        let _apartment = Apartment::enter()?;
        let device = open_device(Some(id))?;
        let client = activate(&device)?;
        let mix = mix_wave(&client)?.as_ref().and_then(format_from_wave);
        let source = OutputFormat {
            rate: 48_000, channels: 2, channel_mask: Some(3), sample_type: SampleType::Int,
            container_bits: 24, valid_bits: 24,
        };
        Ok(exclusive_candidates(source, mix).into_iter().any(|format| {
            let wave = wave_format(format);
            let legacy = (format.valid_bits == format.container_bits)
                .then(|| wave.to_waveformatex().ok()).flatten();
            std::iter::once(&wave).chain(legacy.as_ref()).any(|wave| unsafe {
                client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, wave.as_waveformatex_ref(), None).is_ok()
            })
        }))
    };
    supported().unwrap_or(false)
}

fn open_device(id: Option<&str>) -> Result<IMMDevice, Fault> {
    let devices = enumerator()?;
    let device = if let Some(id) = id {
        if id.chars().take(513).count() > 512 || id.is_empty() || id.chars().any(char::is_control) {
            return Err(Fault::new(FaultKind::DeviceLost));
        }
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        unsafe { devices.GetDevice(PCWSTR(wide.as_ptr())) }
    } else {
        unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }
    }
    .map_err(|error| {
        if error.code() == windows::Win32::Foundation::E_INVALIDARG {
            Fault {
                kind: FaultKind::DeviceLost,
                hresult: Some(error.code().0),
            }
        } else {
            windows_error(error)
        }
    })?;
    let endpoint = windows::core::Interface::cast::<IMMEndpoint>(&device).map_err(windows_error)?;
    if unsafe { endpoint.GetDataFlow() }.map_err(windows_error)? != eRender
        || unsafe { device.GetState() }.map_err(windows_error)? != DEVICE_STATE_ACTIVE
    {
        return Err(Fault::new(FaultKind::DeviceLost));
    }
    Ok(device)
}

fn activate(device: &IMMDevice) -> Result<IAudioClient, Fault> {
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(windows_error)
}

fn mix_wave(client: &IAudioClient) -> Result<Option<WaveFormat>, Fault> {
    unsafe {
        let pointer = client.GetMixFormat().map_err(windows_error)?;
        let wave = pointer
            .as_ref()
            .and_then(|format| WaveFormat::parse(format).ok());
        CoTaskMemFree(Some(pointer.cast()));
        Ok(wave)
    }
}

fn format_from_wave(wave: &WaveFormat) -> Option<OutputFormat> {
    let sample_type = match wave.get_subformat().ok()? {
        WaveSampleType::Int => SampleType::Int,
        WaveSampleType::Float => SampleType::Float,
    };
    let mask = wave.get_dwchannelmask();
    Some(OutputFormat {
        rate: wave.get_samplespersec(),
        channels: wave.get_nchannels(),
        channel_mask: (mask != 0).then_some(mask),
        sample_type,
        container_bits: wave.get_bitspersample(),
        valid_bits: wave.get_validbitspersample(),
    })
}

fn wave_format(format: OutputFormat) -> WaveFormat {
    let sample_type = match format.sample_type {
        SampleType::Float => WaveSampleType::Float,
        SampleType::Int => WaveSampleType::Int,
    };
    WaveFormat::new(
        format.container_bits.into(),
        format.valid_bits.into(),
        &sample_type,
        format.rate as usize,
        format.channels.into(),
        Some(format.channel_mask.unwrap_or(0)),
    )
}

fn initialize(
    device: &IMMDevice,
    mut client: IAudioClient,
    wave: &WaveFormat,
    rate: u32,
) -> Result<IAudioClient, Fault> {
    let mut period = 0;
    unsafe { client.GetDevicePeriod(Some(&mut period), None) }.map_err(windows_error)?;
    if !(1..=50_000_000).contains(&period) {
        return Err(Fault::new(FaultKind::InvalidBuffer));
    }
    let open = |client: &IAudioClient, period| unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            period,
            wave.as_waveformatex_ref(),
            None,
        )
    };
    match open(&client, period) {
        Err(error) if error.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            let frames = unsafe { client.GetBufferSize() }.map_err(windows_error)?;
            if frames == 0 || frames > rate.saturating_mul(5) {
                return Err(Fault::new(FaultKind::InvalidBuffer));
            }
            let aligned = wasapi::calculate_period_100ns(i64::from(frames), i64::from(rate));
            drop(client);
            client = activate(device)?;
            open(&client, aligned).map_err(windows_error)?;
        }
        result => result.map_err(windows_error)?,
    }
    Ok(client)
}

fn negotiate(
    device: &IMMDevice,
    source: OutputFormat,
    closing: &AtomicBool,
) -> Result<(IAudioClient, OutputFormat), Fault> {
    let probe = activate(device)?;
    let mix = mix_wave(&probe)?.as_ref().and_then(format_from_wave);
    let mut unsupported = Fault::new(FaultKind::FormatUnsupported);
    for format in exclusive_candidates(source, mix) {
        if closing.load(Ordering::Acquire) {
            return Err(Fault::new(FaultKind::BackendUnavailable));
        }
        let wave = wave_format(format);
        let legacy = (format.valid_bits == format.container_bits)
            .then(|| wave.to_waveformatex().ok())
            .flatten();
        for wave in std::iter::once(&wave).chain(legacy.as_ref()) {
            let supported = unsafe {
                probe.IsFormatSupported(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    wave.as_waveformatex_ref(),
                    None,
                )
            }
            .ok()
            .map_err(windows_error);
            match supported.and_then(|()| initialize(device, activate(device)?, wave, format.rate))
            {
                Ok(client) => return Ok((client, format)),
                Err(fault) if fault.kind == FaultKind::FormatUnsupported => unsupported = fault,
                Err(fault) => return Err(fault),
            }
        }
    }
    Err(unsupported)
}

fn initialize_shared(device: &IMMDevice) -> Result<(IAudioClient, OutputFormat), Fault> {
    let client = activate(device)?;
    let wave = mix_wave(&client)?.ok_or_else(|| Fault::new(FaultKind::FormatUnsupported))?;
    let mix = format_from_wave(&wave)
        .filter(|format| format.block_align().is_some())
        .ok_or_else(|| Fault::new(FaultKind::FormatUnsupported))?;
    let (format, wave, flags) = if mix.rate == 48_000
        && matches!(
            (mix.channels, mix.channel_mask),
            (1, None | Some(4)) | (2, None | Some(3))
        ) {
        (mix, wave, AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
    } else {
        let format = OutputFormat::stereo(48000, SampleType::Float, 32);
        (
            format,
            wave_format(format),
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        )
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            0,
            0,
            wave.as_waveformatex_ref(),
            None,
        )
    }
    .map_err(windows_error)?;
    Ok((client, format))
}

fn write_buffer(
    render: &IAudioRenderClient,
    capacity: u32,
    align: usize,
    frames: u32,
    data: Option<&[u8]>,
) -> Result<(), Fault> {
    let expected = (frames as usize)
        .checked_mul(align)
        .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?;
    validate_buffer(
        frames as usize,
        capacity as usize,
        align,
        data.map_or(expected, <[u8]>::len),
    )?;
    if frames == 0 {
        return Err(Fault::new(FaultKind::InvalidBuffer));
    }
    // GetBuffer 允許寫入已查出的完整緩衝。成功後以同幀數釋放一次。
    unsafe {
        let pointer = render.GetBuffer(frames).map_err(windows_error)?;
        if pointer.is_null() {
            render
                .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                .map_err(windows_error)?;
            return Err(Fault::new(FaultKind::InvalidBuffer));
        }
        let flags = if let Some(data) = data {
            std::ptr::copy_nonoverlapping(data.as_ptr(), pointer, data.len());
            0
        } else {
            AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
        };
        render.ReleaseBuffer(frames, flags).map_err(windows_error)?;
    }
    Ok(())
}

struct Submitted {
    device_start: u64,
    taken_before: u64,
    programme: u64,
}

struct Stream {
    render: IAudioRenderClient,
    clock: IAudioClock,
    client: IAudioClient,
    signal_event: OwnedHandle,
    format: OutputFormat,
    mode: Mode,
    capacity: u32,
    align: usize,
    scratch: Vec<u8>,
    frequency: u64,
    device_frames: u64,
    spans: VecDeque<Submitted>,
    presented: u64,
    started: bool,
    prefilled: bool,
}

impl Stream {
    fn open(device: &IMMDevice, mode: Mode, closing: &AtomicBool) -> Result<Self, Fault> {
        let (client, format) = match mode {
            Mode::Exclusive(source) => negotiate(device, source, closing)?,
            Mode::Shared => initialize_shared(device)?,
        };
        let capacity = unsafe { client.GetBufferSize() }.map_err(windows_error)?;
        let align = format
            .block_align()
            .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?;
        if capacity == 0 || capacity > 5 * format.rate {
            return Err(Fault::new(FaultKind::InvalidBuffer));
        }
        let bytes = (capacity as usize)
            .checked_mul(align)
            .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?;
        let signal_event = event()?;
        unsafe { client.SetEventHandle(handle(&signal_event)) }.map_err(windows_error)?;
        let render: IAudioRenderClient = unsafe { client.GetService() }.map_err(windows_error)?;
        let clock: IAudioClock = unsafe { client.GetService() }.map_err(windows_error)?;
        let frequency = unsafe { clock.GetFrequency() }.map_err(windows_error)?;
        if frequency == 0 {
            return Err(Fault::new(FaultKind::BackendUnavailable));
        }
        Ok(Self {
            render,
            clock,
            client,
            signal_event,
            format,
            mode,
            capacity,
            align,
            frequency,
            scratch: vec![0; bytes],
            device_frames: 0,
            spans: VecDeque::with_capacity(64),
            presented: 0,
            started: false,
            prefilled: false,
        })
    }

    fn start(&mut self) -> Result<(), Fault> {
        if self.started {
            return Ok(());
        }
        if !self.prefilled {
            write_buffer(&self.render, self.capacity, self.align, self.capacity, None)?;
            self.device_frames = u64::from(self.capacity);
            self.prefilled = true;
        }
        unsafe { self.client.Start() }.map_err(windows_error)?;
        self.started = true;
        Ok(())
    }

    fn pause(&mut self) -> Result<(), Fault> {
        if self.started {
            unsafe { self.client.Stop() }.map_err(windows_error)?;
            self.started = false;
        }
        Ok(())
    }

    fn present(&mut self, latest_possible: u64, signal: &QueueSignal) -> Result<(), Fault> {
        let mut position = 0;
        unsafe { self.clock.GetPosition(&mut position, None) }.map_err(windows_error)?;
        let clock_frames = ((u128::from(position) * u128::from(self.format.rate))
            / u128::from(self.frequency))
        .min(u128::from(latest_possible)) as u64;
        while let Some(span) = self.spans.front() {
            let visible = clock_frames
                .saturating_sub(span.device_start)
                .min(span.programme);
            self.presented = self.presented.max(span.taken_before + visible);
            if visible < span.programme {
                break;
            }
            self.spans.pop_front();
        }
        signal.record_presented(self.presented);
        Ok(())
    }

    fn render(&mut self, reader: &mut QueueReader, signal: &QueueSignal) -> Result<(), Fault> {
        let frames = match self.mode {
            Mode::Exclusive(_) => {
                self.present(self.device_frames, signal)?;
                self.capacity
            }
            Mode::Shared => {
                let padding = unsafe { self.client.GetCurrentPadding() }.map_err(windows_error)?;
                self.present(
                    self.device_frames.saturating_sub(u64::from(padding)),
                    signal,
                )?;
                self.capacity
                    .checked_sub(padding)
                    .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?
            }
        };
        if frames == 0 {
            return Ok(());
        }
        if self.spans.len() == self.spans.capacity() {
            return Err(Fault::new(FaultKind::StreamTimeout));
        }
        let before = reader.taken();
        let sample_bytes = usize::from(self.format.container_bits / 8);
        let len = (frames as usize)
            .checked_mul(self.align)
            .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?;
        let scratch = self
            .scratch
            .get_mut(..len)
            .ok_or_else(|| Fault::new(FaultKind::InvalidBuffer))?;
        scratch.fill(0);
        for dest in scratch.chunks_exact_mut(self.align) {
            let Some(frame) = reader.pop_frame() else {
                break;
            };
            let [left, right] = match frame {
                AudioFrame::Native([left, right]) => {
                    for (sample, target) in [left, right]
                        .into_iter()
                        .zip(dest.chunks_exact_mut(sample_bytes))
                    {
                        crate::native_pcm::encode(self.format, sample, target)
                            .map_err(|_| Fault::new(FaultKind::InvalidBuffer))?;
                    }
                    continue;
                }
                AudioFrame::Processed(frame) => frame,
            };
            if self.format.channels == 1 {
                encode_sample(self.format, (left + right) * 0.5, dest);
            } else {
                let (first, second) = dest.split_at_mut(sample_bytes);
                encode_sample(self.format, left, first);
                encode_sample(self.format, right, second);
            }
        }
        let programme = reader.taken() - before;
        reader.finish_batch(programme < u64::from(frames));
        write_buffer(
            &self.render,
            self.capacity,
            self.align,
            frames,
            (programme > 0).then_some(scratch),
        )?;
        if programme > 0 {
            self.spans.push_back(Submitted {
                device_start: self.device_frames,
                taken_before: before,
                programme,
            });
        }
        self.device_frames += u64::from(frames);
        signal.record_submitted(reader.taken());
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.pause();
    }
}

enum Control {
    Start(Sender<Result<(), Fault>>),
}

#[derive(Clone, Copy, Debug)]
pub struct Negotiated {
    pub format: OutputFormat,
    pub capacity: u32,
    pub format_fallback: bool,
}

#[derive(Clone, Copy)]
pub enum Mode {
    Exclusive(OutputFormat),
    Shared,
}

pub struct WasapiBackend {
    commands: Sender<Control>,
    command_event: Arc<OwnedHandle>,
    closing: Arc<AtomicBool>,
    closed: Receiver<()>,
    signal: Arc<QueueSignal>,
    pub negotiated: Negotiated,
    pub(crate) endpoint_id: String,
}

impl WasapiBackend {
    pub fn open(
        endpoint: Option<String>,
        mode: Mode,
        reader: QueueReader,
        signal: Arc<QueueSignal>,
    ) -> Result<Self, Fault> {
        let command_event = Arc::new(event()?);
        let thread_event = command_event.clone();
        let thread_signal = signal.clone();
        let closing = Arc::new(AtomicBool::new(false));
        let thread_closing = closing.clone();
        let (commands, receive) = bounded(4);
        let (ready, opening) = bounded(1);
        let (done, closed) = bounded(1);
        thread::Builder::new()
            .name("wasapi-output".into())
            .spawn(move || {
                let result = run(
                    endpoint.as_deref(),
                    mode,
                    reader,
                    &receive,
                    &thread_event,
                    &thread_signal,
                    &ready,
                    &thread_closing,
                );
                if let Err(fault) = result {
                    let _ = ready.try_send(Err(fault));
                    thread_signal.record_fault(fault.hresult.unwrap_or(match fault.kind {
                        FaultKind::StreamTimeout => STREAM_TIMEOUT,
                        FaultKind::InvalidBuffer => INVALID_BUFFER,
                        _ => BACKEND_FAILED,
                    }));
                }
                let _ = done.send(());
            })
            .map_err(|_| Fault::new(FaultKind::BackendUnavailable))?;
        let (negotiated, endpoint_id) = match opening.recv_timeout(CONTROL_TIMEOUT) {
            Ok(result) => result?,
            Err(_) => {
                closing.store(true, Ordering::Release);
                let _ = unsafe { SetEvent(handle(&command_event)) };
                return Err(Fault::new(FaultKind::StreamTimeout));
            }
        };
        Ok(Self {
            commands,
            command_event,
            closing,
            closed,
            signal,
            negotiated,
            endpoint_id,
        })
    }

    fn control(
        &self,
        make_command: impl FnOnce(Sender<Result<(), Fault>>) -> Control,
    ) -> Result<(), Fault> {
        let (respond, wait) = bounded(1);
        self.commands
            .try_send(make_command(respond))
            .map_err(|_| Fault::new(FaultKind::BackendUnavailable))?;
        unsafe { SetEvent(handle(&self.command_event)) }.map_err(windows_error)?;
        match wait.recv_timeout(CONTROL_TIMEOUT) {
            Ok(result) => result,
            Err(_) => {
                self.request_close();
                Err(Fault::new(FaultKind::StreamTimeout))
            }
        }
    }

    fn request_close(&self) {
        self.closing.store(true, Ordering::Release);
        let _ = unsafe { SetEvent(handle(&self.command_event)) };
    }

}

const STREAM_TIMEOUT: i32 = 1;
const INVALID_BUFFER: i32 = 2;
const BACKEND_FAILED: i32 = 3;

impl OutputBackend for WasapiBackend {
    fn format(&self) -> OutputFormat {
        self.negotiated.format
    }
    fn progress(&self) -> Progress {
        self.signal.progress()
    }
    fn last_fault(&self) -> Option<Fault> {
        self.signal.fault().map(|code| match code {
            STREAM_TIMEOUT => Fault::new(FaultKind::StreamTimeout),
            INVALID_BUFFER => Fault::new(FaultKind::InvalidBuffer),
            BACKEND_FAILED => Fault::new(FaultKind::BackendUnavailable),
            _ => classify(code),
        })
    }
    fn start(&mut self) -> Result<(), Fault> {
        self.control(Control::Start)
    }
    fn pause(&mut self) -> Result<(), Fault> {
        self.close()
    }
    fn stop(&mut self) -> Result<(), Fault> {
        self.close()
    }
    fn close(&mut self) -> Result<(), Fault> {
        self.request_close();
        match self.closed.recv_timeout(CONTROL_TIMEOUT) {
            Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => Ok(()),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                Err(Fault::new(FaultKind::StreamTimeout))
            }
        }
    }
}

impl Drop for WasapiBackend {
    fn drop(&mut self) {
        self.request_close();
    }
}

fn run(
    endpoint: Option<&str>,
    mode: Mode,
    mut reader: QueueReader,
    controls: &Receiver<Control>,
    command_event: &OwnedHandle,
    signal: &QueueSignal,
    ready: &Sender<Result<(Negotiated, String), Fault>>,
    closing: &AtomicBool,
) -> Result<(), Fault> {
    let _apartment = Apartment::enter()?;
    let device = open_device(endpoint)?;
    let id = device_id(&device)?;
    let mut stream = Stream::open(&device, mode, closing)?;
    if closing.load(Ordering::Acquire) {
        return Ok(());
    }
    if ready
        .send(Ok((Negotiated {
            format: stream.format,
            capacity: stream.capacity,
            format_fallback: match mode {
                Mode::Exclusive(source) => stream.format.requires_conversion_from(source),
                Mode::Shared => false,
            },
        }, id)))
        .is_err()
    {
        return Ok(());
    }
    let events = [handle(command_event), handle(&stream.signal_event)];
    let mut last_render = Instant::now();
    loop {
        if closing.load(Ordering::Acquire) {
            return Ok(());
        }
        let waiting = if stream.started {
            &events[..]
        } else {
            &events[..1]
        };
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(Some(waiting), 250, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if result == WAIT_OBJECT_0 {
            loop {
                if closing.load(Ordering::Acquire) {
                    return Ok(());
                }
                match controls.try_recv() {
                    Ok(Control::Start(reply)) => {
                        let outcome = stream.start();
                        if reply.send(outcome).is_err() {
                            return Ok(());
                        }
                        outcome?;
                        last_render = Instant::now();
                    }
                    Err(crossbeam_channel::TryRecvError::Disconnected) => return Ok(()),
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                }
            }
        } else if result.0 == WAIT_OBJECT_0.0 + waiting.len() as u32 {
            let mut message = MSG::default();
            // 每輪限定訊息數，持續有訊息時仍可先處理關流或緩衝事件。
            for _ in 0..32 {
                if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    break;
                }
                if message.message == WM_QUIT {
                    return Ok(());
                }
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        } else if result.0 == WAIT_OBJECT_0.0 + 1 && stream.started {
            stream.render(&mut reader, signal)?;
            last_render = Instant::now();
        } else if result == WAIT_TIMEOUT {
            if stream.started && last_render.elapsed() >= CONTROL_TIMEOUT {
                return Err(Fault::new(FaultKind::StreamTimeout));
            }
        } else {
            return Err(windows_error(Error::from_thread()));
        }
    }
}
