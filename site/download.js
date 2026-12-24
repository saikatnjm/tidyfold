/* Picks the right download for this computer, and adds Copy buttons to command blocks.
   Without JavaScript the buttons still lead to /install#download. */
(function () {
  // The Movies page (<html data-app="Tidyfold-Movies">) has files of its own, named alike.
  var app = document.documentElement.dataset.app || "Tidyfold";
  var base = "https://github.com/saikatnjm/tidyfold/releases/latest/download/" + app;
  var ua = navigator.userAgent || "";
  var platform = (navigator.userAgentData && navigator.userAgentData.platform) || "";
  var all = platform + " " + ua;
  var os = "";
  // Phones, tablets (iPads pose as Macs), ChromeOS and ARM Linux have no build: they keep the link to the list.
  if (/android|iphone|ipad|ipod|mobile|cros|chrome ?os/i.test(all) || (/mac/i.test(all) && navigator.maxTouchPoints > 1)) os = "";
  else if (/windows|win32|win64/i.test(all)) os = "win";
  else if (/mac/i.test(all)) os = "mac";
  else if (/linux/i.test(all) && !/aarch64|armv|arm64/i.test(ua)) os = "linux";

  var pick = {
    win: ["Download for Windows", "-windows-x64.exe"],
    mac: ["Download for Mac", "-macos-aarch64.dmg", "Apple Silicon. ", "Intel Mac?", "-macos-x64.dmg"],
    linux: ["Download for Linux (.deb)", "-linux-x86_64.deb", "", "Other Linux: .tar.gz", "-linux-x86_64.tar.gz"]
  }[os];

  if (pick) {
    document.querySelectorAll("[data-dl]").forEach(function (a) {
      a.href = base + pick[1];
      a.querySelector("[data-dl-label]").textContent = pick[0];
    });
    if (pick[3]) document.querySelectorAll("[data-dl-alt]").forEach(function (el) {
      var link = document.createElement("a");
      link.href = base + pick[4];
      link.textContent = pick[3];
      el.textContent = "";
      el.append(" · " + pick[2], link);
      el.hidden = false;
    });
  }

  if (!navigator.clipboard) return;
  document.querySelectorAll("pre.cmd").forEach(function (pre) {
    var box = document.createElement("div"), b = document.createElement("button");
    box.className = "cmdw";
    b.type = "button";
    b.className = "cpy";
    b.textContent = "Copy";
    b.setAttribute("aria-live", "polite");
    pre.parentNode.insertBefore(box, pre);
    box.append(pre, b);
    b.addEventListener("click", function () {
      function say(t) { b.textContent = t; setTimeout(function () { b.textContent = "Copy"; }, 1600); }
      navigator.clipboard.writeText(pre.textContent).then(function () { say("Copied"); }, function () { say("Failed"); });
    });
  });
})();
