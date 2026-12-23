// Makes the pictures of the web page for the README. Run it through demo.py, which starts the fleet:
//
//   export PLAYWRIGHT=/path/to/node_modules/playwright-core CHROME=/path/to/chrome
//   scripts/demo/demo.py node scripts/demo/record.mjs tour|phone|stills
//
// Needs Playwright, ffmpeg, and Python with Pillow. The files go to docs/media.
import { createRequire } from "node:module";
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT ?? "playwright-core");
const PORT = Number(process.env.SEEBECK_DEMO_PORT ?? 8099);
const SITE = `http://127.0.0.1:${PORT}`;
const MEDIA = new URL("../../docs/media/", import.meta.url).pathname;
const FRAMES = mkdtempSync(join(tmpdir(), "seebeck-frames-"));

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const event = (name) => fetch(`http://127.0.0.1:${PORT + 1}/${name}`);
function run(command, ...args) {
  const { status, error } = spawnSync(command, args, { stdio: "inherit" });
  if (status !== 0) throw error ?? new Error(`${command} ended with ${status}`);
}

/** Frames as an animated WebP. Equal frames become one that stays longer, at most `longest` ms. */
function animate(frames, target, width, longest) {
  writeFileSync(join(FRAMES, "list.json"), JSON.stringify(frames));
  run("python3", "-c", `
import json, sys
from PIL import Image, ImageChops
folder, target, width, longest = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
images, times = [], []
for path, ms in json.load(open(folder + "/list.json")):
    image = Image.open(path).convert("RGB")
    image = image.resize((width, round(image.height * width / image.width)), Image.LANCZOS)
    if images and max(high for _, high in ImageChops.difference(image, images[-1]).getextrema()) < 24:
        times[-1] += ms
    else:
        images.append(image); times.append(ms)
images[0].save(target, save_all=True, append_images=images[1:], duration=[min(longest, t) for t in times], loop=0, quality=72, method=6, minimize_size=True)
print(target, len(images), "frames", sum(min(longest, t) for t in times) / 1000, "s")
`, FRAMES, target, String(width), String(longest));
}

const still = (png, name, ...change) => run("magick", png, ...change, "-quality", "88", join(MEDIA, name));

async function open(browser, size, signIn = true) {
  const page = await browser.newPage(size);
  await page.goto(SITE);
  if (signIn) {
    await page.click("[data-action=signIn]");
    await page.fill("input[autocomplete=username]", "admin");
    await page.fill("input[type=password]", "demo-password-123");
    await page.keyboard.press("Enter");
    await page.waitForSelector("[data-action=signOut]");
  }
  await page.selectOption("[data-action=refresh], select:has(option[value='5'])", "5").catch(() => {});
  await page.waitForSelector("#chart1 svg");
  return page;
}

/** Back to the usual waiting times, which demo.py has shortened. */
const usualLimits = (page) => page.evaluate(async () => {
  const { alarms } = await (await fetch("/api/v1/settings")).json();
  alarms.gpu_temp.for_sec = 120;
  alarms.disk_used_pct.for_sec = 60;
  await fetch("/api/v1/settings/alarms", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(alarms),
  });
});

const alarm = (page, text) => page.locator(".kpi-card", { hasText: "Active alarms" }).filter({ hasText: text }).waitFor({ timeout: 60_000 });
const glide = (page, top, ms = 700) => page.evaluate(([to, time]) => new Promise((done) => {
  const box = [document.scrollingElement, ...document.querySelectorAll("*")].find((e) => e.scrollHeight > e.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(e).overflowY)) ?? document.scrollingElement;
  const from = box.scrollTop, start = performance.now();
  requestAnimationFrame(function step(now) {
    const p = Math.min(1, (now - start) / time);
    box.scrollTop = from + (to - from) * (p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2);
    p < 1 ? requestAnimationFrame(step) : done();
  });
}), [top, ms]);
/** Where to scroll to, so that this part is at the top of the page. */
const topOf = (page, selector, space = 14) => page.evaluate(([s, gap]) => {
  const e = document.querySelector(s);
  const box = [document.scrollingElement, ...document.querySelectorAll("*")].find((x) => x.scrollHeight > x.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(x).overflowY)) ?? document.scrollingElement;
  const top = box === document.scrollingElement ? 0 : box.getBoundingClientRect().top;
  return Math.min(box.scrollHeight - box.clientHeight, box.scrollTop + e.getBoundingClientRect().top - top - gap);
}, [selector, space]);

async function tour(browser) {
  const page = await open(browser, { viewport: { width: 1600, height: 1000 } });
  await page.evaluate(() => {
    const arrow = document.createElement("div");
    arrow.style.cssText = "position:fixed;left:0;top:0;z-index:99999;pointer-events:none;width:22px;height:22px;transform:translate(700px,560px)";
    arrow.innerHTML = '<svg viewBox="0 0 22 22"><path d="M3 2l14 8-6 1.5L8 18z" fill="#fff" stroke="#111" stroke-width="1.4"/></svg>';
    document.documentElement.append(arrow);
    addEventListener("mousemove", (e) => (arrow.style.transform = `translate(${e.clientX}px,${e.clientY}px)`), true);
  });
  let mouse = [700, 560];
  await page.mouse.move(...mouse);
  const go = async (target) => {
    const box = await target.boundingBox();
    const to = [box.x + Math.min(box.width / 2, 40), box.y + box.height / 2];
    for (let i = 1; i <= 20; i++) {
      const p = i / 20, q = p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2;
      await page.mouse.move(mouse[0] + (to[0] - mouse[0]) * q, mouse[1] + (to[1] - mouse[1]) * q);
      await sleep(22);
    }
    mouse = to;
  };
  const click = async (target) => { await go(target); await sleep(150); await target.click(); };

  const shots = [];
  const cdp = await page.context().newCDPSession(page);
  cdp.on("Page.screencastFrame", ({ data, metadata, sessionId }) => {
    const path = join(FRAMES, `${String(shots.length).padStart(5, "0")}.jpg`);
    writeFileSync(path, Buffer.from(data, "base64"));
    shots.push([path, metadata.timestamp * 1000]);
    cdp.send("Page.screencastFrameAck", { sessionId }).catch(() => {});
  });
  const cuts = [];
  const cut = async (work) => { const from = Date.now(); await work(); cuts.push([from, Date.now()]); };
  await cdp.send("Page.startScreencast", { format: "jpeg", quality: 100, everyNthFrame: 1 });

  await sleep(2500);
  await glide(page, await topOf(page, "section:has([data-live=disks])"), 900);
  await sleep(3000);
  await event("gpu_hot");
  await glide(page, 1e4, 700);
  await sleep(2500);
  await glide(page, 0, 900);
  await alarm(page, "Critical");
  await sleep(2600);
  await click(page.locator("[data-live=hosts] tbody tr", { hasText: "atlas" }).locator("button, a").first());
  await sleep(2800);
  const red = join(FRAMES, "still.png");
  await page.screenshot({ path: red });
  await click(page.locator("[data-view=alerts]"));
  await sleep(2800);
  await cut(async () => {
    await click(page.locator("[data-view=settings]"));
    await sleep(2600);
    await click(page.getByText("Email", { exact: true }));
    await sleep(2400);
  });
  await event("gpu_cool");
  await click(page.locator("[data-view=dashboard]"));
  await sleep(500);
  await click(page.getByText("Clear filters"));
  await alarm(page, "OK");
  await sleep(2500);
  await cdp.send("Page.stopScreencast");
  const end = Date.now();

  const frames = shots.map(([path, at], i) => [path, Math.max(1, (shots[i + 1]?.[1] ?? end) - at), at]);
  const list = join(FRAMES, "list.txt");
  writeFileSync(list, frames.map(([path, ms]) => `file '${path}'\nduration ${(ms / 1000).toFixed(4)}\n`).join(""));
  run("ffmpeg", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", list, "-vf", "fps=25,format=yuv420p",
    "-c:v", "libx264", "-preset", "slow", "-crf", "24", "-movflags", "+faststart", join(MEDIA, "tour.mp4"));
  const kept = frames.filter(([, , at]) => !cuts.some(([from, to]) => at >= from && at < to));
  const slower = [];
  for (const [path, ms] of kept) {  // About 16 frames a second are enough for the small one.
    if (slower.length && slower.at(-1)[1] < 60) slower[slower.length - 1] = [path, slower.at(-1)[1] + ms];
    else slower.push([path, ms]);
  }
  animate(slower.map(([path, ms]) => [path, Math.round(ms)]), join(MEDIA, "tour.webp"), 1200, 2200);
  still(red, "tour-still.webp", "-resize", "1200x");
}

async function phone(browser) {
  const page = await open(browser, { viewport: { width: 360, height: 554 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true }, false);
  const frames = [];
  const shoot = async (ms) => {
    const path = join(FRAMES, `p${String(frames.length).padStart(4, "0")}.png`);
    await page.screenshot({ path });
    frames.push([path, ms]);
  };
  const scroll = async (from, to, set) => {
    for (let i = 1; i <= 16; i++) {
      const p = i / 16;
      await set(from + (to - from) * (p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2));
      await shoot(40);
    }
  };
  const down = (top) => glide(page, top, 0);
  const side = (left) => page.evaluate((x) => { document.querySelector("[data-live=gpus]").scrollLeft = x; }, left);
  await shoot(1800);
  await event("gpu_hot");
  for (const text of ["", "Critical"]) {
    if (text) await alarm(page, text); else await sleep(6_000);
    await shoot(text ? 2200 : 900);
  }
  const gpus = await topOf(page, "section:has([data-live=gpus])"), disks = await topOf(page, "section:has([data-live=disks])");
  await scroll(0, gpus, down);
  await shoot(900);
  await scroll(0, 170, side);
  await shoot(2200);
  await scroll(gpus, disks, down);
  await shoot(2400);
  await event("gpu_cool");
  await scroll(disks, 0, down);
  await alarm(page, "OK");
  await shoot(2200);
  animate(frames, join(MEDIA, "tour-phone.webp"), 720, 2400);
}

async function stills(browser) {
  const wide = await open(browser, { viewport: { width: 1060, height: 1000 }, deviceScaleFactor: 2 });
  const small = await browser.newPage({ viewport: { width: 390, height: 744 }, deviceScaleFactor: 2, isMobile: true });
  const png = (name) => join(FRAMES, name + ".png");
  await event("disk_full");
  await alarm(wide, "Critical");
  await sleep(6000);
  const panel = (page) => page.locator(".panel", { has: page.locator("[data-live=disks]") }).screenshot({ path: png("disks") });
  await panel(wide);
  still(png("disks"), "disks.webp");
  await small.goto(SITE);
  await small.waitForSelector("[data-live=disks] table");
  await panel(small);
  still(png("disks"), "disks-phone.webp");
  await event("gpu_hot");
  await sleep(35_000);
  await small.reload();
  await small.waitForSelector("[data-live=disks] table");
  await sleep(500);
  await small.screenshot({ path: png("phone") });
  still(png("phone"), "phone.webp");
  await usualLimits(wide);
  await wide.reload();
  await wide.click("[data-view=settings]");
  await wide.waitForSelector("[name='disk_used_pct.for_sec']");
  const cards = wide.locator(".card-box"), first = await cards.nth(0).boundingBox(), last = await cards.nth(8).boundingBox();
  const clip = { x: first.x - 8, y: first.y - 8, width: last.x + last.width - first.x + 16, height: last.y + last.height - first.y + 16 };
  await wide.screenshot({ path: png("limits"), fullPage: true, clip });
  still(png("limits"), "limits.webp");
}

const browser = await chromium.launch({ executablePath: process.env.CHROME });
try {
  await { tour, phone, stills }[process.argv[2]](browser);
} finally {
  await browser.close();
  rmSync(FRAMES, { recursive: true });
}
