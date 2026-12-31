// The search of `mizan doc`. The index is a script, so it loads from `file://` too.
(function () {
  var input = document.getElementById("q");
  var list = document.getElementById("hits");
  var all = window.MIZAN_DOCS || [];
  var on = 0;

  // Lower is better: the whole name, its last part, a prefix, a substring, the summary.
  function score(e, q) {
    var name = e[0].toLowerCase();
    var last = name.slice(name.lastIndexOf(".") + 1);
    if (name === q) return 0;
    if (last === q) return 1;
    if (last.indexOf(q) === 0) return 2;
    if (name.indexOf(q) >= 0) return 3;
    if ((e[1] + "." + e[0]).toLowerCase().indexOf(q) >= 0) return 4;
    return e[4].toLowerCase().indexOf(q) >= 0 ? 5 : -1;
  }

  function mark() {
    var links = list.getElementsByTagName("a");
    for (var i = 0; i < links.length; i++) links[i].className = i === on ? "on" : "";
    if (links[on]) links[on].scrollIntoView({ block: "nearest" });
  }

  function search() {
    var q = input.value.trim().toLowerCase();
    var found = [];
    if (q) {
      for (var i = 0; i < all.length; i++) {
        var s = score(all[i], q);
        if (s >= 0) found.push([s, i]);
      }
    }
    found.sort(function (a, b) { return a[0] - b[0] || a[1] - b[1]; });
    list.textContent = "";
    found.slice(0, 50).forEach(function (f) {
      var e = all[f[1]];
      var item = document.createElement("li");
      var link = document.createElement("a");
      var small = document.createElement("small");
      link.href = e[3];
      link.textContent = e[2] + " " + e[0];
      small.textContent = e[1] + (e[4] ? ": " + e[4] : "");
      link.appendChild(small);
      link.addEventListener("click", function () { list.hidden = true; });
      item.appendChild(link);
      list.appendChild(item);
    });
    if (q && !found.length) {
      var none = document.createElement("li");
      none.textContent = "Nothing found";
      list.appendChild(none);
    }
    list.hidden = !q;
    on = 0;
    mark();
  }

  input.addEventListener("input", search);
  input.addEventListener("keydown", function (ev) {
    var links = list.getElementsByTagName("a");
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
      ev.preventDefault();
      on = Math.max(0, Math.min(links.length - 1, on + (ev.key === "ArrowDown" ? 1 : -1)));
      mark();
    } else if (ev.key === "Enter" && links[on]) {
      links[on].click();
    } else if (ev.key === "Escape") {
      input.value = "";
      search();
    }
  });
  document.addEventListener("keydown", function (ev) {
    if (ev.key === "/" && document.activeElement !== input) {
      ev.preventDefault();
      input.focus();
    }
  });
})();
