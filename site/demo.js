/* Tidyfold Clean screen demo: made-up files, nothing leaves the page. */
(function () {
  "use strict";
  var root = document.getElementById("tf-demo");
  if (!root) return;

  var SECTIONS = [
    { title: "Duplicate files", blurb: "Exact copies, checked byte for byte. The likely original is kept.", color: "dupes" },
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
  // more pretend files, so every folder in the sidebar has something in it (sec -1: not in Clean)
  [["Taxes 2025.pdf", "Documents", "3 weeks ago", 2.1 * MB], ["Resume.docx", "Documents", "4 days ago", 86 * KB],
   ["Budget.xlsx", "Documents/Home", "yesterday", 54 * KB], ["Notes.txt", "Desktop", "today", 3 * KB],
   ["Project plan.pdf", "Desktop", "2 days ago", 740 * KB], ["Beach.jpg", "Pictures/Holiday", "2 years ago", 4.1 * MB],
   ["Sunset.jpg", "Pictures/Holiday", "2 years ago", 3.7 * MB], ["Family.png", "Pictures", "5 weeks ago", 2.6 * MB],
   ["Rain sounds.mp3", "Music", "6 months ago", 9.4 * MB], ["Podcast 12.mp3", "Music", "3 days ago", 41 * MB],
   ["Birthday.mp4", "Videos", "9 days ago", 310 * MB], ["invoice-1142.pdf", "Downloads", "today", 120 * KB],
   ["wallpaper.png", "Downloads", "6 days ago", 5.2 * MB]
  ].forEach(function (x) { add(-1, 0, x[0], x[1], x[2], x[3]); files[files.length - 1].id = files.length - 1; });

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
  function kind(name) {
    var ext = name.split(".").pop();
    return /jpg|png/.test(ext) ? "image" : /mp4|mkv/.test(ext) ? "video" : ext === "mp3" ? "audio" :
      /zip|gz|iso|deb/.test(ext) ? "archive" : "doc";
  }
  // "3 months ago" → days, for sorting newest first
  function days(age) {
    if (age === "today") return 0;
    if (age === "yesterday") return 1;
    var m = /(\d+) (day|week|month|year)/.exec(age);
    return m ? +m[1] * { day: 1, week: 7, month: 30, year: 365 }[m[2]] : 9999;
  }
  var CATS = [["Images", "image"], ["Videos", "video"], ["Audio", "audio"], ["Documents", "doc"], ["Downloads", "downloads"]];
  function live() { return files.filter(function (f) { return !f.gone; }); }
  function inCat(f, c) { return c === "downloads" ? f.dir.indexOf("Downloads") === 0 : kind(f.name) === c; }
  function places(list) {
    return list.map(function (p) {
      return '<li><button type="button" class="tf-nav" data-go="' + p[3] + '"><i style="--c:var(--tf-' + p[1] + ')"></i>' + p[0] +
        (p[2] !== undefined ? "<em" + (p[4] ? " data-cat=\"" + p[4] + "\"" : "") + ">" + p[2] + "</em>" : "") + "</button></li>";
    }).join("");
  }

  root.innerHTML =
    '<div class="tf-win">' +
    '<div class="tf-side"><div class="tf-dots" aria-hidden="true"><i></i><i></i><i></i></div>' +
    '<div class="tf-app">' + folderIcon + 'Tidyfold</div>' +
    '<button type="button" class="tf-clean tf-nav" data-go="clean"><span>Clean<small data-up></small></span><b aria-hidden="true">✦</b></button>' +
    '<h4>Places</h4><ul>' + places(["Home", "Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"].map(function (n) { return [n, "folder", undefined, "dir:" + (n === "Home" ? "" : n)]; })) + '</ul>' +
    '<h4>Categories</h4><ul>' + places(CATS.map(function (c) { return [c[0], c[1], "", "cat:" + c[1], c[1]]; })) + '</ul></div>' +
    '<div class="tf-main"><div class="tf-top"><button type="button" class="tf-up" data-act="up" aria-label="Up one folder">⌃</button><span class="tf-where" data-where>Clean</span></div>' +
    '<div class="tf-scroll" data-clean><h3>Free up space</h3><p class="tf-sub" data-sub></p><div data-cards></div></div>' +
    '<div class="tf-scroll tf-browse" data-browse hidden></div>' +
    '<div class="tf-toast" hidden><span role="status" aria-live="polite"></span><button type="button" data-act="undo">Undo</button></div>' +
    '<div class="tf-bar"><p><strong data-n></strong> <span data-frees></span></p>' +
    '<button type="button" data-act="clear">Clear</button>' +
    '<button type="button" class="tf-pri" data-act="trash" title="You can undo this">Move to Trash</button></div></div></div>';

  function q(sel) { return root.querySelector(sel); }
  var cards = q("[data-cards]"), toast = q(".tf-toast"), status = q("[role=status]");
  var open = 0, last = [], timer, view = "clean", chosen = -1;

  // ---- the file views (Places and Categories) ----
  function crumbs(dir) {
    var parts = dir ? dir.split("/") : [];
    return '<button type="button" class="tf-crumb" data-go="dir:">Home</button>' + parts.map(function (p, i) {
      return ' <span aria-hidden="true">›</span> <button type="button" class="tf-crumb" data-go="dir:' + parts.slice(0, i + 1).join("/") + '">' + p + "</button>";
    }).join("");
  }
  function browse() {
    var box = q("[data-browse]"), all = live(), html;
    if (view.indexOf("cat:") === 0) {
      var c = view.slice(4), name = CATS.filter(function (x) { return x[1] === c; })[0][0];
      var list = all.filter(function (f) { return inCat(f, c); }).sort(function (a, b) { return days(a.age) - days(b.age); });
      q("[data-where]").textContent = name;
      html = "<h3>" + name + '</h3><p class="tf-sub">' + count(list.length) + " · " + size(sum(list)) + " · newest first, from your whole home folder</p>" +
        '<ul class="tf-list">' + list.map(function (f) {
          return '<li><button type="button" class="tf-item' + (chosen === f.id ? " tf-on" : "") + '" data-pick="' + f.id + '">' + fileIcon(f.name) +
            '<span class="tf-name">' + f.name + '</span><span class="tf-dir">' + f.dir + '</span><span class="tf-age">' + f.age +
            '</span><span class="tf-size">' + size(f.size) + "</span></button></li>";
        }).join("") + "</ul>";
    } else {
      var dir = view.slice(4), pre = dir ? dir + "/" : "", subs = {}, here = [];
      all.forEach(function (f) {
        if (dir && f.dir !== dir && f.dir.indexOf(pre) !== 0) return;
        var rest = dir ? f.dir.slice(dir.length + 1) : f.dir;
        if (!rest) here.push(f);
        else { var sub = rest.split("/")[0]; subs[sub] = (subs[sub] || 0) + f.size; }
      });
      if (!dir) ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"].forEach(function (n) { subs[n] = subs[n] || 0; });
      q("[data-where]").innerHTML = crumbs(dir);
      var names = Object.keys(subs).sort();
      html = '<ul class="tf-grid">' + names.map(function (n) {
        return '<li><button type="button" class="tf-tile" data-go="dir:' + pre + n + '" title="Open ' + n + '"><span class="tf-big">' + folderIcon + "</span><span>" + n +
          "</span><small>" + (subs[n] ? size(subs[n]) : "Empty") + "</small></button></li>";
      }).join("") + here.sort(function (a, b) { return a.name.localeCompare(b.name); }).map(function (f) {
        return '<li><button type="button" class="tf-tile' + (chosen === f.id ? " tf-on" : "") + '" data-pick="' + f.id + '"><span class="tf-big">' + fileIcon(f.name) +
          "</span><span>" + f.name + "</span><small>" + size(f.size) + "</small></button></li>";
      }).join("") + "</ul>" + (names.length + here.length ? "" : '<p class="tf-sub">This folder is empty.</p>');
    }
    box.innerHTML = html;
    q("[data-act=up]").disabled = view.indexOf("dir:") !== 0 || view === "dir:";
  }
  function go(to) {
    view = to;
    chosen = -1;
    var clean = to === "clean";
    q("[data-clean]").hidden = q(".tf-bar").hidden = !clean;
    q("[data-browse]").hidden = clean;
    if (clean) { q("[data-where]").textContent = "Clean"; q("[data-act=up]").disabled = true; } else { hideToast(); browse(); q("[data-browse]").scrollTop = 0; }
    [].forEach.call(root.querySelectorAll(".tf-side .tf-nav"), function (b) {
      var top = to.indexOf("dir:") === 0 ? "dir:" + to.slice(4).split("/")[0] : to;
      b.classList.toggle("tf-sel", b.dataset.go === top);
      if (b.dataset.go === top) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
    });
  }

  function row(f, keep) {
    return '<li data-id="' + f.id + '"><label><input type="checkbox"' + (f.on ? " checked" : "") + ">" + fileIcon(f.name) +
      '<span class="tf-name">' + f.name + "</span>" + (keep ? '<span class="tf-keep">Keep<i> · oldest</i></span>' : "") +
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
    [].forEach.call(root.querySelectorAll("[data-cat]"), function (em) {
      em.textContent = size(sum(live().filter(function (f) { return inCat(f, em.dataset.cat); })));
    });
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
    if (b.dataset.go !== undefined) { go(b.dataset.go); return; }
    if (b.dataset.pick !== undefined) { chosen = +b.dataset.pick; browse(); return; }
    if (b.dataset.act === "up") { go("dir:" + view.slice(4).split("/").slice(0, -1).join("/")); return; }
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
  go("clean");
})();
