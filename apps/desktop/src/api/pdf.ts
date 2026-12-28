// Making a PDF of clips. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** What a PDF of these clips would hold and where it goes. */
export const pdfPlan = (input: In<"pdf_plan">) => call("pdf_plan", input);
/** Cleaned pages for the preview. */
export const pdfPages = (input: In<"pdf_pages">) => call("pdf_pages", input);
/** Start making the PDF. */
export const pdfMake = (input: In<"pdf_make">) => call("pdf_make", input);
/** The PDF job of this vault, if any. */
export const pdfJob = (input: In<"pdf_job">) => call("pdf_job", input);
/** Stop it; no PDF is written. */
export const pdfStop = (input: In<"pdf_stop">) => call("pdf_stop", input);
/** Make the same PDF again. */
export const pdfAgain = (input: In<"pdf_again">) => call("pdf_again", input);
/** Open the PDF or show it in its folder. */
export const pdfShow = (input: In<"pdf_show">) => call("pdf_show", input);
