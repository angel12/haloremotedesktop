// Halo web admin: the only script, loaded on signed-in pages. Hand-written;
// no build step. Pages are plain full page loads.
//
// - <button data-copy="text"> copies its text to the clipboard.
// - <form data-confirm="question"> asks before it is submitted.
document.addEventListener("click", function (event) {
  var button = event.target.closest("button[data-copy]");
  if (!button || !navigator.clipboard) {
    return;
  }
  navigator.clipboard.writeText(button.dataset.copy).then(function () {
    button.textContent = "Copied";
  });
});

document.addEventListener("submit", function (event) {
  var form = event.target.closest("form[data-confirm]");
  if (form && !window.confirm(form.dataset.confirm)) {
    event.preventDefault();
  }
});
