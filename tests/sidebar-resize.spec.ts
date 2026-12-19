import { expect, test } from '@playwright/test';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { launchTauri } from './tauri-launch';

test('sidebar drag coalesces pointer events and reflows a long transcript live', async () => {
  await mkdir('.local', { recursive: true });
  const data = await mkdtemp(path.resolve('.local/resize-benchmark-'));
  await writeFile(path.join(data, 'settings.json'), JSON.stringify({
    autoAppUpdate: false, startup: { followLast: false, additional: [] },
  }));
  const desktop = await launchTauri({
    ...process.env, ENTROTECT_DATA_DIR: data, WEBVIEW2_USER_DATA_FOLDER: path.join(data, 'webview'),
  });
  try {
    const page = await desktop.firstWindow();
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.getByRole('button', { name: '展开项目侧栏' }).click();
    await expect(page.locator('.pane-handle-right')).toBeVisible();
    // Populate only this temporary webview. No history is stored or sent to an agent.
    await page.evaluate(() => {
      document.querySelector('.welcome')!.remove();
      const messages = document.querySelector<HTMLElement>('.messages')!;
      messages.hidden = false;
      const text = 'Test reflow in a long conversation. Including text, inlines, and code blocks. '.repeat(4);
      messages.innerHTML = Array.from({ length: 400 }, (_, i) =>
        '<article class="message assistant"><div class="message-heading">Local fixture ' + i +
        '</div><div class="message-body"><p>' + text + '</p><pre><code>let value = ' + i +
        '</code></pre></div></article>').join('');
      const chat = document.querySelector('.chat-scroll')!;
      chat.scrollTop = chat.scrollHeight;
    });
    for (const side of ['left', 'right']) {
      const report = await page.evaluate(async side => {
        const root = document.querySelector<HTMLElement>('.workspace-layout')!;
        const handle = document.querySelector<HTMLElement>('.pane-handle-' + side)!;
        const start = Math.round(handle.getBoundingClientRect().x + 4);
        const initial = handle.parentElement!.clientWidth;
        const frame = () => new Promise<number>(resolve => requestAnimationFrame(resolve));
        const send = (type: string, x: number) => handle.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerId: 41, pointerType: 'mouse', isPrimary: true,
          clientX: x, button: 0, buttons: type === 'pointerup' ? 0 : 1,
        }));
        send('pointerdown', start);
        await frame();
        let writes = 0;
        const observer = new MutationObserver(changes => { writes += changes.length; });
        observer.observe(root, { attributes: true, attributeFilter: ['style'] });
        const times = [await frame()];
        let applied = 0;
        let last = initial;
        for (let i = 0; i < 100; i++) {
          for (let j = 0; j < 10; j++) {
            const delta = Math.round(Math.sin((i + j / 10) / 9) * 39);
            send('pointermove', start + (side === 'left' ? delta : -delta));
          }
          times.push(await frame());
          const width = Number(handle.getAttribute('aria-valuenow'));
          if (width !== last) applied++;
          last = width;
        }
        observer.disconnect();
        const liveWidth = handle.parentElement!.clientWidth;
        send('pointerup', start);
        const dt = times.slice(1).map((t, i) => t - times[i]).sort((a, b) => a - b);
        return { side, writes, applied, liveWidth, last, p95Ms: dt[94], meanMs: (times[100] - times[0]) / 100 };
      }, side);
      // Check work per frame, not refresh rate, which varies by display and CI load.
      console.log(report);
      expect(report.liveWidth).toBe(report.last);
      expect(report.applied).toBeGreaterThan(40);
      expect(report.writes).toBeGreaterThan(0);
      expect(report.writes).toBeLessThanOrEqual(100);
    }
  } finally {
    await desktop.close();
  }
});
