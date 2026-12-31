// What would be lost if this tab went to sleep.
(() => {
  let unsaved = false;
  for (const field of document.querySelectorAll("input,textarea,[contenteditable]")) {
    if (field.isContentEditable) { unsaved ||= field.textContent.trim() !== ""; continue; }
    if (field.type === "hidden" || field.type === "submit" || field.type === "button") continue;
    unsaved ||= field.type === "checkbox" || field.type === "radio"
      ? field.checked !== field.defaultChecked
      : field.value !== field.defaultValue;
  }
  return JSON.stringify({ unsaved, scroll: window.scrollY });
})()
