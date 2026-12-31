// Finds the article on a page and describes it as plain data. The browser
// builds a new page from that, so nothing of the original's code comes along.
(() => {
  const SKIP = /^(SCRIPT|STYLE|NOSCRIPT|NAV|ASIDE|FOOTER|FORM|BUTTON|INPUT|SELECT|TEXTAREA|IFRAME|SVG|CANVAS|TEMPLATE|DIALOG)$/;
  const NOISE = /(^|[\s_-])(comments?|share|sharing|social|related|promo|sidebar|newsletter|subscribe|cookie|advert|ads?|sponsor|navbox|infobox|reflist|metadata|toc|breadcrumbs?|mw-editsection|noprint)($|[\s_-])/i;
  const weigh = (element) => {
    let score = 0;
    for (const p of element.querySelectorAll("p")) {
      const text = p.textContent.trim();
      if (text.length < 40) continue;
      let depth = 0;
      for (let up = p.parentElement; up && up !== element; up = up.parentElement) depth++;
      score += (Math.min(text.length, 800) / 100 + text.split(",").length) / (1 + depth * 0.6);
    }
    const all = element.textContent.length || 1;
    let linked = 0;
    for (const a of element.querySelectorAll("a")) linked += a.textContent.length;
    return score * (1 - Math.min(linked / all, 0.9));
  };
  let best = null, most = 0;
  for (const element of document.querySelectorAll("article,main,[role=main],section,div,td")) {
    const score = weigh(element) * (element.tagName === "ARTICLE" ? 1.25 : 1);
    if (score > most) { most = score; best = element; }
  }
  if (!best || most < 6) return JSON.stringify(null);

  const blocks = [];
  let runs = [];
  const flush = (kind) => {
    while (runs.length && !runs[0].text.trim()) runs.shift();
    while (runs.length && !runs[runs.length - 1].text.trim()) runs.pop();
    if (runs.length) {
      runs[0].text = runs[0].text.trimStart();
      runs[runs.length - 1].text = runs[runs.length - 1].text.trimEnd();
      blocks.push({ kind, runs });
    }
    runs = [];
  };
  const BLOCK = { H1: "heading", H2: "heading", H3: "subheading", H4: "subheading", H5: "subheading", H6: "subheading", LI: "item", BLOCKQUOTE: "quote", FIGCAPTION: "caption", P: "paragraph", DT: "subheading", DD: "paragraph" };
  const walk = (node, kind, style) => {
    if (blocks.length > 3000) return;
    if (node.nodeType === Node.TEXT_NODE) {
      const text = kind === "code" ? node.data : node.data.replace(/\s+/g, " ");
      if (text) runs.push({ ...style, text });
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE || SKIP.test(node.tagName)) return;
    if (node.hidden || node.getAttribute("aria-hidden") === "true") return;
    if (node !== best && NOISE.test(`${node.className} ${node.id}`) && node.querySelectorAll("p").length < 8) return;
    const tag = node.tagName;
    if (tag === "BR") { runs.push({ ...style, text: "\n" }); return; }
    if (tag === "IMG") {
      const box = node.getBoundingClientRect();
      const source = node.currentSrc || node.src;
      if (/^https?:/.test(source) && box.width >= 120 && box.height >= 80) {
        flush(kind);
        blocks.push({ kind: "image", source, text: node.alt || "", runs: [] });
      }
      return;
    }
    if (tag === "PRE") {
      flush(kind);
      runs.push({ text: node.innerText || node.textContent });
      flush("code");
      return;
    }
    if (tag === "TABLE" && best.tagName !== "TABLE" && !best.closest("table")) {
      flush(kind);
      for (const row of node.querySelectorAll("tr")) {
        const cells = [...row.children].map((cell) => cell.innerText.trim().replace(/\s+/g, " ")).filter(Boolean);
        if (cells.length) blocks.push({ kind: "row", runs: [{ text: cells.join("  ·  ") }] });
      }
      return;
    }
    const next = { ...style };
    if (tag === "A" && /^https?:/.test(node.href)) next.link = node.href;
    if (tag === "B" || tag === "STRONG") next.strong = true;
    if (tag === "I" || tag === "EM" || tag === "CITE") next.emphasis = true;
    if (tag === "CODE" || tag === "KBD" || tag === "SAMP") next.code = true;
    const display = getComputedStyle(node).display;
    if (display === "none") return;
    const own = BLOCK[tag] || (display.startsWith("inline") ? null : kind);
    if (own) flush(kind);
    for (const child of node.childNodes) walk(child, own || kind, next);
    if (own) flush(own);
  };
  walk(best, "paragraph", {});
  flush("paragraph");
  const meta = (name) => {
    const tag = document.querySelector(`meta[property="${name}"],meta[name="${name}"]`);
    return tag ? tag.content.trim() : "";
  };
  const heading = document.querySelector("h1");
  const title = (heading && heading.textContent.trim()) || meta("og:title") || document.title;
  const first = blocks[0];
  if (first && first.kind === "heading" && first.runs.map((run) => run.text).join("").trim() === title) blocks.shift();
  return JSON.stringify({
    title,
    author: meta("author"),
    site: meta("og:site_name") || location.hostname.replace(/^www\./, ""),
    language: document.documentElement.lang || "",
    direction: getComputedStyle(document.documentElement).direction,
    blocks,
  });
})()
