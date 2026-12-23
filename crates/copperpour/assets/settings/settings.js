"use strict";

const token = window.location.hash.slice(1);
const form = document.querySelector("form");
const status = document.querySelector("#status");
const file = document.querySelector("#path");
const save = form.querySelector('button[type="submit"]');
const close = document.querySelector("#close");
const controls = [...form.querySelectorAll("[name]")];
let snapshot;
let busy = false;
const initial = new Map();
const events = new AbortController();
const setup = document.querySelector("#client-setup");
const setupStatus = document.querySelector("#setup-status");
const setupClients = document.querySelector("#setup-clients");
const setupExe = document.querySelector("#setup-executable");
let settingUpClient = false;
const updates = document.querySelector("#updates");
const checkUpdate = document.querySelector("#check-update");
const updateStatus = document.querySelector("#update-status");
const updateInstructions = document.querySelector("#update-instructions");
const updateRelease = document.querySelector("#update-release");

async function watchSession() {
  try {
    const response = await fetch("/events", {
      headers: { "X-Settings-Token": token },
      signal: events.signal,
    });
    if (!response.ok || !response.body) return;
    const reader = response.body.getReader();
    while (!(await reader.read()).done) {}
  } catch {
    // Expected when the tab closes, reloads, or the session ends.
  }
}

window.addEventListener("pagehide", () => events.abort());

function show(element, text, error) {
  element.textContent = text;
  element.toggleAttribute("data-error", error);
}

function message(text, error = false) {
  show(status, text, error);
}

async function request(method, body, path = "/settings") {
  const response = await fetch(path, {
    method,
    headers: { "X-Settings-Token": token, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    if (response.status === 403) {
      throw new Error("Open a fresh settings page from KiCad or the Copperpour CLI.");
    }
    throw new Error(await response.text());
  }
  if (response.status !== 204) return response.json();
}

function valueOf(control) {
  return control.type === "checkbox" ? control.checked : control.value;
}

function edits() {
  return Object.fromEntries(controls
    .filter(control => initial.get(control.name) !== valueOf(control))
    .map(control => [control.name, valueOf(control)]));
}

function syncControls() {
  const enabled = form.elements.namedItem("issue_reporting.enabled").checked;
  const capture = form.elements.namedItem("issue_reporting.capture");
  for (const control of controls) control.disabled = busy;
  capture.disabled = busy || !enabled;
  form.elements.namedItem("issue_reporting.automatic").disabled = busy || !enabled || !capture.checked;
  save.disabled = busy || Object.keys(edits()).length === 0;
  close.disabled = busy || settingUpClient;
  setup.disabled = busy || settingUpClient;
}

function populate(state) {
  snapshot = state;
  file.textContent = state.path;
  for (const control of controls) {
    const value = state.fields[control.name];
    if (control.type === "checkbox") {
      control.checked = value === true;
    } else {
      control.value = typeof value === "string" ? value : "";
    }
    initial.set(control.name, valueOf(control));
  }
}

form.addEventListener("input", syncControls);
form.addEventListener("submit", async event => {
  event.preventDefault();
  if (busy || save.disabled) return;
  busy = true;
  syncControls();
  try {
    populate(await request("PUT", { revision: snapshot.revision, fields: edits() }));
    message("Changes saved.");
    status.scrollIntoView({ block: "nearest" });
  } catch (error) {
    message(error.message, true);
    status.scrollIntoView({ block: "nearest" });
  } finally {
    busy = false;
    syncControls();
  }
});

close.addEventListener("click", async () => {
  if (Object.keys(edits()).length && !window.confirm("Discard your unsaved changes?")) return;
  busy = true;
  syncControls();
  try {
    await request("DELETE");
    events.abort();
    form.hidden = true;
    setup.hidden = true;
    updates.hidden = true;
    message("Settings session ended. You can close this tab.");
  } catch (error) {
    message(error.message, true);
    busy = false;
    syncControls();
  }
});

request("GET").then(state => {
  populate(state);
  form.hidden = false;
  syncControls();
  message("");
}).catch(error => message(error.message, true));

const registrationStatus = {
  undetected: "Client profile not detected. Use manual setup if you already have this client.",
  unconfigured: "Copperpour MCP is ready to install. Finish saving your changes in the client before installing.",
  configured: "Copperpour MCP is configured.",
  extension: "Copperpour is installed as a Claude Desktop extension. Manage it in Claude Desktop under Settings, Extensions.",
  extension_conflict: "Claude Desktop has both the Copperpour extension and a manual entry. Keep one of them, so that only one copy starts.",
  conflict: "Review the existing Copperpour entry. Check its executable, enabled state, and stdio transport using manual setup.",
  unavailable: "Could not read the client profile. Check the profile path and use manual setup.",
};

function setupMessage(text, error = false) {
  show(setupStatus, text, error);
}

function appendText(parent, tag, text) {
  const element = document.createElement(tag);
  element.textContent = text;
  parent.append(element);
  return element;
}

function renderClient(client, executable) {
  const card = document.createElement("section");
  card.className = "client";
  appendText(card, "h2", client.name);
  appendText(card, "p", registrationStatus[client.mcp]);
  if (client.registered_command) {
    appendText(card, "p", "The client starts a different command: " + client.registered_command);
    appendText(card, "p", "This Settings page would install: " + executable);
  }
  if (client.mcp === "unconfigured") {
    if (client.id === "claude_desktop") {
      appendText(card, "p", "The .mcpb extension is the recommended setup for Claude Desktop. Install here to use this executable instead.");
    }
    setupButton(card, client.id, "mcp", "Install Copperpour MCP");
  }

  if (client.guidance) renderGuidance(card, client);
  if (client.config_path && client.mcp !== "undetected") {
    appendText(card, "small", "MCP profile " + client.config_path);
  }
  return card;
}

function renderGuidance(card, client) {
  const guidance = client.guidance;
  const guidanceStatus = {
    not_installed: "Native guidance is optional. Copperpour also serves guidance over MCP.",
    current: "Native guidance matches this Copperpour build.",
    ownership_out_of_sync: "Native guidance matches this build. Its ownership records need an update.",
    out_of_sync: guidance.can_update
      ? "Native guidance in the default install folders differs from this build. Local edits are preserved."
      : "Native guidance differs from this build. Review local files using the guidance instructions.",
  };
  appendText(card, "p", guidanceStatus[guidance.state]);
  if (guidance.can_update) {
    setupButton(card, client.id, "guidance", "Update guidance");
  }
}

async function loadClientSetup() {
  const state = await request("GET", undefined, "/client-setup");
  setupClients.replaceChildren(...state.clients.map(client => renderClient(client, state.executable)));
  setupExe.textContent = "Copperpour executable " + state.executable;
  setupExe.hidden = false;
}

function setupButton(card, client, action, label) {
  const button = appendText(card, "button", label);
  button.type = "button";
  button.addEventListener("click", async () => {
    if (busy || settingUpClient) return;
    settingUpClient = true;
    syncControls();
    setupMessage("Applying change…");
    let result;
    try {
      result = await request("POST", undefined, `/client-setup/${client}/${action}`);
      setupMessage(result);
    } catch (error) {
      result = error.message;
      setupMessage(result, true);
    }
    try {
      await loadClientSetup();
    } catch (error) {
      setupClients.replaceChildren();
      setupMessage(`${result} Could not refresh client status. ${error.message}`, true);
    } finally {
      settingUpClient = false;
      syncControls();
    }
  });
}

function updateMessage(text, error = false) {
  show(updateStatus, text, error);
}

checkUpdate.addEventListener("click", async () => {
  checkUpdate.disabled = true;
  updateInstructions.textContent = "";
  updateRelease.hidden = true;
  updateMessage("Checking for updates…");
  try {
    const report = await request("POST", undefined, "/update-check");
    updateMessage(report.message);
    updateInstructions.textContent = report.instructions ?? "";
    updateRelease.querySelector("a").href = report.release_url;
    updateRelease.hidden = false;
  } catch (error) {
    updateMessage(error.message, true);
  } finally {
    checkUpdate.disabled = false;
  }
});

loadClientSetup().then(() => setupMessage("")).catch(error => setupMessage(error.message, true));
watchSession();
