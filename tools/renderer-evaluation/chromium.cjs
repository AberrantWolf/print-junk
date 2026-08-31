// Evaluation only. Never uses a signed-in browser profile or remote resources.
const fs = require('node:fs');
const { chromium } = require(process.env.PJ_PLAYWRIGHT || 'playwright');
(async () => {
  const [input, output] = process.argv.slice(2);
  const browser = await chromium.launch({ executablePath: process.env.PJ_CHROMIUM,
    headless: true });
  try {
    const page = await browser.newPage();
    await page.route('**/*', route => route.abort());
    await page.setContent(fs.readFileSync(input, 'utf8'));
    await page.emulateMedia({ media: 'print' });
    await page.evaluate(() => { window.PagedConfig = { auto: false }; });
    await page.addScriptTag({ content: fs.readFileSync(process.env.PJ_PAGEDJS, 'utf8') });
    await page.evaluate(async () => {
      await document.fonts.ready;
      await window.PagedPolyfill.preview();
    });
    await page.pdf({ path: output, width: '120mm', height: '180mm', preferCSSPageSize: true, printBackground: true,
      scale: 1, tagged: true, outline: true });
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
