/* Counts visits to this site with Google Analytics, and says so. Cloudflare Web Analytics, which uses no cookies, is
   added by Cloudflare itself. The Tidyfold app has none of this.
   - It learns which page was read, for how long, and which download or outside link was clicked. No ads, no ad signals.
   - In the EEA, the UK and Switzerland no analytics cookie is set until the visitor chooses OK.
   - "No thanks" stops it here for good. Do Not Track and Global Privacy Control are respected without asking. */
(function () {
  var ID = "G-LKZZ88MZ1F", HOST = "tidyfold.pages.dev", key = "tidyfold-visits";
  var q = new URLSearchParams(location.search), trial = location.hostname === "127.0.0.1" && q.has("count");
  if (!trial && location.hostname !== HOST) return;
  if (navigator.globalPrivacyControl || navigator.doNotTrack === "1") return;
  var said = null;
  try { said = localStorage.getItem(key); } catch (e) {}
  if (said === "no") return;

  window.dataLayer = window.dataLayer || [];
  function gtag() { window.dataLayer.push(arguments); }
  function google() {
    var ads = { ad_storage: "denied", ad_user_data: "denied", ad_personalization: "denied" };
    gtag("consent", "default", Object.assign({ analytics_storage: "granted" }, ads));
    if (said !== "yes") gtag("consent", "default", Object.assign({ analytics_storage: "denied",
      region: "AT BE BG HR CY CZ DK EE FI FR DE GR HU IE IT LV LT LU MT NL PL PT RO SK SI ES SE IS LI NO GB CH".split(" ") }, ads));
    gtag("js", new Date());
    var utm = new URLSearchParams();
    q.forEach(function (v, k) { if (k.indexOf("utm_") === 0) utm.append(k, v); });
    gtag("config", ID, { page_location: location.origin + location.pathname + (String(utm) ? "?" + utm : ""),
      allow_google_signals: false, allow_ad_personalization_signals: false });
    if (trial) return;
    var s = document.createElement("script");
    s.async = true; s.src = "https://www.googletagmanager.com/gtag/js?id=" + ID;
    document.head.appendChild(s);
  }

  function notice() {
    var box = document.createElement("section");
    box.className = "visits"; box.setAttribute("aria-label", "Cookies");
    box.innerHTML = "<p>This website counts visits with Google Analytics cookies. The app doesn’t track you.</p>" +
      '<div><button type="button" value="no">No thanks</button><button type="button" value="yes">OK</button></div>';
    box.addEventListener("click", function (e) {
      var b = e.target.closest("button");
      if (!b) return;
      try { localStorage.setItem(key, b.value); } catch (x) {}
      if (b.value === "yes") gtag("consent", "update", { analytics_storage: "granted" });
      else {
        gtag("consent", "update", { analytics_storage: "denied" });
        window["ga-disable-" + ID] = true;
        document.cookie.split(";").forEach(function (c) {
          var n = c.split("=")[0].trim();
          if (/^_ga/.test(n)) document.cookie = n + "=; Max-Age=0; path=/; domain=" + HOST;
        });
      }
      box.remove();
    });
    document.body.appendChild(box);
  }

  // After the page, so reading never waits for it.
  function begin() { setTimeout(google, 1200); if (said !== "yes") notice(); }
  if (document.readyState === "complete") begin(); else addEventListener("load", begin);
})();
