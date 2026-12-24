/* Tidyfold Clean screen demo: made-up files, nothing leaves the page. */
(function () {
  "use strict";
  var root = document.getElementById("tf-demo");
  if (!root) return;

  var SECTIONS = [
    { title: "Duplicate files", blurb: "Exact copies, checked byte for byte. The oldest copy is kept.", color: "dupes" },
    { title: "Large files", blurb: "Files over 100 MB", color: "large" },
    { title: "Old downloads", blurb: "In Downloads, untouched for 90 days", color: "downloads" },
    { title: "Old screenshots", blurb: "Screenshots older than 30 days", color: "image" }
  ];
  var KB = 1e3, MB = 1e6, GB = 1e9;
  var files = [];
  function add(sec, group, name, dir, age, size) {
    files.push({ sec: sec, group: group, name: name, dir: dir, age: age, size: size, on: false, gone: false });
  }
  // duplicates: oldest copy first
  add(0, 1, "photos-backup.zip", "Documents", "13 months ago", 84 * MB);
  add(0, 1, "photos-backup copy.zip", "Desktop", "yesterday", 84 * MB);
  add(0, 2, "IMG_2041.jpg", "Pictures/Holiday", "2 years ago", 3.2 * MB);
  add(0, 2, "IMG_2041.jpg", "Downloads", "3 months ago", 3.2 * MB);
  add(0, 2, "IMG_2041 (1).jpg", "Desktop", "12 days ago", 3.2 * MB);
  add(0, 3, "Morning raga.mp3", "Music", "11 months ago", 6.8 * MB);
  add(0, 3, "Morning raga (1).mp3", "Downloads", "4 months ago", 6.8 * MB);
  add(0, 4, "Rent agreement.pdf", "Documents/Home", "8 months ago", 1.4 * MB);
  add(0, 4, "Rent agreement final.pdf", "Downloads", "2 months ago", 1.4 * MB);
  add(1, 0, "Wedding highlights.mp4", "Videos", "14 months ago", 2.1 * GB);
  add(1, 0, "linux-installer.iso", "Documents", "7 months ago", 1.1 * GB);
  add(1, 0, "Screen recording, team demo.mkv", "Videos", "5 months ago", 680 * MB);
  add(2, 0, "meeting-app-setup.deb", "Downloads", "8 months ago", 92 * MB);
  add(2, 0, "festival-fonts.zip", "Downloads", "6 months ago", 64 * MB);
  add(2, 0, "survey-results.csv", "Downloads", "5 months ago", 38 * MB);
  add(2, 0, "old-icon-theme.tar.gz", "Downloads", "11 months ago", 12 * MB);
  add(2, 0, "train-tickets.pdf", "Downloads", "4 months ago", 420 * KB);
  add(3, 0, "Screenshot 2026-02-14 09-12.png", "Pictures/Screenshots", "10 months ago", 2.4 * MB);
  add(3, 0, "Screenshot 2026-05-03 18-40.png", "Pictures/Screenshots", "7 months ago", 3.1 * MB);
  add(3, 0, "Screenshot wifi password.png", "Pictures/Screenshots", "5 months ago", 640 * KB);
  add(3, 0, "Screenshot 2026-09-21 11-05.png", "Pictures/Screenshots", "3 months ago", 4.2 * MB);
  add(3, 0, "Screenshot payment receipt.png", "Desktop", "2 months ago", 1.8 * MB);
  files.forEach(function (f, i) { f.id = i; f.on = f.sec === 0 && i > 0 && files[i - 1].group === f.group; });

  function size(b) {
    if (b < 1000) return b + " B";
    var u = ["KB", "MB", "GB"], i = 0, v = b / 1000;
    while (v >= 1000 && i < 2) { v /= 1000; i++; }
    return v.toFixed(v >= 100 ? 0 : 1) + " " + u[i];
  }
  function count(n) { return n + (n === 1 ? " file" : " files"); }
  function sum(list) { return list.reduce(function (t, f) { return t + f.size; }, 0); }

  // the rows a section shows; a duplicate set of one is no longer a duplicate
  function rows(s) {
    var live = files.filter(function (f) { return f.sec === s && !f.gone; });
    if (s) return live;
    return live.filter(function (f) { return live.some(function (g) { return g !== f && g.group === f.group; }); });
  }
  // what a section suggests: for duplicates, the extra copies only
  function extras(s) {
    var list = rows(s);
    return s ? list : list.filter(function (f, i) { return i && list[i - 1].group === f.group; });
  }
  function picked() {
    return [0, 1, 2, 3].reduce(function (all, s) { return all.concat(rows(s).filter(function (f) { return f.on; })); }, []);
  }

  var folderIcon = '<svg viewBox="0 0 22 18" width="20" height="17" aria-hidden="true"><path fill="var(--tf-folder)" d="M1 3a2 2 0 0 1 2-2h5l2 2.5h9a2 2 0 0 1 2 2V15a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2z"/></svg>';
  function fileIcon(name) {
    var ext = name.split(".").pop();
    var color = /jpg|png/.test(ext) ? "image" : /mp4|mkv/.test(ext) ? "video" : ext === "mp3" ? "audio" :
      /zip|gz|iso/.test(ext) ? "archive" : ext === "deb" ? "package" : "doc";
    return '<span class="tf-ic" aria-hidden="true" style="--c:var(--tf-' + color + ')"><b>' + ext.slice(-3).toUpperCase() + '</b></span>';
  }
  function places(list) {
    return list.map(function (p) {
      return '<li><i style="--c:var(--tf-' + p[1] + ')"></i>' + p[0] + (p[2] ? "<em>" + p[2] + "</em>" : "") + "</li>";
    }).join("");
  }

  root.innerHTML =
    '<div class="tf-win">' +
    '<div class="tf-side"><div class="tf-dots" aria-hidden="true"><i></i><i></i><i></i></div>' +
    '<div class="tf-app">' + folderIcon + 'Tidyfold</div>' +
    '<div class="tf-clean"><span>Clean<small data-up></small></span><b aria-hidden="true">✦</b></div>' +
    '<h4>Places</h4><ul>' + places(["Home", "Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"].map(function (n) { return [n, "folder"]; })) + '</ul>' +
    '<h4>Categories</h4><ul>' + places([["Images", "image", "1.2 GB"], ["Videos", "video", "5.4 GB"], ["Audio", "audio", "820 MB"], ["Documents", "doc", "310 MB"], ["Downloads", "downloads", "2.2 GB"]]) + '</ul></div>' +
    '<div class="tf-main"><div class="tf-top"><span aria-hidden="true">‹ &nbsp;›&nbsp; ⌃</span>Clean</div>' +
    '<div class="tf-scroll"><h3>Free up space</h3><p class="tf-sub" data-sub></p><div data-cards></div></div>' +
    '<div class="tf-toast" hidden><span role="status" aria-live="polite"></span><button type="button" data-act="undo">Undo</button></div>' +
    '<div class="tf-bar"><p><strong data-n></strong> <span data-frees></span></p>' +
    '<button type="button" data-act="clear">Clear</button>' +
    '<button type="button" class="tf-pri" data-act="trash" title="You can undo this">Move to Trash</button></div></div></div>';

  function q(sel) { return root.querySelector(sel); }
  var cards = q("[data-cards]"), toast = q(".tf-toast"), status = q("[role=status]");
  var open = 0, last = [], timer;

  function row(f, keep) {
    return '<li data-id="' + f.id + '"><label><input type="checkbox"' + (f.on ? " checked" : "") + ">" + fileIcon(f.name) +
      '<span class="tf-name">' + f.name + "</span>" + (keep ? '<span class="tf-keep">Keep · oldest</span>' : "") +
      '<span class="tf-dir">' + f.dir + '</span><span class="tf-age">' + f.age + '</span><span class="tf-size">' + size(f.size) + "</span></label></li>";
  }

  function render() {
    cards.innerHTML = SECTIONS.map(function (sec, s) {
      var list = rows(s), sug = extras(s), isOpen = open === s && sug.length;
      var body = list.map(function (f, i) {
        var first = !s && (!i || list[i - 1].group !== f.group), head = "";
        if (first) {
          var n = list.filter(function (g) { return g.group === f.group; }).length;
          head = '<li class="tf-set">' + n + " copies · " + size(f.size) + " each</li>";
        }
        return head + row(f, first);
      }).join("");
      return '<section class="tf-card' + (isOpen ? " tf-open" : "") + '" data-s="' + s + '" style="--c:var(--tf-' + sec.color + ')">' +
        '<button type="button" class="tf-head" aria-expanded="' + !!isOpen + '" aria-controls="tf-body' + s + '"' + (sug.length ? "" : " disabled") + ">" +
        '<i aria-hidden="true"></i><span class="tf-title"><strong>' + sec.title + "</strong><small>" + sec.blurb + "</small></span>" +
        '<span class="tf-badge">' + (sug.length ? count(sug.length) + " · " + size(sum(sug)) : "None") + "</span></button>" +
        '<div class="tf-body" id="tf-body' + s + '"' + (isOpen ? "" : " hidden") + ">" +
        '<div class="tf-pick"><button type="button" data-act="all">Select all</button><button type="button" data-act="none">Select none</button></div>' +
        "<ul>" + body + "</ul></div></section>";
    }).join("");
    update();
  }

  function update() {
    var sel = picked(), total = sum([0, 1, 2, 3].reduce(function (all, s) { return all.concat(extras(s)); }, []));
    q("[data-sub]").textContent = total ? "Up to " + size(total) + " can be freed. Review each list; nothing is deleted for good." : "All tidy. Nothing to suggest right now.";
    q("[data-up]").textContent = total ? "Up to " + size(total) + " to free" : "All tidy";
    q("[data-n]").textContent = count(sel.length) + " selected";
    q("[data-frees]").textContent = "· frees " + size(sum(sel));
    q("[data-act=trash]").disabled = q("[data-act=clear]").disabled = !sel.length;
    [].forEach.call(cards.querySelectorAll("li[data-id]"), function (li) {
      li.querySelector("input").checked = files[li.dataset.id].on;
    });
  }

  function hideToast() { toast.hidden = true; status.textContent = ""; }

  function trash() {
    last = picked();
    if (!last.length) return;
    var calm = matchMedia("(prefers-reduced-motion: reduce)").matches, moving = false;
    last.forEach(function (f) {
      f.gone = true; f.on = false;
      var li = cards.querySelector('li[data-id="' + f.id + '"]');
      if (!calm && li && li.offsetHeight && li.animate) {
        moving = true;
        li.style.overflow = "hidden";
        li.animate([{ height: li.offsetHeight + "px", opacity: 1 }, { height: 0, opacity: 0, transform: "translateX(40px)" }],
          { duration: 320, easing: "ease-in-out", fill: "forwards" });
      }
    });
    clearTimeout(timer);
    if (moving) { update(); timer = setTimeout(render, 340); } else render();
    toast.hidden = false;
    status.textContent = "Moved " + count(last.length) + " to the Trash · " + size(sum(last)) + " freed";
    q("[data-act=undo]").focus({ preventScroll: true });
  }

  function undo() {
    clearTimeout(timer);
    last.forEach(function (f) { f.gone = false; f.on = true; });
    last = [];
    hideToast();
    render();
    q("[data-act=trash]").focus({ preventScroll: true });
  }

  root.addEventListener("change", function (e) {
    var li = e.target.closest("li[data-id]");
    if (li) { files[li.dataset.id].on = e.target.checked; update(); }
  });
  root.addEventListener("click", function (e) {
    var b = e.target.closest("button");
    if (!b) return;
    var card = b.closest(".tf-card"), s = card && +card.dataset.s, act = b.dataset.act;
    if (b.classList.contains("tf-head")) {
      open = open === s ? -1 : s;
      render();
      cards.querySelector('[data-s="' + s + '"] .tf-head').focus({ preventScroll: true });
    } else if (act === "all") { extras(s).forEach(function (f) { f.on = true; }); update(); }
    else if (act === "none") { rows(s).forEach(function (f) { f.on = false; }); update(); }
    else if (act === "clear") { files.forEach(function (f) { f.on = false; }); update(); }
    else if (act === "trash") trash();
    else if (act === "undo") undo();
  });

  render();
})();
