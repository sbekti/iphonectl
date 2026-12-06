// Fingers on the phone's screen, sent as they move.
//
// Each message lists every finger that's down. One message is on its way at a time: the next goes once the
// server answers `touched`, and moves made meanwhile are merged, so a slow link doesn't build up lag. A
// finger touching down or lifting is never merged away, so even the quickest tap reaches the phone.

import { element, points } from "./screen.js";

// The phone's touchscreen tracks this many fingers.
const MAX_FINGERS = 5;

// `onLift` runs when the last finger lifts.
export function createTouch({ send, onLift }) {
  // Each source, such as a pointer or the wheel, owns one or two fingers: [{ id, x, y }] in points.
  const sources = new Map();
  const marks = new Map();
  let queue = [];
  let waiting = false;

  function fingers() {
    return [...sources.values()].flat().map(({ id, x, y }) => ({ id, x: round(x), y: round(y) }));
  }

  function changed() {
    const now = fingers();
    const last = queue.at(-1);
    if (last && sameFingers(last, now)) queue[queue.length - 1] = now;
    else queue.push(now);
    next();
    draw(now);
  }

  function next() {
    if (waiting || queue.length === 0) return;
    waiting = true;
    send({ type: "touch", fingers: queue.shift() });
  }

  function freeIds(count) {
    const used = new Set(fingers().map((f) => f.id));
    const free = [];
    for (let id = 0; id < MAX_FINGERS && free.length < count; id++) {
      if (!used.has(id)) free.push(id);
    }
    return free.length === count ? free : null;
  }

  // Puts down a finger at each point for `source`. Returns false if the phone has no fingers to spare.
  function press(source, at) {
    const ids = freeIds(at.length);
    if (!ids || sources.has(source)) return false;
    sources.set(source, at.map((p, i) => ({ id: ids[i], ...p })));
    changed();
    return true;
  }

  function move(source, at) {
    const own = sources.get(source);
    if (!own) return;
    own.forEach((finger, i) => Object.assign(finger, at[i]));
    changed();
  }

  function lift(source) {
    if (!sources.delete(source)) return;
    changed();
    if (sources.size === 0) onLift();
  }

  // Lifts every finger, even ones the server already let go of: a touch still on its way could otherwise put
  // one back down.
  function liftAll() {
    if (sources.size === 0) return;
    sources.clear();
    changed();
  }

  // The connection dropped, and the server let go of everything with it.
  function forget() {
    sources.clear();
    queue = [];
    waiting = false;
    draw([]);
  }

  // A circle under each finger, as iOS shows with Show Touches turned on.
  function draw(now) {
    for (const [id, mark] of marks) {
      if (!now.some((f) => f.id === id)) {
        mark.remove();
        marks.delete(id);
      }
    }
    if (now.length === 0) return;
    const { width, height } = points();
    for (const { id, x, y } of now) {
      if (!marks.has(id)) {
        const mark = document.createElement("div");
        mark.className = "finger";
        element.append(mark);
        marks.set(id, mark);
      }
      Object.assign(marks.get(id).style, { left: `${x / width * 100}%`, top: `${y / height * 100}%` });
    }
  }

  return {
    press,
    move,
    lift,
    liftAll,
    forget,
    touched: () => { waiting = false; next(); },
    holding: () => sources.size > 0,
  };
}

function sameFingers(a, b) {
  return a.length === b.length && a.every((f, i) => f.id === b[i].id);
}

const round = (v) => Math.round(v * 10) / 10;
