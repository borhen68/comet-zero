// The selected text on one line, to search the web for.
(() => {
  let text = String(getSelection() ?? "");
  const field = document.activeElement;
  if (!text && field?.matches("textarea, input:not([type=password])")) {
    try {
      text = field.value.slice(field.selectionStart, field.selectionEnd);
    } catch {
      // Not every kind of field has a selection.
    }
  }
  return text.replace(/\s+/g, " ").trim().slice(0, 300);
})()
