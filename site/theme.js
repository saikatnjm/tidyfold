/* The site's small controls: the phone menu, and System, Light or Dark. System is the default and follows the computer; a choice is kept in this
   browser only. Loaded in <head> without defer, so the page never flashes the wrong colours. */
(function () {
  var root = document.documentElement, key = "tidyfold-theme", now = "system";
  try { now = localStorage.getItem(key) || "system"; } catch (e) {}
  function apply(v) {
    now = v === "light" || v === "dark" ? v : "system";
    if (now === "system") root.removeAttribute("data-theme"); else root.setAttribute("data-theme", now);
  }
  apply(now);
  document.addEventListener("DOMContentLoaded", function () {
    // Phones and small tablets: a Menu button that opens the same links as a panel.
    var bar = document.querySelector(".nav"), links = bar && bar.querySelector("nav");
    if (links) {
      var btn = document.createElement("button");
      btn.className = "menu"; btn.type = "button"; links.id = "site-menu";
      btn.setAttribute("aria-label", "Menu"); btn.setAttribute("aria-controls", "site-menu"); btn.setAttribute("aria-expanded", "false");
      btn.innerHTML = "<i></i><i></i>";
      var open = function (yes) { bar.classList.toggle("open", yes); btn.setAttribute("aria-expanded", yes); };
      btn.addEventListener("click", function () { open(!bar.classList.contains("open")); });
      links.addEventListener("click", function (e) { if (e.target.closest("a")) open(false); });
      document.addEventListener("click", function (e) { if (!bar.contains(e.target)) open(false); });
      document.addEventListener("keydown", function (e) { if (e.key === "Escape" && bar.classList.contains("open")) { open(false); btn.focus(); } });
      bar.classList.add("has-menu");
      // Animated only from the next frame on, so the closed menu never flashes while the page loads.
      requestAnimationFrame(function () { requestAnimationFrame(function () { bar.classList.add("moves"); }); });
      links.parentNode.appendChild(btn);
    }
    var foot = document.querySelector(".foot .fine");
    if (!foot) return;
    var box = document.createElement("fieldset");
    box.className = "themes";
    box.innerHTML = '<legend class="sr">Colour theme</legend>' + ["System", "Light", "Dark"].map(function (n) {
      var v = n.toLowerCase();
      return '<label><input type="radio" name="theme" value="' + v + '"' + (v === now ? " checked" : "") + "><span>" + n + "</span></label>";
    }).join("");
    box.addEventListener("change", function (e) {
      apply(e.target.value);
      try { if (now === "system") localStorage.removeItem(key); else localStorage.setItem(key, now); } catch (e) {}
    });
    foot.appendChild(box);
  });
})();
