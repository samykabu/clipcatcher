// Home. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Everything Home shows in one answer. */
export const homeOverview = (input: In<"home_overview">) => call("home_overview", input);
/** Up to five articles that fit the time. */
export const homePlan = (input: In<"home_plan">) => call("home_plan", input);
/** Do not suggest this article again. */
export const homeSkip = (input: In<"home_skip">) => call("home_skip", input);
