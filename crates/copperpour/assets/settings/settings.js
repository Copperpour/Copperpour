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
const items = [...form.querySelectorAll(".item")];
const settingsProblem = document.querySelector("#settings-problem");
const catalog = document.querySelector("#catalog");
const [catalogBar, catalogNote, catalogStatus, catalogButton] = document.querySelector("#catalog-actions").children;
// The state of a catalog download, once there was one.
let download = { state: "none" };
// Only one loop asks for the progress.
let following = false;
const http = document.querySelector("#http");
// What Copperpour uses: undefined while the page looks, null when it could not.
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
// What the dialog shows: "pick", "catalog", or a client's id. While it asks, `asking` says what for.
let view;
let asking;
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
  stop_download_question: "The catalog is still downloading. Close Settings and stop the download?",
  ended: "Settings closed. You can close this tab.",
  ended_steps: "Settings closed. Finish the steps below, then close this tab.",
  session_expired: "Settings session expired. Reopen Settings from the Copperpour button in KiCad, or run copperpour settings in a terminal.",
  checking: "Checking…",
  failed: "Could not check status. Reload the page.",
  not_checked: "Not checked. Fix the saved settings first.",
  change: "Change",
  accept: "Accept",
  path_copy: "Copy path",
  finish_path: "Accept or cancel the open field first.",
  unsaved_path: "Not saved yet. Copperpour checks it after you save.",
  unsaved_automatic: "Not saved yet. Automatic detection applies after you save.",
  unsaved_default: "Not saved yet. The default location applies after you save.",
  cli_ready: "KiCad {version} ready",
  cli_missing: "Not found. Install KiCad 10 or newer, or set the path yourself.",
  cli_old: "Found KiCad {version}. Copperpour needs KiCad 10 or newer.",
  cli_failed: "Could not run this program or read its KiCad version.",
  cli_own_missing: "No program found here.",
  cli_off: "Turned off in your settings file",
  ipc_ready: "KiCad {version} is running and ready",
  ipc_off: "Enable KiCad API is off in KiCad {version}. Turn it on under Preferences, Plugins, then reload this page.",
  ipc_closed: "No open KiCad found. Copperpour connects automatically when KiCad is running.",
  ipc_unknown: "No KiCad answered. Open KiCad and check that Enable KiCad API is on in Preferences, Plugins.",
  ipc_busy: "KiCad did not answer in time. Close any open dialogs and reload.",
  ipc_old: "KiCad {version} is running. Copperpour needs KiCad 10 or newer.",
  ipc_several: "Several copies of KiCad are running. Copperpour picks the one with your board automatically.",
  ipc_own_silent: "No KiCad answered here. Open KiCad or check the address.",
  ipc_env: "from KICAD_API_SOCKET",
  catalog_missing: "Not downloaded",
  catalog_own_missing: "No catalog at this location yet. Download saves it here.",
  catalog_found: "Downloaded ({size}, {date})",
  catalog_size: "Downloads about 190 MB, needs about 1.5 GB free while preparing, and uses about 420 MB afterward.",
  download: "Download",
  downloading: "Downloading: {done} MB of about 190 MB.",
  preparing: "Preparing the catalog. This can take a minute.",
  keep_open: "Closing Settings stops the download.",
  cancel_download: "Cancel download",
  download_done: "Catalog downloaded.",
  download_canceled: "Download canceled. Nothing was changed.",
  download_failed: "Could not download the catalog. {reason} Nothing was changed.",
  remove: "Remove",
  remove_title: "JLCPCB parts catalog",
  remove_question: "Remove the parts catalog? This frees {size}. You can download it again anytime.",
  removed: "Catalog removed.",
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
  extension_twice: "Claude Desktop has both the Copperpour extension and a settings file entry, so Copperpour can start twice. Disconnect removes the entry and keeps the extension.",
  reconnect: "Reconnect",
  reconnecting: "Reconnecting…",
  reconnect_other_copy: "This entry starts another copy of Copperpour. Reconnect to use this copy.",
  reconnect_differs: "The Copperpour entry is turned off or uses different options. Reconnect to replace it.",
  reconnect_question: "Replace the Copperpour entry in {path}? Any custom options in that entry will be lost.",
  replace: "Replace",
  entry_title: "Current entry",
  entry_hidden: "Values that may be secret are hidden.",
  this_copy: "This copy:",
  disconnect: "Disconnect",
  disconnecting: "Disconnecting…",
  disconnect_question: "Disconnect {client}? This removes only the Copperpour entry from {path}; the rest of the file and installed skills stay.",
  unreadable: "Could not read {client}'s settings file. Fix it or use the entry below.",
  settings_file: "Settings file:",
  manual: "Manual setup",
  skills_update: "Update skills",
  skills_updating: "Updating skills…",
  skills_differ: "Installed skills differ from this version. Updating keeps files you edited.",
  skills_records: "Skills are up to date. Only Copperpour's skill record needs updating.",
  skills_check: "Installed skills differ from this version. Compare them manually using the Skills guide on the page.",
  update_checking: "Checking for updates…",
  settings_failed: "Could not read the saved settings. {reason}",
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
    throw Object.assign(new Error(await response.text()), { status: response.status });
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
  settingsProblem.textContent = detected?.wrongSettings ? text.settings_failed.replace("{reason}", detected.failed) : "";
  for (const item of items) showItem(item);
  showCatalog();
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
  const open = form.querySelector(".item-field:not([hidden]) input");
  if (open) {
    message(text.finish_path, true);
    return open.focus();
  }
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
  const found = await request("GET", undefined, "/detected").catch(({ message, status }) => ({ failed: message, wrongSettings: status === 422 }));
  if (current !== detection) return;
  detected = found;
  syncControls();
}

// A state in words, the paths or addresses it is about, and whether it needs fixing.
function describe(name, own) {
  if (!detected?.kicad_cli) return [!detected ? text.checking : detected.wrongSettings ? text.not_checked : text.failed, own ? [own] : []];
  if (name === "kicad_cli") {
    const { status, reason, version, executable_path: path } = detected.kicad_cli;
    if (status === "ready") return [text.cli_ready.replace("{version}", version), [path]];
    if (reason === "disabled") return [text.cli_off, [], true];
    if (reason === "unsupported_version") return [text.cli_old.replace("{version}", version), [path], true];
    if (reason === "not_found") return own ? [text.cli_own_missing, [own], true] : [text.cli_missing, [], true];
    return [text.cli_failed, [path], true];
  }
  if (name === "ipc_address") {
    const { status, reason, version, source, addresses, api_enabled: enabled, api_version: found } = detected.ipc;
    const fromEnv = source === "KICAD_API_SOCKET";
    const used = fromEnv ? [`${addresses[0]} ${text.ipc_env}`] : addresses;
    if (reason === "unsupported_version") return [text.ipc_old.replace("{version}", version), used, true];
    // It works without an open board, too.
    if (version && (status === "ready" || ["no_pcb_document", "pcb_editor_unavailable"].includes(reason))) return [text.ipc_ready.replace("{version}", version), used];
    if (reason === "ambiguous_endpoint") return [text.ipc_several, addresses];
    if (reason === "timed_out" || status === "not_ready") return [text.ipc_busy, used];
    // Only the user can turn this on. A KiCad that is just closed needs nothing.
    if (enabled === false) return [text.ipc_off.replace("{version}", found), own ? used : [], true];
    // KiCad keeps its socket file when it closes, so a detected address says nothing here.
    return own || fromEnv ? [text.ipc_own_silent, used] : [enabled ? text.ipc_closed : text.ipc_unknown, []];
  }
  const { path, bytes, modified_unix: modified } = detected.catalog ?? {};
  if (bytes == null) return [own ? text.catalog_own_missing : text.catalog_missing, path ? [path] : []];
  const date = new Date(modified * 1000).toLocaleDateString(undefined, { dateStyle: "medium" });
  return [text.catalog_found.replace("{size}", sizeOf(bytes)).replace("{date}", date), [path]];
}

function sizeOf(bytes) {
  return bytes < 1e9 ? `${Math.max(1, Math.round(bytes / 1e6))} MB` : `${(bytes / 1e9).toFixed(1)} GB`;
}

// The accepted value is in the hidden field that the form saves. It waits there for Save changes.
function showItem(item) {
  const { input, state, paths, links, change, automatic, field } = item.parts;
  const own = initial.get(input.name);
  const pending = input.value !== own;
  const isCatalog = input.name === "jlcpcb_db_path";
  const [words, values, error = false] = pending
    ? [input.value ? text.unsaved_path : isCatalog ? text.unsaved_default : text.unsaved_automatic, input.value ? [input.value] : []]
    : describe(input.name, own);
  show(state, words, error);
  state.toggleAttribute("data-pending", pending);
  // Drawn again only for other paths, so that a copy button keeps the focus.
  if (paths.dataset.shown !== values.join("\n")) {
    paths.dataset.shown = values.join("\n");
    paths.replaceChildren();
    for (const value of values) appendPath(paths, value);
  }
  const editing = !field.hidden;
  paths.hidden = editing;
  links.hidden = editing || (isCatalog && downloading());
  change.textContent = values.length ? text.change : item.dataset.set;
  automatic.hidden = !input.value;
  for (const button of item.querySelectorAll("button")) button.disabled = busy;
}

// Without the note about where an address comes from.
function bare(path) {
  return path.replace(` ${text.ipc_env}`, "");
}

function appendPath(parent, path) {
  const row = appendText(parent, "div", "", "path");
  const words = appendText(row, "span", "");
  words.title = path;
  // The end of a path says the most: its last part, unless that is very long.
  const cut = Math.max(path.length - 28, path.search(/[/\\][^/\\]*$/), 0);
  appendText(words, "span", path.slice(0, cut));
  const end = appendText(words, "span", path.slice(cut));
  const select = () => window.getSelection().setBaseAndExtent(words, 0, end.firstChild, bare(path).length - cut);
  const copy = appendCopyButton(row, bare(path), text.path_copy, select);
  copy.setAttribute("aria-label", `${text.path_copy}: ${path}`);
}

function openItem(item, open) {
  const { input, field, editor, paths, change } = item.parts;
  field.hidden = !open;
  if (open) {
    editor.value = input.value;
    editor.placeholder = bare(paths.dataset.shown.split("\n")[0]);
  }
  syncControls();
  (open ? editor : change).focus();
}

for (const item of items) {
  const input = item.querySelector("input");
  const paths = appendText(item, "div", "");
  const links = appendText(item, "div", "", "item-links");
  const field = appendText(item, "div", "", "item-field");
  field.hidden = true;
  const editor = appendText(field, "input", "");
  editor.type = "text";
  editor.spellcheck = false;
  const button = (parent, label, click, className) => {
    const button = appendText(parent, "button", label, className);
    button.type = "button";
    button.addEventListener("click", click);
    return button;
  };
  const cancel = () => openItem(item, false);
  const accept = value => {
    input.value = value;
    message("");
    openItem(item, false);
  };
  // Windows copies a path with quotes around it.
  const acceptEditor = () => accept(editor.value.trim().replace(/^"(.*)"$/, "$1"));
  const change = button(links, "", () => openItem(item, true), "link");
  const automatic = button(links, item.dataset.automatic, () => accept(""), "link");
  const named = [editor, change, automatic, button(field, text.cancel, cancel), button(field, text.accept, acceptEditor)];
  for (const control of named.slice(1)) control.setAttribute("aria-describedby", `${input.name}-name`);
  editor.setAttribute("aria-labelledby", `${input.name}-name`);
  editor.addEventListener("keydown", event => {
    const action = { Enter: acceptEditor, Escape: cancel }[event.key];
    if (!action || event.isComposing) return;
    event.preventDefault();
    action();
  });
  item.parts = { input, state: item.querySelector(".item-state"), paths, links, change, automatic, field, editor };
}

function showHttp() {
  const choice = form.elements.namedItem("transport").value;
  http.hidden = choice === "stdio" || !detected;
  if (http.hidden) return;
  const { failed } = detected;
  for (const address of form.querySelectorAll("[data-address]")) address.textContent = failed ? text.http_address : detected.http.url;
  const box = http.firstElementChild;
  box.replaceChildren();
  if (failed) show(appendText(box, "p", ""), text.settings_failed.replace("{reason}", failed), true);
  else appendCopyBox(box, choice === "http" ? detected.http.command : detected.http.args);
}

function downloading() {
  return download.state === "downloading" || download.state === "preparing";
}

function showCatalog() {
  catalog.hidden = detected?.catalog === null;
  const active = downloading();
  // While the page looks again, the button stays, and with it the focus.
  if (detected === undefined && !active) return;
  const path = form.elements.namedItem("jlcpcb_db_path").value;
  // The program works with the saved location.
  const settled = detected?.catalog && path === initial.get("jlcpcb_db_path");
  const missing = settled && detected.catalog.bytes == null;
  const megabytes = Math.round((download.bytes ?? 0) / 1e6);
  catalogBar.hidden = !active;
  if (download.state === "preparing") catalogBar.removeAttribute("value");
  else catalogBar.value = megabytes;
  const progress = download.state === "preparing" ? text.preparing : text.downloading.replace("{done}", megabytes);
  catalogNote.textContent = active ? `${progress} ${text.keep_open}` : missing ? text.catalog_size : "";
  catalogBar.setAttribute("aria-label", progress);
  catalogButton.textContent = active ? text.cancel_download : missing ? text.download : text.remove;
  // Copperpour never deletes a file that the user chose.
  catalogButton.hidden = !active && !missing && !(settled && detected.catalog.default);
  catalogButton.disabled = busy;
}

function catalogMessage(text, error = false) {
  show(catalogStatus, text, error);
}

async function followDownload() {
  if (following) return;
  following = true;
  try {
    do {
      download = await request("GET", undefined, "/catalog");
      syncControls();
      if (downloading()) await new Promise(resolve => setTimeout(resolve, 500));
    } while (downloading());
  } catch (error) {
    download = { state: "none" };
    syncControls();
    return catalogMessage(error.message, true);
  } finally {
    following = false;
  }
  if (download.state === "none") return;
  await detect();
  if (download.state === "done" && detected?.catalog?.bytes != null) catalogMessage(text.download_done);
  else if (download.state === "failed") catalogMessage(text.download_failed.replace("{reason}", download.reason), true);
  else if (download.state === "canceled") catalogMessage(text.download_canceled);
}

catalogButton.addEventListener("click", async () => {
  if (!detected?.catalog && !downloading()) return;
  if (!downloading() && detected.catalog.bytes != null) return openDialog("catalog");
  catalogMessage("");
  try {
    if (downloading()) return await request("DELETE", undefined, "/catalog/download");
    await request("POST", undefined, "/catalog/download");
    await followDownload();
  } catch (error) {
    catalogMessage(error.message, true);
  }
});

close.addEventListener("click", async () => {
  const typed = items.some(({ parts }) => !parts.field.hidden && parts.editor.value !== parts.input.value);
  if ((typed || Object.keys(edits()).length) && !window.confirm(text.discard_question)) return;
  if (downloading() && !window.confirm(text.stop_download_question)) return;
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
  // After a reload, a download may still run.
  followDownload();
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

function openDialog(target, ask) {
  // A client opened from the list of clients leads back to it.
  if (!dialog.open) dialog.returnView = undefined;
  else if (view === "pick") dialog.returnView = "pick";
  const previous = view;
  view = target;
  asking = ask;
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
  const opener = view === "catalog" ? catalogButton : clients.querySelector(`[data-view="${view}"]`) ?? clients.querySelector(".card");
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
  if (view === "catalog") return renderRemoveCatalog();
  renderClient(setupState.clients.find(client => client.id === view));
}

// Asks before something is taken away. The question stands in the dialog that led to it.
function renderQuestion(question, label, cancel, act) {
  appendText(dialogView, "p", question);
  dialogButton(text.cancel, "", cancel);
  dialogButton(label, "primary", act);
}

function renderRemoveCatalog() {
  appendTitle(text.remove_title);
  renderQuestion(text.remove_question.replace("{size}", sizeOf(detected.catalog.bytes)), text.remove, () => dialog.close(), async () => {
    try {
      await request("DELETE", undefined, "/catalog");
      dialog.close();
      catalogMessage(text.removed);
      await detect();
    } catch (error) {
      setupMessage(error.message, true);
    }
  });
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
  appendTitle(client.name, client.id, asking || setupState.clients.every(hasCopperpour) ? undefined : dialog.returnView);
  if (hasCopperpour(client)) appendBadge(dialogHead, client);

  if (asking) {
    const [question, label, progress] = asking === "reconnect"
      ? [text.reconnect_question, text.replace, text.reconnecting]
      : [text.disconnect_question, text.disconnect, text.disconnecting];
    return renderQuestion(words(question), label, () => openDialog(client.id), () => changeClient(client.id, asking, progress));
  }

  const connect = client.mcp === "unconfigured";
  const conflict = client.mcp === "conflict";
  const updateSkills = client.guidance?.can_update;
  say({
    undetected: text.missing,
    unconfigured: text.connect_hint,
    extension: text.extension,
    extension_conflict: text.extension_twice,
    conflict: client.registered_command ? text.reconnect_other_copy : text.reconnect_differs,
    unavailable: text.unreadable,
  }[client.mcp]);
  if (conflict) {
    say(text.entry_title);
    for (const entry of client.replaces) appendText(appendText(dialogView, "div", "", "entry"), "pre", entry);
    if (client.replaces.some(entry => entry.includes("(hidden)"))) say(text.entry_hidden, "small");
    if (client.registered_command) say(`${text.this_copy} ${setupState.executable}`, "small");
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
  if (["configured", "conflict", "extension_conflict"].includes(client.mcp)) {
    dialogButton(text.disconnect, "apart", () => openDialog(client.id, "disconnect"));
  }
  const main = connect || conflict;
  const update = className => dialogButton(text.skills_update, className, () => changeClient(client.id, "guidance", text.skills_updating));
  if (main && updateSkills) update("");
  dialogButton(main || updateSkills ? text.cancel : text.close, "", () => dialog.close());
  if (connect) dialogButton(text.connect, "primary", () => changeClient(client.id, "mcp", text.connecting));
  else if (conflict) dialogButton(text.reconnect, "primary", () => openDialog(client.id, "reconnect"));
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
  details.open = client.mcp === "undetected" || client.mcp === "unavailable";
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
