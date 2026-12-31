// Servo has no find in page, and cannot tell where part of a text is. So this
// splits the texts with matches for a moment, measures the pieces, puts every
// text back as it was, and lays boxes over the places it found.
((query, step) => {
  const ID = "comet-zero-find";
  const MOST = 1000;
  const old = document.getElementById(ID);
  if (old) old.remove();
  if (!query) {
    delete window.__cometFind;
    return JSON.stringify({ count: 0, current: 0 });
  }

  const wanted = query.toLowerCase();
  const found = [];
  let count = 0;
  const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
  while (count < MOST && walker.nextNode()) {
    const node = walker.currentNode;
    const parent = node.parentElement;
    if (!parent || /^(SCRIPT|STYLE|NOSCRIPT|TEXTAREA|OPTION|TITLE)$/i.test(parent.tagName)) continue;
    const text = node.data.toLowerCase();
    // Some letters change length in lower case, which would shift the match.
    if (text.length !== node.data.length) continue;
    const places = [];
    for (let at = text.indexOf(wanted); at >= 0 && count < MOST; at = text.indexOf(wanted, at + wanted.length)) {
      places.push(at);
      count += 1;
    }
    if (places.length) found.push({ node, places, text: node.data });
  }

  const pieces = [];
  for (const { node, places, text } of found) {
    const whole = document.createElement("comet-find");
    let end = 0;
    for (const at of places) {
      whole.append(text.slice(end, at));
      const piece = document.createElement("comet-find");
      end = at + wanted.length;
      piece.append(text.slice(at, end));
      whole.append(piece);
      pieces.push(piece);
    }
    whole.append(text.slice(end));
    node.data = "";
    node.parentNode.insertBefore(whole, node.nextSibling);
  }
  const matches = pieces
    .map((piece) => Array.from(piece.getClientRects(), (box) => ({
      x: box.left + window.scrollX,
      y: box.top + window.scrollY,
      width: box.width,
      height: box.height,
    })).filter((box) => box.width > 0 && box.height > 0))
    .filter((boxes) => boxes.length);
  for (const { node, text } of found) {
    node.nextSibling.remove();
    node.data = text;
  }

  let state = window.__cometFind;
  if (state && state.query === query) {
    state.current = matches.length ? (state.current + step + matches.length) % matches.length : 0;
  } else {
    // Start from what can be seen now.
    const current = matches.findIndex((boxes) => boxes[0].y >= window.scrollY);
    state = { query, current: Math.max(current, 0) };
  }
  window.__cometFind = state;
  if (!matches.length) return JSON.stringify({ count: 0, current: 0 });

  const top = matches[state.current][0].y - window.scrollY;
  if (top < 40 || top > window.innerHeight - 100) {
    window.scrollTo(window.scrollX, matches[state.current][0].y - window.innerHeight / 3);
  }

  const layer = document.createElement("div");
  layer.id = ID;
  layer.setAttribute("aria-hidden", "true");
  layer.style.cssText = "position:absolute;left:0;top:0;width:0;height:0;margin:0;overflow:visible;pointer-events:none;z-index:2147483647";
  document.documentElement.appendChild(layer);
  const origin = layer.getBoundingClientRect();
  const left = origin.left + window.scrollX;
  const above = origin.top + window.scrollY;
  matches.forEach((boxes, index) => {
    const now = index === state.current;
    for (const box of boxes) {
      const mark = document.createElement("div");
      mark.style.cssText = `position:absolute;box-sizing:border-box;left:${box.x - left - 1}px;top:${box.y - above - 1}px;width:${box.width + 2}px;height:${box.height + 2}px;border-radius:3px;background:${now ? "rgba(255,140,0,.4)" : "rgba(255,214,0,.35)"};border:${now ? "2px solid rgb(214,96,0)" : "0"}`;
      layer.appendChild(mark);
    }
  });
  return JSON.stringify({ count: matches.length, current: state.current + 1 });
})
