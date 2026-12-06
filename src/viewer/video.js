// Decoding the phone's video with WebCodecs and drawing it, turned the way the screen is.

import { canvas, view } from "./screen.js";

// The video uses a 90 kHz clock; WebCodecs counts in microseconds.
const RTP_CLOCK = 90000;
// The phone doesn't answer every request for a keyframe, so a decoder waiting for one asks again this often.
const KEYFRAME_RETRY_MS = 500;
// Frames kept while the decoder is being set up, from a keyframe on.
const MAX_EARLY_FRAMES = 120;

const context = canvas.getContext("2d");

// `send` reaches the server; `report(text, failing)` shows a problem; `live()` says the picture is showing.
export function createVideo({ send, report, live }) {
  let decoder = null;
  let codec = null;
  // A new decoder can only begin at a keyframe; frames before it are skipped.
  let waitingForKeyframe = true;
  // Frames that arrive while the decoder is still being set up. They're decoded as soon as it's ready, so the
  // picture doesn't wait for the phone to send another keyframe.
  let early = [];
  let framesShown = 0;

  setInterval(() => {
    if (waitingForKeyframe && decoder?.state === "configured") send({ type: "keyframe" });
  }, KEYFRAME_RETRY_MS);

  async function start(name) {
    // Until the new decoder is ready, frames wait in `early` instead of reaching the old one.
    if (decoder && decoder.state !== "closed") decoder.close();
    decoder = null;
    if (!("VideoDecoder" in window)) {
      report("This browser can't decode video here. Open the viewer in Chrome or Edge.", true);
      return;
    }
    const config = { codec: name, optimizeForLatency: true };
    const { supported } = await VideoDecoder.isConfigSupported(config).catch(() => ({ supported: false }));
    if (!supported) {
      report(`This browser can't decode the phone's video (${name}). Chrome or Edge on macOS or Windows can.`, true);
      return;
    }
    decoder = new VideoDecoder({ output: draw, error: restart });
    decoder.configure(config);
    codec = name;
    waitingForKeyframe = true;
    const queued = early;
    early = [];
    queued.forEach(decode);
    if (waitingForKeyframe) send({ type: "keyframe" });
    live();
  }

  // A decoder that hits an error can't go on. Start a new one, which asks the phone for a fresh keyframe.
  function restart(error) {
    report(`The picture broke up (${error.message}). Recovering…`, false);
    decoder = null;
    start(codec);
  }

  function decode(bytes) {
    const key = bytes[0] === 1;
    if (decoder?.state !== "configured") {
      if (key) early = [bytes];
      else if (early.length >= MAX_EARLY_FRAMES) early = []; // A gap would break the frames after it; wait for the next keyframe.
      else if (early.length > 0) early.push(bytes);
      return;
    }
    if (waitingForKeyframe && !key) return;
    waitingForKeyframe = false;
    const timestamp = new DataView(bytes.buffer, bytes.byteOffset).getUint32(1);
    try {
      decoder.decode(new EncodedVideoChunk({
        type: key ? "key" : "delta",
        timestamp: Math.round(timestamp * 1e6 / RTP_CLOCK),
        data: bytes.subarray(5),
      }));
    } catch (error) {
      restart(error);
    }
  }

  // The video is the screen held upright, padded to a multiple of 16 pixels. Crop the padding, fit the
  // picture to the screen's size, and turn it the way the screen is turned.
  function draw(frame) {
    const { width, height } = view.video;
    context.save();
    context.setTransform(...turn(width, height));
    context.drawImage(frame, 0, 0, Math.min(width, frame.displayWidth), Math.min(height, frame.displayHeight),
      0, 0, width, height);
    context.restore();
    frame.close();
    framesShown++;
  }

  function stop() {
    if (decoder && decoder.state !== "closed") decoder.close();
    decoder = null;
    codec = null;
    early = [];
  }

  function takeFrameCount() {
    const count = framesShown;
    framesShown = 0;
    return count;
  }

  return { start, decode, stop, takeFrameCount };
}

function turn(width, height) {
  switch (view.orientation) {
    case "landscape_right": return [0, -1, 1, 0, 0, width];
    case "landscape_left": return [0, 1, -1, 0, height, 0];
    case "portrait_upside_down": return [-1, 0, 0, -1, width, height];
    default: return [1, 0, 0, 1, 0, 0];
  }
}
