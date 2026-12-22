// Copy buttons for code samples. The pages work without this script.
(function () {
  if (!navigator.clipboard) return;
  document.querySelectorAll(".sample > .bar").forEach(function (bar) {
    var pre = bar.parentElement.querySelector("pre.code");
    if (!pre) return;
    var button = document.createElement("button");
    button.type = "button";
    button.className = "copy";
    button.textContent = "Copy";
    button.setAttribute("aria-label", "Copy code: " + bar.textContent.trim());
    button.addEventListener("click", function () {
      navigator.clipboard.writeText(pre.innerText).then(function () {
        button.textContent = "Copied";
        setTimeout(function () { button.textContent = "Copy"; }, 1500);
      });
    });
    bar.appendChild(button);
  });
})();
