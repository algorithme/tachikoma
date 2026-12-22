"use strict";

const byId = (id) => document.getElementById(id);
const connection = byId("connection");
const allowedConnections = new Set(["openai_api_key", "openai_subscription", "anthropic_api_key"]);
const pendingSave = "save";
const pendingDisconnect = "disconnect";
let settings = null;
let busy = false;
let ready = false;
let session = null;
try { session = sessionStorage.getItem("tachikoma.session"); } catch { /* Unlock again if storage is unavailable. */ }
let loginResult = new URLSearchParams(window.location.search).get("login");
if (loginResult) history.replaceState(null, "", "/");

function setSession(value) {
  session = value;
  try {
    if (value) sessionStorage.setItem("tachikoma.session", value);
    else sessionStorage.removeItem("tachikoma.session");
  } catch { /* The session still works in memory until navigation. */ }
}

function message(text, isError = false) {
  const target = byId(settings ? "message" : "unlock-message");
  target.textContent = text;
  target.classList.toggle("error", isError);
}

function rememberConnection() {
  try { localStorage.setItem("tachikoma.connection", connection.value); } catch { /* Storage is optional. */ }
}

async function api(path, { bootstrap, body } = {}) {
  const options = {
    cache: "no-store",
    credentials: "omit",
    referrerPolicy: "same-origin",
    redirect: "error",
    headers: bootstrap !== undefined
      ? { "X-Tachikoma-Bootstrap": bootstrap }
      : { "X-Tachikoma-Session": session },
  };
  if (body !== undefined) {
    options.method = "POST";
    options.headers["Content-Type"] = "application/json";
    options.headers["X-CSRF-Token"] = settings.csrf_token;
    options.body = JSON.stringify(body);
  }
  const response = await fetch(path, options);
  if (!response.ok) {
    const result = response.status === 403 ? null : await response.json().catch(() => null);
    let detail = "The request could not be completed. Reload the page and try again.";
    if (response.status === 403) {
      setSession(null);
      settings = null;
      detail = "Access denied. Enter the current unlock code from the terminal running core.";
    } else if (typeof result?.error === "string" && result.error.trim()) {
      detail = result.error;
    }
    const error = new Error(detail);
    error.status = response.status;
    error.code = result?.code;
    throw error;
  }
  const result = await response.json().catch(() => null);
  if (result === null) throw new Error("The local server returned an unexpected response. Reload the page and try again.");
  return result;
}

async function loadStatus() {
  const status = await api("/api/status");
  const providerValid = (provider) => typeof provider?.api_key_present === "boolean"
    && (provider.model === null || typeof provider.model === "string");
  const account = status.openai?.subscription;
  const problem = status.openai?.subscription_error;
  const accountValid = account === null
    ? Boolean(problem)
    : typeof account?.connected === "boolean" && typeof account.plan_usage_enabled === "boolean"
      && typeof account.can_disconnect === "boolean"
      && (account.pending_write == null || [pendingSave, pendingDisconnect].includes(account.pending_write));
  if (typeof status.csrf_token !== "string" || !status.csrf_token.trim()
      || !providerValid(status.openai) || !providerValid(status.anthropic)
      || !accountValid || (problem != null && typeof problem !== "string")) {
    throw new Error("The local server returned incomplete connection settings. Reload the page and try again.");
  }
  return status;
}

async function reloadSubscription() {
  // Keep independent API-key settings, but only fresh status can authorize the subscription.
  settings.openai.subscription = null;
  settings.openai.subscription_error = "Checking the ChatGPT connection…";
  render();
  try { settings = await loadStatus(); }
  catch (error) {
    if (!session) return message(error.message, true);
    settings.openai.subscription_error = "Reload this page to check the connection status.";
  }
}

function render() {
  ready = false;
  byId("unlock-section").hidden = Boolean(settings);
  byId("bootstrap").disabled = busy;
  byId("unlock").disabled = busy;
  byId("connection-section").hidden = !settings;
  byId("prompt-section").hidden = !settings;
  connection.disabled = busy || !settings;
  byId("login").disabled = busy || !settings;
  byId("disconnect").disabled = busy || !settings;
  byId("subscription-actions").hidden = connection.value !== "openai_subscription";
  if (!settings) {
    byId("invoke").disabled = true;
    byId("configuration").textContent = "";
    byId("message").textContent = "";
    byId("response").textContent = "";
    byId("response-section").hidden = true;
    return;
  }

  const selected = connection.value;
  let details = settings.preferred_provider === "openai" && !settings.openai.preferred_auth
    ? "Choose an OpenAI authentication method to continue. Select ChatGPT subscription or API key."
    : "Choose a provider and authentication method to continue.";
  let billing = "Your prompt is sent only when you press Invoke.";
  if (selected === "openai_api_key" || selected === "anthropic_api_key") {
    const openai = selected === "openai_api_key";
    const provider = openai ? settings.openai : settings.anthropic;
    const missing = [];
    if (!provider.api_key_present) missing.push(openai ? "OPENAI_API_KEY" : "ANTHROPIC_API_KEY");
    if (!provider.model) missing.push(openai ? "TACHIKOMA_OPENAI_MODEL" : "TACHIKOMA_ANTHROPIC_MODEL");
    details = missing.length
      ? `Set ${missing.join(" and ")} in the environment, then restart core and reload this page. API keys are entered only in your local environment.`
      : `Ready · ${provider.model}`;
    ready = missing.length === 0;
    billing = `Uses separately billed ${openai ? "OpenAI" : "Anthropic"} API usage. Invoking a prompt may incur charges.`;
  } else if (selected === "openai_subscription") {
    const account = settings.openai.subscription;
    const lines = [];
    billing = "Uses your ChatGPT plan allowance. Manage limits and any additional usage in ChatGPT settings. This connection never switches to API-key billing automatically.";
    const removing = account?.pending_write === pendingDisconnect;
    byId("disconnect").hidden = !account?.can_disconnect;
    byId("disconnect").textContent = removing ? "Retry Disconnect" : "Disconnect";
    byId("login").hidden = removing;
    byId("login").textContent = account?.pending_write === pendingSave ? "Retry ChatGPT sign-in"
      : account?.connected ? "Review ChatGPT authorization" : "Continue with ChatGPT";
    if (settings.openai.subscription_error) lines.push(settings.openai.subscription_error);
    else if (account?.pending_write) lines.push("Subscription changes are unsaved. Unlock the credential store and retry.");
    else if (!account?.connected) lines.push("Continue with ChatGPT to connect your subscription.");
    else if (!account.plan_usage_enabled) lines.push("Connected, but plan usage is not authorized. Review ChatGPT authorization to enable it.");
    else lines.push(`Connected${account.email ? ` as ${account.email}` : ""}.`);
    if (!settings.openai.model) lines.push("Set TACHIKOMA_OPENAI_MODEL to a model available to your account, then restart core and reload this page.");
    else lines.push(`Model: ${settings.openai.model}`);
    details = lines.join(" ");
    ready = Boolean(account?.connected && account.plan_usage_enabled && settings.openai.model
      && !account.pending_write && !settings.openai.subscription_error);
  }
  byId("billing").textContent = billing;
  byId("configuration").textContent = details;
  byId("invoke").disabled = busy || !ready || !byId("prompt").value.trim();
  byId("invoke").textContent = busy ? "Working…" : "Invoke";
}

connection.addEventListener("change", () => { rememberConnection(); message(""); render(); });
byId("prompt").addEventListener("input", render);

byId("prompt-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (busy || !ready || !byId("prompt").value.trim()) return;
  busy = true;
  rememberConnection();
  render();
  message("Waiting for the selected provider…");
  byId("response").textContent = "";
  byId("response-section").hidden = true;
  try {
    const result = await api("/api/invoke", { body: { connection: connection.value, prompt: byId("prompt").value } });
    byId("response").textContent = result.text;
    byId("response-section").hidden = false;
    message("Response received.");
  } catch (error) {
    message(error.message, true);
    const storeUnavailable = error.status === 503 && error.code === "credential_store_unavailable";
    if (connection.value === "openai_subscription" && (error.status === 401 || storeUnavailable)) {
      await reloadSubscription();
    }
  } finally { busy = false; render(); }
});

byId("login").addEventListener("click", async () => {
  if (busy || !settings) return;
  busy = true;
  rememberConnection();
  render();
  message("Opening ChatGPT sign-in…");
  try {
    const result = await api("/api/openai/login", { body: {} });
    const destination = new URL(result.url);
    if (destination.protocol !== "https:" || destination.hostname !== "auth.openai.com") throw new Error("The sign-in destination could not be verified.");
    window.location.assign(destination.href);
  } catch (error) {
    message(error.message, true);
    if (error.status === 503) await reloadSubscription();
    busy = false;
    render();
  }
});

byId("disconnect").addEventListener("click", async () => {
  if (busy || !settings) return;
  busy = true;
  render();
  try {
    await api("/api/openai/disconnect", { body: {} });
    message("Disconnected from the ChatGPT subscription.");
  } catch (error) { message(error.message, true); }
  if (session) await reloadSubscription();
  busy = false;
  render();
});

byId("unlock-form").addEventListener("submit", (event) => {
  event.preventDefault();
  const bootstrap = byId("bootstrap").value.trim();
  byId("bootstrap").value = "";
  if (!busy && !settings && bootstrap) return initialize(bootstrap);
});

function initialConnection() {
  if (loginResult) return "openai_subscription";
  if (allowedConnections.has(settings.preferred_connection)) return settings.preferred_connection;
  let saved;
  try { saved = localStorage.getItem("tachikoma.connection"); } catch { /* Storage is optional. */ }
  if (!allowedConnections.has(saved)) return "";
  const provider = settings.preferred_provider;
  const auth = settings.openai.preferred_auth;
  if (provider && !saved.startsWith(`${provider}_`)) return "";
  if (auth && saved.startsWith("openai_") && saved !== `openai_${auth}`) return "";
  return saved;
}

async function initialize(bootstrap) {
  busy = true;
  render();
  message("");
  try {
    if (bootstrap) {
      const result = await api("/api/session", { bootstrap });
      setSession(result.session);
    }
    settings = await loadStatus();
    connection.value = initialConnection();
    if (loginResult === "complete") message("ChatGPT sign-in completed. Check your connection below before invoking.");
    if (loginResult === "failed") message("ChatGPT sign-in was not completed. Try connecting again.", true);
    loginResult = null;
  } catch (error) {
    message(error.message, true);
  } finally {
    busy = false;
    render();
  }
}

if (session) initialize();
else render();
