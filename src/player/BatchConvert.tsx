import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { ConvertInfo, ConvertOptions, ConvertProgress, ConvertSummary, ExternalEncoder, Song } from '../types';
import { browseFolder, pickExternalEncoder, powerCancel, convertCancel, convertInfo, convertStart, onConvertDone, onConvertProgress, setExternalEncoders, shutdownNow } from '../lib/api';

const RATES = [44100, 48000, 88200, 96000, 192000, 32000, 22050];
const SHUTDOWN_SECONDS = 60;

/** 批次轉檔（P3-2）：多首一起轉、真實進度、可以取消、失敗逐一列出；完成後可選擇關機（有倒數可取消）。 */
export function BatchConvert({ songs, beforeShutdown }: { songs: Song[]; beforeShutdown?: () => Promise<void> }) {
  const [info, setInfo] = useState<ConvertInfo | null>(null);
  const [error, setError] = useState('');
  const [o, setO] = useState<ConvertOptions>({
    format: 'flac', outputDir: '', template: '', mode: 'single', normalize: 'replaygain', keepTags: true, keepCover: true,
  });
  const [batch, setBatch] = useState<number | null>(null);
  const [rows, setRows] = useState<Record<number, ConvertProgress>>({});
  const [summary, setSummary] = useState<ConvertSummary | null>(null);
  const [shutdownAfter, setShutdownAfter] = useState(false);
  const [countdown, setCountdown] = useState<number | null>(null);
  const [editExt, setEditExt] = useState<ExternalEncoder[] | null>(null);
  const batchRef = useRef<number | null>(null);
  // 後端開好工作就會發事件，可能比 convertStart 回傳批號還早到；這段時間的事件先存著，拿到批號再補上
  const startingRef = useRef(false);
  const earlyRef = useRef<{ progress: ConvertProgress[]; done: ConvertSummary[] }>({ progress: [], done: [] });
  const shutdownRef = useRef(false);
  shutdownRef.current = shutdownAfter;

  function finish(s: ConvertSummary) {
    if (s.batch !== batchRef.current) return;
    setSummary(s); setBatch(null); batchRef.current = null;
    if (shutdownRef.current && !s.cancelled) setCountdown(SHUTDOWN_SECONDS);
  }

  useEffect(() => { convertInfo().then((i) => { setInfo(i); setO((cur) => ({ ...cur, workers: i.defaultWorkers })); }).catch((e) => setError(String(e))); }, []);
  useEffect(() => {
    const offs = [
      onConvertProgress((p) => {
        if (startingRef.current) { earlyRef.current.progress.push(p); return; }
        if (p.batch === batchRef.current) setRows((cur) => ({ ...cur, [p.index]: p }));
      }),
      onConvertDone((s) => {
        if (startingRef.current) { earlyRef.current.done.push(s); return; }
        finish(s);
      }),
    ];
    return () => { offs.forEach((p) => p.then((off) => off())); };
  }, []);
  useEffect(() => {
    if (countdown === null) return;
    if (countdown <= 0) {
      setCountdown(null);
      // 跟排程的關機一樣，先把播放進度與佇列寫好再關機
      void (async () => {
        try { await beforeShutdown?.(); } catch { /* 寫不了也照樣關機，使用者已經等了 60 秒 */ }
        await shutdownNow();
      })().catch((e) => setError(String(e)));
      return;
    }
    const t = setTimeout(() => setCountdown((c) => (c === null ? null : c - 1)), 1000);
    return () => clearTimeout(t);
  }, [countdown]);

  if (error && !info) return <div className="p-6 text-sm text-[var(--accent)]">{error}</div>;
  if (!info) return <div className="p-6 text-sm text-[var(--muted)]">讀取中…</div>;
  if (!info.ffmpeg) return <div className="p-6 text-sm">這台電腦找不到 ffmpeg，無法轉檔。裝好並放進 PATH 後再打開這個畫面。</div>;

  const fmt = info.formats.find((f) => f.key === o.format);
  const external = o.format.startsWith('ext:');
  const lossless = !!fmt?.lossless;
  const set = (patch: Partial<ConvertOptions>) => setO((cur) => ({ ...cur, ...patch }));
  const num = (v: string) => (v.trim() === '' ? null : Number(v));
  const list = Object.values(rows).sort((a, b) => a.index - b.index);
  const done = list.filter((r) => r.state === 'done').length;
  const overall = list.length ? list.reduce((n, r) => n + (r.state === 'done' ? 100 : r.state === 'running' ? r.percent : 0), 0) / list.length : 0;

  const start = async () => {
    setError(''); setSummary(null); setRows({});
    earlyRef.current = { progress: [], done: [] };
    startingRef.current = true;
    try {
      const [b] = await convertStart(songs.filter((s) => s.id > 0).map((s) => s.id), { ...o, shutdownAfter });
      batchRef.current = b; setBatch(b);
      const early = earlyRef.current;
      startingRef.current = false;
      const mine = early.progress.filter((p) => p.batch === b);
      if (mine.length) setRows((cur) => { const next = { ...cur }; for (const p of mine) next[p.index] = p; return next; });
      const done = early.done.find((d) => d.batch === b);
      if (done) finish(done);
    } catch (e) {
      startingRef.current = false;
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="p-6 max-w-3xl space-y-3 text-sm">
      <h2 className="text-[26px] font-bold">轉檔</h2>
      <p className="text-[var(--muted)]">{songs.length ? `已選 ${songs.length} 首。` : '先在清單選歌（可以多選），或在歌上按右鍵選「轉檔」。'}</p>
      <fieldset disabled={batch !== null} className="space-y-3">
        <div className="flex flex-wrap gap-3 items-center">
          <label className="flex items-center gap-2">格式
            <select className="field w-auto" value={o.format} onChange={(e) => set({ format: e.target.value })}>
              {info.formats.map((f) => <option key={f.key} value={f.key}>{f.label}</option>)}
              {info.externals.map((x) => <option key={x.name} value={`ext:${x.name}`}>{x.name}（外部編碼器）</option>)}
            </select>
          </label>
          {!lossless && !external && o.format !== 'ogg' && (
            <label className="flex items-center gap-2">位元率
              <select className="field w-auto" value={o.bitrateKbps ?? ''} onChange={(e) => set({ bitrateKbps: num(e.target.value) })}>
                <option value="">預設</option>
                {[96, 128, 160, 192, 256, 320].map((b) => <option key={b} value={b}>{b} kbps</option>)}
              </select>
            </label>
          )}
          {o.format === 'ogg' && (
            <label className="flex items-center gap-2">品質
              <select className="field w-auto" value={o.quality ?? ''} onChange={(e) => set({ quality: num(e.target.value) })}>
                <option value="">預設（6）</option>
                {[2, 4, 5, 6, 7, 8, 10].map((q) => <option key={q} value={q}>{q}</option>)}
              </select>
            </label>
          )}
          {o.format === 'flac' && (
            <label className="flex items-center gap-2">壓縮等級
              <select className="field w-auto" value={o.flacLevel ?? ''} onChange={(e) => set({ flacLevel: num(e.target.value) })}>
                <option value="">預設（5）</option>
                {[0, 2, 5, 8, 12].map((q) => <option key={q} value={q}>{q}</option>)}
              </select>
            </label>
          )}
        </div>
        <div className="flex flex-wrap gap-3 items-center">
          <label className="flex items-center gap-2">取樣率
            <select className="field w-auto" value={o.sampleRate ?? ''} onChange={(e) => set({ sampleRate: num(e.target.value) })}>
              <option value="">不變</option>
              {RATES.map((r) => <option key={r} value={r}>{r / 1000} kHz</option>)}
            </select>
          </label>
          {(lossless || external) && (
            <label className="flex items-center gap-2">位元深度
              <select className="field w-auto" value={o.bitDepth ?? ''} onChange={(e) => set({ bitDepth: num(e.target.value) })}>
                <option value="">不變</option><option value="16">16 bit</option><option value="24">24 bit</option>
              </select>
            </label>
          )}
          <label className="flex items-center gap-2">聲道
            <select className="field w-auto" value={o.channels ?? ''} onChange={(e) => set({ channels: num(e.target.value) })}>
              <option value="">不變</option><option value="2">立體聲</option><option value="1">單聲道</option>
            </select>
          </label>
          <label className="flex items-center gap-2">同時轉
            <input className="field w-16 num" value={o.workers ?? ''} onChange={(e) => set({ workers: num(e.target.value) })} /> 首
          </label>
        </div>
        <div className="flex gap-2 items-center">
          <input className="field" placeholder="輸出資料夾" value={o.outputDir} onChange={(e) => set({ outputDir: e.target.value })} />
          <button type="button" className="round w-auto px-3 text-xs" onClick={async () => { const d = await browseFolder().catch(() => null); if (d) set({ outputDir: d }); }}>選擇…</button>
        </div>
        <div className="flex flex-wrap gap-3 items-center">
          <label className="flex items-center gap-2">輸出
            <select className="field w-auto" value={o.mode} onChange={(e) => set({ mode: e.target.value as ConvertOptions['mode'], normalize: e.target.value !== 'single' && o.normalize === 'loudnorm' ? 'replaygain' : o.normalize })}>
              <option value="single">一首一個檔案</option>
              <option value="perFolder">同資料夾合併成一個檔案＋CUE</option>
              <option value="all">全部合併成一個檔案＋CUE</option>
            </select>
          </label>
          <label className="flex items-center gap-2">正規化
            <select className="field w-auto" value={o.normalize} onChange={(e) => set({ normalize: e.target.value as ConvertOptions['normalize'] })}>
              <option value="replaygain">寫 ReplayGain 標籤（不改聲音）</option>
              <option value="loudnorm" disabled={o.mode !== 'single'}>用 loudnorm 直接改音量（−18 LUFS）</option>
              <option value="none">不做</option>
            </select>
          </label>
        </div>
        {o.mode === 'single' && (
          <input className="field font-mono" placeholder="檔名範本（空白＝原檔名），例如 %albumartist%\%album%\%track% - %title%" value={o.template} onChange={(e) => set({ template: e.target.value })} />
        )}
        <div className="flex flex-wrap gap-4">
          <label className="flex items-center gap-1"><input type="checkbox" checked={o.keepTags} onChange={(e) => set({ keepTags: e.target.checked })} />保留標籤</label>
          <label className="flex items-center gap-1"><input type="checkbox" checked={o.keepCover} onChange={(e) => set({ keepCover: e.target.checked })} />保留封面</label>
          <label className="flex items-center gap-1"><input type="checkbox" checked={shutdownAfter} onChange={(e) => setShutdownAfter(e.target.checked)} />全部完成後關機（先倒數 {SHUTDOWN_SECONDS} 秒，可以取消）</label>
        </div>
        <p className="text-xs text-[var(--muted)]">已經有同名檔案時整批不開始，也不會覆蓋。WMA 寫不了標籤與封面。loudnorm 用線性雙次：先量一次再轉，所以比較慢。</p>
      </fieldset>
      <div className="flex gap-2">
        <button type="button" className="round w-auto px-4" disabled={batch !== null || !songs.length || !o.outputDir.trim()} onClick={() => void start()}>開始轉檔</button>
        {batch !== null && <button type="button" className="round w-auto px-4 text-[var(--accent)] border-[var(--accent)]" onClick={() => { void convertCancel(batch); }}>取消</button>}
        <button type="button" className="round w-auto px-3 text-xs" disabled={batch !== null} onClick={() => setEditExt(editExt ? null : info.externals)}>外部編碼器…</button>
      </div>
      {error && <p className="text-[var(--accent)] break-all">{error}</p>}
      {/* 掛在 body 上：使用者切到別的畫面時這個元件是藏起來的，倒數還是要看得到、取消得了 */}
      {countdown !== null && createPortal(
        <div className="fixed top-3 left-1/2 -translate-x-1/2 z-50 bg-[var(--row)] border border-[var(--accent)] p-3 flex items-center gap-3 text-sm" role="alertdialog" aria-label="轉檔完成後關機">
          <span>批次轉檔完成，{countdown} 秒後關機。</span>
          <button type="button" className="round w-auto px-4" onClick={() => { setCountdown(null); setShutdownAfter(false); powerCancel().catch(() => {}); }}>取消關機</button>
        </div>,
        document.body,
      )}
      {(batch !== null || list.length > 0) && (
        <div className="space-y-1">
          <div>完成 {done}／{list.length || '…'} 首{batch !== null ? `，整體 ${overall.toFixed(0)}%` : ''}</div>
          <div className="h-1 bg-[var(--line)]"><div className="h-1 bg-[var(--accent)]" style={{ width: `${overall}%` }} /></div>
          <ul className="text-xs max-h-64 overflow-y-auto">
            {list.map((r) => (
              <li key={r.index} className="flex gap-2 border-t border-[var(--line)] py-1">
                <span className="w-16 shrink-0">{r.state === 'running' ? `${r.percent.toFixed(0)}%` : r.state === 'done' ? '完成' : r.state === 'failed' ? '失敗' : r.state === 'cancelled' ? '已取消' : '排隊'}</span>
                <span className="truncate flex-1">{r.name}</span>
                {r.message && <span className={r.state === 'done' ? 'text-[var(--muted)]' : 'text-[var(--accent)]'}>{r.message}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
      {summary && <p>{summary.cancelled ? '已取消。' : '轉完了。'}成功 {summary.done}／{summary.total}，失敗 {summary.failed.length}。</p>}
      {editExt && <ExternalEditor list={editExt} onSave={async (next) => {
        try { await setExternalEncoders(next); setInfo(await convertInfo()); setEditExt(null); }
        catch (e) { setError(e instanceof Error ? e.message : String(e)); }
      }} onClose={() => setEditExt(null)} />}
    </div>
  );
}

function ExternalEditor({ list, onSave, onClose }: { list: ExternalEncoder[]; onSave: (l: ExternalEncoder[]) => void; onClose: () => void }) {
  const [rows, setRows] = useState<ExternalEncoder[]>(list.length ? list : [{ name: 'APE', ext: 'ape', path: '', args: '"%input%" "%output%" -c2000' }]);
  const [err, setErr] = useState('');
  const upd = (i: number, patch: Partial<ExternalEncoder>) => setRows((cur) => cur.map((r, k) => (k === i ? { ...r, ...patch } : r)));
  return (
    <div className="border border-[var(--line-strong)] p-3 space-y-2">
      <div className="text-xs text-[var(--muted)]">ffmpeg 不能編碼的格式（APE、MPC…）可以交給你自己裝的命令列編碼器：先由 ffmpeg 解成 WAV，再執行這個程式。程式要用「選擇程式」挑，參數要有 %input% 與 %output%。命令列殼層（cmd、PowerShell 之類）不能用。這些程式會用你的權限執行，只填你信任的程式。</div>
      {rows.map((r, i) => (
        <div key={i} className="grid grid-cols-[80px_60px_1fr_1fr_auto] gap-2">
          <input className="field" placeholder="名稱" value={r.name} onChange={(e) => upd(i, { name: e.target.value })} />
          <input className="field" placeholder="副檔名" value={r.ext} onChange={(e) => upd(i, { ext: e.target.value })} />
          {/* 程式只能用檔案對話框選（後端記住是你親手選的），不能直接打字或由網頁內容指定 */}
          <button type="button" className="field text-left truncate" title={r.path || '選擇程式'} onClick={async () => {
            try { const p = await pickExternalEncoder(); if (p) upd(i, { path: p }); } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
          }}>{r.path || '選擇程式（.exe）…'}</button>
          <input className="field font-mono" placeholder="參數" value={r.args} onChange={(e) => upd(i, { args: e.target.value })} />
          <button type="button" className="text-xs text-[var(--muted)]" onClick={() => setRows(rows.filter((_, k) => k !== i))}>刪除</button>
        </div>
      ))}
      {err && <p className="text-xs text-[var(--accent)]">{err}</p>}
      <div className="flex gap-2">
        <button type="button" className="round w-auto px-3 text-xs" onClick={() => setRows([...rows, { name: '', ext: '', path: '', args: '"%input%" "%output%"' }])}>新增</button>
        <button type="button" className="round w-auto px-3 text-xs" onClick={() => onSave(rows)}>儲存</button>
        <button type="button" className="text-xs text-[var(--muted)]" onClick={onClose}>取消</button>
      </div>
    </div>
  );
}
