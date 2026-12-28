// A canvas in a browser runs scripts of its own, which the rules of Icebow's page do not let into any
// frame that inherits them. So this one, which does inherit them, holds another that comes from the
// host with rules of its own, and passes on what the app and the canvas say to each other.
(() => {
  const { canvas, title } = JSON.parse(document.getElementById("canvas").textContent);
  const frame = document.createElement("iframe");
  frame.src = "/canvas/frame.html";
  frame.title = title;
  let app = null;
  let unsaid = [];
  let unrun = [];
  const run = (code) => {
    if (unrun) unrun.push(code);
    else frame.contentWindow.postMessage({ run: code }, "*");
  };
  // The app gives a web view the port they talk over once it has loaded. The script that nsh puts in
  // the page to take it is one more that the rules keep out.
  const meet = (port) => {
    app = port;
    app.onmessage = ({ data }) => {
      if (data?.eval != null) run(String(data.eval));
    };
    unsaid.forEach((says) => app.postMessage(says));
    unsaid = [];
  };
  addEventListener("message", (event) => {
    if (event.source === parent && event.ports[0] && !app) {
      meet(event.ports[0]);
      return;
    }
    if (event.source !== frame.contentWindow) return;
    const { empty, open, says } = event.data ?? {};
    if (empty) {
      unrun ??= [];
      frame.contentWindow.postMessage({ canvas }, "*");
    } else if (open && unrun) {
      const waited = unrun;
      unrun = null;
      waited.forEach(run);
    } else if (typeof says === "string") {
      if (app) app.postMessage(says);
      else unsaid.push(says);
    }
  });
  document.body.append(frame);
})();
