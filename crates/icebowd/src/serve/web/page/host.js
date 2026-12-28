// The connection to the host: one WebSocket that carries its protocol, a frame a message.

const SECRET = "icebow-secret";
const HELLO = { frame: "hello", lowest: 2, highest: 2, build: "web", features: ["event_parts", "response_parts"] };
const LONGEST_WAIT = 15_000;

function browserName() {
  const agent = navigator.userAgent;
  const browser = [["Edg/", "Edge"], ["Firefox/", "Firefox"], ["Chrome/", "Chrome"], ["Safari/", "Safari"]];
  const system = [["iPhone", "iPhone"], ["iPad", "iPad"], ["Android", "Android"], ["Mac", "Mac"], ["Windows", "Windows"], ["Linux", "Linux"]];
  const first = (known) => known.find(([mark]) => agent.includes(mark))?.[1];
  return [first(browser) ?? "Browser", first(system)].filter(Boolean).join(" · ");
}

/**
 * Tells `heard(frame)` each frame of the host's, and `stands(how)` as the connection changes:
 * "connecting", "connected", "lost" or "unpaired".
 */
export class Host {
  #socket = null;
  #asked = new Map();
  #next = 1;
  #tries = 0;
  #parts = { event_part: "", response_part: "" };

  constructor(heard, stands) {
    this.heard = heard;
    this.stands = stands;
  }

  connect() {
    // The key lets this browser in once, so it does not stay in the address.
    const key = new URLSearchParams(location.hash.slice(1)).get("key");
    if (key) history.replaceState(null, "", location.pathname);
    this.#open(key);
  }

  #open(key) {
    const secret = localStorage.getItem(SECRET);
    if (!key && !secret) {
      this.stands("unpaired");
      return;
    }
    this.stands(this.#tries ? "lost" : "connecting");
    const socket = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/speak`);
    this.#socket = socket;
    let letIn = false;
    let turnedAway = false;
    // One that another took the place of has nothing more to say here.
    const isCurrent = () => this.#socket === socket;
    socket.onopen = () => socket.send(JSON.stringify(key ? { key, name: browserName() } : { secret }));
    socket.onmessage = ({ data }) => {
      if (!isCurrent()) return;
      const message = JSON.parse(data);
      if (letIn) {
        this.#take(message);
      } else if (message.in) {
        letIn = true;
        if (message.secret) localStorage.setItem(SECRET, message.secret);
        socket.send(JSON.stringify(HELLO));
      } else if (key && secret) {
        // An address used already, in a browser that is paired: it is known without it.
        this.#open(null);
      } else {
        turnedAway = true;
        localStorage.removeItem(SECRET);
        this.stands("unpaired");
      }
    };
    socket.onclose = () => {
      if (!isCurrent()) return;
      for (const { fail } of this.#asked.values()) fail(new Error(""));
      this.#asked.clear();
      this.#parts = { event_part: "", response_part: "" };
      if (turnedAway) return;
      this.stands("lost");
      const wait = Math.min(LONGEST_WAIT, 500 * 2 ** this.#tries++);
      setTimeout(() => this.#open(letIn ? null : key), wait);
    };
  }

  #take(frame) {
    switch (frame.frame) {
      case "hello":
        this.#tries = 0;
        this.stands("connected");
        break;
      case "event_part":
      case "response_part": {
        this.#parts[frame.frame] += frame.text;
        if (!frame.last) break;
        const whole = this.#parts[frame.frame];
        this.#parts[frame.frame] = "";
        this.#take(JSON.parse(whole));
        break;
      }
      case "res": {
        const asked = this.#asked.get(frame.id);
        this.#asked.delete(frame.id);
        if ("error" in frame) asked?.fail(new Error(frame.error));
        else asked?.done(frame.ok);
        break;
      }
      default:
        this.heard(frame);
    }
  }

  ask(method, params = {}) {
    return new Promise((done, fail) => {
      if (this.#socket?.readyState !== WebSocket.OPEN) {
        fail(new Error(""));
        return;
      }
      const id = this.#next++;
      this.#asked.set(id, { done, fail });
      this.#socket.send(JSON.stringify({ frame: "req", id, method, params }));
    });
  }
}
