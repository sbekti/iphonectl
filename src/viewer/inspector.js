// The inspector: outlines the element under the pointer and names it, from the phone's accessibility tree.

import { clamp, element, pointOf, points, view } from "./screen.js";

// What's on screen changes after input; this long afterwards it has usually settled.
const SETTLE_MS = 700;

const highlight = document.getElementById("highlight");
const label = document.getElementById("label");

export function createInspector({ send }) {
  let on = false;
  let elements = [];
  // Each request has a number, and only the answer to the latest one is used. An older answer may describe
  // the screen before it turned.
  let latest = 0;
  let refreshTimer = null;

  function request() {
    elements = [];
    hide();
    if (on) send({ type: "inspect", id: ++latest });
  }

  function toggle() {
    on = !on;
    request();
    return on;
  }

  function receive(message) {
    if (on && message.id === latest) elements = message.elements;
  }

  function refreshSoon() {
    if (!on) return;
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(request, SETTLE_MS);
  }

  element.addEventListener("pointermove", (event) => {
    if (!on || event.buttons !== 0 || !view.video) return;
    const p = pointOf(event);
    // The smallest element under the pointer is the most specific one.
    const under = elements
      .filter(({ frame: [x, y, w, h] }) => p.x >= x && p.x <= x + w && p.y >= y && p.y <= y + h)
      .sort((a, b) => a.frame[2] * a.frame[3] - b.frame[2] * b.frame[3])[0];
    if (under) show(under); else hide();
  });

  element.addEventListener("pointerleave", hide);

  // `request` also serves after the screen turns: the old outlines no longer fit.
  return { toggle, receive, refreshSoon, screenTurned: request };
}

function show({ kind, label: text, value, frame: [x, y, w, h] }) {
  const { width, height } = points();
  Object.assign(highlight.style, {
    left: `${x / width * 100}%`, top: `${y / height * 100}%`,
    width: `${w / width * 100}%`, height: `${h / height * 100}%`,
  });
  const name = text || value;
  label.textContent = name ? `${kind} “${name}”` : kind;
  // Above the element when there's room, otherwise below it.
  const above = y > height * 0.08;
  Object.assign(label.style, {
    left: `${clamp(x / width * 100, 0, 70)}%`,
    top: above ? "" : `${(y + h) / height * 100 + 1}%`,
    bottom: above ? `${(1 - y / height) * 100 + 1}%` : "",
  });
  highlight.hidden = false;
  label.hidden = false;
}

function hide() {
  highlight.hidden = true;
  label.hidden = true;
}
