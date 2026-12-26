// A small Chrome DevTools Protocol client: start headless Chrome, open pages, evaluate
// JavaScript, and collect console errors. No dependencies beyond Node 22+ and Chrome.

import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const CHROME = process.env.CHROME_BIN || "google-chrome-stable";

export async function launchChrome() {
  const profile = await mkdtemp(join(tmpdir(), "morrow-site-chrome-"));
  const child = spawn(CHROME, [
    "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
    "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--hide-scrollbars",
    "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  const endpoint = await new Promise((resolve, reject) => {
    let buffer = "";
    child.stderr.on("data", (chunk) => {
      buffer += chunk;
      const found = /DevTools listening on (ws:\/\/\S+)/.exec(buffer);
      if (found) resolve(found[1]);
    });
    child.on("exit", () => reject(new Error(`Chrome exited before DevTools came up:\n${buffer}`)));
    setTimeout(() => reject(new Error("timed out waiting for Chrome DevTools")), 20000);
  });

  const socket = new WebSocket(endpoint);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  let nextId = 1;
  const waiting = new Map();
  const listeners = new Map();
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.id) {
      const entry = waiting.get(message.id);
      waiting.delete(message.id);
      if (!entry) return;
      if (message.error) entry.reject(new Error(`${entry.method}: ${message.error.message}`));
      else entry.resolve(message.result);
    } else if (message.sessionId && listeners.has(message.sessionId)) {
      listeners.get(message.sessionId)(message.method, message.params);
    }
  });
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    const id = nextId++;
    waiting.set(id, { resolve, reject, method });
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });

  // Open a tab. `page.errors` collects console errors, exceptions, CSP reports, and
  // failed requests for everything the tab loads.
  async function newPage() {
    const { targetId } = await send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
    const page = { errors: [], sessionId };
    const cdp = (method, params) => send(method, params, sessionId);
    let loaded = null;
    listeners.set(sessionId, (method, params) => {
      if (method === "Runtime.consoleAPICalled" && params.type === "error") {
        page.errors.push(`console.error: ${params.args.map((a) => a.value ?? a.description).join(" ")}`);
      } else if (method === "Runtime.exceptionThrown") {
        const details = params.exceptionDetails;
        page.errors.push(`exception: ${details.exception?.description || details.text}`);
      } else if (method === "Log.entryAdded" && params.entry.level === "error") {
        page.errors.push(`log: ${params.entry.text} ${params.entry.url || ""}`);
      } else if (method === "Network.loadingFailed" && !params.canceled) {
        page.errors.push(`network: ${params.errorText} (${params.type})`);
      } else if (method === "Page.loadEventFired" && loaded) {
        loaded();
        loaded = null;
      }
    });
    for (const domain of ["Page", "Runtime", "Log", "Network"]) await cdp(`${domain}.enable`);
    // Workers report into the same session lists.
    await cdp("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: false, flatten: true });
    await cdp("Page.addScriptToEvaluateOnNewDocument", {
      source: "window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(`${e.violatedDirective} blocked ${e.blockedURI}`));",
    });

    page.cdp = cdp;
    page.resize = (width, height = 900) => cdp("Emulation.setDeviceMetricsOverride", {
      width, height, deviceScaleFactor: 1, mobile: false,
    });
    page.goto = async (url) => {
      const done = new Promise((resolve) => { loaded = resolve; });
      await cdp("Page.navigate", { url });
      await done;
    };
    // Evaluate an expression (awaiting promises) and return its JSON value.
    page.evaluate = async (expression) => {
      const result = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (result.exceptionDetails) {
        throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
      }
      return result.result.value;
    };
    // Poll until `expression` is truthy, and return its value.
    page.waitFor = async (expression, timeoutMs = 15000, label = expression) => {
      const deadline = Date.now() + timeoutMs;
      for (;;) {
        const value = await page.evaluate(expression);
        if (value) return value;
        if (Date.now() > deadline) {
          const state = await page.evaluate("({ data: [...document.querySelectorAll('main [id]')].filter((el) => Object.keys(el.dataset).length).map((el) => [el.id, { ...el.dataset }]), text: document.querySelector('main')?.innerText.slice(0, 2000) })");
          throw new Error(`timed out waiting for: ${label}\nerrors: ${JSON.stringify(page.errors)}\npage: ${JSON.stringify(state)}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 40));
      }
    };
    // Save a PNG of the whole page, for looking at a layout by eye.
    page.screenshot = async (file) => {
      const { data } = await cdp("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
      await writeFile(file, Buffer.from(data, "base64"));
    };
    page.close = () => send("Target.closeTarget", { targetId });
    return page;
  }

  async function close() {
    socket.close();
    child.kill();
    await new Promise((resolve) => child.once("exit", resolve));
    await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
  }

  return { newPage, close };
}
