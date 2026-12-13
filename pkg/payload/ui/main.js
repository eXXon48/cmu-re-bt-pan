// Status bar icon while Bluetooth tethering is the uplink; blinks while traffic flows.
// State comes from the bt-pand daemon over ws://127.0.0.1:2779 (read-only).
// Icon: Iconsax ArrowSwapVertical (Bold), MIT, see THIRD-PARTY-NOTICES.md.
(function (w) {
  var URL = "ws://127.0.0.1:2779";
  var ID = "StatusBar_RvpBtNet";
  var SLOT_PX = 37;          // one status bar slot; the container grows left by this much
  var DIM = "0.45";
  var SVG = "<svg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24'>" +
    "<path fill='#fff' d='M16.19 2H7.81C4.17 2 2 4.17 2 7.81v8.37C2 19.83 4.17 22 7.81 22h8.37c3.64 0 5.81-2.17 5.81-5.81V7.81C22 4.17 19.83 2 16.19 2zm-5.2 15c0 .1-.02.19-.06.29-.08.18-.22.33-.41.41a.717.717 0 01-.58 0 .776.776 0 01-.24-.16l-2.95-2.95a.754.754 0 010-1.06c.29-.29.77-.29 1.06 0l1.67 1.67V7c0-.41.34-.75.75-.75s.76.34.76.75v10zm6.25-6.52c-.15.15-.34.22-.53.22s-.38-.07-.53-.22l-1.67-1.67V17c0 .41-.34.75-.75.75s-.75-.34-.75-.75V7c0-.1.02-.19.06-.29.08-.18.22-.33.41-.41.18-.08.39-.08.57 0 .09.04.17.09.24.16l2.95 2.95c.29.3.29.78 0 1.07z'/></svg>";
  var PROJECTION = { AndroidAutoUI: true, CarPlayUI: true };

  var state = null;          // last message from the daemon; null = no socket
  var retryMs = 2000;
  var div = null;
  var widened = null;        // the container whose margin we changed
  var dim = false;

  function visible(s) {
    return !!s && s.link === "up" && s.uplink === "bt";
  }

  function connect() {
    var ws;
    try { ws = new w.WebSocket(URL); } catch (e) { return retry(); }
    ws.onmessage = function (ev) {
      try { state = JSON.parse(ev.data); retryMs = 2000; } catch (e) {}
    };
    ws.onclose = function () {
      state = null;
      retry();
    };
  }

  function retry() {
    w.setTimeout(connect, retryMs);
    retryMs = Math.min(retryMs * 2, 30000);
  }

  function slot(sb) {
    if (!div) div = w.document.getElementById(ID);   // the script ran before in this page
    if (!div) {
      div = w.document.createElement("div");
      div.id = ID;
      div.className = "StatusBarCtrlIcon";
      div.style.background = "url(\"data:image/svg+xml;charset=utf-8," + encodeURIComponent(SVG) +
        "\") no-repeat center";
    }
    // the status bar is re-created on language change: follow it into the new container
    if (div.parentNode !== sb._iconContainer1 || div.nextSibling !== sb._iconDivs.Bluetooth) {
      sb._iconContainer1.insertBefore(div, sb._iconDivs.Bluetooth);
    }
    return div;
  }

  function widen(box, on) {
    if (on && widened !== box) {
      var px = parseInt(w.getComputedStyle(box).marginLeft, 10) || 0;
      box.style.marginLeft = (px - SLOT_PX) + "px";
      widened = box;
    } else if (!on && widened) {
      widened.style.marginLeft = "";
      widened = null;
    }
  }

  function tick() {
    var fw = w.framework, sb = fw && fw.common && fw.common.statusBar;
    if (!sb || !sb._iconContainer1 || !sb._iconDivs || !sb._iconDivs.Bluetooth) return;
    var ctx = fw.getCurrCtxtId ? fw.getCurrCtxtId() : "";
    var show = visible(state) && !PROJECTION[ctx];
    var d = slot(sb);
    d.style.display = show ? "inline-block" : "none";
    dim = show && !!state.traffic && !dim;
    d.style.opacity = dim ? DIM : "1";
    widen(sb._iconContainer1, show);
  }

  w.RevisedBtPan = { visible: visible, tick: tick };
  connect();
  w.setInterval(tick, 500);
})(this);
