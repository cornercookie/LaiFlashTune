import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  EQ_AXIS_MAX_HZ, EQ_HZ, EQ_LABELS, EQ_LIMIT, EQ_USABLE_RATIO, clampDb, effectiveEqRate, formatKhz, usableMask,
  type EqPreset, type PresetBind,
} from './eq.ts';
import { FX_DEFAULT, SCENES, fxActive, sceneFx, suggestForGenre, type AutoEq, type Fx, type Scene } from './fx.ts';
import type { RecordOptions, RecordStatus, Song, TagEdit } from '../types';
import {
  addMusicFolder, browseFolder, convertAudio, ffmpegAvailable, listMusicFolders, readTags,
  removeMusicFolder, scanFolders, writeTags, playerPlayUrl, playerSetCrossfade,
  setCover, removeCover, exportCover, pickImage, midiInfo, midiSetSoundfont, pickSoundfont, pickSaveImage, detectBpm, radioResolve, radioRecordStart, radioRecordStop, radioRecordStatus,
  eqResponse,
  listRadio, saveRadio, renameRadio, deleteRadio,
} from '../lib/api';
import type { RadioStation } from '../types';

import type { ReplayGainMode, VolumeNormalization, VolumeCurve } from '../types';
import type { OutputMode } from '../types';
import { OutputDetails, OutputDeviceSelect, type AudioOutputState } from './AudioOutput';
import { modeLabel } from './outputStatus.mjs';

type PanelTab = 'eq' | 'fx' | 'suggest' | 'replaygain';

function FxSlider({ label, value, min, max, step, fmt, onChange, disabled, title }: {
  label: string; value: number; min: number; max: number; step: number;
  fmt: (v: number) => string; onChange: (v: number) => void; disabled?: boolean; title?: string;
}) {
  const pct = ((value - min) / (max - min)) * 100;
  return (
    <label className={`flex items-center gap-2 text-[12px] ${disabled ? 'opacity-40' : ''}`} title={title}>
      <span className="w-14 shrink-0 text-[var(--muted)]">{label}</span>
      <input
        type="range" min={min} max={max} step={step} value={value} disabled={disabled}
        onChange={(e) => onChange(Number(e.target.value))}
        className="line min-w-0 w-0 flex-1" style={{ ['--pct' as string]: `${pct}%` }}
      />
      <span className="num w-14 shrink-0 text-right">{fmt(value)}</span>
    </label>
  );
}

function FxCard({ title, on, onToggle, note, children }: {
  title: string; on?: boolean; onToggle?: (v: boolean) => void; note?: string; children?: React.ReactNode;
}) {
  return (
    <div className={`border rounded-sm px-3 py-2 ${on ? 'border-[var(--accent)]/60' : 'border-[var(--line)]'}`}>
      <div className="flex items-center gap-2 mb-1">
        {onToggle && <input type="checkbox" checked={!!on} onChange={(e) => onToggle(e.target.checked)} className="accent-[var(--accent)]" aria-label={title} />}
        <span className={`text-[13px] font-bold ${on ? 'text-[var(--ink)]' : 'text-[var(--ink-2)]'}`}>{title}</span>
        {note && <span className="ml-auto text-[10px] text-[var(--muted)] text-right">{note}</span>}
      </div>
      <div className="space-y-1">{children}</div>
    </div>
  );
}

const pctFmt = (v: number) => `${Math.round(v * 100)}%`;
const xFmt = (v: number) => `${v.toFixed(2)}×`;

export function EqPanel({
  bands, preamp, enabled, normalize, crossfade, gain, eqSampleRateHz, fx, isRadio,
  presets, selectedPreset, presetDraft, song, auto, autoNote,
  onBands, onPreamp, onEnabled, onNormalize, onCrossfade, onFx, onScene, onAuto,
  onApplyPreset, onSavePreset, onDeletePreset, onPresetNameChange, onClose,
  rgMode, onRgModeChange,
  volumeNormMode, onVolumeNormModeChange,
  rgPreampHas, onRgPreampHasChange,
  rgPreampNone, onRgPreampNoneChange,
  isAlbumContext, onAlbumContextChange,
  appliedRgDb, appliedPreampDb, hasRg, rgSource,
  volumeCurve, onVolumeCurveChange,
  loudnessCompensation, onLoudnessCompensationChange,
  fadePlayMs, onFadePlayMsChange,
  fadePauseMs, onFadePauseMsChange,
  fadeResumeMs, onFadeResumeMsChange,
  fadeStopMs, onFadeStopMsChange,
  fadeSeekMs, onFadeSeekMsChange,
  fadeSwitchMs, onFadeSwitchMsChange,
  gapMs, onGapMsChange,
  silenceRemoval, onSilenceRemovalChange,
}: {
  bands: number[];
  preamp: number;
  enabled: boolean;
  normalize: boolean;
  crossfade: number;
  gain: number;
  /** 後端快照的實際 EQ 取樣率；null 表示尚無播放路徑。 */
  eqSampleRateHz: number | null;
  fx: Fx;
  isRadio: boolean;
  presets: EqPreset[];
  selectedPreset: string | null;
  presetDraft: string;
  song: { path?: string | null; album?: string | null; genre?: string | null } | null;
  auto: AutoEq;
  autoNote: string;
  onBands: (b: number[]) => void;
  onPreamp: (v: number) => void;
  onEnabled: (v: boolean) => void;
  onNormalize: (v: boolean) => void;
  onCrossfade: (ms: number) => void;
  onFx: (fx: Fx) => void;
  onScene: (scene: Scene) => void;
  onAuto: (auto: AutoEq) => void;
  onApplyPreset: (name: string) => void;
  onSavePreset: (bind?: PresetBind) => void;
  onDeletePreset: (name: string) => void;
  onPresetNameChange: (v: string) => void;
  onClose: () => void;
  rgMode: ReplayGainMode;
  onRgModeChange: (v: ReplayGainMode) => void;
  volumeNormMode: VolumeNormalization;
  onVolumeNormModeChange: (v: VolumeNormalization) => void;
  rgPreampHas: number;
  onRgPreampHasChange: (v: number) => void;
  rgPreampNone: number;
  onRgPreampNoneChange: (v: number) => void;
  isAlbumContext: boolean;
  onAlbumContextChange: (v: boolean) => void;
  appliedRgDb: number | null;
  appliedPreampDb: number;
  hasRg: boolean;
  rgSource: string;
  volumeCurve: VolumeCurve;
  onVolumeCurveChange: (v: VolumeCurve) => void;
  loudnessCompensation: boolean;
  onLoudnessCompensationChange: (v: boolean) => void;
  fadePlayMs: number;
  onFadePlayMsChange: (v: number) => void;
  fadePauseMs: number;
  onFadePauseMsChange: (v: number) => void;
  fadeResumeMs: number;
  onFadeResumeMsChange: (v: number) => void;
  fadeStopMs: number;
  onFadeStopMsChange: (v: number) => void;
  fadeSeekMs: number;
  onFadeSeekMsChange: (v: number) => void;
  fadeSwitchMs: number;
  onFadeSwitchMsChange: (v: number) => void;
  gapMs: number;
  onGapMsChange: (v: number) => void;
  silenceRemoval: boolean;
  onSilenceRemovalChange: (v: boolean) => void;
}) {
  const [tab, setTab] = useState<PanelTab>('eq');
  // 曲線點連同請求時的 EQ 取樣率一起存；只在與目前有效率相符時才畫，避免換率後短暫畫出舊率曲線。
  const [curveData, setCurveData] = useState<{ rate: number; pts: Array<[number, number]> } | null>(null);
  const [pos, setPos] = useState<{ x: number; y: number } | null>(null);
  const [bindKind, setBindKind] = useState<'' | PresetBind['kind']>('');
  const drag = useRef<{ dx: number; dy: number } | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);

  // 停用段判定與預覽共用同一個取樣率：後端快照的實際 EQ 取樣率；尚未播放時只為顯示以 48 kHz 代入。
  const effectiveRate = effectiveEqRate(eqSampleRateHz);
  const rateKnown = eqSampleRateHz !== null && effectiveRate === eqSampleRateHz;
  const usable = useMemo(() => usableMask(effectiveRate), [effectiveRate]);
  const usableTopHz = effectiveRate * EQ_USABLE_RATIO;

  // 曲線由後端用音訊執行緒同一套濾波器設計與同一個取樣率算出，畫的就是聽到的。
  useEffect(() => {
    if (tab !== 'eq') return;
    let alive = true;
    const rate = effectiveRate;
    const id = window.requestAnimationFrame(() => {
      eqResponse(bands, preamp, enabled, rate)
        .then((pts) => { if (alive) setCurveData({ rate, pts }); })
        .catch(() => { if (alive) setCurveData({ rate, pts: [] }); });
    });
    return () => { alive = false; window.cancelAnimationFrame(id); };
  }, [bands, preamp, enabled, tab, effectiveRate]);
  // 率不相符（換率後新曲線尚未回來）時視同無曲線：path 與峰值都不使用舊率的點。
  const curve = curveData && curveData.rate === effectiveRate ? curveData.pts : [];

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') onClose(); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const set = (i: number, v: number) => {
    // 停用段不接受單段調整（縱深防禦；推桿本身已 disabled）。整條套用與歸零不經過這裡。
    if (!usable[i]) return;
    const next = bands.slice();
    next[i] = clampDb(v);
    onBands(next);
  };
  const upd = (patch: Partial<Fx>) => onFx({ ...fx, ...patch });
  const fmt = (v: number) => `${v > 0 ? '+' : ''}${Number.isInteger(v) ? v.toFixed(0) : v.toFixed(1)}`;

  const W = 1000;
  const H = 120;
  const RANGE = 20;
  const xOf = (f: number) => (Math.log(f / 20) / Math.log(EQ_AXIS_MAX_HZ / 20)) * W;
  const yOf = (db: number) => H / 2 - (Math.max(-RANGE, Math.min(RANGE, db)) / RANGE) * (H / 2 - 4);
  const path = curve.map(([f, db], i) => `${i ? 'L' : 'M'}${xOf(f).toFixed(1)},${yOf(db).toFixed(1)}`).join(' ');
  const peak = curve.reduce((m, [, db]) => Math.max(m, db), -Infinity);

  const suggestion = suggestForGenre(song?.genre);
  const suggestionExists = !!suggestion && presets.some((p) => p.name === suggestion);
  const activeFx = fxActive(fx);
  const bindValue = bindKind === 'file' ? song?.path : bindKind === 'album' ? song?.album : bindKind === 'genre' ? song?.genre : '';
  const bindLabel = (b?: PresetBind) => !b ? '' : b.kind === 'file' ? '・綁檔案' : b.kind === 'album' ? `・綁專輯 ${b.value}` : `・綁曲風 ${b.value}`;

  const vslider = 'eq-v accent-[var(--accent)]';
  const style = pos
    ? { left: pos.x, top: pos.y }
    : { left: '50%', top: 48, transform: 'translateX(-50%)' };
  const tabBtn = (id: PanelTab, label: string, badge?: string) => (
    <button
      type="button" role="tab" aria-selected={tab === id}
      className={`h-10 px-3 text-[13px] border-b-2 ${tab === id ? 'border-[var(--accent)] text-[var(--ink)] font-bold' : 'border-transparent text-[var(--muted)]'}`}
      onClick={() => setTab(id)}
    >{label}{badge ? <span className="ml-1 text-[10px] text-[var(--accent)]">{badge}</span> : null}</button>
  );

  return (
    <div
      ref={boxRef}
      role="dialog"
      aria-label="音效與等化器"
      className="fixed z-50 bg-[var(--ground)] border border-[var(--line)] shadow-[0_12px_40px_rgba(0,0,0,0.6)] rounded-sm select-none"
      style={{ ...style, width: 'min(860px, calc(100vw - 24px))', maxHeight: 'calc(100vh - 64px)', overflowY: 'auto' }}
    >
      <div
        className="flex items-center gap-1 px-2 border-b border-[var(--line)] cursor-move sticky top-0 bg-[var(--ground)] z-10"
        onPointerDown={(e) => {
          if ((e.target as HTMLElement).closest('button,input,select,label')) return;
          const r = boxRef.current?.getBoundingClientRect();
          if (!r) return;
          drag.current = { dx: e.clientX - r.left, dy: e.clientY - r.top };
          (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        }}
        onPointerMove={(e) => {
          if (!drag.current) return;
          const x = Math.max(0, Math.min(window.innerWidth - 120, e.clientX - drag.current.dx));
          const y = Math.max(0, Math.min(window.innerHeight - 40, e.clientY - drag.current.dy));
          setPos({ x, y });
        }}
        onPointerUp={() => { drag.current = null; }}
      >
        <div role="tablist" className="flex">
                {tabBtn('eq', '等化器', enabled ? '' : '關')}
                {tabBtn('fx', '音效', activeFx.length ? String(activeFx.length) : '')}
                {tabBtn('suggest', '建議')}
                {tabBtn('replaygain', 'ReplayGain', hasRg ? '有' : '無')}
              </div>
        <span className="ml-2 text-[11px] text-[var(--muted)] truncate min-w-0">
          {activeFx.length ? `作用中：${activeFx.join('、')}` : '音效全關'}
        </span>
        <button type="button" className="round ml-auto shrink-0" aria-label="關閉音效面板" title="關閉（Esc）" onClick={onClose}>✕</button>
      </div>

      {tab === 'eq' && (
        <>
          <div className="flex flex-wrap items-center gap-3 px-4 pt-3 text-[12px]">
            <label className="flex items-center gap-2 cursor-pointer">
              <input type="checkbox" checked={enabled} onChange={(e) => onEnabled(e.target.checked)} className="accent-[var(--accent)]" />
              等化器{enabled ? '已啟用' : '已關閉'}
            </label>
            <span className="text-[11px] text-[var(--muted)]">20 段 · ±15 dB · 本地檔與電台皆套用 · 雙擊推桿歸零</span>
            <span className="text-[11px] text-[var(--muted)]" title="停用段判定與曲線所用的等化器實際取樣率">
              {rateKnown ? `等化器取樣率 ${formatKhz(effectiveRate)}` : `尚未播放，以 ${formatKhz(effectiveRate)} 顯示`}
            </span>
            <button type="button" className="round w-auto px-3 text-xs ml-auto" onClick={() => { onBands(Array(bands.length).fill(0)); onPreamp(0); }}>歸零</button>
          </div>
          <div className={`px-4 pt-2 ${enabled ? '' : 'opacity-50'}`}>
            <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" className="w-full h-[88px] block bg-[var(--well)] border border-[var(--line)]" aria-label="頻率響應曲線">
              {[-15, 0, 15].map((db) => (
                <line key={db} x1={0} x2={W} y1={yOf(db)} y2={yOf(db)} stroke={db === 0 ? 'var(--line-strong)' : 'var(--line-soft)'} strokeWidth={1} vectorEffect="non-scaling-stroke" />
              ))}
              {EQ_HZ.map((f, i) => (
                <line
                  key={f} x1={xOf(f)} x2={xOf(f)} y1={0} y2={H}
                  stroke={usable[i] ? 'var(--line-soft)' : 'var(--line-strong)'} strokeWidth={1}
                  strokeDasharray={usable[i] ? undefined : '3 3'} vectorEffect="non-scaling-stroke"
                />
              ))}
              {path && <path d={path} fill="none" stroke="var(--accent)" strokeWidth={2} vectorEffect="non-scaling-stroke" />}
            </svg>
            <div className="flex justify-between text-[10px] text-[var(--muted)] mt-1">
              <span>20 Hz</span>
              <span>{curve.length ? `最高 ${fmt(Math.round(peak * 10) / 10)} dB${peak > 0.5 ? '，過高會削波，可降前級' : ''}` : '曲線不可用'}</span>
              <span>24 kHz</span>
            </div>
          </div>

          <div className={`px-4 pt-2 pb-3 flex gap-2 ${enabled ? '' : 'opacity-50'}`}>
            <div className="flex flex-col items-center gap-1 w-12 shrink-0 border-r border-[var(--line)] pr-2">
              <span className="num text-[10px] text-[var(--accent)] h-4">{fmt(preamp)}</span>
              <input
                aria-label="前級增益" title="前級增益（雙擊歸零）"
                type="range" min={-EQ_LIMIT} max={EQ_LIMIT} step={0.5} value={preamp}
                onChange={(e) => onPreamp(clampDb(e.target.value))}
                onDoubleClick={() => onPreamp(0)}
                className={vslider}
              />
              <span className="text-[10px] text-[var(--muted)]">前級</span>
            </div>
            <div className="flex flex-col justify-between text-[9px] text-[var(--faint)] h-[150px] mt-5 shrink-0 text-right">
              <span>+15</span><span>0</span><span>−15</span>
            </div>
            <div className="grid flex-1 min-w-0" style={{ gridTemplateColumns: `repeat(${EQ_LABELS.length}, minmax(0, 1fr))` }}>
              {EQ_LABELS.map((label, i) => {
                // 停用段：保留已存值（dimmed 顯示，不顯示成 0），推桿 disabled 不接受拖曳、鍵盤、雙擊。
                const off = !usable[i];
                const offTitle = `${formatKhz(EQ_HZ[i])}：此取樣率不適用（目前 ${formatKhz(effectiveRate)}，上限 ${formatKhz(usableTopHz)}）`;
                return (
                  <div key={label} className="flex flex-col items-center gap-1 min-w-0" title={off ? offTitle : undefined}>
                    <span className={`num text-[10px] h-4 ${off ? 'text-[var(--faint)]' : 'text-[var(--accent)]'}`}>{fmt(bands[i] ?? 0)}</span>
                    <input
                      aria-label={`${label} Hz`} title={off ? offTitle : `${label} Hz（雙擊歸零）`}
                      type="range" min={-EQ_LIMIT} max={EQ_LIMIT} step={0.5}
                      value={bands[i] ?? 0}
                      disabled={off} aria-disabled={off}
                      onChange={(e) => set(i, Number(e.target.value))}
                      onDoubleClick={() => set(i, 0)}
                      className={`${vslider} ${off ? 'opacity-30 cursor-not-allowed' : ''}`}
                    />
                    <span className={`text-[10px] whitespace-nowrap ${off ? 'text-[var(--faint)]' : 'text-[var(--muted)]'}`}>{label}</span>
                    {off && <span className="text-[8px] leading-tight text-[var(--muted)] text-center break-all">此取樣率不適用</span>}
                  </div>
                );
              })}
            </div>
          </div>

          <div className="px-4 py-2 border-t border-[var(--line)] flex flex-wrap items-center gap-2 text-[12px]">
            <span className="text-[11px] tracking-widest text-[var(--muted)]">這首建議</span>
            {song?.genre
              ? suggestion
                ? <>
                    <span>曲風「{song.genre}」→ <b className="text-[var(--ink)]">{suggestion}</b></span>
                    <button type="button" className="round w-auto px-3 text-xs" disabled={!suggestionExists || selectedPreset === suggestion} onClick={() => onApplyPreset(suggestion)}>
                      {selectedPreset === suggestion ? '已套用' : suggestionExists ? '套用' : '這個預設已刪除'}
                    </button>
                  </>
                : <span className="text-[var(--muted)]">曲風「{song.genre}」沒有對應的建議，可存一個預設並綁定這個曲風。</span>
              : <span className="text-[var(--muted)]">{song ? '這首沒有曲風標籤，可在「標籤」補上，或綁定檔案／專輯。' : '尚未播放。'}</span>}
          </div>
          <div className="px-4 py-2 border-t border-[var(--line)] flex flex-wrap items-center gap-2 text-[12px]">
            <label className="flex items-center gap-2 cursor-pointer" title="與 參考播放器「依曲目自動調整等化器預設」相同：檔案 → 專輯 → 曲風綁定 → 依曲風建議 → 回退">
              <input type="checkbox" checked={auto.enabled} onChange={(e) => onAuto({ ...auto, enabled: e.target.checked })} className="accent-[var(--accent)]" />
              換歌時自動套用
            </label>
            <span className="text-[var(--muted)]">沒有符合時</span>
            <select className="field min-w-[120px]" style={{ flex: '0 1 160px' }} value={auto.fallback} disabled={!auto.enabled} onChange={(e) => onAuto({ ...auto, fallback: e.target.value })}>
              <option value="">維持目前曲線</option>
              {presets.map((p) => (<option key={p.name} value={p.name}>{p.name}</option>))}
            </select>
            {auto.enabled && autoNote && <span className="text-[11px] text-[var(--accent)] truncate min-w-0">{autoNote}</span>}
          </div>

          <div className="px-4 py-3 border-t border-[var(--line)] flex flex-wrap items-center gap-2">
            <span className="text-[11px] tracking-widest text-[var(--muted)]">預設</span>
            <select
              className="field min-w-[140px]" style={{ flex: '0 1 220px' }}
              value={selectedPreset ?? ''}
              onChange={(e) => { if (e.target.value) onApplyPreset(e.target.value); }}
            >
              <option value="">{selectedPreset ? '' : '-- 自訂 --'}</option>
              {presets.map((p) => (<option key={p.name} value={p.name}>{p.name}{bindLabel(p.bind)}</option>))}
            </select>
            <button type="button" className="round w-auto px-3 text-xs text-[var(--accent)]" onClick={() => { if (selectedPreset && window.confirm(`刪除預設「${selectedPreset}」？`)) onDeletePreset(selectedPreset); }} disabled={!selectedPreset}>刪除</button>
            <input className="field min-w-[120px]" style={{ flex: '1 1 140px' }} placeholder="預設名稱（同名覆寫）" value={presetDraft} onChange={(e) => onPresetNameChange(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && presetDraft.trim()) onSavePreset(bindKind && bindValue ? { kind: bindKind, value: bindValue } : undefined); }} />
            <select className="field" style={{ flex: '0 1 150px' }} value={bindKind} onChange={(e) => setBindKind(e.target.value as '' | PresetBind['kind'])} aria-label="自動套用綁定">
              <option value="">不綁定</option>
              <option value="file" disabled={!song?.path}>綁定這首檔案</option>
              <option value="album" disabled={!song?.album}>綁定這張專輯{song?.album ? `（${song.album}）` : ''}</option>
              <option value="genre" disabled={!song?.genre}>綁定這個曲風{song?.genre ? `（${song.genre}）` : ''}</option>
            </select>
            <button type="button" className="round w-auto px-3 text-xs" onClick={() => onSavePreset(bindKind && bindValue ? { kind: bindKind, value: bindValue } : undefined)} disabled={!presetDraft.trim()}>儲存（含前級）</button>
          </div>
          <p className="px-4 pb-3 text-xs text-[var(--muted)]">內建預設與建議是本播放器自調的曲線，不是 參考播放器 內建預設。</p>
        </>
      )}

      {tab === 'fx' && (
        <div className="px-4 py-3">
          <div className="flex items-center gap-2 mb-3 text-[12px]">
            <span className="text-[var(--muted)]">每種效果都即時作用；設定跟著工作階段保存。</span>
            <button type="button" className="round w-auto px-3 text-xs ml-auto" onClick={() => onFx({ ...FX_DEFAULT })}>全部關閉並還原</button>
          </div>
          <div className="grid gap-2" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(250px, 1fr))' }}>
            <FxCard title="速度" on={fx.speed !== 1} note={isRadio ? '電台不適用' : '音高跟著變'}>
              <FxSlider label="倍率" value={fx.speed} min={0.5} max={2} step={0.01} fmt={xFmt} onChange={(v) => upd({ speed: v })} disabled={isRadio} />
              <button type="button" className="round w-auto px-2 text-[11px]" disabled={fx.speed === 1} onClick={() => upd({ speed: 1 })}>原速</button>
            </FxCard>
            <FxCard title="節奏" on={fx.tempo !== 1} note={isRadio ? '電台不適用' : '音高不變'}>
              <FxSlider label="倍率" value={fx.tempo} min={0.5} max={2} step={0.01} fmt={xFmt} onChange={(v) => upd({ tempo: v })} disabled={isRadio} />
              <button type="button" className="round w-auto px-2 text-[11px]" disabled={fx.tempo === 1} onClick={() => upd({ tempo: 1 })}>原節奏</button>
            </FxCard>
            <FxCard title="音高" on={fx.pitch !== 0} note={isRadio ? '電台不適用' : '節奏不變'}>
              <FxSlider label="半音" value={fx.pitch} min={-12} max={12} step={0.5} fmt={(v) => `${v > 0 ? '+' : ''}${v}`} onChange={(v) => upd({ pitch: v })} disabled={isRadio} />
              <button type="button" className="round w-auto px-2 text-[11px]" disabled={fx.pitch === 0} onClick={() => upd({ pitch: 0 })}>原調</button>
            </FxCard>
            <FxCard title="低音" on={fx.bassOn} onToggle={(v) => upd({ bassOn: v })} note="低頻擱架">
              <FxSlider label="增益" value={fx.bassDb} min={0} max={15} step={0.5} fmt={(v) => `+${v} dB`} onChange={(v) => upd({ bassDb: v })} disabled={!fx.bassOn} />
              <FxSlider label="頻率" value={fx.bassHz} min={40} max={250} step={5} fmt={(v) => `${v} Hz`} onChange={(v) => upd({ bassHz: v })} disabled={!fx.bassOn} />
            </FxCard>
            <FxCard title="高音增強" on={fx.enhancerOn} onToggle={(v) => upd({ enhancerOn: v })} note="2.5kHz 以上諧波">
              <FxSlider label="強度" value={fx.enhancer} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ enhancer: v })} disabled={!fx.enhancerOn} />
            </FxCard>
            <FxCard title="合唱" on={fx.chorusOn} onToggle={(v) => upd({ chorusOn: v })}>
              <FxSlider label="深度" value={fx.chorusDepth} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ chorusDepth: v })} disabled={!fx.chorusOn} />
              <FxSlider label="速率" value={fx.chorusRate} min={0.1} max={5} step={0.1} fmt={(v) => `${v.toFixed(1)} Hz`} onChange={(v) => upd({ chorusRate: v })} disabled={!fx.chorusOn} />
              <FxSlider label="混合" value={fx.chorusMix} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ chorusMix: v })} disabled={!fx.chorusOn} />
            </FxCard>
            <FxCard title="鑲邊" on={fx.flangerOn} onToggle={(v) => upd({ flangerOn: v })}>
              <FxSlider label="深度" value={fx.flangerDepth} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ flangerDepth: v })} disabled={!fx.flangerOn} />
              <FxSlider label="速率" value={fx.flangerRate} min={0.05} max={2} step={0.05} fmt={(v) => `${v.toFixed(2)} Hz`} onChange={(v) => upd({ flangerRate: v })} disabled={!fx.flangerOn} />
              <FxSlider label="回授" value={fx.flangerFeedback} min={0} max={0.9} step={0.01} fmt={pctFmt} onChange={(v) => upd({ flangerFeedback: v })} disabled={!fx.flangerOn} />
              <FxSlider label="混合" value={fx.flangerMix} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ flangerMix: v })} disabled={!fx.flangerOn} />
            </FxCard>
            <FxCard title="回音" on={fx.echoOn} onToggle={(v) => upd({ echoOn: v })}>
              <FxSlider label="延遲" value={fx.echoMs} min={20} max={2000} step={10} fmt={(v) => `${v} ms`} onChange={(v) => upd({ echoMs: v })} disabled={!fx.echoOn} />
              <FxSlider label="回授" value={fx.echoFeedback} min={0} max={0.9} step={0.01} fmt={pctFmt} onChange={(v) => upd({ echoFeedback: v })} disabled={!fx.echoOn} />
              <FxSlider label="混合" value={fx.echoMix} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ echoMix: v })} disabled={!fx.echoOn} />
            </FxCard>
            <FxCard title="殘響" on={fx.reverbOn} onToggle={(v) => upd({ reverbOn: v })}>
              <FxSlider label="空間" value={fx.reverbRoom} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ reverbRoom: v })} disabled={!fx.reverbOn} />
              <FxSlider label="阻尼" value={fx.reverbDamp} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ reverbDamp: v })} disabled={!fx.reverbOn} />
              <FxSlider label="混合" value={fx.reverbMix} min={0} max={1} step={0.01} fmt={pctFmt} onChange={(v) => upd({ reverbMix: v })} disabled={!fx.reverbOn} />
            </FxCard>
            <FxCard title="人聲消除" on={fx.voiceRemover} onToggle={(v) => upd({ voiceRemover: v })} note="只對立體聲有效">
              <p className="text-[11px] text-[var(--muted)]">消掉錄在正中央的聲音（多半是主唱），保留 160Hz 以下的低音。</p>
            </FxCard>
          </div>
          <div className="mt-3 pt-3 border-t border-[var(--line)] flex flex-wrap items-center gap-x-6 gap-y-2 text-sm">
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={normalize} onChange={(e) => onNormalize(e.target.checked)} className="accent-[var(--accent)]" />
              峰值正規化{normalize ? `（目前增益 ${gain.toFixed(2)}）` : ''}
            </label>
            <label className="flex items-center gap-2 flex-1 min-w-[240px]">
              <span className="shrink-0">交叉淡化 {crossfade === 0 ? '關閉' : `${(crossfade / 1000).toFixed(1)} 秒`}</span>
              <input
                type="range" min={0} max={8000} step={200} value={crossfade}
                onChange={(e) => onCrossfade(Number(e.target.value))}
                className="line min-w-0 w-0 flex-1" style={{ ['--pct' as string]: `${(crossfade / 8000) * 100}%` }}
              />
            </label>
            <p className="w-full text-xs text-[var(--muted)]">交叉淡化需要下一首已預載，記憶體軌與串流軌都適用；停頓開啟時、同檔相鄰分軌與電台不作用。</p>
          </div>
        </div>
      )}

      {tab === 'suggest' && (
        <div className="px-4 py-3">
          <p className="text-[12px] text-[var(--muted)] mb-3">依聆聽情境一鍵套用等化器、前級與音效。套用後仍可在「等化器」「音效」微調。這些是本播放器的建議值，不是 參考播放器 內建。</p>
          <div className="grid gap-2" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(240px, 1fr))' }}>
            {SCENES.map((scene) => {
              const extra = fxActive(sceneFx(scene));
              return (
                <button
                  key={scene.id} type="button"
                  className="text-left border border-[var(--line)] hover:border-[var(--accent)] rounded-sm px-3 py-2"
                  onClick={() => onScene(scene)}
                >
                  <div className="text-[13px] font-bold text-[var(--ink)]">{scene.name}</div>
                  <div className="text-[11px] text-[var(--muted)] mt-1 leading-4">{scene.why}</div>
                  <div className="text-[10px] text-[var(--accent)] mt-1">
                    {scene.id === 'reset' ? '全部歸零' : [`前級 ${fmt(scene.preamp)} dB`, ...extra].join(' · ')}
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      )}

            {tab === 'replaygain' && (
              <div className="px-4 py-3">
                <div className="mb-3 p-3 bg-[var(--ground)] border border-[var(--line)] rounded-sm">
                  <div className="flex items-center justify-between mb-2">
                    <span className="text-[13px] font-bold text-[var(--ink)]">ReplayGain 狀態</span>
                    <span className={`text-[11px] px-2 py-0.5 rounded ${(rgSource === 'RG_Track' || rgSource === 'RG_Album' || rgSource === 'RG_Track_Fallback') ? 'bg-[var(--ok-bg)] text-[var(--ok)]' : 'bg-[var(--bad-bg)] text-[var(--bad)]'}`}>
                      {(rgSource === 'RG_Track' || rgSource === 'RG_Album' || rgSource === 'RG_Track_Fallback') ? `正在套用 ${rgSource}` : rgSource === 'RG_None' ? '套用無標籤前級' : '未套用 RG'}
                    </span>
                  </div>
                  <div className="grid gap-1 text-[12px] text-[var(--ink-2)]" style={{ gridTemplateColumns: 'repeat(2, 1fr)' }}>
                    <div>套用增益：<span className="text-[var(--accent)] font-mono">{appliedRgDb !== null ? `${appliedRgDb > 0 ? '+' : ''}${appliedRgDb.toFixed(2)} dB` : '—'}</span></div>
                    <div>來源：<span className="text-[var(--accent)] font-mono">{rgSource || '—'}</span></div>
                    <div>模式：<span className="text-[var(--accent)] font-mono">{rgMode}</span></div>
                    <div>音量正規化：<span className="text-[var(--accent)] font-mono">{volumeNormMode}</span></div>
                    <div>專輯播放上下文：<span className="text-[var(--accent)] font-mono">{isAlbumContext ? '開' : '關'}</span></div>
                    <div>RG 前級：<span className="text-[var(--accent)] font-mono">{appliedPreampDb !== null && appliedPreampDb !== undefined ? `${appliedPreampDb > 0 ? '+' : ''}${appliedPreampDb.toFixed(2)} dB` : '—'}</span></div>
                    {rgSource === 'RG_None' && <div className="col-span-2 text-[var(--accent)] text-[11px]">無標籤：僅套用無標籤前級</div>}
                  </div>
                </div>

                <div className="space-y-3">
                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">ReplayGain 模式</div>
                    <div className="flex flex-wrap gap-2">
                      {(['off', 'track', 'album', 'auto'] as ReplayGainMode[]).map((m) => (
                        <button
                          key={m}
                          type="button"
                          className={`px-3 py-1.5 rounded-sm text-[12px] transition-colors ${
                            rgMode === m
                              ? 'bg-[var(--accent)] text-[var(--ink)] border-[var(--accent)]'
                              : 'bg-[var(--ground)] text-[var(--ink-2)] border-[var(--line)]'
                          }`}
                          onClick={() => onRgModeChange(m)}
                        >
                          {m === 'off' ? '關閉' : m === 'track' ? '依曲目' : m === 'album' ? '依專輯' : '自動'}
                        </button>
                      ))}
                    </div>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">音量正規化模式</div>
                    <div className="flex flex-wrap gap-2">
                      {(['replaygain', 'peak', 'off'] as VolumeNormalization[]).map((m) => (
                        <button
                          key={m}
                          type="button"
                          className={`px-3 py-1.5 rounded-sm text-[12px] transition-colors ${
                            volumeNormMode === m
                              ? 'bg-[var(--accent)] text-[var(--ink)] border-[var(--accent)]'
                              : 'bg-[var(--ground)] text-[var(--ink-2)] border-[var(--line)]'
                          }`}
                          onClick={() => onVolumeNormModeChange(m)}
                        >
                          {m === 'replaygain' ? 'ReplayGain' : m === 'peak' ? '峰值正規化' : '關閉'}
                        </button>
                      ))}
                    </div>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={isAlbumContext}
                        onChange={(e) => onAlbumContextChange(e.target.checked)}
                        className="accent-[var(--accent)]"
                      />
                      <span className="text-[13px] text-[var(--ink)]">專輯播放上下文（整張專輯連續播放時使用專輯增益）</span>
                    </label>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">音量曲線</div>
                    <div className="flex flex-wrap gap-2">
                      {(['log', 'linear'] as VolumeCurve[]).map((c) => (
                        <button
                          key={c}
                          type="button"
                          className={`px-3 py-1.5 rounded-sm text-[12px] transition-colors ${
                            volumeCurve === c
                              ? 'bg-[var(--accent)] text-[var(--ink)] border-[var(--accent)]'
                              : 'bg-[var(--ground)] text-[var(--ink-2)] border-[var(--line)]'
                          }`}
                          onClick={() => onVolumeCurveChange(c)}
                        >
                          {c === 'log' ? '對數 (−60 dB ~ 0 dB)' : '線性'}
                        </button>
                      ))}
                    </div>
                    <p className="text-[10px] text-[var(--muted)] mt-1">滑桿 0–100% 對應的增益曲線</p>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={loudnessCompensation}
                        onChange={(e) => onLoudnessCompensationChange(e.target.checked)}
                        className="accent-[var(--accent)]"
                      />
                      <span className="text-[13px] text-[var(--ink)]">響度補償（音量越小自動增強低頻與高頻）</span>
                    </label>
                    <p className="text-[10px] text-[var(--muted)] mt-1">100% 時不作用；越小聲自動提升低頻 +10 dB、高頻 +6 dB</p>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">淡入淡出時間 (ms，0 為關)</div>
                    <div className="grid gap-2" style={{ gridTemplateColumns: 'repeat(3, 1fr)' }}>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">播放開始</label>
                        <input type="number" min="0" max="5000" step="10" value={fadePlayMs} onChange={(e) => onFadePlayMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">暫停</label>
                        <input type="number" min="0" max="5000" step="10" value={fadePauseMs} onChange={(e) => onFadePauseMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">繼續播放</label>
                        <input type="number" min="0" max="5000" step="10" value={fadeResumeMs} onChange={(e) => onFadeResumeMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">停止</label>
                        <input type="number" min="0" max="5000" step="10" value={fadeStopMs} onChange={(e) => onFadeStopMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">拖進度條</label>
                        <input type="number" min="0" max="5000" step="10" value={fadeSeekMs} onChange={(e) => onFadeSeekMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                      <div className="flex flex-col gap-1">
                        <label className="text-[10px] text-[var(--muted)]">手動切歌</label>
                        <input type="number" min="0" max="5000" step="10" value={fadeSwitchMs} onChange={(e) => onFadeSwitchMsChange(Number(e.target.value))} className="field text-[12px]" />
                      </div>
                    </div>
                    <p className="text-[10px] text-[var(--muted)] mt-1">預設：播放/暫停/繼續/停止 150 ms、進度條 30 ms、切歌 300 ms</p>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">曲間停頓</div>
                    <div className="flex items-center gap-2">
                      <input
                        type="range"
                        min="0"
                        max="10000"
                        step="100"
                        value={gapMs}
                        onChange={(e) => onGapMsChange(Number(e.target.value))}
                        className="line flex-1 accent-[var(--accent)]"
                        style={{ ['--pct' as string]: `${(gapMs / 10000) * 100}%` }}
                      />
                      <span className="num text-[12px] text-[var(--accent)] w-16 shrink-0 text-right">{gapMs} ms</span>
                    </div>
                    <p className="text-[10px] text-[var(--muted)] mt-1">0 為關閉；開啟時自動關閉交叉淡化；停頓期間進度條不前進</p>
                  </div>

                  <div className="border border-[var(--line)] rounded-sm p-3">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={silenceRemoval}
                        onChange={(e) => onSilenceRemovalChange(e.target.checked)}
                        className="accent-[var(--accent)]"
                      />
                      <span className="text-[13px] text-[var(--ink)]">去除靜音（頭尾低於 −60 dBFS 的段落）</span>
                    </label>
                    <p className="text-[10px] text-[var(--muted)] mt-1">記憶體軌頭尾裁切；長檔串流僅開頭；進度條時間仍對應原檔</p>
                  </div>

                  <div className="grid gap-3" style={{ gridTemplateColumns: 'repeat(2, 1fr)' }}>
                    <div className="border border-[var(--line)] rounded-sm p-3">
                      <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">有 RG 檔案前級</div>
                      <div className="flex items-center gap-2">
                        <input
                          type="range"
                          min={-20}
                          max={20}
                          step={0.5}
                          value={rgPreampHas}
                          onChange={(e) => onRgPreampHasChange(Number(e.target.value))}
                          className="line flex-1 accent-[var(--accent)]"
                          style={{ ['--pct' as string]: `${((rgPreampHas + 20) / 40) * 100}%` }}
                        />
                        <span className="num text-[12px] text-[var(--accent)] w-12 shrink-0 text-right">{rgPreampHas > 0 ? '+' : ''}{rgPreampHas} dB</span>
                      </div>
                      <p className="text-[10px] text-[var(--muted)] mt-1">套用於帶有 ReplayGain 標籤的檔案</p>
                    </div>
                    <div className="border border-[var(--line)] rounded-sm p-3">
                      <div className="text-[11px] tracking-widest text-[var(--muted)] mb-2">無 RG 檔案前級</div>
                      <div className="flex items-center gap-2">
                        <input
                          type="range"
                          min={-20}
                          max={20}
                          step={0.5}
                          value={rgPreampNone}
                          onChange={(e) => onRgPreampNoneChange(Number(e.target.value))}
                          className="line flex-1 accent-[var(--accent)]"
                          style={{ ['--pct' as string]: `${((rgPreampNone + 20) / 40) * 100}%` }}
                        />
                        <span className="num text-[12px] text-[var(--accent)] w-12 shrink-0 text-right">{rgPreampNone > 0 ? '+' : ''}{rgPreampNone} dB</span>
                      </div>
                      <p className="text-[10px] text-[var(--muted)] mt-1">套用於沒有 ReplayGain 標籤的檔案（預設 -6 dB）</p>
                    </div>
                  </div>
                </div>
              </div>
            )}
          </div>
        );
      }

export function RadioView({ onPlay }: { onPlay: (url: string) => void }) {
  const [stations, setStations] = useState<RadioStation[]>([]);
  const [name, setName] = useState('');
  const [url, setUrl] = useState('');
  const [err, setErr] = useState('');
  const [msg, setMsg] = useState('');
  const [editing, setEditing] = useState<RadioStation | null>(null);
  useEffect(() => { listRadio().then(setStations).catch(() => setStations([])); }, []);
  const clear = () => { setName(''); setUrl(''); setEditing(null); setErr(''); setMsg(''); };
  const deleteStation = async (s: RadioStation) => {
    if (!window.confirm('刪除「' + s.name + '」？')) return;
    try {
      await deleteRadio(s.id);
      setMsg('已刪除');
      clear();
      setStations(await listRadio());
    } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
  };
  return (
    <div className="p-6 max-w-xl">
      <h2 className="text-[26px] font-bold">網路電台</h2>
      <p className="text-sm text-[var(--muted)] mt-2 mb-4">只有你自己存過的網址，沒有內建電台目錄。這台電腦要有 ffmpeg 才播得了。</p>
      <form className="space-y-2 mb-4" onSubmit={async (e) => {
        e.preventDefault();
        setErr(''); setMsg('');
        try {
          if (editing) {
            await renameRadio(editing.id, name);
            setMsg('已改名');
          } else {
            const id = await saveRadio(name, url);
            setMsg('已存入電台');
          }
          clear();
          setStations(await listRadio());
        } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
      }}>
        <input className="field" placeholder="電台名稱" value={name} onChange={(e) => setName(e.target.value)} disabled={!!editing} />
        <input className="field" placeholder="https://example.com/stream.mp3" value={url} onChange={(e) => setUrl(e.target.value)} />
        <button className="round w-auto px-4 text-sm" type="submit">{editing ? '儲存改名' : '存入電台'}</button>
        <button type="button" className="text-xs text-[var(--muted)]" onClick={clear}>取消</button>
      </form>
      <ul className="space-y-1">
        {stations.map((s) => (
          <li key={s.id} className="flex items-center gap-2 border-b border-[var(--line)] py-2">
            <span className="truncate">{s.name}</span>
            <span className="text-xs text-[var(--faint)] truncate flex-1">{s.url}</span>
            <button className="round w-6 h-6 px-0" onClick={async () => {
              // P3-3：播放清單網址先解析；之前這顆按鈕只改了畫面上的名稱，沒有真的播（一併修正）
              clear();
              try {
                const stream = await radioResolve(s.url);
                await playerPlayUrl(stream);
                onPlay(s.name);
                if (stream !== s.url) setMsg(`播放清單解析成 ${stream}`);
              } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
            }} title="播放">▶</button>
            <button className="round w-6 h-6 px-0" onClick={() => { setEditing(s); setName(s.name); setUrl(s.url); }} title="改名">✎</button>
            <button className="round w-6 h-6 px-0 text-[var(--accent)]" onClick={() => { deleteStation(s); }} title="刪除">×</button>
          </li>
        ))}
        {stations.length === 0 && <li className="text-xs text-[var(--muted)]">還沒有電台。貼上你自己的串流網址。</li>}
      </ul>
      <div className="mt-4 text-sm text-[var(--muted)]">貼上 http / https 串流網址，存進來後就能在這裡播放。.pls、.m3u、.asx 播放清單會先解析出串流網址；HLS（m3u8 分段串流）還不支援。</div>
      <RadioRecorder />
      {err && <p className="text-sm text-[var(--accent)] mt-3">{err}</p>}
      {msg && <p className="text-sm text-[var(--accent)] mt-3">{msg}</p>}
    </div>
  );
}

/** 電台錄音（P3-3）：錄目前播放的電台，原樣保存或錄完再轉；可以依曲目標題或時間分檔。 */
function RadioRecorder() {
  const [opts, setOpts] = useState<RecordOptions>({ outputDir: '', split: 'none', minutes: 60, format: 'raw' });
  const [st, setSt] = useState<RecordStatus | null>(null);
  const [err, setErr] = useState('');
  useEffect(() => {
    let alive = true;
    const tick = () => radioRecordStatus().then((s) => { if (alive) setSt(s); }).catch(() => {});
    tick();
    const t = setInterval(tick, 1000);
    return () => { alive = false; clearInterval(t); };
  }, []);
  const mmss = (ms: number) => { const s = Math.floor(ms / 1000); return `${Math.floor(s / 3600)}:${String(Math.floor(s / 60) % 60).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`; };
  return (
    <section className="mt-6 border-t border-[var(--line)] pt-4 space-y-2 text-sm">
      <h3 className="text-lg font-bold">錄音</h3>
      {st?.title && <p className="text-[var(--muted)]">目前曲目：{st.title}</p>}
      <fieldset disabled={!!st?.recording} className="space-y-2">
        <div className="flex gap-2 items-center">
          <input className="field" placeholder="錄音資料夾" value={opts.outputDir} onChange={(e) => setOpts({ ...opts, outputDir: e.target.value })} />
          <button type="button" className="round w-auto px-3 text-xs" onClick={async () => { const d = await browseFolder().catch(() => null); if (d) setOpts({ ...opts, outputDir: d }); }}>選擇…</button>
        </div>
        <div className="flex flex-wrap gap-3 items-center">
          <select className="field w-auto" aria-label="錄音格式" value={opts.format} onChange={(e) => setOpts({ ...opts, format: e.target.value as RecordOptions['format'] })}>
            <option value="raw">原樣保存（不重新編碼）</option>
            <option value="flac">錄完轉 FLAC</option>
            <option value="ogg">錄完轉 Ogg</option>
            <option value="mp3">錄完轉 MP3</option>
            <option value="wav">錄完轉 WAV</option>
            <option value="wavpack">錄完轉 WavPack</option>
          </select>
          <select className="field w-auto" aria-label="分檔" value={opts.split} onChange={(e) => setOpts({ ...opts, split: e.target.value as RecordOptions['split'] })}>
            <option value="none">不分檔</option>
            <option value="title">曲目標題換了就切新檔</option>
            <option value="minutes">每隔幾分鐘切一個檔</option>
          </select>
          {opts.split === 'minutes' && <input className="field w-20 num" value={opts.minutes ?? ''} onChange={(e) => setOpts({ ...opts, minutes: e.target.value ? Number(e.target.value) : null })} />}
        </div>
      </fieldset>
      <div className="flex gap-2">
        {!st?.recording
          ? <button type="button" className="round w-auto px-4" onClick={() => { setErr(''); radioRecordStart(opts).catch((e) => setErr(e instanceof Error ? e.message : String(e))); }}>開始錄音</button>
          : <button type="button" className="round w-auto px-4 text-[var(--accent)] border-[var(--accent)]" onClick={() => { radioRecordStop().then(setSt).catch((e) => setErr(String(e))); }}>停止錄音</button>}
      </div>
      {st?.recording && <p>錄音中 {mmss(st.elapsedMs)}　{st.file?.split(/[\\/]/).pop()}</p>}
      {st?.message && <p className="text-[var(--muted)]">{st.message}</p>}
      {!st?.recording && st && st.files.length > 0 && <ul className="text-xs text-[var(--muted)] break-all">{st.files.slice(-10).map((f) => <li key={f}>{f}</li>)}</ul>}
      <p className="text-xs text-[var(--muted)]">停止播放、換台、關掉程式時錄音會自動收尾；關掉程式時不轉檔，錄好的原檔會留著。依曲目分檔要電台有送曲目標題（ICY），電台沒送標題就不會切檔。只有 MP3、AAC 電台能分檔，其他格式切開會播不了，所以整段存成一個檔。</p>
      {err && <p className="text-[var(--accent)]">{err}</p>}
    </section>
  );
}

const TAG_TEXT: { key: 'title' | 'artist' | 'album' | 'album_artist' | 'genre' | 'composer' | 'comment'; label: string }[] = [
  { key: 'title', label: '歌名' },
  { key: 'artist', label: '歌手' },
  { key: 'album', label: '專輯' },
  { key: 'album_artist', label: '專輯歌手' },
  { key: 'genre', label: '曲風' },
  { key: 'composer', label: '作曲' },
  { key: 'comment', label: '註解' },
];
const TAG_NUM: { key: 'year' | 'track_number' | 'track_total' | 'disc_number' | 'disc_total' | 'bpm'; label: string }[] = [
  { key: 'year', label: '年份' },
  { key: 'track_number', label: '音軌號' },
  { key: 'track_total', label: '總音軌數' },
  { key: 'disc_number', label: '碟號' },
  { key: 'disc_total', label: '總碟數' },
  { key: 'bpm', label: 'BPM' },
];

/** 標籤編輯（P3-1）：讀檔案上的主要標籤；改完寫回檔案與資料庫。封面另外一組按鈕，改完通知清單重抓縮圖。 */
export function TagView({ song, onCoverChanged }: { song: Song | null; onCoverChanged?: (songId: number) => void }) {
  const [form, setForm] = useState<TagEdit | null>(null);
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);
  // 切歌時舊的讀取結果晚回來不能蓋掉新歌的表單；表單一律帶著自己的 song_id
  const currentId = useRef<number | null>(null);
  currentId.current = song?.id ?? null;
  const reload = (id: number) => readTags(id).then((f) => { if (currentId.current === id) setForm(f); }).catch((e) => { if (currentId.current === id) setMsg(String(e)); });
  useEffect(() => {
    setMsg('');
    setForm(null);
    if (!song) return;
    void reload(song.id);
  }, [song?.id]);
  if (!song || !form || form.song_id !== song.id) return <div className="p-6 text-sm text-[var(--muted)]">先在清單選一首歌，再改標籤。{msg && <span className="block mt-2 text-[var(--accent)]">{msg}</span>}</div>;
  const readOnly = !!form.read_only_reason;
  const setText = (k: (typeof TAG_TEXT)[number]['key'] | 'lyrics', v: string) => setForm({ ...form, [k]: v });
  const setNum = (k: (typeof TAG_NUM)[number]['key'], v: string) => {
    const n = v.trim() === '' ? null : Number(v);
    setForm({ ...form, [k]: n !== null && Number.isFinite(n) ? Math.trunc(n) : null });
  };
  const run = async (label: string, fn: () => Promise<string>) => {
    setBusy(true); setMsg('');
    try { setMsg(await fn()); }
    catch (err) { setMsg(`${label}失敗：${err instanceof Error ? err.message : String(err)}`); }
    finally { setBusy(false); }
  };
  return (
    <form className="p-6 max-w-2xl space-y-3" onSubmit={(e) => {
      e.preventDefault();
      void run('寫入', async () => { await writeTags(form); await reload(song.id); return '已寫入檔案與資料庫'; });
    }}>
      <h2 className="text-[26px] font-bold">標籤</h2>
      <p className="text-sm text-[var(--muted)] break-all">{song.path}</p>
      <p className="text-xs text-[var(--muted)]">{form.tag_format ? `標籤格式：${form.tag_format}` : ''}</p>
      {readOnly && <p className="text-sm text-[var(--accent)]">唯讀：{form.read_only_reason}</p>}
      <fieldset disabled={readOnly || busy} className="space-y-3">
        <div className="grid grid-cols-2 gap-3">
          {TAG_TEXT.map(({ key, label }) => (
            <label key={key} className={`block text-sm ${key === 'comment' ? 'col-span-2' : ''}`}>{label}
              <input className="field mt-1" value={String(form[key] ?? '')} onChange={(e) => setText(key, e.target.value)} />
            </label>
          ))}
        </div>
        <div className="grid grid-cols-6 gap-3">
          {TAG_NUM.map(({ key, label }) => (
            <label key={key} className="block text-sm">{label}
              <input className="field mt-1 num" inputMode="numeric" value={form[key] ?? ''} onChange={(e) => setNum(key, e.target.value)} />
            </label>
          ))}
        </div>
        <button type="button" className="round w-auto px-3 text-xs" onClick={() => void run('偵測 BPM', async () => {
          const forId = song.id;
          const bpm = await detectBpm(forId);
          if (bpm === null) return '偵測不到穩定的節奏，BPM 沒有改';
          // 偵測中途切了歌就不要套到另一首的表單
          setForm((cur) => (cur && cur.song_id === forId ? { ...cur, bpm } : cur));
          return `偵測到 ${bpm} BPM，按「寫入標籤」才會存進檔案`;
        })}>偵測 BPM</button>
        <label className="block text-sm">內嵌歌詞
          <textarea className="field mt-1 h-32 font-mono text-xs" value={form.lyrics ?? ''} onChange={(e) => setText('lyrics', e.target.value)} />
        </label>
        <button className="round w-auto px-4 text-sm" type="submit">寫入標籤</button>
      </fieldset>
      <div className="border-t border-[var(--line)] pt-3 space-y-2">
        <div className="text-sm">封面：{form.has_cover ? '檔案裡有嵌入封面' : '檔案裡沒有嵌入封面'}</div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className="round w-auto px-3 text-sm" disabled={readOnly || busy} onClick={() => void run('換封面', async () => {
            const img = await pickImage();
            if (!img) return '';
            await setCover(song.id, img);
            await reload(song.id);
            onCoverChanged?.(song.id);
            return '封面已寫進檔案';
          })}>{form.has_cover ? '換封面' : '加封面'}</button>
          <button type="button" className="round w-auto px-3 text-sm" disabled={readOnly || busy || !form.has_cover} onClick={() => void run('移除封面', async () => {
            await removeCover(song.id);
            await reload(song.id);
            onCoverChanged?.(song.id);
            return '已移除嵌入封面';
          })}>移除封面</button>
          <button type="button" className="round w-auto px-3 text-sm" disabled={busy || !form.has_cover} onClick={() => void run('匯出封面', async () => {
            const out = await pickSaveImage();
            if (!out) return '';
            return `已匯出到 ${await exportCover(song.id, out)}`;
          })}>匯出封面</button>
        </div>
        <p className="text-xs text-[var(--muted)]">JPEG、PNG 直接寫入；其他圖檔轉成 JPEG。超過 50 MB 的音檔不寫封面（掃描的安全檢查會拒絕含封面的大檔），可以改在同資料夾放 cover.jpg。</p>
      </div>
      {msg && <p className="text-sm text-[var(--accent)]">{msg}</p>}
    </form>
  );
}

export function ConvertView({ song }: { song: Song | null }) {
  const [ok, setOk] = useState<boolean | null>(null);
  const [format, setFormat] = useState('mp3');
  const [bitrate, setBitrate] = useState('192');
  const [dir, setDir] = useState('');
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => { ffmpegAvailable().then(setOk).catch(() => setOk(false)); }, []);
  if (ok === false) return <div className="p-6 text-sm">這台電腦找不到 ffmpeg，無法轉檔。裝好並放進 PATH 後再打開這個畫面。</div>;
  return (
    <div className="p-6 max-w-xl space-y-3">
      <h2 className="text-[26px] font-bold">轉檔</h2>
      <p className="text-sm text-[var(--muted)]">{song ? song.path : '先選一首歌。'} 轉完才會顯示輸出路徑，沒有進度條。</p>
      <select className="field" value={format} onChange={(e) => setFormat(e.target.value)}>
        <option value="mp3">mp3</option>
        <option value="flac">flac</option>
        <option value="wav">wav</option>
        <option value="ogg">ogg</option>
      </select>
      {format === 'mp3' && (
        <select className="field" style={{ width: 120 }} value={bitrate} onChange={(e) => setBitrate(e.target.value)}>
          <option value="128">128 kbps</option>
          <option value="192">192 kbps</option>
          <option value="320">320 kbps</option>
        </select>
      )}
      <input className="field" placeholder="輸出資料夾，例如 D:\\Out" value={dir} onChange={(e) => setDir(e.target.value)} />
      <button
        className="round w-auto px-4 text-sm" disabled={!song || busy || ok === null}
        onClick={async () => {
          if (!song) return;
          setBusy(true); setMsg('');
          try { setMsg(await convertAudio({ song_id: song.id, format, output_dir: dir, bitrate_kbps: Number(bitrate) })); }
          catch (e) { setMsg(e instanceof Error ? e.message : String(e)); }
          finally { setBusy(false); }
        }}
      >{busy ? '轉檔中' : '開始轉檔'}</button>
      {msg && <p className="text-sm break-all">{msg}</p>}
    </div>
  );
}

function AudioOutputSettings({ audio }: { audio: AudioOutputState }) {
  const { refresh, status } = audio;
  useEffect(() => { void refresh(true); }, [refresh]);
  const canRetry = audio.mode && !audio.missing && (status.state === 'fallback' || status.state === 'unavailable' ||
    status.issue?.code === 'config_write_failed' || status.issue?.code === 'device_lost');
  const modes = audio.options?.options ?? [];
  const selectedMode = modes.some(option => option.mode === status.requestedMode) ? status.requestedMode : '';
  const canProbe = audio.options && audio.options.asioProbeState !== 'not_supported';
  return (
    <section aria-labelledby="output-settings-heading" className="mt-8 space-y-3 border-t border-[var(--line)] pt-5">
      <h2 id="output-settings-heading" className="text-[26px] font-bold">音訊輸出</h2>
      <div className="grid grid-cols-[100px_minmax(0,1fr)] gap-x-3 gap-y-2 items-center text-sm">
        <label htmlFor="output-settings-mode">模式</label>
        <select id="output-settings-mode" className="field text-sm" value={selectedMode} disabled={audio.busy || !modes.length}
          onChange={event => {
            const mode = event.target.value as OutputMode;
            const option = modes.find(item => item.mode === mode);
            if (option) void audio.configure(mode, option.allowsDefault ? null : option.devices[0].deviceId);
          }}>
          {!selectedMode && <option value="" disabled>{modes.length ? '選用的模式無法使用' : '暫無可用輸出'}</option>}
          {modes.map(option => <option key={option.mode} value={option.mode}>{modeLabel[option.mode]}</option>)}
        </select>
        <span>裝置</span>
        {audio.mode ? <OutputDeviceSelect audio={audio} /> : <span className="text-[var(--ink-2)]">裝置無法使用</span>}
      </div>
      <div className="rounded border border-[var(--line)] bg-[var(--panel)] p-3" aria-live="polite">
        {audio.busy && <p className="mb-2 text-xs">切換中</p>}
        <OutputDetails status={status} playbackState={audio.playbackState} />
      </div>
      <div className="flex items-center gap-2">
        {canProbe && <button className="round w-auto px-3 text-xs" disabled={audio.busy} onClick={() => void refresh(true)}>重整驅動</button>}
        {canRetry && <button className="round w-auto px-3 text-xs" disabled={audio.busy}
          onClick={() => void audio.configure(status.requestedMode, status.requestedDeviceId)}>重試輸出</button>}
        {audio.options?.asioProbeState === 'deferred' && <span className="text-xs text-[var(--ink-2)]">驅動釋放後重整</span>}
        {audio.issue && <span role="status" className="text-xs text-[var(--accent-soft)]">{audio.issue}</span>}
      </div>
    </section>
  );
}

export function SettingsView({ onScanned, audio }: { onScanned: () => void; audio: AudioOutputState }) {
  const [folders, setFolders] = useState<string[]>([]);
  const [draft, setDraft] = useState('');
  const [msg, setMsg] = useState('');
  const reload = async () => {
    const fs = await listMusicFolders();
    setFolders(fs.map((f) => f.path));
  };
  useEffect(() => { reload().catch((e) => setMsg(String(e))); }, []);
  return (
    <div className="p-6 max-w-xl space-y-3">
      <h2 className="text-[26px] font-bold">音樂資料夾</h2>
      <p className="text-sm text-[var(--muted)]">選擇資料夾，或直接貼路徑。取消選擇不會改動已加入的資料夾。</p>
      <div className="flex gap-2">
        <input className="field" placeholder="D:\\Music" value={draft} onChange={(e) => setDraft(e.target.value)} />
        <button type="button" className="round w-auto px-3 text-sm" onClick={async () => {
          try {
            const picked = await browseFolder();
            if (!picked) return;
            setDraft(picked);
          } catch (e) {
            setMsg(e instanceof Error ? e.message : String(e));
          }
        }}>選擇</button>
        <button className="round w-auto px-3 text-sm" onClick={async () => {
          if (!draft.trim()) return;
          await addMusicFolder({ path: draft.trim() });
          setDraft('');
          await reload();
        }}>加入</button>
      </div>
      <ul className="text-sm space-y-1">
        {folders.map((f) => (
          <li key={f} className="flex justify-between gap-3 border-b border-[var(--line)] py-1">
            <span className="truncate">{f}</span>
            <button className="text-[var(--accent)]" onClick={async () => { await removeMusicFolder(f); await reload(); }}>移除</button>
          </li>
        ))}
      </ul>
      <button className="round w-auto px-4 text-sm" disabled={folders.length === 0} onClick={async () => {
        setMsg('掃描中');
        try { await scanFolders(folders); setMsg('掃描已送出'); onScanned(); }
        catch (e) { setMsg(e instanceof Error ? e.message : String(e)); }
      }}>掃描</button>
      {msg && <p className="text-sm text-[var(--muted)]">{msg}</p>}
      <AudioOutputSettings audio={audio} />
      <MidiSettings />
    </div>
  );
}

/** P3-6：播 MIDI 用的音色檔。程式不附音色檔，由使用者自己選一個 .sf2。 */
function MidiSettings() {
  const [font, setFont] = useState<string | null>(null);
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => { midiInfo().then((i) => setFont(i.soundfont)).catch((e) => setMsg(String(e))); }, []);
  const apply = async (path: string | null) => {
    setBusy(true);
    setMsg(path ? '檢查音色檔中' : '');
    try {
      await midiSetSoundfont(path);
      setFont(path);
      setMsg(path ? '已設定，之後播 MIDI 會用這個音色檔' : '已清除');
    } catch (e) {
      setMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="space-y-2 pt-4">
      <h2 className="text-[26px] font-bold">MIDI 音色檔</h2>
      <p className="text-sm text-[var(--muted)]">播 .mid 要有一個 SoundFont 音色檔（.sf2）。第一次播一首 MIDI 會先合成，要等幾秒，之後再播就很快。</p>
      <p className="text-sm truncate">{font ?? '還沒選'}</p>
      <div className="flex gap-2">
        <button type="button" className="round w-auto px-3 text-sm" disabled={busy} onClick={async () => {
          try {
            const picked = await pickSoundfont();
            if (picked) await apply(picked);
          } catch (e) {
            setMsg(e instanceof Error ? e.message : String(e));
          }
        }}>選擇音色檔</button>
        {font && <button type="button" className="round w-auto px-3 text-sm" disabled={busy} onClick={() => void apply(null)}>清除</button>}
      </div>
      {msg && <p className="text-sm text-[var(--muted)]">{msg}</p>}
    </div>
  );
}
