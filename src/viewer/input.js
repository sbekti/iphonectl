// Mouse, trackpad, touch and keyboard input on the screen, passed to the phone as it happens.
//
// As in Xcode's Simulator, holding Option shows two fingers mirrored around a center: pressing pinches,
// Option-Shift-pressing moves both together, and Option-Shift without pressing moves the center.

import { canvas, clamp, element, pointOf, points, view } from "./screen.js";
import { createTouch } from "./touch.js";

// While anything is held down, the server hears from the page this often, or it lets go.
const HOLDING_MS = 1000;
// Wheel and trackpad scrolling lifts its finger after this long without movement.
const WHEEL_PAUSE_MS = 150;
// Scrolling starts this far from the edges, where swipes mean Home, Notification Center and the like.
const EDGE = { side: 30, top: 90, bottom: 90 };
// How far apart a trackpad pinch puts its two fingers when it starts, in points.
const PINCH_SPAN = 120;
// Browser shortcuts the page can't or shouldn't take, kept even while the phone has the keyboard.
const BROWSER_KEEPS = new Set(["KeyQ", "KeyW", "KeyT", "KeyN", "KeyR"]);
// Modifier keys reach the phone only with another key, so Option and Shift for a pinch, or Command for the
// viewer's own shortcuts, never hold anything down on the phone.
const MODIFIERS = new Set([
  "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight",
]);

// `send` reaches the server, `afterInput` runs after input that may have changed the screen, and
// `isShortcut(event)` says whether the viewer handles a key itself.
export function startInput({ send, afterInput, isShortcut }) {
  const touch = createTouch({ send, onLift: afterInput });
  // How a pointer's second finger follows it: null for none, "pinch" to mirror it, or a fixed offset.
  const pointers = new Map();
  const keys = new Set();
  const modifiers = new Set();
  const buttons = new Set();
  let center = null;
  let hover = null;
  let wheel = null;

  setInterval(() => {
    if (touch.holding() || keys.size > 0 || buttons.size > 0) send({ type: "holding" });
  }, HOLDING_MS);

  // Fingers

  const pairCenter = () => (center ??= { x: points().width / 2, y: points().height / 2 });
  const mirror = (p) => onScreen({ x: 2 * pairCenter().x - p.x, y: 2 * pairCenter().y - p.y });
  const fingersFor = (p, follow) =>
    follow === null ? [p] : [p, follow === "pinch" ? mirror(p) : onScreen({ x: p.x + follow.x, y: p.y + follow.y })];

  element.addEventListener("pointerdown", (event) => {
    if (!view.video || (event.pointerType === "mouse" && event.button !== 0)) return;
    element.focus();
    endWheel();
    const p = pointOf(event);
    let follow = null;
    if (event.pointerType === "mouse" && event.altKey) {
      const other = mirror(p);
      follow = event.shiftKey ? { x: other.x - p.x, y: other.y - p.y } : "pinch";
    }
    if (!touch.press(event.pointerId, fingersFor(p, follow))) return;
    element.setPointerCapture(event.pointerId);
    pointers.set(event.pointerId, follow);
    showPair(null);
  });

  element.addEventListener("pointermove", (event) => {
    if (pointers.has(event.pointerId)) {
      touch.move(event.pointerId, fingersFor(pointOf(event), pointers.get(event.pointerId)));
      return;
    }
    if (event.pointerType !== "mouse" || !view.video) return;
    const p = pointOf(event);
    if (event.altKey && event.shiftKey && hover) {
      const c = pairCenter();
      center = onScreen({ x: c.x + p.x - hover.x, y: c.y + p.y - hover.y });
    }
    hover = p;
    showPair(event.altKey ? p : null);
  });

  const release = (event) => {
    if (!pointers.delete(event.pointerId)) return;
    touch.lift(event.pointerId);
  };
  element.addEventListener("pointerup", release);
  element.addEventListener("pointercancel", release);
  element.addEventListener("pointerleave", () => { hover = null; showPair(null); });

  // Two gray circles where Option would put the fingers.
  const ghosts = [0, 1].map(() => {
    const ghost = document.createElement("div");
    ghost.className = "finger ghost";
    ghost.hidden = true;
    element.append(ghost);
    return ghost;
  });

  function showPair(p) {
    const at = p ? [p, mirror(p)] : [];
    const { width, height } = view.video ? points() : { width: 1, height: 1 };
    ghosts.forEach((ghost, i) => {
      ghost.hidden = !at[i];
      if (at[i]) Object.assign(ghost.style, { left: `${at[i].x / width * 100}%`, top: `${at[i].y / height * 100}%` });
    });
  }

  // Wheel and trackpad: scrolling drags a finger, the way it would on the phone, and a trackpad pinch
  // (which Chrome reports as a wheel with Control held) pinches two.

  element.addEventListener("wheel", (event) => {
    if (!view.video) return;
    event.preventDefault();
    const perPixel = points().width / canvas.getBoundingClientRect().width;
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? points().height * 0.8 / perPixel : 1;
    const dx = event.deltaX * unit * perPixel;
    const dy = event.deltaY * unit * perPixel;
    const kind = event.ctrlKey ? "pinch" : "scroll";
    if (wheel?.kind !== kind) {
      endWheel();
      const start = kind === "scroll" ? awayFromEdges(pointOf(event)) : pointOf(event);
      wheel = { kind, start, at: start, span: PINCH_SPAN, timer: null };
      if (!touch.press("wheel", wheelFingers())) {
        wheel = null;
        return;
      }
    }
    if (kind === "scroll") {
      // Content follows the finger, so scrolling down means the finger moves up.
      wheel.at = { x: wheel.at.x - dx, y: wheel.at.y - dy };
      const kept = awayFromEdges(wheel.at);
      if (kept.x !== wheel.at.x || kept.y !== wheel.at.y) {
        // Out of room: lift, and carry on from where the scroll started.
        touch.lift("wheel");
        wheel.at = wheel.start;
        touch.press("wheel", wheelFingers());
      } else {
        touch.move("wheel", wheelFingers());
      }
    } else {
      wheel.span = clamp(wheel.span * Math.exp(-dy / 100), 20, Math.max(points().width, points().height));
      touch.move("wheel", wheelFingers());
    }
    clearTimeout(wheel.timer);
    wheel.timer = setTimeout(endWheel, WHEEL_PAUSE_MS);
  }, { passive: false });

  function wheelFingers() {
    if (wheel.kind === "scroll") return [wheel.at];
    const half = wheel.span / 2 / Math.SQRT2;
    const { x, y } = wheel.start;
    return [onScreen({ x: x - half, y: y - half }), onScreen({ x: x + half, y: y + half })];
  }

  function endWheel() {
    if (!wheel) return;
    clearTimeout(wheel.timer);
    wheel = null;
    touch.lift("wheel");
  }

  // Keyboard: every key goes to the phone as it's pressed and let go, as from a hardware keyboard.

  element.addEventListener("keydown", (event) => {
    if (event.key === "Alt" || event.key === "Shift") showPair(event.altKey && hover ? hover : null);
    if (isShortcut(event) || event.isComposing || !event.code || event.code === "Unidentified") return;
    if ((event.metaKey || event.ctrlKey) && BROWSER_KEEPS.has(event.code)) return;
    event.preventDefault();
    if (event.code === "CapsLock") {
      toggleCapsLock();
      return;
    }
    if (MODIFIERS.has(event.code)) {
      if (!keys.has(event.code)) modifiers.add(event.code);
      return;
    }
    if (keys.has(event.code)) return;
    for (const modifier of modifiers) pressKey(modifier);
    modifiers.clear();
    pressKey(event.code);
  });

  element.addEventListener("keyup", (event) => {
    if (event.key === "Alt" || event.key === "Shift") showPair(event.altKey && hover ? hover : null);
    modifiers.delete(event.code);
    if (event.code === "CapsLock") toggleCapsLock();
    if (!keys.has(event.code)) return;
    event.preventDefault();
    letGoOfKey(event.code);
    // Browsers on macOS don't report keys let go while Command is held, so Command lets go of them all.
    if (event.key === "Meta") letGoOfKeys();
  });

  // On macOS, browsers report Caps Lock pressed when it turns on and let go when it turns off. Each is one
  // press on the phone, or it would count as a key held all the while.
  function toggleCapsLock() {
    send({ type: "key", code: "CapsLock", down: true });
    send({ type: "key", code: "CapsLock", down: false });
  }

  function pressKey(code) {
    keys.add(code);
    send({ type: "key", code, down: true });
  }

  function letGoOfKey(code) {
    keys.delete(code);
    send({ type: "key", code, down: false });
  }

  function letGoOfKeys() {
    modifiers.clear();
    [...keys].forEach(letGoOfKey);
  }

  element.addEventListener("blur", letGoOfKeys);
  window.addEventListener("blur", letGoOfKeys);

  // Buttons are held as long as the mouse is. A click from the keyboard is a short press.
  function button(name, down) {
    if (buttons.has(name) === down) return;
    if (down) buttons.add(name); else buttons.delete(name);
    send({ type: "button", button: name, down });
    if (!down) afterInput();
  }

  function stopGestures() {
    pointers.clear();
    clearTimeout(wheel?.timer);
    wheel = null;
    modifiers.clear();
    showPair(null);
  }

  // After the screen turns, points mean other places, so everything held is let go. The server does the same,
  // but a message already on its way could press something again, so the page says so too.
  function letGoOfEverything() {
    stopGestures();
    touch.liftAll();
    letGoOfKeys();
    [...buttons].forEach((name) => button(name, false));
  }

  // The connection dropped, and the server let go of everything with it.
  function forget() {
    stopGestures();
    keys.clear();
    buttons.clear();
    touch.forget();
  }

  return { button, letGoOfEverything, forget, touched: touch.touched };
}

function onScreen({ x, y }) {
  const { width, height } = points();
  return { x: clamp(x, 0, width), y: clamp(y, 0, height) };
}

function awayFromEdges({ x, y }) {
  const { width, height } = points();
  return { x: clamp(x, EDGE.side, width - EDGE.side), y: clamp(y, EDGE.top, height - EDGE.bottom) };
}
