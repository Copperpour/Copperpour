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

function message(text, error = false) {
  status.textContent = text;
  status.toggleAttribute("data-error", error);
}

async function request(method, body) {
  const response = await fetch("/settings", {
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
  close.disabled = busy;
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
  watchSession();
}).catch(error => message(error.message, true));
