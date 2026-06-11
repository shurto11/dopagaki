// fetch-feed.ts: YouTube Shortsのおすすめフィードから動画URLを収集する
//
// ssbrowseのchrome-data(YouTubeログイン済みプロファイル)からcookieを読み、
// 使い捨てプロファイルのheadless Chromiumに注入して /shorts を巡回する。
// chrome-dataの直接利用はssbrowse本体と競合するため、cookie取得時のみ短時間開く
// (ssbrowse起動中で開けない場合は前回キャッシュのcookieで続行)。
//
// 出力:
//   tmp/queue.json   {"urls": [...], "fetched_at": "..."}  既存キューに追記・重複排除
//   tmp/cookies.txt  Netscape形式(yt-dlp/mpv用)
//   tmp/cookies.json Playwright形式キャッシュ(chrome-dataが開けない時のフォールバック)
//
// 実行: ssbrowseのnode_modulesを借用(dopagaki/node_modules -> symlink)
//   ~/ssd/ssbrowse/node_modules/.bin/tsx scripts/fetch-feed.ts

import { chromium, type Cookie } from '@playwright/test';
import * as fs from 'fs';
import * as path from 'path';

const CHROME_DATA = '/home/shurto11/ssd/ssbrowse/chrome-data';
const OUT_DIR = path.resolve(__dirname, '..', 'tmp');
const QUEUE_PATH = path.join(OUT_DIR, 'queue.json');
const COOKIES_TXT = path.join(OUT_DIR, 'cookies.txt');
const COOKIES_JSON = path.join(OUT_DIR, 'cookies.json');
const TARGET_COUNT = 20;
const MAX_STEPS = 40;

async function readCookies(): Promise<Cookie[]> {
  try {
    const main = await chromium.launchPersistentContext(CHROME_DATA, {
      headless: true,
      args: ['--disable-gpu', '--no-first-run'],
    });
    const cookies = await main.cookies();
    await main.close();
    fs.writeFileSync(COOKIES_JSON, JSON.stringify(cookies));
    return cookies;
  } catch (e) {
    console.error(`chrome-dataを開けません(ssbrowse起動中?): ${(e as Error).message}`);
    if (fs.existsSync(COOKIES_JSON)) {
      console.error('前回キャッシュのcookieで続行します');
      return JSON.parse(fs.readFileSync(COOKIES_JSON, 'utf-8'));
    }
    throw e;
  }
}

// ssbrowse exportCookies相当(browser-controller.ts:710-723)
function writeNetscapeCookies(cookies: Cookie[]): void {
  const lines = ['# Netscape HTTP Cookie File'];
  for (const c of cookies) {
    const flag = c.domain.startsWith('.') ? 'TRUE' : 'FALSE';
    const secure = c.secure ? 'TRUE' : 'FALSE';
    const expires = Math.floor(c.expires >= 0 ? c.expires : 0);
    lines.push(`${c.domain}\t${flag}\t${c.path}\t${secure}\t${expires}\t${c.name}\t${c.value}`);
  }
  fs.writeFileSync(COOKIES_TXT, lines.join('\n') + '\n');
}

async function main() {
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const cookies = await readCookies();
  writeNetscapeCookies(cookies);
  console.error(`cookie ${cookies.length}件を書き出し`);

  const tmpDir = fs.mkdtempSync('/tmp/dopagaki-feed-');
  const browser = await chromium.launchPersistentContext(tmpDir, {
    headless: true,
    args: ['--disable-gpu', '--no-first-run', '--disable-blink-features=AutomationControlled', '--mute-audio'],
    ignoreDefaultArgs: ['--enable-automation'],
    userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
  });

  try {
    await browser.addCookies(cookies);
    const page = browser.pages()[0] || (await browser.newPage());

    await page.goto('https://www.youtube.com/shorts', { waitUntil: 'domcontentloaded', timeout: 30000 });
    // /shorts は最初のおすすめShortsへリダイレクトされる
    await page.waitForFunction(() => location.pathname.startsWith('/shorts/'), null, { timeout: 20000 });

    const ids: string[] = [];
    const seen = new Set<string>();
    let prevPath = '';
    for (let step = 0; step < MAX_STEPS && ids.length < TARGET_COUNT; step++) {
      const p = await page.evaluate(() => location.pathname);
      const id = p.match(/^\/shorts\/([\w-]+)/)?.[1];
      if (id && !seen.has(id)) {
        seen.add(id);
        ids.push(id);
        console.error(`#${ids.length} ${id}`);
      }
      prevPath = p;
      await page.keyboard.press('ArrowDown');
      try {
        await page.waitForFunction(
          (prev) => location.pathname !== prev,
          prevPath,
          { timeout: 8000 }
        );
      } catch {
        // 遷移しない場合はホイールスクロールで再試行
        await page.mouse.wheel(0, 900);
        await page.waitForTimeout(2000);
      }
    }

    if (ids.length === 0) {
      throw new Error('Shortsフィードから動画IDを取得できませんでした');
    }

    // 既存キューに追記(重複排除)。daemonのpopとのreadモディファイ競合は
    // 実行頻度が低く実害は再生重複程度なので許容する。
    let existing: string[] = [];
    try {
      existing = JSON.parse(fs.readFileSync(QUEUE_PATH, 'utf-8')).urls ?? [];
    } catch {}
    const existingIds = new Set(existing.map((u) => u.match(/shorts\/([\w-]+)/)?.[1]).filter(Boolean));
    const urls = existing.concat(
      ids.filter((id) => !existingIds.has(id)).map((id) => `https://www.youtube.com/shorts/${id}`)
    );
    const tmp = QUEUE_PATH + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify({ urls, fetched_at: new Date().toISOString() }, null, 1));
    fs.renameSync(tmp, QUEUE_PATH);
    console.log(`queue.json: ${urls.length}件 (新規${urls.length - existing.length}件)`);
  } finally {
    await browser.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
