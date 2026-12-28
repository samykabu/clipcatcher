// The plugin catalog and Save as PDF.
import type { CatalogDetail, CatalogEntry, CatalogStatus, PdfClip, PdfJob, PdfLook, PdfOrder } from "../../api/contract/plugins";
import type { SomeHandlers } from "../engine/ctx";
import { activeJobs, cancelJob, publicJob, startJob } from "../engine/jobs.ts";
import { pageOf } from "../engine/paging.ts";
import { isSealed } from "../engine/protect.ts";
import { inFolder, sortClips } from "../engine/query.ts";
import type { CatalogRec, ClipRec, JobRec, PluginRec, VaultData, VaultRec, World } from "../engine/types";
import { excerptOf, fail, hostOf, isText, lastPart, wordsOf, ymd } from "../engine/util.ts";
import { nowS, open } from "../engine/world.ts";

// --- Catalog ------------------------------------------------------------------

function entryOf(w: World, c: CatalogRec): CatalogEntry {
  return {
    id: c.id, name: c.name, publisher: c.publisher, summary: c.summary, category: c.category, version: c.version,
    sizeBytes: c.sizeBytes, updatedAt: c.updatedAt, review: c.review, canSendOut: c.canSendOut,
    installed: w.plugins.find((p) => p.id === c.id)?.version ?? null, installing: w.installing.includes(c.id),
  };
}

function statusOf(w: World): CatalogStatus {
  const sw = w.sw.current;
  if (sw.noCatalog) return { state: "not_configured", lastCheckedAt: null, plugins: 0, categories: [] };
  const names = [...new Set(w.catalog.map((c) => c.category))];
  return {
    state: sw.offline ? "offline" : w.catalogCheckedAt === null ? "never_loaded" : "fresh",
    lastCheckedAt: w.catalogCheckedAt, plugins: w.catalog.length,
    categories: names.map((name) => ({ id: name.toLowerCase(), name, plugins: w.catalog.filter((c) => c.category === name).length })),
  };
}

function catalogOf(w: World, id: unknown): CatalogRec {
  return w.catalog.find((c) => c.id === id) ?? fail("not_found", "That plugin is not in the catalog.");
}

function installed(now: number, c: CatalogRec): PluginRec {
  return {
    id: c.id, name: c.name, publisher: c.publisher, bundled: false, source: "catalog", category: c.category, version: c.version,
    summary: c.summary, icon: "plugin", sizeBytes: c.sizeBytes, updatedAt: now, review: c.review, enabled: false, problem: null,
    revoked: false, writeUp: c.writeUp, homepage: c.sourceUrl, licence: c.licence, permissions: c.permissions,
    commands: [{ name: "run", title: c.name, description: c.summary, input: "clip", output: "none", options: [], preview: null }],
    contributions: [{ place: "commandPalette", command: "run", title: c.name, icon: "plugin", keywords: wordsOf(c.name), input: "clip", output: "none", hasOptions: false, preview: null, key: null }],
    pinned: [], settings: [], values: {}, settingsReset: [], options: [], previews: [], pendingUpdate: null, nextUpdate: null,
  };
}

// --- PDF ------------------------------------------------------------------------

const PDF_PLUGIN = "clip-to-pdf";
const LOOK: PdfLook = { paper: "A4", cover: true, contents: true, pictures: true, sourceAddress: true, newPage: true };

function mayPdf(w: World, v: VaultRec): void {
  const p = w.plugins.find((x) => x.id === PDF_PLUGIN);
  if (!p || !p.enabled || !v.allow[PDF_PLUGIN]) fail("not_allowed", "Clip to PDF is not allowed in this vault.");
}

function clipsOf(d: VaultData, ids: unknown): ClipRec[] {
  if (!Array.isArray(ids)) return fail("invalid_input", "Choose the clips for the PDF.", { kind: "field", field: "clipIds" });
  return ids.map((id) => d.clips.find((c) => c.id === id) ?? fail("not_found", "One of these clips is gone."));
}

function fileNameOf(title: string): string {
  return `${title.replace(/[<>:"/\\|?*]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 80) || "Clips"}.pdf`;
}

function freeName(d: VaultData, fileName: string): string {
  const stem = fileName.replace(/\.pdf$/i, "");
  for (let n = 2; ; n++) {
    const name = `${stem} (${n}).pdf`;
    if (!d.pdfNames.includes(name)) return name;
  }
}

const esc = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

function pagesOf(clips: ClipRec[], look: PdfLook | undefined): number {
  const body = clips.reduce((n, c) => n + Math.max(1, Math.ceil(c.words / 450)), 0);
  return body + (look?.cover ? 1 : 0) + (look?.contents ? 1 : 0);
}

function pdfJob(w: World, d: VaultData, id: unknown): JobRec | undefined {
  const rec = typeof id === "string" ? w.jobs.get(id) : undefined;
  return rec && rec.job.kind === "pdf" && rec.job.vaultId === w.openVaultId && d.pdfJobId === rec.job.id ? rec : undefined;
}

function startPdf(w: World, v: VaultRec, d: VaultData, order: PdfOrder, fileName: string): PdfJob {
  const clips = clipsOf(d, order.clipIds);
  const pages = pagesOf(clips, order.look);
  const missingPictures = order.look?.pictures ? clips.filter((c) => c.picture === null && c.attachments.length > 0).length : 0;
  const rec = startJob(w, {
    kind: "pdf", vaultId: v.id, total: clips.length, canPause: false, titles: clips.map((c) => c.title), stepMs: 250,
    extra: { fileName, folder: order.folder, clips: clips.length, pages: 0, bytes: 0, skipped: [], missingPictures },
    onStep(r) {
      (r.job as PdfJob).pages = Math.round((pages * r.job.done) / r.job.total);
    },
    onDone(r) {
      const job = r.job as PdfJob;
      job.pages = pages;
      job.bytes = 60_000 + pages * 41_000;
      if (!d.pdfNames.includes(fileName)) d.pdfNames.push(fileName);
    },
  });
  d.pdfJobId = rec.job.id;
  d.pdfOrder = { ...order, fileName, existing: "replace" };
  return publicJob<PdfJob>(w, rec);
}

export const store = {
  catalog_status: (_i, w) => statusOf(w),
  catalog_refresh(_i, w) {
    w.catalogCheckedAt = nowS(w);
    const status = statusOf(w);
    w.bus.emit("catalog-changed", { status });
    return status;
  },
  catalog_page(input, w) {
    const words = wordsOf(input.text);
    const list = w.catalog.filter((c) => {
      if (isText(input.category) && c.category.toLowerCase() !== input.category.toLowerCase()) return false;
      if (input.checkedOnly && c.review?.level !== "checked") return false;
      const text = `${c.name} ${c.summary} ${c.publisher}`.toLowerCase();
      return words.every((word) => text.includes(word));
    });
    const page = pageOf(list, input, ["catalog", words, input.category ?? null, Boolean(input.checkedOnly)]);
    return { ...page, items: page.items.map((c) => entryOf(w, c)) };
  },
  catalog_entry(input, w) {
    const c = catalogOf(w, input.pluginId);
    return { ...entryOf(w, c), writeUp: c.writeUp, licence: c.licence, sourceUrl: c.sourceUrl, permissions: c.permissions, changes: c.changes } satisfies CatalogDetail;
  },
  catalog_install(input, w) {
    const c = catalogOf(w, input.pluginId);
    if (input.version !== undefined && input.version !== c.version) fail("not_found", "That version is not in the catalog.");
    if (w.plugins.some((p) => p.id === c.id) || w.installing.includes(c.id)) fail("already_exists", "That plugin is already installed.");
    w.installing.push(c.id);
    const rec = startJob(w, {
      kind: "catalog_install", vaultId: null, total: 4, canPause: false, stepMs: 200,
      onDone() {
        w.installing = w.installing.filter((id) => id !== c.id);
        if (!w.plugins.some((p) => p.id === c.id)) w.plugins.push(installed(nowS(w), c));
        w.bus.emit("plugins-changed", { pluginId: c.id });
      },
    });
    rec.perStep = 1;
    return publicJob(w, rec);
  },

  pdf_plan(input, w) {
    const { v, d } = open(w);
    mayPdf(w, v);
    const source = input.source;
    let clips: ClipRec[];
    let title: string;
    let root = "";
    if (source?.kind === "folder") {
      if (source.path !== "" && !d.folders.includes(source.path)) fail("not_found", "That folder is gone.");
      root = source.path;
      clips = sortClips(d.clips.filter((c) => inFolder(c.folder, source.path, true)), "new");
      title = lastPart(source.path) || v.name;
    } else if (source?.kind === "clips") {
      clips = clipsOf(d, source.ids);
      title = clips.length === 1 ? (clips[0] as ClipRec).title : `${clips.length} clips`;
    } else {
      return fail("invalid_input", "Choose a folder or some clips.", { kind: "field", field: "source" });
    }
    const remembered = d.rememberedOptions[PDF_PLUGIN] ?? {};
    return {
      title, fileName: fileNameOf(title), saveFolder: d.settings.exportFolder || "C:\\Users\\me\\Documents\\ClipCatcher",
      plainWarning: v.encryption !== "none" || clips.some((clip) => isSealed(d, clip.folder)),
      clips: clips.map((c): PdfClip => ({
        id: c.id, title: c.title, folder: c.folder, date: c.savedAt === null ? "" : ymd(c.savedAt),
        site: (c.source ? hostOf(c.source) : null) ?? "", rtl: c.rtl, nested: source.kind === "folder" && c.folder !== root,
      })),
      look: {
        ...LOOK, paper: remembered.paper === "Letter" ? "Letter" : "A4",
        cover: typeof remembered.cover === "boolean" ? remembered.cover : true,
        pictures: typeof remembered.pictures === "boolean" ? remembered.pictures : true,
      },
    };
  },

  pdf_pages(input, w) {
    const { v, d } = open(w);
    mayPdf(w, v);
    const clips = clipsOf(d, input.clipIds);
    const one = d.clips.find((c) => c.id === input.clipId) ?? fail("not_found", "That clip is gone.");
    const look = input.look ?? LOOK;
    const size = look.paper === "Letter" ? "8.5in 11in" : "210mm 297mm";
    return {
      style: `@page{size:${size};margin:20mm}body{font:11pt Georgia,serif;color:#111}h1{font-size:20pt}.source{color:#555;font-size:9pt}`,
      cover: look.cover ? `<section class="cover"><h1>${esc(String(input.title ?? ""))}</h1><p>${clips.length} clips</p></section>` : "",
      contents: look.contents ? `<nav><h2>Contents</h2><ol>${clips.map((c) => `<li${c.rtl ? " dir=\"rtl\"" : ""}>${esc(c.title)}</li>`).join("")}</ol></nav>` : "",
      clip: `<article${one.rtl ? " dir=\"rtl\"" : ""}><h1>${esc(one.title)}</h1>${look.sourceAddress && one.source ? `<p class="source">${esc(one.source)}</p>` : ""}<p>${esc(excerptOf(one.markdown))}</p></article>`,
      pages: pagesOf(clips, look),
    };
  },

  pdf_make(input, w) {
    const { v, d } = open(w);
    mayPdf(w, v);
    if (activeJobs(w, v.id, ["pdf"]).length) fail("vault_busy", "A PDF is being made. Wait, or stop it first.", { kind: "busy", blockers: ["pdf"] });
    if (!Array.isArray(input.clipIds) || !input.clipIds.length) fail("invalid_input", "Choose at least one clip.", { kind: "field", field: "clipIds" });
    if (!isText(input.folder)) fail("invalid_input", "Choose where to save the PDF.", { kind: "field", field: "folder" });
    let fileName = fileNameOf(String(input.fileName ?? input.title ?? "").replace(/\.pdf$/i, ""));
    if (d.pdfNames.includes(fileName)) {
      // Replace is for the file the question was about; without its token both are kept.
      const replaceToken = `pdf:${d.pdfNames.indexOf(fileName)}:${fileName}`;
      if (input.existing === "keepBoth" || (input.existing === "replace" && input.replaceToken !== replaceToken)) fileName = freeName(d, fileName);
      else if (input.existing !== "replace") return { kind: "fileExists" as const, fileName, freeName: freeName(d, fileName), replaceToken };
    }
    return { kind: "started" as const, job: startPdf(w, v, d, input, fileName) };
  },

  pdf_job(_input, w) {
    const { d } = open(w);
    const rec = pdfJob(w, d, d.pdfJobId);
    return rec ? publicJob<PdfJob>(w, rec) : null;
  },
  pdf_stop(input, w) {
    const { d } = open(w);
    const rec = pdfJob(w, d, input.jobId);
    if (!rec) return null;
    cancelJob(w, rec);
    return publicJob<PdfJob>(w, rec);
  },
  pdf_again(input, w) {
    const { v, d } = open(w);
    const rec = pdfJob(w, d, input.jobId);
    if (!rec || !d.pdfOrder) return fail("not_found", "That PDF is not known any more.");
    if (activeJobs(w, v.id, ["pdf"]).length) fail("vault_busy", "A PDF is being made. Wait, or stop it first.", { kind: "busy", blockers: ["pdf"] });
    return startPdf(w, v, d, d.pdfOrder, d.pdfOrder.fileName);
  },
  pdf_show(input, w) {
    const { d } = open(w);
    const rec = pdfJob(w, d, input.jobId);
    if (!rec || rec.job.phase !== "done") fail("not_found", "That PDF was not made.");
    if (input.how !== "open" && input.how !== "reveal") fail("invalid_input", "Open it or show it in its folder.", { kind: "field", field: "how" });
    return null;
  },
} satisfies SomeHandlers;
