// What the page says, for time travel, and whether it reads like an article.
(() => {
  const body = document.body;
  if (!body || document.contentType !== "text/html") return JSON.stringify({ url: location.href, text: "", article: false });
  const text = (body.innerText || "").replace(/[ \t]+/g, " ").replace(/\n{3,}/g, "\n\n").slice(0, 200000);
  let long = 0;
  for (const p of document.querySelectorAll("p")) {
    if (p.textContent.trim().length > 120 && ++long >= 3) break;
  }
  return JSON.stringify({ url: location.href, text, article: long >= 3 });
})()
