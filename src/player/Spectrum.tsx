import { useEffect, useRef } from 'react';
import { playerSpectrum } from '../lib/api';
import { decayPeaks } from './spectrumMath';

/** 頻譜（P3-5）：約 30 fps 向後端要 32 或 64 個頻帶畫在 canvas 上；暫停、視窗縮到系統匣時不畫。 */
export function Spectrum({ active, bands = 32, width = 160, height = 28 }: { active: boolean; bands?: 32 | 64; width?: number; height?: number }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const peaks = useRef<number[]>([]);
  useEffect(() => {
    const c = canvas.current;
    const ctx = c?.getContext('2d');
    if (!c || !ctx) return;
    const clear = () => ctx.clearRect(0, 0, c.width, c.height);
    if (!active) { clear(); peaks.current = []; return; }
    let alive = true;
    let busy = false;
    let last = 0;
    let raf = 0;
    const frame = (t: number) => {
      if (!alive) return;
      raf = requestAnimationFrame(frame);
      if (busy || t - last < 33 || document.hidden) return;
      last = t;
      busy = true;
      playerSpectrum(bands).then((levels) => {
        if (!alive) return;
        peaks.current = decayPeaks(peaks.current, levels, 0.02);
        clear();
        const w = c.width / levels.length;
        // canvas 不吃 CSS 變數，從目前主題取實際顏色
        const css = getComputedStyle(c);
        ctx.fillStyle = css.getPropertyValue('--accent').trim() || '#e23b2f';
        levels.forEach((v, i) => { const h = Math.max(1, v * c.height); ctx.fillRect(i * w + 1, c.height - h, Math.max(1, w - 2), h); });
        ctx.fillStyle = css.getPropertyValue('--ink').trim() || '#f4f0e8';
        peaks.current.forEach((p, i) => { if (p > 0.02) ctx.fillRect(i * w + 1, c.height - p * c.height, Math.max(1, w - 2), 1); });
      }).catch(() => {}).finally(() => { busy = false; });
    };
    raf = requestAnimationFrame(frame);
    return () => { alive = false; cancelAnimationFrame(raf); clear(); };
  }, [active, bands]);
  return <canvas ref={canvas} width={width} height={height} className="shrink-0" aria-label="頻譜" />;
}
