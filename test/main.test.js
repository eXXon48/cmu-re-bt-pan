// Unit tests for pkg/payload/ui/main.js: loads it into a stub global with node's vm.
// usage: node test/main.test.js
"use strict";
const assert = require("assert");
const fs = require("fs");
const vm = require("vm");
const src = fs.readFileSync(__dirname + "/../pkg/payload/ui/main.js", "utf8");

function el(id) {
  return {
    id: id || "", className: "", style: {}, parentNode: null, children: [],
    insertBefore(n, ref) {
      if (n.parentNode) n.parentNode.children.splice(n.parentNode.children.indexOf(n), 1);
      const i = ref ? this.children.indexOf(ref) : -1;
      if (i < 0) this.children.push(n); else this.children.splice(i, 0, n);
      n.parentNode = this;
    },
  };
}
function next(n) { const c = n.parentNode.children; return c[c.indexOf(n) + 1]; }
function statusBar() {
  const box = el("box"), bt = el("bt");
  box.insertBefore(bt, null);
  box.cssMarginLeft = "537px";
  return { _iconContainer1: box, _iconDivs: { Bluetooth: bt } };
}

function load() {
  const sockets = [], timers = [];
  const g = {
    framework: { ctx: "", getCurrCtxtId() { return this.ctx; }, common: { statusBar: statusBar() } },
    WebSocket: function (url) { this.url = url; sockets.push(this); },
    setInterval(f) { timers.push(f); },
    setTimeout(f, ms) { timers.push({ f, ms }); },
    getComputedStyle(n) { return { marginLeft: n.style.marginLeft || n.cssMarginLeft || "0px" }; },
  };
  g.document = { _ids: {}, createElement() { return el(); }, getElementById(id) { return this._ids[id] || null; } };
  g.window = g;
  vm.createContext(g);
  vm.runInContext(src, g);
  return { g, B: g.RevisedBtPan, sockets, timers };
}
const UP = { link: "up", uplink: "bt", traffic: false };
const send = (s, o) => s.onmessage({ data: JSON.stringify(o) });
const div = (g) => g.framework.common.statusBar._iconContainer1.children.find((n) => n.id === "StatusBar_RvpBtNet");

// visible_only_bt_up
{
  const { B } = load();
  assert.strictEqual(B.visible({ link: "up", uplink: "bt" }), true);
  assert.strictEqual(B.visible({ link: "up", uplink: "wifi" }), false);
  assert.strictEqual(B.visible({ link: "connecting", uplink: "none" }), false);
}

// hidden_in_projection
for (const ctx of ["AndroidAutoUI", "CarPlayUI"]) {
  const { g, B, sockets } = load();
  send(sockets[0], UP);
  g.framework.ctx = ctx;
  B.tick(0);
  assert.strictEqual(div(g).style.display, "none", ctx);
}

// blinks_with_traffic
{
  const { g, B, sockets } = load();
  send(sockets[0], { link: "up", uplink: "bt", traffic: true });
  B.tick(0); const a = div(g).style.opacity;
  B.tick(500); const b = div(g).style.opacity;
  assert.deepStrictEqual([a, b].sort(), ["0.45", "1"]);
  send(sockets[0], UP);
  B.tick(1000);
  assert.strictEqual(div(g).style.opacity, "1");
}

// inserted_before_bluetooth_slot
{
  const { g, B, sockets } = load();
  send(sockets[0], UP);
  B.tick(0);
  const d = div(g);
  assert.strictEqual(d.className, "StatusBarCtrlIcon");
  assert.strictEqual(d.style.display, "inline-block");
  assert.strictEqual(next(d), g.framework.common.statusBar._iconDivs.Bluetooth);
}

// reinserts_after_recreate
{
  const { g, B, sockets } = load();
  send(sockets[0], UP);
  B.tick(0);
  g.framework.common.statusBar = statusBar();
  B.tick(500);
  assert.ok(div(g), "inserted into the new container");
  assert.strictEqual(next(div(g)), g.framework.common.statusBar._iconDivs.Bluetooth);
}

// hides_on_socket_loss
{
  const { g, B, sockets, timers } = load();
  send(sockets[0], UP);
  B.tick(0);
  sockets[0].onclose();
  B.tick(500);
  assert.strictEqual(div(g).style.display, "none");
  const delays = [];
  for (let i = 0; i < 6; i++) {
    const t = timers.filter((x) => x.ms).pop();
    delays.push(t.ms);
    t.f();
    sockets[sockets.length - 1].onclose();
  }
  assert.deepStrictEqual(delays, [2000, 4000, 8000, 16000, 30000, 30000]);
  send(sockets[sockets.length - 1], UP);   // a message resets the backoff
  sockets[sockets.length - 1].onclose();
  assert.strictEqual(timers.filter((x) => x.ms).pop().ms, 2000);
}

// reuses_existing_div
{
  const { g, B, sockets } = load();
  const old = el("StatusBar_RvpBtNet");
  g.document._ids.StatusBar_RvpBtNet = old;
  send(sockets[0], UP);
  B.tick(0);
  assert.strictEqual(div(g), old, "no second icon");
}

// widens_container_when_visible
{
  const { g, B, sockets } = load();
  const box = g.framework.common.statusBar._iconContainer1;
  B.tick(0);
  assert.strictEqual(box.style.marginLeft || "", "", "untouched while hidden");
  send(sockets[0], UP);
  B.tick(500);
  assert.strictEqual(box.style.marginLeft, "500px");
  B.tick(1000);
  assert.strictEqual(box.style.marginLeft, "500px", "not reduced twice");
  send(sockets[0], { link: "off", uplink: "wifi", traffic: false });
  B.tick(1500);
  assert.strictEqual(box.style.marginLeft, "", "back to the stock style");
}

console.log("main.test.js: all passed");
