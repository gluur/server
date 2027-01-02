// @ts-check
// The live connection: a WebSocket for control, and WebRTC for the screen. Where WebRTC is blocked, the screen comes through the
// WebSocket too.

/** Give WebRTC this long to show a picture. */
const PATIENCE = 6000;
/** After this the picture comes the other way until WebRTC has one. */
const MEANWHILE = 1000;

/** @typedef {"none" | "refused" | "answer" | "udp" | "picture"} Why why there is no WebRTC; the device writes it into its log */

/** @typedef {"connecting" | "live" | "looking" | "stuck" | "no-signal" | "wrong-size" | "no-picture" | "lost" | "full" | "login" | "rights" | "unsupported"} State */

/** @typedef {{ what: "signal" | "size" | "rate", width: number, height: number, fps: number, instead: [number, number] }} Wrong what the device cannot show; 0: nobody knows it */
/** @typedef {"short" | "long" | "reset"} Press */
/** @typedef {"slow" | "sharp" | "smooth"} Quality */
/** @typedef {{ computer: "unknown" | "on" | "off" | "blinking", pressing: Press | null, waiting: boolean, button: boolean, reset: boolean }} Power */
/** @typedef {{ program: boolean, own: boolean, name?: string, token?: string }} Who as far as this user may know */
/** @typedef {"done" | "stopped" | "keys" | "control" | "lost" | "usb" | "asleep" | "quiet" | "caps" | "connection"} End how a pasted text ended */
/** @typedef {{ num: boolean, caps: boolean, scroll: boolean }} Locks what is on, as the lights of a keyboard show it; `null`: the computer has not said it */
/** In thousandths. `on` is null when its meter does not answer. @typedef {{ on: boolean | null, volts: number, amps: number, watts: number, after: "off" | "on" | "same" | null }} Supply */

/** @typedef {{ mine: boolean, taken: boolean, who: Who | null, ready: boolean, power: Power | null, supply: Supply | null, usb: "unplugged" | "asleep" | "ready" | "quiet" | null, locks: Locks | null, drive: import("./drive.js").Drive | null, quality: Quality | null }} Control who controls the computer */

/** @type {Control} */
const NOBODY = { mine: false, taken: false, who: null, ready: false, power: null, supply: null, usb: null, locks: null, drive: null, quality: null };

export class Live {
  /**
   * @param {HTMLVideoElement} video
   * @param {HTMLCanvasElement} canvas
   * @param {(state: State) => void} onstate
   * @param {(control: Control) => void} oncontrol
   */
  constructor(video, canvas, onstate, oncontrol) {
    this.video = video;
    this.canvas = canvas;
    this.onstate = onstate;
    this.oncontrol = oncontrol;
    this.control = NOBODY;
    /** How far a pasted text is. @type {(id: number, done: number, all: number, end: End | null) => void} */
    this.ontyping = () => {};
    /** This page had control when it lost the connection. */
    this.resume = false;
    /** @type {State} */
    this.state = "connecting";
    /** @type {{ known: boolean, stuck: boolean, width: number, height: number, fps: number, wrong: Wrong | null, missing: boolean }} */
    this.signal = { known: false, stuck: false, width: 0, height: 0, fps: 0, wrong: null, missing: false };
    /** @type {"" | "webrtc" | "direct"} */
    this.way = "";
    /** @type {"" | Why} */
    this.why = "";
    /** The UDP port of the device. */
    this.port = "";
    /** Pictures that the decoder made. */
    this.decoded = 0;
    this.tries = 0;
    /** @type {WebSocket | undefined} */
    this.socket = undefined;
    /** @type {RTCPeerConnection | undefined} */
    this.peer = undefined;
    /** @type {VideoDecoder | undefined} */
    this.decoder = undefined;
    /** The process for keyboard and mouse that the device last spoke of. */
    this.role = -1;
    /** @type {string | undefined} */
    this.version = undefined;
    this.timer = 0;
    this.early = 0;
    this.shown = false;
    /** The device lost the signal, or cannot show it. */
    this.gone = false;
    this.stopped = true;
    canvas.width = canvas.height = 1;
  }

  start() {
    this.stopped = false;
    this.resume = false;
    this.tries = 0;
    this.open();
  }

  stop() {
    this.stopped = true;
    clearTimeout(this.timer);
    this.socket?.close();
    this.closeVideo();
    this.setControl(NOBODY);
  }

  /** @param {Control} control */
  setControl(control) {
    this.control = control;
    this.oncontrol(control);
  }

  /** Takes control, also from another page. */
  takeControl() {
    this.ask({ type: "control" });
  }

  /** @param {string} name an image on the device @param {boolean} cd */
  insert(name, cd) {
    this.ask({ type: "insert", name, cd });
  }

  /** @param {boolean} force also when the computer has locked the drive */
  eject(force) {
    this.ask({ type: "eject", force });
  }

  /** @param {Press} press */
  press(press) {
    this.ask({ type: "press", press });
  }

  /** Switches the supply of the computer. @param {boolean} on */
  supply(on) {
    this.ask({ type: "supply", on });
  }

  /** What the supply does after a power cut. @param {"off" | "on" | "same"} after */
  cut(after) {
    this.ask({ type: "cut", after });
  }

  /** For everybody who watches. @param {Quality} quality */
  choose(quality) {
    this.ask({ type: "quality", quality });
  }

  /** Types this on the computer. @param {number} id @param {string} layout its keyboard @param {string} text */
  paste(id, layout, text) {
    this.ask({ type: "paste", id, layout, text });
  }

  stopPaste() {
    this.ask({ type: "stop" });
  }

  /** @param {object} m */
  ask(m) {
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(m));
  }

  /** Keys and mouse. @param {Uint8Array} data */
  send(data) {
    if (this.control.mine && this.socket?.readyState === WebSocket.OPEN) this.socket.send(data);
  }

  /** The size of the picture that is shown, or 0. */
  size() {
    if (!this.shown || this.state === "no-signal" || this.state === "wrong-size") return { width: 0, height: 0 };
    return this.way === "direct"
      ? { width: this.canvas.width, height: this.canvas.height }
      : { width: this.video.videoWidth, height: this.video.videoHeight };
  }

  /** How many pictures were shown this way so far. */
  pictures() {
    return this.way === "direct" ? this.decoded : this.video.getVideoPlaybackQuality?.().totalVideoFrames ?? 0;
  }

  /** @param {State} state */
  set(state) {
    this.state = state;
    this.onstate(state);
  }

  open() {
    clearTimeout(this.timer);
    this.set("connecting");
    const socket = new WebSocket(`wss://${location.host}/api/live`);
    socket.binaryType = "arraybuffer";
    this.socket = socket;
    this.role = -1;
    socket.onopen = () => {
      if (this.resume) this.ask({ type: "resume" });
      this.resume = false;
      this.startVideo();
    };
    socket.onmessage = (e) => {
      if (socket !== this.socket) return;
      if (typeof e.data === "string") this.message(JSON.parse(e.data));
      else this.picture(new DataView(e.data));
    };
    socket.onclose = (e) => {
      if (socket !== this.socket || this.stopped) return;
      this.closeVideo();
      this.ontyping(0, 0, 0, "connection");
      this.resume ||= this.control.mine;
      this.setControl(NOBODY);
      if (e.code === 4001) return this.set("login");
      if (e.code === 4004) return this.set("rights");
      if (e.code === 4002) return this.set("full");
      this.tries++;
      this.set("lost");
      this.timer = setTimeout(() => this.open(), Math.min(8000, 500 * 2 ** this.tries));
    };
  }

  /** @param {any} m */
  message(m) {
    if (m.type === "signal") {
      this.signal = m;
      this.show();
    } else if (m.type === "control") {
      // What was sent before this was for another process on the device, and that one is gone. The new one takes only what comes after.
      if (m.role !== this.role) this.ask({ type: "heard", role: m.role });
      this.role = m.role;
      // After an update of the device this page is an old one, and may not understand the new server.
      if (this.version !== undefined && this.version !== m.version) return location.reload();
      this.version = m.version;
      this.setControl(m);
    } else if (m.type === "answer") {
      this.port = /^a=candidate:(?:\S+ ){5}(\d+) /m.exec(m.sdp)?.[1] ?? "";
      this.peer?.setRemoteDescription({ type: "answer", sdp: m.sdp }).catch(() => this.useDirect("answer"));
    } else if (m.type === "typing") {
      this.ontyping(m.id, m.done, m.all, m.end);
    } else if (m.type === "refused") {
      this.useDirect("refused");
    }
  }

  show() {
    const { known, stuck, width, wrong, missing } = this.signal;
    // Until the device knows the signal again, the last picture is an old one.
    if (known) this.gone = Boolean(wrong) || !width;
    if (stuck) this.set("stuck");
    else if (!known) this.set(this.shown && !this.gone ? "live" : "looking");
    else if (wrong) this.set("wrong-size");
    else if (!width) this.set("no-signal");
    else if (missing) this.set("no-picture");
    else if (this.shown) this.set("live");
    else this.set("connecting");
  }

  /** The first picture is on the screen. */
  firstPicture() {
    if (this.shown) return;
    this.shown = true;
    this.tries = 0;
    this.show();
  }

  closeVideo() {
    this.shown = false;
    this.way = "";
    this.why = "";
    this.closePeer();
    this.closeDecoder();
  }

  closePeer() {
    clearTimeout(this.timer);
    clearTimeout(this.early);
    this.peer?.close();
    this.peer = undefined;
    this.video.srcObject = null;
    this.video.hidden = true;
  }

  closeDecoder() {
    if (this.decoder && this.decoder.state !== "closed") this.decoder.close();
    this.decoder = undefined;
    this.canvas.hidden = true;
  }

  async startVideo() {
    this.closeVideo();
    if (!window.RTCPeerConnection) return this.useDirect("none");
    const peer = new RTCPeerConnection();
    this.peer = peer;
    this.way = "webrtc";
    this.video.hidden = false;
    peer.ontrack = (e) => {
      // Show each picture at once instead of keeping some in reserve.
      if ("jitterBufferTarget" in e.receiver) e.receiver.jitterBufferTarget = 0;
      this.video.srcObject = new MediaStream([e.track]);
      this.video.play().catch(() => {});
    };
    this.video.onresize = () => { if (peer === this.peer && this.video.videoWidth) this.useWebrtc(); };
    peer.onconnectionstatechange = () => {
      if (peer !== this.peer) return;
      if (peer.connectionState === "failed") this.useDirect("udp");
    };
    this.wait(PATIENCE, () => this.useDirect(peer.connectionState === "connected" ? "picture" : "udp"));
    if ("VideoDecoder" in window) {
      this.early = setTimeout(() => {
        if (peer !== this.peer || this.shown || this.stopped) return;
        // It is above the other one, which stays there and waits.
        this.way = "direct";
        this.canvas.hidden = false;
        this.ask({ type: "meanwhile" });
      }, MEANWHILE);
    }
    try {
      peer.addTransceiver("video", { direction: "recvonly" });
      await peer.setLocalDescription();
      if (peer !== this.peer) return;
      this.socket?.send(JSON.stringify({ type: "offer", sdp: peer.localDescription?.sdp }));
    } catch {
      if (peer === this.peer) this.useDirect("none");
    }
  }

  /** Runs `then` if no picture comes in time. Without a signal there is nothing to wait for. @param {number} time @param {() => void} then */
  wait(time, then) {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      if (this.stopped) return;
      // When the device has no pictures, another way does not help.
      if (this.signal.width && !this.signal.missing) then();
      else this.wait(time, then);
    }, time);
  }

  /** WebRTC has a picture, and nothing else is needed any more. */
  useWebrtc() {
    clearTimeout(this.timer);
    clearTimeout(this.early);
    if (this.way === "direct") {
      this.way = "webrtc";
      this.closeDecoder();
      this.ask({ type: "webrtc" });
      this.show();
    }
    this.firstPicture();
  }

  /** WebRTC does not work here. A picture that came the other way in the meantime stays. @param {Why} why */
  useDirect(why) {
    if (this.way === "direct") this.closePeer();
    else this.closeVideo();
    this.why = why;
    if (!("VideoDecoder" in window)) return this.set("unsupported");
    this.way = "direct";
    this.canvas.hidden = false;
    this.show();
    this.ask({ type: "direct", why });
  }

  /** Starts again after an error, with a new complete picture. */
  resetDirect() {
    if (this.way !== "direct") return;
    if (this.decoder && this.decoder.state !== "closed") this.decoder.close();
    this.decoder = undefined;
    this.ask({ type: this.peer ? "meanwhile" : "direct" });
  }

  /** A picture from the WebSocket: a mark for complete pictures, the time, and H.264. @param {DataView} m */
  picture(m) {
    if (this.way !== "direct") return;
    const complete = m.getUint8(0) === 1;
    const data = new Uint8Array(m.buffer, 9);
    if (complete && !this.decoder) this.decoder = this.newDecoder(data);
    const d = this.decoder;
    if (!d || d.state !== "configured") return;
    if (d.decodeQueueSize > 30) return this.resetDirect();
    d.decode(new EncodedVideoChunk({
      type: complete ? "key" : "delta",
      timestamp: Number(m.getBigUint64(1, true)),
      data,
    }));
  }

  /** @param {Uint8Array} data a complete picture; its first part names the profile */
  newDecoder(data) {
    const context = this.canvas.getContext("2d", { alpha: false, desynchronized: true });
    const decoder = new VideoDecoder({
      output: (frame) => {
        if (decoder === this.decoder && context) {
          this.decoded++;
          if (this.canvas.width !== frame.displayWidth || this.canvas.height !== frame.displayHeight) {
            this.canvas.width = frame.displayWidth;
            this.canvas.height = frame.displayHeight;
          }
          context.drawImage(frame, 0, 0);
          this.firstPicture();
        }
        frame.close();
      },
      error: () => { if (decoder === this.decoder) setTimeout(() => this.resetDirect(), 500); },
    });
    const profile = [...data.subarray(5, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
    decoder.configure({ codec: `avc1.${profile}`, optimizeForLatency: true });
    return decoder;
  }
}
