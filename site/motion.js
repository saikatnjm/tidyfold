/* Calm motion that follows the scroll: files drift into their groups, the window settles into
   place, a sentence brightens as you read it, and light turns to dark. Everything is already in
   its final place in the HTML, so without this script (or with "reduce motion" on) nothing is lost.
   Values ease towards the scroll position; once they arrive, the loop stops and uses no CPU. */
(function () {
  if (!("IntersectionObserver" in window) || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  var root = document.documentElement;
  root.classList.add("rv-on");

  // Things that rise in once, one after another inside a group.
  var io = new IntersectionObserver(function (es) {
    es.forEach(function (e) { if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); } });
  }, { rootMargin: "0px 0px -8% 0px" });
  document.querySelectorAll(".rv").forEach(function (el) { io.observe(el); });

  var clamp = function (x) { return x < 0 ? 0 : x > 1 ? 1 : x; };
  var soft = function (x) { return x * x * (3 - 2 * x); };
  var scenes = [];

  // progress(rect, viewport height) gives 0..1; draw(p) shows it.
  function scene(el, progress, draw) {
    if (el) scenes.push({ el: el, progress: progress, draw: draw, at: -1, near: true });
  }
  var pinned = function (r, vh) { return clamp(-r.top / Math.max(1, r.height - vh)); };

  // 1. The mess that tidies itself.
  var tidy = document.querySelector(".tidy");
  if (tidy) {
    tidy.classList.add("pin");
    var stage = tidy.querySelector(".piles"), chips = [].slice.call(tidy.querySelectorAll(".chip"));
    var words = tidy.querySelectorAll(".say > *"), heads = tidy.querySelectorAll(".pile h3"), from = [];
    // A steady scatter: the same mess on every visit.
    var rnd = function (n) { var x = Math.sin(n * 127.1 + 11.7) * 43758.5453; return x - Math.floor(x); };
    var measure = function () {
      var w = stage.clientWidth, h = stage.clientHeight, n = chips.length, cols = w < 640 ? 3 : 6, rows = Math.ceil(n / cols);
      from = chips.map(function (c, i) {
        // Spread over the whole stage, in a mixed-up order.
        var slot = (i * 7 + 3) % n, x = ((slot % cols) + 0.15 + rnd(i) * 0.7) / cols, y = (Math.floor(slot / cols) + 0.15 + rnd(i + 50) * 0.7) / rows;
        return {
          x: x * (w - c.offsetWidth) - c.offsetLeft, y: y * (h - c.offsetHeight) - c.offsetTop,
          r: (rnd(i + 90) - 0.5) * 34, wait: rnd(i + 130) * 0.35
        };
      });
    };
    measure();
    scene(tidy, pinned, function (p) {
      p = clamp((p - 0.08) / 0.74);
      chips.forEach(function (c, i) {
        var f = from[i], k = 1 - soft(clamp((p - f.wait) / 0.65));
        c.style.transform = k ? "translate(" + (f.x * k).toFixed(1) + "px," + (f.y * k).toFixed(1) + "px) rotate(" + (f.r * k).toFixed(2) + "deg)" : "none";
      });
      var done = soft(clamp((p - 0.5) / 0.3));
      heads.forEach(function (h) { h.style.opacity = done; });
      stage.style.setProperty("--done", done);
      words[0].style.opacity = 1 - soft(clamp((p - 0.34) / 0.18));
      words[1].style.opacity = soft(clamp((p - 0.44) / 0.2));
    });
    addEventListener("resize", function () { measure(); scenes.forEach(function (s) { s.at = -1; }); wake(); });
  }

  // 2. The hero window tips up to face you (around its top edge, so its measured top stays put).
  var hero = document.querySelector(".stage");
  scene(hero, function (r, vh) { return clamp((vh - r.top) / (vh * 0.75)); }, function (p) {
    var k = 1 - soft(p);
    hero.style.transform = k ? "perspective(1800px) rotateX(" + (k * 13).toFixed(2) + "deg) scale(" + (1 - k * 0.07).toFixed(4) + ")" : "none";
  });

  // 3. A sentence that brightens word by word.
  var line = document.querySelector(".brighten");
  if (line) {
    var text = line.textContent.trim().split(/\s+/);
    line.textContent = "";
    var spans = text.map(function (w, i) {
      var s = document.createElement("span");
      s.textContent = w;
      if (i) line.appendChild(document.createTextNode(" "));
      line.appendChild(s);
      return s;
    });
    scene(line, function (r, vh) { return clamp((vh * 0.86 - r.top) / (vh * 0.42)); }, function (p) {
      spans.forEach(function (s, i) { s.style.opacity = 0.18 + 0.82 * clamp(p * (spans.length + 4) / 4 - i / 4); });
    });
  }

  // 4. Day to night across one window.
  var dusk = document.querySelector(".dusk");
  if (dusk) {
    dusk.classList.add("pin");
    scene(dusk, pinned, function (p) { dusk.style.setProperty("--cut", (100 - 100 * soft(clamp((p - 0.12) / 0.7))).toFixed(2) + "%"); });
  }

  var running = false, last = 0;
  function frame(t) {
    var vh = innerHeight, moving = false, dt = Math.min(64, t - last || 16);
    last = t;
    // Read every position first, then draw, so the page is laid out only once.
    var want = scenes.map(function (s) { return s.near ? s.progress(s.el.getBoundingClientRect(), vh) : s.at; });
    scenes.forEach(function (s, i) {
      if (s.at === want[i]) return;
      var next = s.at < 0 ? want[i] : s.at + (want[i] - s.at) * (1 - Math.exp(-dt / 110));
      if (Math.abs(next - want[i]) < 0.0006) next = want[i]; else moving = true;
      s.at = next;
      s.draw(next);
    });
    running = moving;
    if (moving) requestAnimationFrame(frame);
  }
  function wake() { if (!running) { running = true; last = performance.now(); requestAnimationFrame(frame); } }
  // Scenes far from the screen are left alone.
  var near = new IntersectionObserver(function (es) {
    es.forEach(function (e) { scenes.forEach(function (s) { if (s.el === e.target) s.near = e.isIntersecting || s.at < 0; }); });
    wake();
  }, { rootMargin: "50% 0px" });
  scenes.forEach(function (s) { near.observe(s.el); });
  addEventListener("scroll", wake, { passive: true });
  wake();
})();
