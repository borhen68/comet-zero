// The class names and ids in use, so that leftovers of blocked adverts can be
// hidden without testing thousands of rules that cannot match.
(() => {
  const classes = new Set(), ids = new Set();
  for (const element of document.querySelectorAll("[class],[id]")) {
    if (element.id) ids.add(element.id);
    for (const name of element.classList) classes.add(name);
    if (classes.size + ids.size > 5000) break;
  }
  return JSON.stringify({ classes: [...classes], ids: [...ids] });
})()
