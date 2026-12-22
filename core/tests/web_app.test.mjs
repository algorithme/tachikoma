import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { Script } from "node:vm";

const html = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
const script = new Script(await readFile(new URL("../web/app.js", import.meta.url), "utf8"));
const unlocked = { session: "fixture-session" };
const status = (connected) => ({
  csrf_token: "fixture-csrf",
  preferred_provider: null, preferred_connection: null,
  openai: {
    model: "fixture", api_key_present: true, preferred_auth: null, subscription_error: null,
    subscription: { connected, can_disconnect: connected, plan_usage_enabled: connected, pending_write: null },
  },
  anthropic: { model: "fixture", api_key_present: true },
});
const initialRequests = [["/api/session"], ["/api/status"]];
const invokeRequest = (connection) => ["/api/invoke", { connection, prompt: "Hello" }];
const disconnectRequests = [["/api/openai/disconnect", {}], ["/api/status"]];
const failure = (status, error) => Response.json({ error }, { status });

function preferences(provider, auth, connection) {
  const settings = status(true);
  settings.preferred_provider = provider;
  settings.openai.preferred_auth = auth;
  settings.preferred_connection = connection;
  return settings;
}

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
      const next = replies.shift();
      const reply = typeof next === "function" ? await next() : next;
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

function choose(controls, connection) {
  assert.equal(controls["connection-section"].hidden, false);
  assert.equal(controls.connection.hidden, false);
  assert.equal(controls.connection.disabled, false);
  controls.connection.value = connection;
  controls.connection.fire("change");
}

function enterPrompt(controls) {
  controls.prompt.value = "Hello";
  controls.prompt.fire("input");
}

async function readyPage(replies, connection = "openai_subscription") {
  const app = await page([unlocked, status(true), ...replies]);
  await app.unlock();
  choose(app.controls, connection);
  enterPrompt(app.controls);
  assert.equal(app.controls.invoke.disabled, false);
  return app;
}

async function assertCannotInvoke({ controls, requests }, guidance) {
  const count = requests.length;
  async function checkSubmission() {
    assert.equal(controls.invoke.disabled, true);
    assert.match(controls.configuration.textContent, guidance);
    await controls["prompt-form"].fire("submit");
    assert.equal(requests.length, count);
  }
  // A new input event renders the page and could conceal stale controls.
  if (controls.prompt.value.trim()) await checkSubmission();
  enterPrompt(controls);
  await checkSubmission();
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
    choose(controls, connection);
    enterPrompt(controls);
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
  const revoked = status(false);
  revoked.openai.subscription.email = "person@example.test";
  const app = await readyPage([failure(401, error), revoked]);
  const { controls } = app;
  await controls["prompt-form"].fire("submit");
  assert.equal(controls.invoke.disabled, true);
  await assertCannotInvoke(app, /Continue with ChatGPT/);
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

test("unusable stored credentials can be disconnected after a 401 without signing in again", async () => {
  const expired = status(false);
  expired.openai.subscription.can_disconnect = true;
  expired.openai.subscription.email = "person@example.test";
  const app = await readyPage([failure(401, "Sign in again."), expired, { disconnected: true }, status(false)]);
  const { controls } = app;
  await controls["prompt-form"].fire("submit");
  assertSubscriptionAction(controls, "login");
  assert.equal(controls.login.textContent, "Continue with ChatGPT");
  assertSubscriptionAction(controls, "disconnect");
  assert.equal(controls.disconnect.textContent, "Disconnect");
  await assertCannotInvoke(app, /Continue with ChatGPT/);
  await controls.disconnect.fire("click");
  assert.equal(controls.disconnect.hidden, true);
  await assertCannotInvoke(app, /Continue with ChatGPT/);
  checkRequests(app.requests, [
    ...initialRequests, invokeRequest("openai_subscription"), ["/api/status"], ...disconnectRequests,
  ]);
});

test("a failed status reload after a subscription 401 cannot re-enable a stale connection", async () => {
  for (const denied of [false, true]) {
    const reload = denied ? 403 : failure(503, "Unavailable");
    const app = await readyPage([failure(401, "Sign in again."), reload]);
    const { controls } = app;
    await controls["prompt-form"].fire("submit");
    await assertCannotInvoke(app, denied ? /^$/ : /Reload/);
    assert.equal(controls["connection-section"].hidden, denied);
    if (denied) {
      assert.equal(app.tab.size, 0);
      assert.match(controls["unlock-message"].textContent, /unlock code/);
    } else {
      assert.equal(app.tab.get("tachikoma.session"), unlocked.session);
      assert.equal(controls.message.textContent, "Sign in again.");
    }
    checkRequests(app.requests, [...initialRequests, invokeRequest("openai_subscription"), ["/api/status"]]);
  }
});

test("withdrawn permission offers review for every subscription 401 body", async () => {
  const limited = status(true);
  limited.openai.subscription.plan_usage_enabled = false;
  for (const body of ['{"error":"Permission withdrawn."}', "null", "{", "", '{"error":{}}']) {
    const app = await readyPage([new Response(body, { status: 401 }), limited]);
    const { controls } = app;
    await controls["prompt-form"].fire("submit");
    await assertCannotInvoke(app, /plan usage is not authorized/);
    assertSubscriptionAction(controls, "login");
    assertSubscriptionAction(controls, "disconnect");
    assert.equal(controls.login.textContent, "Review ChatGPT authorization");
    assert.match(controls.message.textContent, body.includes("withdrawn") ? /Permission withdrawn/ : /request could not be completed/);
    assert.equal(app.tab.get("tachikoma.session"), unlocked.session);
    checkRequests(app.requests, [...initialRequests, invokeRequest("openai_subscription"), ["/api/status"]]);
  }
});

function unsavedSignIn() {
  const pending = status(true);
  pending.openai.subscription.pending_write = "save";
  pending.openai.subscription.plan_usage_enabled = false;
  pending.openai.subscription_error = "Subscription changes could not be saved. Unlock the credential store and sign in again.";
  return pending;
}

test("unsaved sign-in blocks subscription prompts and offers a sign-in retry", async () => {
  const url = "https://auth.openai.com/authorize?state=retry";
  const app = await page([unlocked, unsavedSignIn(), { url }], { search: "?login=failed" });
  await app.unlock();
  assert.match(app.controls.configuration.textContent, /could not be saved/);
  assert.doesNotMatch(app.controls.configuration.textContent, /Connected|plan usage is not authorized/);
  await assertCannotInvoke(app, /could not be saved/);
  await app.controls.login.fire("click");
  assert.deepEqual(app.navigations, [url]);
  checkRequests(app.requests, [...initialRequests, ["/api/openai/login", {}]]);

  const returned = await page([status(true)], { tab: app.tab, search: "?login=complete" });
  enterPrompt(returned.controls);
  assert.equal(returned.controls.invoke.disabled, false);
  assert.match(returned.controls.configuration.textContent, /Connected/);
  checkRequests(returned.requests, [["/api/status"]]);
});

test("a pending write or store error blocks even an otherwise ready account", async () => {
  for (const operation of ["save", null]) {
    const pending = status(true);
    pending.openai.subscription.pending_write = operation;
    if (!operation) pending.openai.subscription_error = "Unlock the operating system credential store and sign in again.";
    const app = await page([unlocked, pending]);
    await app.unlock();
    choose(app.controls, "openai_subscription");
    await assertCannotInvoke(app, /credential store/);
    assert.doesNotMatch(app.controls.configuration.textContent, /Connected/);
    assertSubscriptionAction(app.controls, "login");
    checkRequests(app.requests, initialRequests);
  }
});

test("unavailable subscription storage at startup still allows explicit API-key billing", async () => {
  const settings = preferences("openai", "subscription", "openai_subscription");
  settings.openai.subscription = null;
  settings.openai.subscription_error = "The operating system credential store is unavailable; unlock it and retry.";
  settings.anthropic = { model: null, api_key_present: false };
  const app = await page([unlocked, settings, { text: "API reply" }]);
  await app.unlock();
  const { controls } = app;
  assert.equal(controls.connection.value, "openai_subscription");
  assert.match(controls.billing.textContent, /ChatGPT plan/);
  assert.match(controls.configuration.textContent, /credential store is unavailable/);
  await assertCannotInvoke(app, /credential store is unavailable/);
  checkRequests(app.requests, initialRequests);
  choose(controls, "openai_api_key");
  assert.match(controls.billing.textContent, /separately billed OpenAI/);
  assert.equal(controls.invoke.disabled, false);
  await controls["prompt-form"].fire("submit");
  assert.equal(controls.response.textContent, "API reply");
  checkRequests(app.requests, [...initialRequests, invokeRequest("openai_api_key")]);
});

test("a failed store write before the login redirect also invalidates the connected tab", async () => {
  const app = await readyPage([failure(503, "Store unavailable."), unsavedSignIn()]);
  await app.controls.login.fire("click");
  await assertCannotInvoke(app, /could not be saved/);
  assert.deepEqual(app.navigations, []);
  assertSubscriptionAction(app.controls, "login");
  assert.equal(app.controls.login.textContent, "Retry ChatGPT sign-in");
  assert.match(app.controls.message.textContent, /Store unavailable/);
  checkRequests(app.requests, [...initialRequests, ["/api/openai/login", {}], ["/api/status"]]);
});

function unsavedDisconnect() {
  const pending = status(false);
  pending.openai.subscription.can_disconnect = true;
  pending.openai.subscription.pending_write = "disconnect";
  pending.openai.subscription_error = "Disconnect is incomplete. Unlock the credential store and retry Disconnect.";
  return pending;
}

test("a credential-store 503 during Invoke reloads the pending operation and blocks resubmission", async () => {
  for (const [reload, action, label, guidance] of [
    [unsavedSignIn(), "login", "Retry ChatGPT sign-in", /could not be saved/],
    [unsavedDisconnect(), "disconnect", "Retry Disconnect", /retry Disconnect/],
  ]) {
    const error = "Credential store unavailable.";
    const app = await readyPage([
      Response.json({ error, code: "credential_store_unavailable" }, { status: 503 }), reload,
    ]);
    const { controls } = app;
    await controls["prompt-form"].fire("submit");
    await assertCannotInvoke(app, guidance);
    assert.equal(controls.message.textContent, error);
    assertSubscriptionAction(controls, action);
    assert.equal(controls[action].textContent, label);
    assert.equal(app.tab.get("tachikoma.session"), unlocked.session);
    checkRequests(app.requests, [...initialRequests, invokeRequest("openai_subscription"), ["/api/status"]]);
  }
});

test("failed local removal keeps Disconnect available and preserves any later remote warning", async () => {
  const pending = unsavedDisconnect();
  const warning = "Signed out locally, but remote revocation was not confirmed. Disconnect Tachikoma in ChatGPT Settings.";
  for (const remoteFailure of [false, true]) {
    const app = await readyPage([
      failure(503, "Credential store unavailable."), pending,
      remoteFailure ? failure(503, warning) : { disconnected: true }, status(false),
    ]);
    const { controls } = app;
    await controls.disconnect.fire("click");
    await assertCannotInvoke(app, /retry Disconnect/);
    assert.match(controls.message.textContent, /Credential store unavailable/);
    assertSubscriptionAction(controls, "disconnect");
    assert.equal(controls.disconnect.textContent, "Retry Disconnect");
    assert.ok(controls.login.disabled || controls.login.hidden);
    await controls.disconnect.fire("click");
    await assertCannotInvoke(app, /Continue with ChatGPT/);
    assert.equal(controls.disconnect.hidden, true);
    assertSubscriptionAction(controls, "login");
    if (remoteFailure) assert.equal(controls.message.textContent, warning);
    else assert.match(controls.message.textContent, /Disconnected/);
    checkRequests(app.requests, [...initialRequests, ...disconnectRequests, ...disconnectRequests]);
  }
});

test("disconnect discards stale readiness before reloading, including failed actions and reloads", async () => {
  for (const failed of [false, true]) {
    const malformed = status(true);
    malformed.openai.subscription.plan_usage_enabled = "false";
    const invalidRemoval = status(true);
    invalidRemoval.openai.subscription.can_disconnect = "false";
    const unknownWrite = status(true);
    unknownWrite.openai.subscription.pending_write = "unknown";
    for (const reload of [
      status(false), failure(503, "Unavailable"), new Response("{"), null, {},
      { ...status(true), csrf_token: "" }, malformed, invalidRemoval, unknownWrite, new Error("offline"),
    ]) {
      const requested = Promise.withResolvers();
      const reply = Promise.withResolvers();
      const app = await readyPage([
        failed ? failure(503, "Disconnect failed.") : { disconnected: true },
        () => { requested.resolve(); return reply.promise; },
        { text: "API reply" },
      ]);
      const { controls } = app;
      const disconnect = controls.disconnect.fire("click");
      await requested.promise;
      await assertCannotInvoke(app, /Checking the ChatGPT connection/);
      assert.doesNotMatch(controls.configuration.textContent, /Connected/);
      if (reload instanceof Error) reply.reject(reload);
      else reply.resolve(reload);
      await disconnect;
      const guidance = reload?.openai?.subscription?.connected === false ? /Continue with ChatGPT/ : /Reload/;
      await assertCannotInvoke(app, guidance);
      assert.equal(controls.connection.value, "openai_subscription");
      assert.equal(app.tab.get("tachikoma.session"), unlocked.session);
      if (failed) assert.match(controls.message.textContent, /Disconnect failed/);
      choose(controls, "openai_api_key");
      assert.match(controls.billing.textContent, /separately billed OpenAI/);
      assert.equal(controls.invoke.disabled, false);
      await controls["prompt-form"].fire("submit");
      assert.equal(controls.response.textContent, "API reply");
      choose(controls, "openai_subscription");
      await assertCannotInvoke(app, guidance);
      checkRequests(app.requests, [...initialRequests, ...disconnectRequests, invokeRequest("openai_api_key")]);
    }
  }
});

test("a rejected disconnect request permits use only after fresh status confirms authorization", async () => {
  const app = await readyPage([() => { throw new Error("Connection lost."); }, status(true), { text: "Reply" }]);
  await app.controls.disconnect.fire("click");
  assert.equal(app.controls.message.textContent, "Connection lost.");
  assert.equal(app.controls.invoke.disabled, false);
  await app.controls["prompt-form"].fire("submit");
  assert.equal(app.controls.response.textContent, "Reply");
  checkRequests(app.requests, [...initialRequests, ...disconnectRequests, invokeRequest("openai_subscription")]);
});

test("a temporary subscription outage or API-key 401 allows retry only on the chosen connection", async () => {
  for (const connection of ["openai_subscription", "openai_api_key", "anthropic_api_key"]) {
    const subscription = connection === "openai_subscription";
    const app = await readyPage([failure(subscription ? 503 : 401, "Try again."), { text: "Retried" }], connection);
    const { controls } = app;
    await controls["prompt-form"].fire("submit");
    assert.equal(controls.message.textContent, "Try again.");
    assert.equal(controls.connection.value, connection);
    assert.equal(controls.invoke.disabled, false);
    assert.match(controls.billing.textContent, subscription ? /ChatGPT plan/ : /separately billed/);
    await controls["prompt-form"].fire("submit");
    assert.equal(controls.response.textContent, "Retried");
    checkRequests(app.requests, [...initialRequests, invokeRequest(connection), invokeRequest(connection)]);
  }
});

test("owner rejection during disconnect recovery locks the page", async () => {
  const app = await readyPage([{ disconnected: true }, 403]);
  await app.controls.disconnect.fire("click");
  assert.equal(app.tab.size, 0);
  assert.equal(app.controls["unlock-section"].hidden, false);
  assert.equal(app.controls["connection-section"].hidden, true);
  assert.match(app.controls["unlock-message"].textContent, /unlock code/);
  await assertCannotInvoke(app, /^$/);
  checkRequests(app.requests, [...initialRequests, ...disconnectRequests]);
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
  choose(app.controls, "openai_subscription");
  await app.controls.disconnect.fire("click");
  assert.equal(tab.size, 0);
  assert.equal(app.controls["unlock-section"].hidden, false);
  assert.equal(app.controls["prompt-section"].hidden, true);
  assert.match(app.controls["unlock-message"].textContent, /unlock code/);
  checkRequests(app.requests.slice(2), [["/api/session"], ["/api/status"], ["/api/openai/disconnect", {}]]);
});

test("only compatible saved choices can complete partial provider and authentication preferences", async () => {
  const key = "openai_api_key";
  const plan = "openai_subscription";
  const anthropic = "anthropic_api_key";
  for (const [provider, auth, configured, compatible] of [
    ["openai", null, null, [key, plan]],
    [null, null, null, [key, plan, anthropic]],
    [null, "subscription", null, [plan, anthropic]],
    [null, "api_key", null, [key, anthropic]],
    ["openai", "subscription", plan, []],
    ["openai", "api_key", key, []],
    ["anthropic", null, anthropic, []],
    ["anthropic", "subscription", anthropic, []],
    ["anthropic", "api_key", anthropic, []],
  ]) {
    for (const saved of [anthropic, plan, key, "openai_unknown", null, "blocked"]) {
      const local = new Map(saved ? [["tachikoma.connection", saved === "blocked" ? plan : saved]] : []);
      const app = await page([unlocked, preferences(provider, auth, configured)], {
        local, storageBlocked: saved === "blocked",
      });
      await app.unlock();
      const { controls } = app;
      const expected = configured ?? (compatible.includes(saved) ? saved : "");
      assert.equal(controls.connection.value, expected, JSON.stringify({ provider, auth, saved }));
      assert.equal(controls["connection-section"].hidden, false);
      if (!expected) {
        await assertCannotInvoke(app, provider === "openai" ? /OpenAI authentication/ : /Choose a provider/);
        assert.doesNotMatch(controls.billing.textContent, /separately billed|ChatGPT plan/);
      } else {
        enterPrompt(controls);
        assert.equal(controls.invoke.disabled, false);
        assert.match(controls.billing.textContent, expected === plan ? /ChatGPT plan/ : /separately billed/);
      }
      checkRequests(app.requests, initialRequests);
    }
  }
});

test("unlocking a restarted server clears the previous tab selection if it now conflicts", async () => {
  const app = await readyPage([403, unlocked, preferences("openai", null, null)], "anthropic_api_key");
  await app.controls["prompt-form"].fire("submit");
  assert.equal(app.tab.size, 0);
  assert.equal(app.controls["connection-section"].hidden, true);
  await app.unlock();
  assert.equal(app.controls.connection.value, "");
  assert.match(app.controls.configuration.textContent, /OpenAI authentication/);
  await assertCannotInvoke(app, /OpenAI authentication/);
  checkRequests(app.requests, [...initialRequests, invokeRequest("anthropic_api_key"), ...initialRequests]);
});

test("manual choices survive account reloads without changing billing automatically", async () => {
  const settings = preferences("anthropic", null, "anthropic_api_key");
  const disconnected = structuredClone(settings);
  disconnected.openai.subscription = status(false).openai.subscription;
  const app = await page([unlocked, settings, failure(401, "Access revoked."), disconnected, { text: "Reply" }]);
  await app.unlock();
  const { controls } = app;
  assert.equal(controls.connection.value, "anthropic_api_key");
  choose(controls, "openai_subscription");
  enterPrompt(controls);
  await controls["prompt-form"].fire("submit");
  assert.equal(controls.connection.value, "openai_subscription");
  assert.match(controls.billing.textContent, /ChatGPT plan/);
  await assertCannotInvoke(app, /Continue with ChatGPT/);
  choose(controls, "openai_api_key");
  assert.match(controls.billing.textContent, /separately billed OpenAI/);
  await controls["prompt-form"].fire("submit");
  assert.equal(controls.response.textContent, "Reply");
  assert.equal(app.local.get("tachikoma.connection"), "openai_api_key");
  checkRequests(app.requests, [
    ...initialRequests, invokeRequest("openai_subscription"), ["/api/status"], invokeRequest("openai_api_key"),
  ]);
});

test("OAuth return takes precedence over configured and saved API billing after unlock", async () => {
  for (const result of ["complete", "failed"]) {
    const local = new Map([["tachikoma.connection", "openai_api_key"]]);
    const app = await page([unlocked, preferences("anthropic", null, "anthropic_api_key")], {
      search: "?login=" + result, local,
    });
    assert.deepEqual(app.requests, []);
    assert.deepEqual(app.history, ["/"]);
    await app.unlock();
    assert.equal(app.controls.connection.value, "openai_subscription");
    assert.match(app.controls.billing.textContent, /ChatGPT plan/);
    assert.match(app.controls.message.textContent, result === "complete" ? /sign-in completed/ : /was not completed/);
    checkRequests(app.requests, initialRequests);
  }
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
