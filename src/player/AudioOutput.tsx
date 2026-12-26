import { useCallback, useEffect, useRef, useState } from 'react';
import { playerConfigureOutput, playerOutputOptions } from '../lib/api';
import type { EngineSnapshot, OutputMode, OutputOptions, OutputStatus } from '../types';
import { formatDetails, initialOutput, latestOutput, modeLabel, summarizeOutput } from './outputStatus.mjs';

export function useAudioOutput() {
  const [status, setStatus] = useState(initialOutput);
  const [playbackState, setPlaybackState] = useState('');
  const [options, setOptions] = useState<OutputOptions | null>(null);
  const [pending, setPending] = useState(false);
  const [issue, setIssue] = useState('');
  const inFlight = useRef(false);
  const request = useRef(0);
  const accept = useCallback((next: OutputStatus) => setStatus(current => latestOutput(current, next)), []);
  const acceptSnapshot = useCallback((snapshot: EngineSnapshot) => {
    accept(snapshot.output);
    setPlaybackState(snapshot.playbackState);
  }, [accept]);
  const refresh = useCallback(async (probe = false) => {
    const version = ++request.current;
    try {
      const next = await playerOutputOptions(probe);
      if (version === request.current) { setOptions(next); setIssue(''); }
    } catch (error) {
      if (version === request.current) setIssue(outputMessage(error, '無法重整輸出裝置'));
    }
  }, []);
  useEffect(() => { void refresh(false); }, [refresh]);
  const deferred = options?.asioProbeState === 'deferred';
  useEffect(() => { if (deferred) void refresh(false); }, [deferred, refresh, status.revision]);

  const configure = async (mode: OutputMode, deviceId: string | null) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setPending(true);
    setIssue('');
    try { accept((await playerConfigureOutput(mode, deviceId)).output); }
    catch (error) { setIssue(outputMessage(error, '音訊輸出切換失敗')); }
    finally { inFlight.current = false; setPending(false); }
  };
  const mode = options?.options.find(option => option.mode === status.requestedMode);
  const busy = pending || status.state === 'switching';
  const requested = mode?.devices.find(device => device.deviceId === status.requestedDeviceId);
  const missing = !requested && (status.requestedDeviceId !== null || !mode?.allowsDefault ||
    (status.activeMode !== status.requestedMode && status.issue?.code === 'device_lost'));
  return { status, options, busy, issue, mode, requested, missing, playbackState, acceptSnapshot, refresh, configure };
}

export type AudioOutputState = ReturnType<typeof useAudioOutput>;

function outputMessage(value: unknown, fallback: string) {
  return value && typeof value === 'object' && 'message' in value && typeof value.message === 'string'
    ? value.message : fallback;
}

export function OutputDeviceSelect({ audio, compact = false }: { audio: AudioOutputState; compact?: boolean }) {
  if (!audio.mode?.devices.length) return null;
  const label = audio.requested?.label ?? (audio.missing ? '裝置無法使用' : '系統預設');
  return (
    <span className={compact ? 'relative group min-w-0 w-[168px] shrink' : 'relative group min-w-0'}>
      <select aria-label="輸出裝置" className={`field w-full truncate ${compact ? 'text-[11px]' : 'text-sm'}`}
        value={audio.missing ? '!' : audio.status.requestedDeviceId ?? ''} disabled={audio.busy}
        onChange={event => void audio.configure(audio.status.requestedMode, event.target.value || null)}>
        {audio.missing && <option value="!" disabled>裝置無法使用</option>}
        {audio.mode.allowsDefault && <option value="">系統預設</option>}
        {audio.mode.devices.map(device => <option key={device.deviceId} value={device.deviceId}>{device.label}</option>)}
      </select>
      {compact && <span aria-hidden className="output-tooltip right-0 max-w-[320px] break-words">{label}</span>}
    </span>
  );
}

export function OutputDetails({ status, playbackState }: { status: OutputStatus; playbackState: string }) {
  const standbyPlayback = playbackState === 'Paused' ? '暫停' : playbackState === 'WaitingForNext' ? '等待下一首' : '';
  return (
    <dl className="space-y-1 text-xs leading-relaxed [overflow-wrap:anywhere]">
      <div><dt className="inline text-[var(--ink-2)]">選用模式　</dt><dd className="inline">{modeLabel[status.requestedMode]}</dd></div>
      <div><dt className="inline text-[var(--ink-2)]">實際模式　</dt><dd className="inline">{status.activeMode ? modeLabel[status.activeMode] : '—'}</dd></div>
      <div><dt className="inline text-[var(--ink-2)]">實際裝置　</dt><dd className="inline">{status.activeDeviceLabel ?? '—'}</dd></div>
      {status.state === 'standby' && <div><dt className="inline text-[var(--ink-2)]">待播　</dt><dd className="inline">已選用，播放時占用裝置{standbyPlayback && `（${standbyPlayback}）`}</dd></div>}
      <div><dt className="inline text-[var(--ink-2)]">來源格式　</dt><dd className="inline">{formatDetails(status.sourceFormat)}</dd></div>
      <div><dt className="inline text-[var(--ink-2)]">輸出格式　</dt><dd className="inline">{formatDetails(status.activeFormat)}</dd></div>
      {status.issue && <div className="text-[var(--accent-soft)]"><dt className="inline">狀態　</dt><dd className="inline">{status.issue.message}</dd></div>}
      <div><dt className="inline text-[var(--ink-2)]">位元完美　</dt><dd className="inline">{status.bitPerfect ? '已啟用' : status.bitPerfectReason?.message ?? '—'}</dd></div>
    </dl>
  );
}

export function OutputBadge({ audio }: { audio: AudioOutputState }) {
  const info = summarizeOutput(audio.status, audio.busy);
  return (
    <div className="relative group shrink-0" tabIndex={0} aria-label="音訊輸出詳情" aria-describedby="footer-output-detail">
      <div className="flex items-center gap-1.5 whitespace-nowrap text-[11px]">
        <span className="text-[var(--ink)]">{info.mode}</span>
        {info.shortFormat && <span className="num text-[var(--ink-2)]">{info.shortFormat}</span>}
        {info.bitPerfect && <span className="rounded border border-[var(--ok)] px-1 text-[var(--ok)]">位元完美</span>}
        {info.issue && <span className="text-[var(--accent-soft)]">{info.issue}</span>}
      </div>
      <div id="footer-output-detail" className="output-tooltip right-0 w-[300px]"><OutputDetails status={audio.status} playbackState={audio.playbackState} /></div>
    </div>
  );
}
