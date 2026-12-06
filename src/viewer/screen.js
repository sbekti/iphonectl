// The phone's screen on the page: its size and which way it's turned, and pointer positions in the phone's
// points.

// The phone's display corners, in points. iPhones with Face ID are close to this.
const CORNER_RADIUS = 55;

export const element = document.getElementById("screen");
export const canvas = document.getElementById("video");

// What the server's hello said about the video (its size in pixels and its scale), and the screen's turn.
export const view = { video: null, orientation: "portrait" };

export function setVideo(hello) {
  view.video = hello;
  resize();
}

export function setOrientation(orientation) {
  view.orientation = orientation;
  resize();
}

function resize() {
  const { video, orientation } = view;
  if (!video) return;
  const sideways = orientation.startsWith("landscape");
  canvas.width = sideways ? video.height : video.width;
  canvas.height = sideways ? video.width : video.height;
  const radius = CORNER_RADIUS * video.scale;
  element.style.borderRadius = `${radius / canvas.width * 100}% / ${radius / canvas.height * 100}%`;
}

// The screen's size in points, as it's turned.
export function points() {
  return { width: canvas.width / view.video.scale, height: canvas.height / view.video.scale };
}

// A pointer position in points on the screen as it's turned. A drag that leaves the picture ends at its edge.
export function pointOf(event) {
  const box = canvas.getBoundingClientRect();
  const { width, height } = points();
  return {
    x: clamp((event.clientX - box.left) / box.width, 0, 1) * width,
    y: clamp((event.clientY - box.top) / box.height, 0, 1) * height,
  };
}

export const clamp = (value, low, high) => Math.min(Math.max(value, low), high);
