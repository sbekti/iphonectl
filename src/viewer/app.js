// The viewer: connects to the server, shows the phone's screen, and wires up the toolbar.

import { createInspector } from "./inspector.js";
import { startInput } from "./input.js";
import { canvas, element as screen, setOrientation, setVideo } from "./screen.js";
import { createVideo } from "./video.js";

const RECONNECT_DELAYS_MS = [500, 1000, 2000, 4000, 8000];

const statusLine = document.getElementById("status");
const fpsLine = document.getElementById("fps");
const dot = document.getElementById("dot");

let socket = null;
let reconnects = 0;
// The last problem the server reported, kept on screen while reconnecting.
let lastProblem = "";
let statusTimer = null;

function setStatus(text, { failing = false, linger = false } = {}) {
  statusLine.textContent = text;
  statusLine.classList.toggle("failing", failing);
  clearTimeout(statusTimer);
  if (linger) statusTimer = setTimeout(() => setStatus(""), 5000);
}

function setLive(state) {
  dot.classList.toggle("live", state === "live");
  dot.classList.toggle("offline", state === "offline");
}

function send(message) {
  if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
}

const video = createVideo({
  send,
  report: (text, failing) => setStatus(text, { failing }),
  live: () => {
    setLive("live");
    setStatus("");
  },
});
const inspector = createInspector({ send });
const input = startInput({
  send,
  afterInput: () => inspector.refreshSoon(),
  isShortcut: (event) => Boolean(shortcutFor(event)),
});

setInterval(() => {
  const frames = video.takeFrameCount();
  fpsLine.textContent = frames > 0 ? `${frames} fps` : "";
}, 1000);

// Connection

function connect() {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  socket = new WebSocket(`${scheme}://${location.host}/view/ws`);
  socket.binaryType = "arraybuffer";
  let opened = false;
  socket.onopen = () => { opened = true; };
  socket.onmessage = receive;
  socket.onclose = async () => {
    setLive("offline");
    video.stop();
    input.forget();
    // The server resumes agents when a viewer leaves.
    showPaused(false);
    // A refused socket may mean the session ended, which needs the sign-in page. Ask before reloading: a
    // server that's restarting or out of reach only needs another try.
    if (!opened && !(await stillSignedIn())) {
      location.reload();
      return;
    }
    const delay = RECONNECT_DELAYS_MS[Math.min(reconnects++, RECONNECT_DELAYS_MS.length - 1)];
    setStatus(lastProblem ? `${lastProblem} Retrying…` : "Lost the connection. Reconnecting…",
      { failing: Boolean(lastProblem) });
    setTimeout(connect, delay);
  };
}

async function stillSignedIn() {
  try {
    return (await fetch("/view/session")).status !== 401;
  } catch {
    return true;
  }
}

async function receive({ data }) {
  if (typeof data !== "string") {
    video.decode(new Uint8Array(data));
    return;
  }
  const message = JSON.parse(data);
  switch (message.type) {
    case "hello":
      reconnects = 0;
      lastProblem = "";
      document.getElementById("name").textContent = message.name;
      document.getElementById("version").textContent = `iOS ${message.ios_version}`;
      document.title = message.name;
      setVideo(message);
      break;
    case "codec":
      await video.start(message.codec);
      break;
    case "orientation":
      setOrientation(message.orientation);
      input.letGoOfEverything();
      inspector.screenTurned();
      break;
    case "touched":
      input.touched();
      break;
    case "paused":
      showPaused(message.paused);
      break;
    case "elements":
      inspector.receive(message);
      break;
    case "error":
      lastProblem = message.message;
      setStatus(message.message, { failing: true, linger: true });
      break;
  }
}

// Toolbar and shortcuts, which follow iPhone Mirroring: Command-1 to 4 for Home, the App Switcher,
// Spotlight and Control Center.

const commandKey = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl+";
const shortcuts = new Map();

for (const tool of document.querySelectorAll(".tool[data-shortcut]")) {
  shortcuts.set(tool.dataset.shortcut, tool);
  tool.title = `${tool.getAttribute("aria-label")} (${commandKey}${tool.dataset.shortcut.toUpperCase()})`;
}

// Hardware buttons stay pressed as long as the mouse button does, so holding Lock brings up Siri.
for (const control of document.querySelectorAll("[data-button]")) {
  const name = control.dataset.button;
  control.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    control.setPointerCapture(event.pointerId);
    input.button(name, true);
  });
  control.addEventListener("lostpointercapture", () => input.button(name, false));
  control.addEventListener("click", (event) => {
    // A click from the keyboard or a shortcut has no pointer press before it.
    if (event.detail === 0) send({ type: "press", button: name });
    afterControl();
  });
}

for (const control of document.querySelectorAll("[data-view]")) {
  control.addEventListener("click", () => {
    send({ type: "open", view: control.dataset.view });
    inspector.refreshSoon();
    afterControl();
  });
}

function afterControl() {
  document.getElementById("more").hidePopover?.();
  // The keyboard should keep going to the phone, not to the control just clicked.
  screen.focus();
}

function shortcutFor(event) {
  if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return undefined;
  return shortcuts.get(event.key.toLowerCase());
}

window.addEventListener("keydown", (event) => {
  const tool = shortcutFor(event);
  if (!tool) return;
  event.preventDefault();
  tool.click();
});

// Place the More menu under its button.
const more = document.getElementById("more");
more.addEventListener("beforetoggle", (event) => {
  if (event.newState !== "open") return;
  const anchor = document.querySelector('[popovertarget="more"]').getBoundingClientRect();
  more.style.top = `${anchor.bottom + 6}px`;
  more.style.left = `${Math.max(8, anchor.right - 190)}px`;
});

// Pausing stops agents from touching or typing until it's turned off or this viewer closes.
const pauseButton = document.getElementById("pause");
pauseButton.title = "Pause agents, so only you use the phone";
pauseButton.addEventListener("click", () => {
  send({ type: "pause", paused: pauseButton.getAttribute("aria-pressed") !== "true" });
  screen.focus();
});

function showPaused(paused) {
  pauseButton.setAttribute("aria-pressed", String(paused));
  pauseButton.setAttribute("aria-label", paused ? "Resume agents" : "Pause agents");
  setStatus(paused ? "Agents are paused. Only you can use the phone." : "");
}

const inspectButton = document.getElementById("inspect");
inspectButton.addEventListener("click", () => {
  inspectButton.setAttribute("aria-pressed", String(inspector.toggle()));
});

// The screenshot is the picture as shown, at the phone's full resolution.
document.getElementById("screenshot").addEventListener("click", () => {
  canvas.toBlob((blob) => {
    const link = document.createElement("a");
    const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
    link.href = URL.createObjectURL(blob);
    link.download = `iphone-${stamp}.png`;
    link.click();
    // The download needs the address a moment longer than the click.
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    setStatus("Saved a screenshot.", { linger: true });
  }, "image/png");
});

connect();
