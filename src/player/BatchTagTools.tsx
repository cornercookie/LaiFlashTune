import { useState } from 'react';
import type { BatchOp, BatchPreviewRow, BatchResult, RgRow, Song } from '../types';
import { batchTagApply, batchTagPreview, browseFolder, replaygainCalc } from '../lib/api';

type Kind = BatchOp['kind'] | 'replaygain';
const KINDS: { kind: Kind; label: string }[] = [
  { kind: 'rename', label: '依範本改檔名' },
  { kind: 'number', label: '自動編號' },
  { kind: 'fromFilename', label: '從檔名填標籤' },
  { kind: 'case', label: '大小寫' },
  { kind: 'chinese', label: '簡繁轉換' },
  { kind: 'bpm', label: '偵測 BPM' },
  { kind: 'replaygain', label: 'ReplayGain' },
];
const STATUS: Record<string, string> = { change: '會改', same: '不用改', skip: '不改' };

/** 批次標籤工具（P3-1 B）：先預覽，看過再執行；執行時後端會重算一次。 */
export function BatchTagTools({ songs, onClose, onDone }: { songs: Song[]; onClose: () => void; onDone: (ids: number[]) => void }) {
  const [kind, setKind] = useState<Kind>('rename');
  const [template, setTemplate] = useState('%albumartist%\\%album%\\%track% - %title%');
  const [baseDir, setBaseDir] = useState('');
  const [pattern, setPattern] = useState('%artist% - %title%');
  const [fields, setFields] = useState<string[]>(['title']);
  const [mode, setMode] = useState('title');
  const [zhMode, setZhMode] = useState('s2twp');
  const [rows, setRows] = useState<BatchPreviewRow[] | null>(null);
  const [result, setResult] = useState<BatchResult | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [rgAlbum, setRgAlbum] = useState(true);
  const [rgRows, setRgRows] = useState<RgRow[] | null>(null);
  const [rgDone, setRgDone] = useState(false);

  const op = (): BatchOp => {
    switch (kind) {
      case 'rename': return { kind, template, baseDir };
      case 'number': return { kind };
      case 'fromFilename': return { kind, pattern };
      case 'bpm': return { kind };
      case 'chinese': return { kind, fields, mode: zhMode };
      case 'replaygain': return { kind: 'number' }; // 不會用到：ReplayGain 走自己的 command
      default: return { kind: 'case', fields, mode };
    }
  };
  const req = () => ({ songIds: songs.map((s) => s.id), op: op() });
  const reset = () => { setRows(null); setResult(null); setError(''); setRgRows(null); setRgDone(false); };
  const runRg = async (write: boolean) => {
    setBusy(true); setError('');
    try {
      const r = await replaygainCalc(songs.map((x) => x.id), rgAlbum, write);
      setRgRows(r); setRgDone(write);
      if (write) onDone(songs.map((x) => x.id));
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };
  const preview = async () => {
    if (kind === 'replaygain') return runRg(false);
    setBusy(true); setError(''); setResult(null);
    try { setRows(await batchTagPreview(req())); }
    catch (e) { setRows(null); setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };
  const apply = async () => {
    if (kind === 'replaygain') return runRg(true);
    setBusy(true); setError('');
    try {
      const r = await batchTagApply(req());
      setResult(r);
      setRows(null);
      onDone(songs.map((s) => s.id));
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };
  const changes = kind === 'replaygain' ? (rgRows && !rgDone ? rgRows.filter((r) => r.track && !r.error && !songs.find((x) => x.id === r.songId)?.cue_path).length : 0) : rows?.filter((r) => r.status === 'change').length ?? 0;

  return (
    <div className="fixed inset-0 z-40 bg-black/50 flex items-start justify-center pt-12" onClick={() => { if (!busy) onClose(); }}>
      <div className="w-[820px] max-w-[94vw] max-h-[84vh] overflow-y-auto bg-[var(--row)] border border-[var(--line-strong)] p-4 text-sm space-y-3" onClick={(e) => e.stopPropagation()} role="dialog" aria-label="批次標籤工具">
        <div className="flex items-center justify-between">
          <span className="text-xs tracking-widest text-[var(--accent)]">批次標籤工具（{songs.length} 首）</span>
          <button type="button" className="text-xs text-[var(--muted)] hover:text-[var(--accent)]" onClick={onClose}>關閉</button>
        </div>
        <div className="flex gap-2">
          {KINDS.map((k) => (
            <button key={k.kind} type="button" className={`round w-auto px-3 text-xs ${kind === k.kind ? 'text-[var(--accent)] border-[var(--accent)]' : ''}`} onClick={() => { setKind(k.kind); setFields(['title']); reset(); }}>{k.label}</button>
          ))}
        </div>
        {kind === 'rename' && (
          <div className="space-y-2">
            <input className="field font-mono" aria-label="檔名範本" value={template} onChange={(e) => { setTemplate(e.target.value); reset(); }} />
            <p className="text-xs text-[var(--muted)]">變數：%title% %artist% %album% %albumartist% %genre% %year% %track% %disc% %filename%。用 \ 分資料夾；副檔名保留原本的。不能用的字元換成 _，撞名的不改也不覆蓋，同名的 .lrc 一起搬。CUE 分軌不動。</p>
            <div className="flex gap-2 items-center">
              <input className="field" aria-label="目的資料夾" placeholder="目的資料夾（空白＝每首原本的資料夾）" value={baseDir} onChange={(e) => { setBaseDir(e.target.value); reset(); }} />
              <button type="button" className="round w-auto px-3 text-xs" onClick={async () => { const d = await browseFolder().catch(() => null); if (d) { setBaseDir(d); reset(); } }}>選擇…</button>
            </div>
          </div>
        )}
        {kind === 'bpm' && <p className="text-xs text-[var(--muted)]">每首解碼約 60 秒（跳過開頭）算出 60–200 BPM，寫進 BPM 欄。預覽跟執行都會各算一次，歌多會比較久。偵測不到穩定節奏的歌會列出來不改。</p>}
        {kind === 'replaygain' && (
          <div className="space-y-1 text-xs text-[var(--muted)]">
            <label className="flex items-center gap-1 text-sm text-inherit"><input type="checkbox" checked={rgAlbum} onChange={(e) => { setRgAlbum(e.target.checked); reset(); }} />同一張專輯的歌一起算專輯值（依專輯歌手或歌手＋專輯名稱分組）</label>
            <p>EBU R128 響度，參考 −18 LUFS（ReplayGain 2.0），峰值是取樣峰值。寫入的就是播放時讀的那組標籤；不勾專輯時會清掉舊的專輯值。每首都要整首解碼，預覽跟執行各算一次。CUE 分軌只算不寫。</p>
          </div>
        )}
        {kind === 'number' && <p className="text-xs text-[var(--muted)]">照清單目前的順序把音軌號填成 1 到 {songs.length}，總音軌數填 {songs.length}。</p>}
        {kind === 'fromFilename' && (
          <div className="space-y-2">
            <input className="field font-mono" aria-label="檔名樣式" value={pattern} onChange={(e) => { setPattern(e.target.value); reset(); }} />
            <p className="text-xs text-[var(--muted)]">變數：%title% %artist% %album% %albumartist% %genre% %year% %track% %disc%，%ignore% 表示略過那一段。兩個變數中間要有分隔文字。對不上的檔名會列出來不改。</p>
          </div>
        )}
        {kind === 'case' && (
          <div className="flex flex-wrap gap-3 items-center">
            {[['title', '歌名'], ['artist', '歌手'], ['album', '專輯'], ['album_artist', '專輯歌手']].map(([f, l]) => (
              <label key={f} className="flex items-center gap-1 text-xs">
                <input type="checkbox" checked={fields.includes(f)} onChange={(e) => { setFields(e.target.checked ? [...fields, f] : fields.filter((x) => x !== f)); reset(); }} />{l}
              </label>
            ))}
            <select className="field w-auto" aria-label="大小寫方式" value={mode} onChange={(e) => { setMode(e.target.value); reset(); }}>
              <option value="title">每個字首大寫</option>
              <option value="sentence">只有句首大寫</option>
              <option value="upper">全部大寫</option>
              <option value="lower">全部小寫</option>
            </select>
          </div>
        )}
        {kind === 'chinese' && (
          <div className="space-y-2">
            <div className="flex flex-wrap gap-3 items-center">
              {[['title', '歌名'], ['artist', '歌手'], ['album', '專輯'], ['album_artist', '專輯歌手'], ['genre', '曲風']].map(([f, l]) => (
                <label key={f} className="flex items-center gap-1 text-xs">
                  <input type="checkbox" checked={fields.includes(f)} onChange={(e) => { setFields(e.target.checked ? [...fields, f] : fields.filter((x) => x !== f)); reset(); }} />{l}
                </label>
              ))}
              <select className="field w-auto" aria-label="簡繁轉換方式" value={zhMode} onChange={(e) => { setZhMode(e.target.value); reset(); }}>
                <option value="s2twp">簡體 → 繁體（台灣用詞）</option>
                <option value="s2t">簡體 → 繁體（只換字）</option>
                <option value="tw2sp">繁體 → 簡體（台灣用詞轉回）</option>
                <option value="t2s">繁體 → 簡體（只換字）</option>
              </select>
            </div>
            <p className="text-xs text-[var(--muted)]">用 OpenCC 詞庫逐詞轉換，例如「软件」會變「軟體」。專有名詞偶爾會轉錯，執行前請看一下預覽。</p>
          </div>
        )}
        <div className="flex gap-2">
          <button type="button" className="round w-auto px-4 text-sm" disabled={busy} onClick={() => void preview()}>預覽</button>
          <button type="button" className="round w-auto px-4 text-sm text-[var(--accent)] border-[var(--accent)]" disabled={busy || (kind === 'replaygain' ? !rgRows : !rows) || changes === 0} onClick={() => void apply()}>執行（{changes} 首）</button>
        </div>
        {error && <p className="text-[var(--accent)]">{error}</p>}
        {result && (
          <div className="space-y-1">
            <p>改好 {result.changed} 首，不用改 {result.unchanged} 首，失敗或沒改 {result.failed.length} 首。</p>
            {result.failed.length > 0 && <ul className="text-xs text-[var(--accent)] list-disc pl-5">{result.failed.map((f, i) => <li key={i}>{f}</li>)}</ul>}
          </div>
        )}
        {rgRows && (
          <table className="w-full text-xs">
            <thead><tr className="text-left text-[var(--muted)]"><th className="py-1 pr-2">歌</th><th className="pr-2">響度</th><th className="pr-2">曲目增益／峰值</th><th className="pr-2">專輯增益／峰值</th><th>狀態</th></tr></thead>
            <tbody>
              {rgRows.map((r) => (
                <tr key={r.songId} className="border-t border-[var(--line)] align-top">
                  <td className="py-1 pr-2 max-w-[200px] truncate">{r.name}</td>
                  <td className="pr-2 num">{r.track ? `${r.track.loudness.toFixed(1)} LUFS` : ''}</td>
                  <td className="pr-2 num">{r.track ? `${r.track.gainDb >= 0 ? '+' : ''}${r.track.gainDb.toFixed(2)} dB／${r.track.peak.toFixed(3)}` : ''}</td>
                  <td className="pr-2 num">{r.album ? `${r.album.gainDb >= 0 ? '+' : ''}${r.album.gainDb.toFixed(2)} dB／${r.album.peak.toFixed(3)}` : ''}</td>
                  <td className={r.error ? 'text-[var(--accent)]' : ''}>{r.error ?? (r.written ? '已寫入' : rgDone ? '' : '會寫入')}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {rows && (
          <table className="w-full text-xs">
            <thead><tr className="text-left text-[var(--muted)]"><th className="py-1 pr-2">歌</th><th className="pr-2">狀態</th><th>內容</th></tr></thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.songId} className="border-t border-[var(--line)] align-top">
                  <td className="py-1 pr-2 max-w-[180px] truncate">{r.name}</td>
                  <td className={`pr-2 whitespace-nowrap ${r.status === 'skip' ? 'text-[var(--accent)]' : r.status === 'same' ? 'text-[var(--muted)]' : ''}`}>{STATUS[r.status] ?? r.status}</td>
                  <td className="break-all">
                    {r.reason && <div className="text-[var(--accent)]">{r.reason}</div>}
                    {r.changes.map(([field, from, to], i) => (
                      <div key={i}>{field === 'path' ? '' : `${field}：`}<span className="text-[var(--muted)] line-through">{from || '（空）'}</span> → {to || '（空）'}</div>
                    ))}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
