"use strict";

const token = window.location.hash.slice(1);
const form = document.querySelector("form");
const status = document.querySelector("#status");
const file = document.querySelector("#path");
const footer = document.querySelector("#footer");
const save = footer.querySelector('button[type="submit"]');
const saveStatus = document.querySelector("#save-status");
const close = document.querySelector("#close");
const controls = [...form.querySelectorAll("[name]")];
const http = document.querySelector("#http");
// What a server with the saved settings uses, once the page knows it.
let detected;
let detection = 0;
const routeRestart = document.querySelector("#route-restart");
let loadedRoute;
let snapshot;
let busy = false;
const initial = new Map();
const events = new AbortController();
const setup = document.querySelector("#client-setup");
const clientsStatus = document.querySelector("#clients-status");
const clients = document.querySelector("#clients");
const dialog = document.querySelector("#dialog");
const dialogHead = document.querySelector("#dialog-head");
const dialogView = document.querySelector("#dialog-view");
const dialogStatus = document.querySelector("#dialog-status");
const dialogActions = document.querySelector("#dialog-actions");
let settingUpClient = false;
let setupState;
// What the dialog shows: "pick" or a client's id.
let view;
const updates = document.querySelector("#updates");
const checkUpdate = document.querySelector("#check-update");
const updateStatus = document.querySelector("#update-status");
const updateInstructions = document.querySelector("#update-instructions");
const updateRelease = document.querySelector("#update-release");

// "{client}" becomes the client's name.
const text = {
  cancel: "Cancel",
  close: "Close",
  back: "Back",
  copy: "Copy",
  copied: "Copied",
  copy_blocked: "Press Ctrl+C or Cmd+C to copy",
  unsaved: "Unsaved changes",
  saved: "Changes saved.",
  restored: "The settings file was missing, so Copperpour restored it from its backup.",
  discard_question: "Discard your unsaved changes?",
  ended: "Settings closed. You can close this tab.",
  ended_steps: "Settings closed. Finish the steps below, then close this tab.",
  session_expired: "Settings session expired. Reopen Settings from the Copperpour button in KiCad, or run copperpour settings in a terminal.",
  badge_connected: "Connected",
  badge_extension: "Installed",
  badge_attention: "Needs attention",
  tile: "Connect a client",
  line_configured: "Settings file entry",
  line_extension: "Copperpour extension",
  line_skills: "Skills update available",
  line_other_copy: "Starts another copy",
  line_differs: "Turned off or changed",
  line_twice: "Set up twice",
  line_unreadable: "Settings file unreadable",
  pick_missing: "Not found",
  connect: "Connect",
  connect_hint: "Save any changes in {client} settings first.",
  connecting: "Connecting…",
  desktop_extension_hint: "The Copperpour extension is recommended. Connect here only to use this copy instead.",
  desktop_extension_link: "Extension guide",
  missing: "Copperpour could not find {client}. Open it once and reload, or use manual setup below.",
  extension: "Manage the Copperpour extension in Claude Desktop under Settings, Extensions.",
  extension_twice: "Claude Desktop has both the Copperpour extension and a settings file entry, so Copperpour can start twice. Remove one of them.",
  conflict_other_copy: "The existing Copperpour entry starts another copy. To use this copy, replace it with the entry below.",
  conflict_differs: "The existing Copperpour entry is turned off or uses different options. To connect, replace it with the entry below.",
  other_copy: "Other copy:",
  this_copy: "This copy:",
  unreadable: "Could not read {client}'s settings file. Fix it or use the entry below.",
  settings_file: "Settings file:",
  manual: "Manual setup",
  skills_update: "Update skills",
  skills_updating: "Updating skills…",
  skills_differ: "Installed skills differ from this version. Updating keeps files you edited.",
  skills_records: "Skills are up to date. Only Copperpour's skill record needs updating.",
  skills_check: "Installed skills differ from this version. Compare them manually using the Skills guide on the page.",
  update_checking: "Checking for updates…",
  http_failed: "Could not read the saved settings. {reason}",
  http_address: "the address in your settings file",
  refresh_failed: "Could not reload client status.",
};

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

function show(element, text, error = false) {
  element.textContent = text;
  element.toggleAttribute("data-error", error);
}

function message(text, error = false) {
  show(saveStatus, text, error);
}

async function request(method, body, path = "/settings") {
  const response = await fetch(path, {
    method,
    headers: { "X-Settings-Token": token, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    if (response.status === 403) {
      throw new Error(text.session_expired);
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
  // Below each dropdown, explain the selected option.
  for (const select of form.querySelectorAll("select")) {
    for (const hint of form.querySelector(`#${select.name}-hint`).children) hint.hidden = hint.dataset.for !== select.value;
  }
  showHttp();
  // KiCad reads this setting only when it starts.
  routeRestart.hidden = valueOf(form.elements.namedItem("native_specctra_bridge")) === loadedRoute;
  const unsaved = Object.keys(edits()).length > 0;
  save.disabled = busy || !unsaved;
  close.textContent = unsaved ? text.cancel : text.close;
  close.disabled = busy || settingUpClient;
  setup.disabled = busy || settingUpClient;
  if (unsaved && !saveStatus.hasAttribute("data-error")) message(text.unsaved);
  else if (!unsaved && saveStatus.textContent === text.unsaved) message("");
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

form.addEventListener("input", () => {
  message("");
  syncControls();
});
form.addEventListener("submit", async event => {
  event.preventDefault();
  if (busy || save.disabled) return;
  busy = true;
  syncControls();
  try {
    populate(await request("PUT", { revision: snapshot.revision, fields: edits() }));
    message(text.saved);
    detect();
  } catch (error) {
    message(error.message, true);
  } finally {
    busy = false;
    syncControls();
  }
});

async function detect() {
  const current = ++detection;
  detected = undefined;
  syncControls();
  const found = await request("GET", undefined, "/detected").catch(({ message }) => ({ failed: message }));
  if (current !== detection) return;
  detected = found;
  syncControls();
}

function showHttp() {
  const choice = form.elements.namedItem("transport").value;
  http.hidden = choice === "stdio" || !detected;
  if (http.hidden) return;
  const { failed } = detected;
  for (const address of form.querySelectorAll("[data-address]")) address.textContent = failed ? text.http_address : detected.http.url;
  const box = http.firstElementChild;
  box.replaceChildren();
  if (failed) show(appendText(box, "p", ""), text.http_failed.replace("{reason}", failed), true);
  else appendCopyBox(box, choice === "http" ? detected.http.command : detected.http.args);
}

close.addEventListener("click", async () => {
  if (Object.keys(edits()).length && !window.confirm(text.discard_question)) return;
  busy = true;
  syncControls();
  try {
    await request("DELETE");
    events.abort();
    form.hidden = true;
    setup.hidden = true;
    footer.hidden = true;
    // The remaining update steps come after ending the session, so they stay. They need no server.
    const steps = updateInstructions.hasChildNodes();
    updates.hidden = !steps;
    updates.querySelector(".footer").hidden = true;
    show(status, steps ? text.ended_steps : text.ended);
    // The button that had the focus is gone.
    status.focus();
  } catch (error) {
    message(error.message, true);
    busy = false;
    syncControls();
  }
});

request("GET").then(state => {
  populate(state);
  loadedRoute = initial.get("native_specctra_bridge");
  form.hidden = false;
  footer.hidden = false;
  syncControls();
  show(status, state.restored ? text.restored : "");
  detect();
}).catch(error => show(status, error.message, true));

function setupMessage(text, error = false) {
  show(dialogStatus, text, error);
}

function appendText(parent, tag, text, className = "") {
  const element = document.createElement(tag);
  element.textContent = text;
  element.className = className;
  parent.append(element);
  return element;
}

function hasCopperpour(client) {
  return client.mcp !== "unconfigured" && client.mcp !== "undetected";
}

function skillsOutdated(client) {
  return client.guidance?.state === "out_of_sync" && client.guidance.can_update;
}

function appendBadge(parent, client) {
  // An installed extension may be switched off, so it does not count as connected.
  const good = { configured: text.badge_connected, extension: text.badge_extension }[client.mcp];
  const badge = appendText(parent, "span", good ?? text.badge_attention, "badge");
  badge.toggleAttribute("data-attention", !good);
}

// Draws an icon from the page's own set. The text beside it names it.
function appendIcon(parent, name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(svg.namespaceURI, "use");
  use.setAttribute("href", `#icon-${name}`);
  svg.append(use);
  parent.append(svg);
  return use;
}

function appendSymbol(parent, name) {
  appendIcon(appendText(parent, "span", "", "symbol"), name);
}

// A button that opens another view of the dialog.
function viewButton(parent, target, className) {
  const button = appendText(parent, "button", "", className);
  button.type = "button";
  button.dataset.view = target;
  button.addEventListener("click", () => openDialog(target));
  return button;
}

function openDialog(target) {
  // A client opened from the list of clients leads back to it.
  if (!dialog.open) dialog.returnView = undefined;
  else if (view === "pick") dialog.returnView = "pick";
  const previous = view;
  view = target;
  setupMessage("");
  renderDialog();
  if (!dialog.open) dialog.showModal();
  // Back in the list, return to the entry that was open.
  (dialogView.querySelector(`.row[data-view="${previous}"]`) ?? dialogHead.querySelector("h2")).focus();
}

dialog.addEventListener("cancel", event => {
  if (settingUpClient) event.preventDefault();
});
// The card that opened the dialog may have been drawn again or be gone.
dialog.addEventListener("close", () => {
  const opener = clients.querySelector(`[data-view="${view}"]`) ?? clients.querySelector(".card");
  view = undefined;
  opener?.focus();
});

function dialogButton(label, className, click) {
  const button = appendText(dialogActions, "button", label, className);
  button.type = "button";
  button.addEventListener("click", click);
}

function appendTitle(title, symbol, back) {
  if (back) {
    const button = viewButton(dialogHead, back, "back");
    button.title = text.back;
    button.setAttribute("aria-label", text.back);
    appendIcon(button, "back");
  }
  if (symbol) appendSymbol(dialogHead, symbol);
  const heading = appendText(dialogHead, "h2", title);
  heading.id = "dialog-title";
  heading.tabIndex = -1;
}

function renderDialog() {
  for (const part of [dialogHead, dialogView, dialogActions]) part.replaceChildren();
  if (view === "pick") return renderPick();
  renderClient(setupState.clients.find(client => client.id === view));
}

function renderClients() {
  clients.replaceChildren();
  if (!setupState.clients.every(hasCopperpour)) {
    const tile = viewButton(clients, "pick", "card tile");
    appendSymbol(tile, "connect");
    appendText(tile, "span", text.tile, "name");
    const open = setupState.clients.filter(client => !hasCopperpour(client));
    appendText(tile, "span", open.map(client => client.name).join(", "), "line");
  }
  for (const client of setupState.clients.filter(hasCopperpour)) {
    const card = viewButton(clients, client.id, "card");
    appendSymbol(card, client.id);
    appendBadge(card, client);
    appendText(card, "span", client.name, "name");
    appendText(card, "span", {
      configured: skillsOutdated(client) ? text.line_skills : text.line_configured,
      extension: text.line_extension,
      extension_conflict: text.line_twice,
      conflict: client.registered_command ? text.line_other_copy : text.line_differs,
      unavailable: text.line_unreadable,
    }[client.mcp], "line");
  }
}

function renderPick() {
  appendTitle(text.tile);
  const rows = appendText(dialogView, "div", "", "rows");
  const found = client => client.mcp === "unconfigured";
  const open = setupState.clients.filter(client => !hasCopperpour(client));
  for (const client of [...open.filter(found), ...open.filter(client => !found(client))]) {
    const row = viewButton(rows, client.id, "row");
    appendSymbol(row, client.id);
    appendText(row, "span", client.name, "name");
    if (!found(client)) appendText(row, "span", text.pick_missing, "line");
  }
  dialogButton(text.cancel, "", () => dialog.close());
}

function renderClient(client) {
  const words = message => message.replaceAll("{client}", client.name).replace("{path}", client.config_path);
  const say = (message, tag = "p") => {
    if (message) return appendText(dialogView, tag, words(message));
  };
  // Connecting the last client leaves nothing to go back to.
  appendTitle(client.name, client.id, setupState.clients.every(hasCopperpour) ? undefined : dialog.returnView);
  if (hasCopperpour(client)) appendBadge(dialogHead, client);

  const connect = client.mcp === "unconfigured";
  const updateSkills = client.guidance?.can_update;
  say({
    undetected: text.missing,
    unconfigured: text.connect_hint,
    extension: text.extension,
    extension_conflict: text.extension_twice,
    conflict: client.registered_command ? text.conflict_other_copy : text.conflict_differs,
    unavailable: text.unreadable,
  }[client.mcp]);
  if (client.registered_command) {
    say(`${text.other_copy} ${client.registered_command}`, "small");
    say(`${text.this_copy} ${setupState.executable}`, "small");
  }
  if (connect && client.id === "claude_desktop") {
    const hint = say(text.desktop_extension_hint + " ", "small");
    appendLink(hint, text.desktop_extension_link, "https://github.com/Copperpour/Copperpour/blob/main/docs/CLAUDE_DESKTOP_EXTENSION.md");
  }
  if (["configured", "conflict", "extension_conflict"].includes(client.mcp)) {
    say(`${text.settings_file} ${client.config_path}`, "small");
  }
  renderSkills(client, say);
  // An entry beside the extension would start a second copy.
  if (!client.mcp.startsWith("extension")) renderManualSetup(client);

  // The main action comes last, with the way out before it.
  const update = className => dialogButton(text.skills_update, className, () => changeClient(client.id, "guidance", text.skills_updating));
  if (connect && updateSkills) update("");
  dialogButton(connect || updateSkills ? text.cancel : text.close, "", () => dialog.close());
  if (connect) dialogButton(text.connect, "primary", () => changeClient(client.id, "mcp", text.connecting));
  else if (updateSkills) update("primary");
}

function renderSkills(client, say) {
  const skills = client.guidance;
  if (skills?.can_update) {
    say(skills.state === "out_of_sync" ? text.skills_differ : text.skills_records);
  } else if (skills?.state === "out_of_sync") {
    say(text.skills_check);
  }
}

function renderManualSetup(client) {
  const { instructions, snippet } = client.manual;
  const details = appendText(dialogView, "details", "");
  // Open where it is the way forward.
  details.open = ["undetected", "conflict", "unavailable"].includes(client.mcp);
  appendText(details, "summary", text.manual);
  appendText(details, "p", instructions);
  appendCopyBox(details, snippet);
}

function appendLink(parent, label, href) {
  const link = appendText(parent, "a", label);
  link.href = href;
  link.target = "_blank";
  link.rel = "noopener";
}

function appendCopyBox(parent, snippet) {
  const box = appendText(parent, "div", "", "entry");
  const entry = appendText(box, "pre", snippet);
  appendCopyButton(box, snippet, text.copy, () => window.getSelection().selectAllChildren(entry));
}

// Copies `snippet`. Where the browser refuses, `select` prepares copying by hand.
function appendCopyButton(parent, snippet, label, select) {
  const copy = appendText(parent, "button", "", "copy");
  copy.type = "button";
  copy.title = label;
  copy.setAttribute("aria-label", label);
  const icon = appendIcon(copy, "copy");
  const status = appendText(parent, "p", "");
  status.setAttribute("role", "status");
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(snippet);
      appendText(status, "span", text.copied, "unseen");
      icon.setAttribute("href", "#icon-copied");
      setTimeout(() => {
        status.replaceChildren();
        icon.setAttribute("href", "#icon-copy");
      }, 2000);
    } catch {
      select();
      status.textContent = text.copy_blocked;
    }
  });
  return copy;
}

async function loadClientSetup() {
  setupState = await request("GET", undefined, "/client-setup");
  renderClients();
}

async function changeClient(client, action, progress) {
  if (busy || settingUpClient) return;
  settingUpClient = true;
  syncControls();
  for (const button of dialog.querySelectorAll("button")) button.disabled = true;
  setupMessage(progress);
  let result;
  let failed = false;
  try {
    result = await request("POST", undefined, `/client-setup/${client}/${action}`);
  } catch (error) {
    result = error.message;
    failed = true;
  }
  try {
    await loadClientSetup();
  } catch (error) {
    result = `${result} ${text.refresh_failed} ${error.message}`;
    failed = true;
  }
  settingUpClient = false;
  syncControls();
  openDialog(client);
  setupMessage(result.replace("{client}", setupState.clients.find(({ id }) => id === client).name), failed);
}

function updateMessage(text, error = false) {
  show(updateStatus, text, error);
}

checkUpdate.addEventListener("click", async () => {
  checkUpdate.disabled = true;
  updateInstructions.textContent = "";
  updateRelease.hidden = true;
  updateMessage(text.update_checking);
  try {
    const report = await request("POST", undefined, "/update-check");
    updateMessage(report.message);
    if (report.upgrade) {
      const { steps, command, note } = report.upgrade;
      const list = appendText(updateInstructions, "ol", "");
      const [first] = steps.map(step => {
        const [before, after] = step.split("release page");
        const entry = appendText(list, "li", before);
        if (after !== undefined) {
          appendLink(entry, "release page", report.release_url);
          entry.append(after);
        }
        return entry;
      });
      if (command) {
        first.append(":");
        appendCopyBox(first, command);
      }
      if (note) appendText(updateInstructions, "small", note);
    }
    updateRelease.querySelector("a").href = report.release_url;
    updateRelease.hidden = false;
  } catch (error) {
    // The program names the releases page in its message. Make it a link.
    const [before, url, after] = error.message.split(/(https:\/\/\S+[^\s.])/);
    updateMessage(before, true);
    if (url) {
      appendLink(updateStatus, url, url);
      updateStatus.append(after);
    }
  } finally {
    checkUpdate.disabled = false;
  }
});

loadClientSetup().then(() => show(clientsStatus, "")).catch(error => show(clientsStatus, error.message, true));
watchSession();
