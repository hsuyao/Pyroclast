"use strict";
// "Get models": the search, the downloads, and the steps of a first start. Uses the helpers of ui.js.
let shop = null, jobs = [], asking = 0, found = null, open = null; // open: the model whose files are shown, { at, plan }
const LEVEL = { good: ["✓", "fits"], slow: ["!", "tight"], no: ["✕", "off"] };
const fitLine = (level, say) => say ? el("p", "fit " + (LEVEL[level] || ["", ""])[1], `${(LEVEL[level] || [""])[0]} ${say}`.trim()) : null;
const hugging = project => { const a = el("a", "", project); a.href = `https://huggingface.co/${project}`; a.target = "_blank"; a.rel = "noopener noreferrer"; return a; };
const working = () => jobs.some(j => ["waiting", "loading", "checking", "pausing"].includes(j.now));

async function loadShop() {
  try { shop = await get("/api/get"); } catch (e) { return; }
  jobs = shop.jobs;
  drawShop(); drawJobs(); drawSteps();
}
/// The downloads move on by themselves while their page is open.
async function watchJobs() {
  clearTimeout(asking);
  const wanted = page === "get" || page === "setup";
  if (wanted && working()) {
    const before = jobs.filter(j => j.now === "done").length;
    try { jobs = await get("/api/get/jobs"); } catch (e) { /* the next one may work */ }
    drawJobs(); drawSteps();
    if (jobs.filter(j => j.now === "done").length !== before) { await loadModels(); await loadShop(); }
  }
  if (wanted) asking = setTimeout(watchJobs, 700);
}
const change = (j, what) => e => act(e.target, async () => { await post("/api/get/change", { job: j.job, do: what }); jobs = await get("/api/get/jobs"); drawJobs(); drawSteps(); });

// ---------------------------------------------------------------- downloads
const left = j => j.speed > 0 ? (j.bytes - j.got) / j.speed : 0;
function jobText(j) {
  const much = `${gib(j.got).toFixed(1)} of ${gib(j.bytes).toFixed(1)} GiB`;
  return { waiting: `${much}, waits for the one before it`, loading: `${much}${j.speed ? `  ·  ${(j.speed / 1e6).toFixed(0)} MB/s  ·  ${left(j) >= 60 ? `${span(Math.ceil(left(j) / 60) * 60).replace(" 0 s", "")} left` : "less than a minute left"}` : "  ·  connecting"}`,
    checking: `${much}, comparing it with its checksum`, pausing: `${much}, pausing`, paused: `${much}, paused`, failed: much, done: `${gib(j.bytes).toFixed(1)} GiB, complete and checked` }[j.now];
}
function drawJobs() {
  for (const at of document.querySelectorAll(".jobs")) keep(at, jobs.map(j => [`${j.job}`, j]), ([, j]) => el("div", "job", el("h4"), bar(), el("p", "facts"), el("p", "off"), el("p", "buttons"), byHand(j.project)), (e, [, j]) => {
    const [name, much, text, why, row, hand] = e.children;
    show(hand, j.now === "failed");
    put(name, j.title); fillBar(much, j.got / Math.max(1, j.bytes), j.now === "failed" ? "bad" : ""); show(much, j.now !== "done");
    put(text, jobText(j)); put(why, j.why); show(why, !!j.why);
    const model = models.find(m => m.id === j.model && m.ok), key = `${j.now} ${!!model} ${running()}`;
    if (row.dataset.key === key) return;
    row.dataset.key = key;
    row.replaceChildren(...[
      j.now === "done" && model && !foreign() && !isIt(model) ? button(running() ? "Switch to it" : "Start", "main", e => act(e.target, async () => { await post("/api/start", { id: model.id }); location.hash = "#status"; })) : null,
      ["loading", "checking", "waiting"].includes(j.now) ? button("Pause", "", change(j, "pause")) : null,
      j.now === "paused" ? button("Continue", "main", change(j, "go")) : null, j.now === "failed" ? button("Try again", "main", change(j, "go")) : null,
      ["paused", "failed"].includes(j.now) ? sure("Delete what is there", change(j, "drop")) : null,
      j.now === "done" ? button("Put away", "", change(j, "drop")) : null].filter(x => x));
  });
  show($("jobs-panel"), jobs.length > 0);
}
/// A button that asks once more.
function sure(text, go) { const b = button(text, "", () => { b.textContent = "Really delete?"; b.onclick = go; setTimeout(() => { b.textContent = text; b.onclick = first; }, 4000); }), first = b.onclick; return b; }

// ---------------------------------------------------------------- what belongs to a model
/// For whoever wants to get the files without this page.
function byHand(project) {
  const p = el("p", "dim"), a = hugging(project);
  a.href += "/tree/main"; a.textContent = "See the files on Hugging Face";
  p.append(a, `. If you download some yourself, put them into a folder of their own in ${shop ? shop.folder : "the folder of your models"}, and look for models again.`);
  return p;
}
/// The files of a model before anything is downloaded.
function planBox(p) {
  const box = el("div", "plan");
  if (!p) { box.append(el("p", "dim", "Looking at the files on Hugging Face ...")); return box; }
  if (p.error) { box.append(...[el("p", "off", p.error), p.project ? byHand(p.project) : null, el("p", "buttons", button("Close", "", close))].filter(x => x)); return box; }
  if (!p.ok) { box.append(...[el("p", "off", p.why), p.detail ? el("p", "where", p.detail) : null, el("p", "dim", "Nothing was downloaded."), byHand(p.project), el("p", "buttons", button("Close", "", close))].filter(x => x)); return box; }
  const list = el("ul", "", ...p.files.map(f => el("li", "", el("span", "", f.name), el("span", "dim", f.what), el("span", "right", f.there ? "is here already" : size(f.bytes)))));
  const tight = p.room != null && p.room < p.missing + 2 * 2 ** 30;
  const from = el("p", "dim", "From "); from.append(hugging(p.project), `, to ${p.folder}. ${p.room == null ? "" : `${size(p.room)} are free there.`}`);
  const go = button(p.missing ? `Download ${size(p.missing)}` : "All of it is here", "main", e => act(e.target, async () => { await post("/api/get/start", { plan: p.plan }); open = null; await loadShop(); drawFound(); window.scrollTo(0, 0); }));
  go.disabled = tight || !p.missing;
  box.append(...[fitLine(p.fit, p.say), list, from, tight ? el("p", "off", `There is not enough room on this drive: ${size(p.missing)} are needed.`) : null, el("p", "buttons", go, button("Close", "", close))].filter(x => x));
  return box;
}
function close() { open = null; drawShop(); drawFound(); drawSteps(); }
async function plan(at, ask) {
  const mine = open = { at, plan: null };
  const draw = () => { drawShop(); drawFound(); drawSteps(); };
  draw();
  try { mine.plan = await post("/api/get/plan", ask); } catch (e) { mine.plan = { error: e instanceof TypeError ? GONE : e.message, project: ask.project || (shop.offers.find(o => o.id === ask.offer) || {}).project }; }
  if (open === mine) draw();
}
const boxAt = at => open && open.at === at ? planBox(open.plan) : null;
const here = o => models.find(m => m.ok && (m.known === o.id || m.name === o.file));
const coming = o => jobs.find(j => j.now !== "done" && j.title === `${o.title}, ${o.quant}`);

/// The model that a first start suggests.
function offer(o, at) {
  const have = here(o), load = coming(o);
  const facts = [o.quant, `${o.bits}-bit`, size(o.bytes)].join("  ·  ");
  const right = el("div", "do", have ? el("span", "dim", "On this PC") : load ? el("span", "dim", "Downloading") : button("Get it", "main", () => plan(at, { offer: o.id })));
  return el("div", o.fit === "no" && !have ? "item no" : "item", el("div", "", el("h4", "", o.title), el("p", "facts", facts), el("p", "dim", o.about), have ? null : fitLine(o.fit, o.say)), right, boxAt(at));
}
function drawShop() { if (shop) show($("no-curl"), !shop.curl); }

// ---------------------------------------------------------------- the search and its filters
/// Which bits are wanted (none: all), and whether what is too large for this PC is left out.
const sieve = { bits: new Set(), fits: false };
const passes = (bits, fit) => (!sieve.bits.size || sieve.bits.has(bits)) && !(sieve.fits && fit === "no");
const anySieve = () => sieve.bits.size > 0 || sieve.fits;
/// A project passes if one of its models does; of one that was named by its address nothing is known yet.
const inSieve = p => !anySieve() || !p.bits || (p.bits.length ? p.bits.some(b => passes(...b)) : !sieve.bits.size);
const familyName = f => { const o = f && [...$("family").options].find(o => o.value === f); return o ? o.textContent : null; };
const daysAgo = t => { const d = Math.floor((Date.now() - Date.parse(t)) / 864e5); return !(d >= 0) ? "" : d < 1 ? "today" : d < 2 ? "yesterday" : d < 60 ? `${d} days ago` : d < 730 ? `${Math.round(d / 30.4)} months ago` : `${Math.floor(d / 365)} years ago`; };
const inFolder = p => models.some(m => m.where.split(/[\\/]/).includes(p.id.split("/")[1]));
function drawSieve() {
  const list = found && found.projects || [], there = new Set(sieve.bits);
  for (const p of list) for (const [b] of p.bits || []) there.add(b);
  show($("sieve"), there.size > 0);
  keep($("sieve-bits"), [...there].sort((a, b) => a - b).map(b => [`${b}`, b]), ([, b]) => button(`${b}-bit`, "pill", () => { if (!sieve.bits.delete(b)) sieve.bits.add(b); drawFound(); }), (e, [, b]) => e.setAttribute("aria-pressed", `${sieve.bits.has(b)}`));
  $("sieve-fit").setAttribute("aria-pressed", `${sieve.fits}`);
  show($("sieve-off"), anySieve());
  const n = list.filter(inSieve).length;
  put($("sieve-text"), n === list.length ? `${n} project${n === 1 ? "" : "s"}` : `${n} of ${list.length} projects`);
}
$("sieve-fit").onclick = () => { sieve.fits = !sieve.fits; drawFound(); };
$("sieve-off").onclick = () => { sieve.bits.clear(); sieve.fits = false; drawFound(); };
/// One model of a project: its format, whether it fits, its size, and what can be done.
function choice(p, m) {
  const [mark, cls] = LEVEL[m.fit] || ["", ""], fit = el("span", "fit " + cls, { good: `${mark} fits`, slow: `${mark} slower`, no: `${mark} too large` }[m.fit] || "");
  fit.title = m.say || "";
  return el("div", "choice", el("span", "", m.quant || m.name || m.key), el("span", "dim", m.bits ? `${m.bits}-bit` : ""), fit, el("span", "right", size(m.bytes)),
    models.some(x => x.name === m.name) ? el("span", "dim right", "on this PC") : button("Check", "small", () => plan(`${p.id} ${m.key}`, { project: p.id, key: m.key })));
}
function projectFiles(p) {
  if (found.why) return [el("p", "off", found.why)];
  if (!found.models) return [el("p", "dim", "Reading the list of files ...")];
  if (!found.models.length) return [el("p", "dim", "There are no GGUF models in it.")];
  const some = found.models.filter(m => passes(m.bits, m.fit)), off = found.models.length - some.length;
  return [...some.flatMap(m => [choice(p, m), boxAt(`${p.id} ${m.key}`)].filter(x => x)), off ? el("p", "dim", `${off} more ${off === 1 ? "does" : "do"} not match what you chose above.`) : null].filter(x => x);
}
function drawFound() {
  drawSieve();
  if (!found) return;
  if (found.error) { $("found").replaceChildren(el("p", "off", found.error)); return; }
  if (!found.projects) { $("found").replaceChildren(el("p", "dim", "Searching ...")); return; }
  const list = found.projects.filter(inSieve), newest = found.order === "createdAt";
  $("found").replaceChildren(...(list.length ? list.map(p => {
    const mine = found.open === p.id, title = el("h4"), day = daysAgo(newest ? p.made : p.changed); title.append(hugging(p.id));
    const facts = p.downloads == null ? [] : [familyName(p.family), `${count(p.downloads)} downloads`, p.likes ? `${count(p.likes)} likes` : null, day ? `${newest ? "made" : "changed"} ${day}` : null].filter(x => x);
    const bits = p.bits && p.bits.length ? el("p", "bits", ...p.bits.map(([b, fit]) => el("span", passes(b, fit) ? "" : "out", `${b}-bit`)), inFolder(p) ? el("span", "own", "on this PC") : null) : null;
    return el("div", "item", el("div", "", title, facts.length ? el("p", "facts", facts.join("  ·  ")) : null, bits), el("div", "do", button(mine ? "Close" : "Show its files", "", () => project(mine ? "" : p.id))), mine ? el("div", "plan", ...projectFiles(p)) : null);
  }) : [el("p", "dim", found.projects.length ? "None of these projects matches what you chose above." : "Nothing was found.")]));
}
async function project(id) {
  Object.assign(found, { open: id, models: null, why: "" });
  drawFound();
  if (!id) return;
  const p = found.projects.find(p => p.id === id);
  try { const r = await post("/api/get/project", { project: id, family: p && p.family }); if (found.open === id) found.models = r.models; } catch (e) { found.why = e.message; }
  drawFound();
}
$("search").onsubmit = async e => {
  e.preventDefault();
  const mine = found = { order: $("order").value };
  drawFound();
  try { mine.projects = (await post("/api/get/search", { family: $("family").value, text: $("words").value, order: mine.order })).projects; if (mine.projects.length === 1) project(mine.projects[0].id); } catch (x) { mine.error = x instanceof TypeError ? GONE : x.message; }
  if (found === mine) drawFound();
};
// nothing is asked on the internet before the first search; after it, another family or order is a search of its own
for (const s of ["family", "order"]) $(s).onchange = () => { if (found) $("search").requestSubmit(); };

// ---------------------------------------------------------------- the first start
/// The model to begin with: the first that fits well, by the size of the card, or else the first that runs at all.
function advice() {
  const small = shop.card > 0 && shop.card < 19;
  const order = small ? ["qwen4-3bit", "muse-3bit", "qwen4-4bit"] : ["qwen4-4bit", "muse-int4", "qwen4-3bit", "muse-3bit"];
  const by = level => order.map(id => shop.offers.find(o => o.id === id)).find(o => o && o.fit === level);
  return by("good") || by("slow");
}
let checked = null; // what the setup check found
function drawSteps() {
  if (page !== "setup" || !shop) return;
  const can = models.filter(m => m.ok), step = (n, done, title, ...rest) => el("li", done ? "done" : "", el("span", "mark", done ? "✓" : `${n}`), el("div", "", el("strong", "", title), ...rest.filter(x => x)));
  const bad = checked && checked.filter(c => c.state === "problem"), o = advice();
  const one = step(1, bad && !bad.length, "Your PC", el("p", "dim", !checked ? "Checking ..." : bad.length ? `${bad.map(c => c.name).join(", ")}: see below what to do.` : "Everything that Pyroclast needs is there."));
  const two = step(2, can.length > 0, "A model", can.length ? el("p", "dim", can.length === 1 ? "One model is on this PC." : `${can.length} models are on this PC.`)
    : jobs.length ? el("div", "jobs") : o ? el("div", "", el("p", "dim", "This one suits your PC:"), offer(o, "step " + o.id)) : el("p", "off", "None of the models that Pyroclast knows fits this PC."),
    can.length || jobs.length ? null : (() => { const a = el("a", "", "Look for another one"); a.href = "#get"; return el("p", "", a); })());
  const ready = state && state.engine === "ready", m = can.find(m => jobs.some(j => j.model === m.id)) || can[0];
  const three = step(3, ready, "Start it", ready ? el("p", "dim", `${nameNow()} is running.`) : running() ? el("p", "dim", "It is loading.") : m ? el("p", "buttons", button(`Start ${plain(m)}`, "main", e => act(e.target, async () => { await post("/api/start", { id: m.id }); location.hash = "#status"; })), can.length > 1 ? button("Choose another one", "", () => { location.hash = "#models"; }) : null) : el("p", "dim", "As soon as a model is there."));
  $("steps").replaceChildren(one, two, three);
  drawJobs();
}
// Without a model there is nothing to see on the first page: begin with the steps.
(async () => {
  if (location.hash) return;
  do { await loadModels(); clearTimeout(waiting); if (scanning || !state) await new Promise(r => setTimeout(r, 200)); } while (scanning || !state);
  if (!models.some(m => m.ok) && !location.hash && state.engine === "none") location.hash = "#setup";
})();
