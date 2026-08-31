// Evaluation only. Never uses a signed-in browser profile or remote resources.
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.PJ_PLAYWRIGHT || 'playwright');
(async () => {
  const [input, output] = process.argv.slice(2);
  const browser = await chromium.launch({ executablePath: process.env.PJ_CHROMIUM,
    headless: true });
  try {
    for (let run = 0; run < Number(process.env.PJ_REPEATS || '1'); run++) {
    const started = performance.now();
    const page = await browser.newPage({ serviceWorkers: 'block' });
    const root = fs.realpathSync(path.dirname(input));
    let blocked = 0;
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      if (url.origin === 'https://job.invalid') {
        const candidate = path.resolve(root, '.' + decodeURIComponent(url.pathname));
        if (candidate.startsWith(root + path.sep) && fs.existsSync(candidate)) {
          const real = fs.realpathSync(candidate);
          if (real.startsWith(root + path.sep)) return route.fulfill({ path: real });
        }
      }
      blocked++;
      return route.abort();
    });
    await page.goto('https://job.invalid/' + encodeURIComponent(path.basename(input)));
    await page.emulateMedia({ media: 'print' });
    await page.evaluate(() => { window.PagedConfig = { auto: false }; });
    await page.addScriptTag({ content: fs.readFileSync(process.env.PJ_PAGEDJS, 'utf8') });
    await page.evaluate(async () => {
      await document.fonts.ready;
      await window.PagedPolyfill.preview();
    });
    await page.pdf({ path: output, width: '120mm', height: '180mm', preferCSSPageSize: true, printBackground: true,
      scale: 1, tagged: true, outline: true });
    console.log(JSON.stringify({ run, render_seconds: (performance.now() - started) / 1000, blocked_resources: blocked }));
    await page.close();
    }
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
