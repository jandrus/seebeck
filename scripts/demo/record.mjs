// Makes the pictures of the web page for the README. Run it through demo.py, which starts the fleet:
//
//   export PLAYWRIGHT=/path/to/node_modules/playwright-core CHROME=/path/to/chrome
//   scripts/demo/demo.py node scripts/demo/record.mjs tour|phone|stills|limits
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
images[0].save(target, save_all=True, append_images=images[1:], duration=[min(longest, t) for t in times], loop=0, quality=72, method=4, minimize_size=True)
print(target, len(images), "frames", sum(min(longest, t) for t in times) / 1000, "s")
`, FRAMES, target, String(width), String(longest));
}

const still = (png, name, ...change) => run("magick", png, ...change, "-quality", "88", join(MEDIA, name));

const LOOK = { locale: "en-US", timezoneId: "UTC" };
const PHONE = { ...LOOK, viewport: { width: 360, height: 780 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true };

async function open(browser, look, signIn = true) {
  const page = await browser.newPage({ ...LOOK, ...look });
  await page.goto(SITE);
  if (signIn) {
    await page.click("[data-action=signIn]");
    await page.fill("input[autocomplete=username]", "admin");
    await page.fill("input[type=password]", "demo-password-123");
    await page.keyboard.press("Enter");
    await page.waitForSelector(".account-btn");
    await page.mouse.move(0, 500);  // Off the button, which would look touched.
  }
  await page.selectOption("[data-change=refreshEvery]", "5");
  await page.waitForSelector("#chart1 svg");
  return page;
}

/** Back to the usual waiting times, which demo.py has shortened, and own limits for one GPU. */
const usualLimits = (page) => page.evaluate(async () => {
  const { host_alarms } = await (await fetch("/api/v1/settings")).json();
  for (const { node_id, host, revision, policy, devices } of host_alarms) {
    policy.gpu_temp.for_sec = 120;
    policy.disk_used_pct.for_sec = 60;
    const hot = host === "atlas" ? devices.filter((d) => d.name.startsWith("GPU 1 ")) : [];
    const own = { gpu_temp: { enabled: true, warn: 85, crit: 92, for_sec: 120 } };
    await fetch(`/api/v1/nodes/${node_id}/alarms`, {
      method: "PUT", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ revision, policy, devices: hot.map(({ id }) => ({ id, own })) }),
    });
  }
});

/** Waits until the menu counts this many alerts. */
const alerts = (page, count) => page.waitForFunction(
  (n) => Number(document.querySelector(".rail-badge")?.textContent ?? 0) === n, count, { timeout: 60_000 });
const glide = (page, top, ms = 700) => page.evaluate(([to, time]) => new Promise((done) => {
  const box = [document.scrollingElement, ...document.querySelectorAll("*")].find((e) => e.scrollHeight > e.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(e).overflowY)) ?? document.scrollingElement;
  const from = box.scrollTop, start = performance.now();
  requestAnimationFrame(function step(now) {
    const p = Math.min(1, (now - start) / time);
    box.scrollTop = from + (to - from) * (p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2);
    p < 1 ? requestAnimationFrame(step) : done();
  });
}), [top, ms]);
/** Where to scroll to, so that this part is at the top of the page, below the filters that stay in view. */
const topOf = (page, selector, space = 14) => page.evaluate(([s, gap]) => {
  const e = document.querySelector(s), bar = document.querySelector("[data-live=filters]");
  const box = [document.scrollingElement, ...document.querySelectorAll("*")].find((x) => x.scrollHeight > x.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(x).overflowY)) ?? document.scrollingElement;
  const top = box === document.scrollingElement ? 0 : box.getBoundingClientRect().top;
  const covered = bar && getComputedStyle(bar).position === "sticky" ? bar.offsetHeight : 0;
  return Math.min(box.scrollHeight - box.clientHeight, box.scrollTop + e.getBoundingClientRect().top - top - covered - gap);
}, [selector, space]);
const GPUS = "section:has(> [data-live=gpus])", DISKS = "section:has(> [data-live=disks])", GPU_CHARTS = "[data-live=gpuCharts]";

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
  const move = async (to, steps = 20) => {
    const [x, y] = mouse;
    for (let i = 1; i <= steps; i++) {
      const p = i / steps, q = p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2;
      await page.mouse.move(x + (to[0] - x) * q, y + (to[1] - y) * q);
      await sleep(22);
    }
    mouse = to;
  };
  const go = async (target) => {
    const box = await target.boundingBox();
    await move([box.x + Math.min(box.width / 2, 40), box.y + box.height / 2]);
  };
  /** Moves the pointer through a chart, so that its marker shows the readings of each time. */
  const read = async (chart, from, to) => {
    const box = await page.locator(chart).boundingBox();
    await move([box.x + box.width * from, box.y + box.height * 0.45]);
    await move([box.x + box.width * to, box.y + box.height * 0.45], 70);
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
  await glide(page, await topOf(page, DISKS), 900);
  await sleep(2600);
  await event("gpu_hot");
  await glide(page, 0, 900);
  await alerts(page, 1);
  await sleep(2600);
  await click(page.locator("[data-live=hosts] tbody tr", { hasText: "atlas" }).locator("button, a").first());
  await page.waitForSelector("[data-live=gpuCharts] svg");
  await sleep(2400);
  await click(page.locator(".kpi-card", { hasText: "Hottest GPU" }));
  await sleep(2400);
  await click(page.locator(".limits-dialog [data-do=cancel]"));
  await sleep(500);
  await click(page.locator("[data-window='15m']"));
  await sleep(900);
  await glide(page, await topOf(page, GPUS), 900);
  await sleep(1200);
  await read("[data-live=gpuCharts] svg >> nth=0", 0.35, 0.9);
  await sleep(2400);
  const red = join(FRAMES, "still.png");
  await page.screenshot({ path: red });
  await cut(async () => {
    await click(page.locator("#rail [data-view=alerts]"));
    await sleep(2600);
    await click(page.locator("#rail [data-view=settings]"));
    await sleep(2600);
    await click(page.getByText("Email", { exact: true }));
    await sleep(2400);
  });
  await event("gpu_cool");
  await click(page.locator("#rail [data-view=dashboard]"));
  await sleep(500);
  await alerts(page, 0);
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
  animate(slower.map(([path, ms]) => [path, Math.round(ms)]), join(MEDIA, "tour.webp"), 1200, 1900);
  still(red, "tour-still.webp", "-resize", "1200x");
}

async function phone(browser) {
  const page = await open(browser, { ...PHONE, viewport: { width: 360, height: 640 } }, false);
  const frames = [];
  const shoot = async (ms) => {
    const path = join(FRAMES, `p${String(frames.length).padStart(4, "0")}.png`);
    await page.screenshot({ path });
    frames.push([path, ms]);
  };
  const scroll = async (from, to) => {
    for (let i = 1; i <= 14; i++) {
      const p = i / 14;
      await glide(page, from + (to - from) * (p < 0.5 ? 2 * p * p : 1 - 2 * (1 - p) ** 2), 0);
      await shoot(45);
    }
  };
  await shoot(1800);
  await event("gpu_hot");
  await sleep(6_000);
  await shoot(900);
  await alerts(page, 1);
  await sleep(500);
  await shoot(2200);
  const gpus = await topOf(page, GPUS), disks = await topOf(page, DISKS);
  await scroll(0, gpus);
  await shoot(2400);
  await scroll(gpus, disks);
  await shoot(2200);
  await sleep(9_000);  // Until the GPU is critical.
  await glide(page, gpus, 0);
  await page.locator("[data-live=gpus] tbody tr", { hasText: "atlas" }).nth(1).locator("button, a").first().tap();
  await page.waitForSelector("[data-live=gpuCharts] svg");
  await sleep(500);
  await shoot(2000);
  const charts = await topOf(page, GPU_CHARTS);
  await scroll(0, charts);
  await shoot(2400);
  await event("gpu_cool");
  await page.locator("#rail [data-view=dashboard]").tap();
  await alerts(page, 0);
  await glide(page, 0, 0);
  await sleep(500);
  await shoot(2200);
  animate(frames, join(MEDIA, "tour-phone.webp"), 720, 2400);
}

const png = (name) => join(FRAMES, name + ".png");
async function take(what, name) {
  await what.screenshot({ path: png(name) });
  still(png(name), `${name}.webp`);
}
/** From the top of one part to the bottom of another, on a page that is long enough to show both. */
async function between(page, first, last, name, space = 0) {
  const usual = page.viewportSize();
  await page.setViewportSize({ width: usual.width, height: 3600 });
  await sleep(700);
  const a = await first.boundingBox(), b = await last.boundingBox();
  const clip = { x: a.x - space, y: a.y - space, width: Math.max(a.width, b.width) + 2 * space, height: b.y + b.height - a.y + 2 * space };
  await page.screenshot({ path: png(name), clip });
  await page.setViewportSize(usual);
  still(png(name), `${name}.webp`);
}
const WIDE = { viewport: { width: 1180, height: 1000 }, deviceScaleFactor: 2 };

async function stills(browser) {
  const wide = await open(browser, WIDE), small = await open(browser, PHONE);
  await event("disk_full");
  await event("gpu_hot");
  await sleep(35_000);
  await alerts(wide, 2);
  await take(wide.locator(DISKS), "disks");
  await take(wide.locator(GPUS), "gpus");
  await wide.setViewportSize({ width: 1000, height: 1000 });
  await take(wide.locator(".alert-item").filter({ hasText: "atlas" }).first(), "alert");
  await wide.setViewportSize(WIDE.viewport);

  await between(small, small.locator(DISKS), small.locator("[data-live=disks] tbody tr").nth(4), "disks-phone");
  await between(small, small.locator(GPUS), small.locator("[data-live=gpus] tbody tr").nth(4), "gpus-phone");
  await small.reload();
  await small.waitForSelector("#chart1 svg");
  await small.mouse.move(0, 500);
  await take(small, "phone");
  await glide(small, await topOf(small, GPUS), 0);
  await take(small, "phone-gpus");
  await small.goto(`${SITE}/?host=atlas`);
  await small.waitForSelector("[data-live=gpuCharts] svg");
  await sleep(1000);
  await between(small, small.locator(GPUS), small.locator(`${GPU_CHARTS} .panel`).first(), "machine-phone");
  await glide(small, await topOf(small, GPU_CHARTS), 0);
  await take(small, "phone-machine");

  await wide.goto(`${SITE}/?host=atlas`);
  await wide.waitForSelector("[data-live=gpuCharts] svg");
  await wide.click("[data-window='15m']");
  await wide.setViewportSize({ width: 1180, height: 3600 });
  await sleep(1500);
  const chart = await wide.locator("[data-live=gpuCharts] svg").first().boundingBox();
  await wide.mouse.move(chart.x + chart.width * 0.55, chart.y + chart.height * 0.5);
  await between(wide, wide.locator(GPUS), wide.locator(GPU_CHARTS), "machine", 14);
}

async function limits(browser) {
  const wide = await open(browser, WIDE), small = await open(browser, PHONE);
  await usualLimits(wide);
  for (const [page, name] of [[wide, "limits"], [small, "limits-phone"]]) {
    await page.goto(`${SITE}/?host=atlas`);
    await page.locator(".kpi-card", { hasText: "Hottest GPU" }).click();
    await page.locator(".dialog-body").evaluate((body) => {
      body.scrollTo(0, 0);
      // The page would show in the round corners.
      for (const e of document.body.children) if (e.tagName !== "DIALOG") e.style.visibility = "hidden";
    });
    await page.mouse.move(0, 500);
    await take(page.locator(".limits-dialog"), name);
  }
}

const browser = await chromium.launch({ executablePath: process.env.CHROME });
try {
  await { tour, phone, stills, limits }[process.argv[2]](browser);
} finally {
  await browser.close();
  rmSync(FRAMES, { recursive: true });
}
