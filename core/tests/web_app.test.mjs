import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { Script } from "node:vm";

const html = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const script = new Script(await readFile(new URL("../web/app.js", import.meta.url), "utf8"));
const unlocked = { session: "fixture-session" };
const status = (connected) => ({
  csrf_token: "fixture-csrf",
  openai: { model: "fixture", api_key_present: true, subscription: { connected, plan_usage_enabled: connected } },
  anthropic: { model: "fixture", api_key_present: true },
});

function storage(values) {
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
    removeItem: (key) => values.delete(key),
  };
}

function assertTag(name, attributes) {
  const tags = html.match(new RegExp(`<${name}\\b[^>]*>`, "g")) ?? [];
  assert.ok(tags.some((tag) => {
    const actual = Array.from(tag.matchAll(/\s([\w-]+="[^"]*")/g), (match) => match[1]);
    return attributes.every((attribute) => actual.includes(attribute));
  }), name);
}

function assertSubscriptionAction(controls, id) {
  assert.equal(controls["connection-section"].hidden, false);
  assert.equal(controls["subscription-actions"].hidden, false);
  assert.equal(controls[id].hidden, false);
  assert.equal(controls[id].disabled, false);
}

// Run the shipped script with just the controls and browser APIs it uses.
async function page(replies, { tab = new Map(), local = new Map(), search = "", storageBlocked = false } = {}) {
  const controls = {};
  for (const [tag, id] of html.matchAll(/<[^>]*\bid="([^"]+)"[^>]*>/g)) {
    const listeners = {};
    controls[id] = {
      value: "", textContent: "", hidden: tag.includes(" hidden"), disabled: tag.includes(" disabled"),
      classList: { toggle() {} },
      addEventListener(event, handler) { listeners[event] = handler; },
      fire(event) {
        if (event === "click") assertSubscriptionAction(controls, id);
        return listeners[event]({ preventDefault() {} });
      },
    };
  }
  const requests = [];
  const navigations = [];
  const history = [];
  await script.runInNewContext({
    URL, URLSearchParams,
    document: { getElementById: (id) => controls[id] },
    sessionStorage: storageBlocked ? undefined : storage(tab),
    localStorage: storageBlocked ? undefined : storage(local),
    window: { location: { search, assign: (url) => navigations.push(url) } },
    history: { replaceState: (_state, _title, url) => history.push(url) },
    async fetch(path, options) {
      requests.push({ path, ...structuredClone(options) });
      const reply = replies.shift();
      if (reply instanceof Response) return reply;
      return reply === 403 ? Response.json({ error: "Denied" }, { status: 403 }) : Response.json(reply);
    },
  });
  function unlock(code = "fixture-code") {
    controls.bootstrap.value = code;
    const result = controls["unlock-form"].fire("submit");
    assert.equal(controls.bootstrap.value, "");
    return result;
  }
  return { controls, requests, navigations, history, unlock, tab, local };
}

function checkRequests(requests, expected) {
  assert.deepEqual(requests.map(({ path }) => path), expected.map(([path]) => path));
  for (const [index, request] of requests.entries()) {
    const [path, body] = expected[index];
    assert.equal(request.cache, "no-store");
    assert.equal(request.credentials, "omit");
    assert.equal(request.referrerPolicy, "same-origin");
    assert.equal(request.redirect, "error");
    const headers = path === "/api/session"
      ? { "X-Tachikoma-Bootstrap": "fixture-code" }
      : { "X-Tachikoma-Session": unlocked.session };
    if (body !== undefined) {
      assert.equal(request.method, "POST");
      assert.deepEqual(JSON.parse(request.body), body);
      headers["Content-Type"] = "application/json";
      headers["X-CSRF-Token"] = "fixture-csrf";
    } else {
      assert.equal(request.method ?? "GET", "GET");
      assert.equal(request.body, undefined);
    }
    assert.deepEqual(request.headers, headers);
  }
}

test("unlock, invoke each billing choice, sign in and disconnect through the shipped script", async () => {
  assertTag("meta", ['name="referrer"', 'content="no-referrer"']);
  assertTag("a", ['href="https://chatgpt.com/"', 'rel="noopener noreferrer"']);
  assertTag("input", ['id="bootstrap"', 'type="password"', 'autocomplete="off"']);
  const url = "https://auth.openai.com/authorize?state=fixture";
  const connections = ["openai_api_key", "anthropic_api_key", "openai_subscription"];
  const first = await page([unlocked, status(true), ...connections.map((text) => ({ text })), { url }]);
  const { controls, tab, local } = first;
  assert.equal(controls["connection-section"].hidden, true);
  assert.equal(controls["prompt-section"].hidden, true);
  assert.deepEqual(first.requests, []);
  await first.unlock();
  assert.equal(controls["unlock-section"].hidden, true);
  assert.equal(controls["connection-section"].hidden, false);
  assert.equal(controls["prompt-section"].hidden, false);
  assert.deepEqual([...tab], [["tachikoma.session", unlocked.session]]);
  assert.equal(local.size, 0);
  for (const connection of connections) {
    controls.connection.value = connection;
    controls.connection.fire("change");
    controls.prompt.value = "Hello";
    controls.prompt.fire("input");
    assert.equal(controls.invoke.disabled, false);
    await controls["prompt-form"].fire("submit");
    assert.equal(controls.response.textContent, connection);
    assert.equal(controls["response-section"].hidden, false);
  }
  await controls.login.fire("click");
  assert.deepEqual(first.navigations, [url]);
  assert.deepEqual([...local], [["tachikoma.connection", "openai_subscription"]]);
  checkRequests(first.requests, [
    ["/api/session"], ["/api/status"],
    ...connections.map((connection) => ["/api/invoke", { connection, prompt: "Hello" }]),
    ["/api/openai/login", {}],
  ]);

  const returned = await page([status(true), { disconnected: true }, status(false)], { tab, local, search: "?login=complete" });
  assert.deepEqual(returned.history, ["/"]);
  assert.match(returned.controls.message.textContent, /sign-in completed/);
  assert.equal(returned.controls.disconnect.hidden, false);
  await returned.controls.disconnect.fire("click");
  assert.equal(returned.controls.disconnect.hidden, true);
  assert.match(returned.controls.message.textContent, /Disconnected/);
  checkRequests(returned.requests, [["/api/status"], ["/api/openai/disconnect", {}], ["/api/status"]]);
});

test("a subscription 401 refreshes account controls without losing the owner session or error", async () => {
  const error = "The ChatGPT session is no longer usable; sign in again.";
  const app = await page([unlocked, status(true), Response.json({ error }, { status: 401 }), status(false)]);
  await app.unlock();
  const { controls } = app;
  controls.connection.value = "openai_subscription";
  controls.connection.fire("change");
  controls.prompt.value = "Hello";
  controls.prompt.fire("input");
  assert.equal(controls.invoke.disabled, false);
  await controls["prompt-form"].fire("submit");
  assert.equal(controls.invoke.disabled, true);
  assert.equal(controls.disconnect.hidden, true);
  assertSubscriptionAction(controls, "login");
  assert.equal(controls.login.textContent, "Continue with ChatGPT");
  assert.equal(controls.message.textContent, error);
  assert.deepEqual([...app.tab], [["tachikoma.session", unlocked.session]]);
  checkRequests(app.requests, [
    ["/api/session"], ["/api/status"],
    ["/api/invoke", { connection: "openai_subscription", prompt: "Hello" }], ["/api/status"],
  ]);
});

test("a failed status reload after a subscription 401 cannot re-enable a stale connection", async () => {
  for (const denied of [false, true]) {
    const failure = Response.json({ error: "Sign in again." }, { status: 401 });
    const reload = denied ? 403 : Response.json({ error: "Unavailable" }, { status: 503 });
    const app = await page([unlocked, status(true), failure, reload]);
    await app.unlock();
    const { controls } = app;
    controls.connection.value = "openai_subscription";
    controls.connection.fire("change");
    controls.prompt.value = "Hello";
    controls.prompt.fire("input");
    assert.equal(controls.invoke.disabled, false);
    await controls["prompt-form"].fire("submit");
    assert.equal(controls.invoke.disabled, true);
    assert.equal(controls["connection-section"].hidden, denied);
    if (denied) {
      assert.equal(app.tab.size, 0);
      assert.match(controls["unlock-message"].textContent, /unlock code/);
    } else {
      assert.equal(app.tab.get("tachikoma.session"), unlocked.session);
      assert.equal(controls.message.textContent, "Sign in again.");
      assert.match(controls.configuration.textContent, /Reload/);
    }
  }
});

test("a rejected code or previous launch session keeps account controls locked", async () => {
  const tab = new Map([["tachikoma.session", "old-session"]]);
  const app = await page([403, 403, unlocked, status(true), 403], { tab });
  assert.equal(app.requests[0].headers["X-Tachikoma-Session"], "old-session");
  assert.equal(tab.size, 0);
  await app.unlock("wrong-code");
  assert.deepEqual(app.requests.map(({ path }) => path), ["/api/status", "/api/session"]);
  assert.equal(app.controls["unlock-section"].hidden, false);
  assert.equal(app.controls["connection-section"].hidden, true);
  assert.equal(tab.size, 0);
  await app.unlock();
  app.controls.connection.value = "openai_subscription";
  app.controls.connection.fire("change");
  await app.controls.disconnect.fire("click");
  assert.equal(tab.size, 0);
  assert.equal(app.controls["unlock-section"].hidden, false);
  assert.equal(app.controls["prompt-section"].hidden, true);
  assert.match(app.controls["unlock-message"].textContent, /unlock code/);
  checkRequests(app.requests.slice(2), [["/api/session"], ["/api/status"], ["/api/openai/disconnect", {}]]);
});

test("without storage, OAuth return still requires unlock and sign-in rejects foreign destinations", async () => {
  const app = await page([unlocked, status(false), { url: "https://auth.openai.com.example.org/" }], {
    storageBlocked: true, search: "?login=failed",
  });
  assert.deepEqual(app.history, ["/"]);
  assert.deepEqual(app.requests, []);
  await app.unlock();
  assert.equal(app.controls.connection.value, "openai_subscription");
  assert.match(app.controls.message.textContent, /sign-in was not completed/);
  await app.controls.login.fire("click");
  assert.deepEqual(app.navigations, []);
  assert.match(app.controls.message.textContent, /could not be verified/);
  checkRequests(app.requests, [["/api/session"], ["/api/status"], ["/api/openai/login", {}]]);
});
