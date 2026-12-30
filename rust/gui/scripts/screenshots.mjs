// Screenshot frontend at exact viewports via Chrome DevTools Protocol.
// Usage: CHROME=/path/to/chrome node scripts/screenshots.mjs
import { spawn } from "node:child_process";
import { writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const chrome = process.env.CHROME || "chromium";
const port = 9333;
const proc = spawn(chrome, ["--headless=new", "--no-sandbox", "--disable-gpu",
  `--remote-debugging-port=${port}`, "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let wsUrl;
for (let i = 0; i < 50 && !wsUrl; i++) {
  try {
    const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
    wsUrl = list[0]?.webSocketDebuggerUrl;
  } catch { await sleep(200); }
}
const ws = new WebSocket(wsUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let id = 0; const pending = new Map();
ws.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (pending.has(m.id)) { pending.get(m.id)(m.result); pending.delete(m.id); }
});
const send = (method, params = {}) => new Promise((r) => {
  pending.set(++id, r); ws.send(JSON.stringify({ id, method, params }));
});
await send("Page.enable");
await send("Page.navigate", { url: "file://" + join(root, "ui/index.html") });
await sleep(1200);
mkdirSync(join(root, "screenshots"), { recursive: true });
for (const [name, width, height] of [["desktop", 1920, 1080], ["tablet", 820, 1180], ["phone", 390, 844]]) {
  await send("Emulation.setDeviceMetricsOverride",
    { width, height, deviceScaleFactor: 1, mobile: width < 600 });
  await sleep(500);
  const { data } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(root, "screenshots", name + ".png"), Buffer.from(data, "base64"));
  console.log(name, width + "x" + height);
}
ws.close(); proc.kill();
