/** The settings: what is kept, how a page finds its vault, and how the app's list is taken in. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { clean, DEFAULTS, mergeVaults, normalSite, ruleFor, vaultFor } from "../dist/settings.js";

const personal = { id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", allowed: true, encrypted: true };
const company = { id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company", allowed: true, encrypted: false };
const base = { ...DEFAULTS, vaults: [personal, company], defaultVault: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c" };

test("the defaults are the ones the design asks for", () => {
  assert.deepEqual(clean(undefined), DEFAULTS);
  assert.equal(DEFAULTS.props, "closed");
  assert.equal(DEFAULTS.view, "rendered");
  assert.equal(DEFAULTS.detect, false);
  assert.equal(DEFAULTS.lastFolder, true);
});

test("damaged or old stored settings are repaired, never trusted", () => {
  const cleaned = clean({
    vaults: [{ id: "a", name: "A", path: "D:/Secret" }, { id: "", name: "x" }, { name: "no id" }, null, { id: "b", name: "B", allowed: false, encrypted: true }],
    defaultVault: 7, rules: [{ site: "*.a.example", vault: "a" }, { site: "NOT A SITE", vault: "a" }, { site: "b.example" }, "x"],
    props: "sideways", view: 1, what: "everything", theme: "pink", detect: "yes", lastFolder: 0, propsOpen: 1, extra: true,
  });
  assert.deepEqual(cleaned, { ...DEFAULTS, lastFolder: true,
    vaults: [{ id: "a", name: "A", allowed: true, encrypted: false }, { id: "b", name: "B", allowed: false, encrypted: true }],
    rules: [{ site: "*.a.example", vault: "a" }] });
  assert.doesNotMatch(JSON.stringify(cleaned), /Secret/, "a path that was stored by mistake does not survive");
  assert.equal(clean({ rules: Array.from({ length: 80 }, (_, i) => ({ site: `s${i}.example`, vault: "a" })) }).rules.length, 50);
});

test("a site is written one way", () => {
  assert.equal(normalSite(" HTTPS://Docs.Company.Example/path?q=1 "), "docs.company.example");
  assert.equal(normalSite("*.Company.example"), "*.company.example");
  assert.equal(normalSite("company.example:8443"), "company.example");
  assert.equal(normalSite("مثال.example"), "xn--mgbh0fb.example");
  assert.equal(normalSite("localhost"), "localhost");
  assert.equal(normalSite("127.0.0.1"), "127.0.0.1");
  for (const bad of ["", "   ", "company", "*.localhost", "*", "*.*", "a b.example", "user@site.example", "*.a.*.example", ".example", "site.example.", "[::1]", "a\\b.example"]) {
    assert.equal(normalSite(bad), undefined, JSON.stringify(bad));
  }
});

test("the closest rule wins", () => {
  const rules = [{ site: "*.example", vault: "1" }, { site: "*.company.example", vault: "2" }, { site: "wiki.company.example", vault: "3" }, { site: "company.example", vault: "4" }];
  const pick = (host) => ruleFor(host, rules)?.vault;
  assert.equal(pick("wiki.company.example"), "3");
  assert.equal(pick("docs.company.example"), "2");
  assert.equal(pick("company.example"), "4");
  assert.equal(pick("WIKI.Company.Example"), "3");
  assert.equal(pick("other.example"), "1");
  assert.equal(pick("example"), "1", "a wildcard also covers the site itself");
  assert.equal(pick("notcompany.example.org"), undefined);
  assert.equal(pick("evilcompany.example"), "1", "a name that only ends the same is not a subdomain of company.example");
  assert.equal(ruleFor("a.example", [{ site: "*.a.example", vault: "w" }])?.vault, "w");
});

test("a page finds its vault: rule, then default, then the first one offered", () => {
  const rules = [{ site: "*.company.example", vault: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" }, { site: "gone.example", vault: "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e" }];
  assert.deepEqual(vaultFor("https://wiki.company.example/a", { ...base, rules }), { vault: company, rule: "*.company.example" });
  assert.deepEqual(vaultFor("https://news.example/a", { ...base, rules }), { vault: personal });
  assert.deepEqual(vaultFor("https://gone.example/a", { ...base, rules }), { vault: personal }, "a rule for a vault that is gone is passed over");
  const hidden = { ...base, rules, vaults: [personal, { ...company, allowed: false }] };
  assert.deepEqual(vaultFor("https://wiki.company.example/a", hidden), { vault: personal }, "a rule cannot use a vault the browser may not save to");
  assert.deepEqual(vaultFor("https://x.example/", { ...base, defaultVault: "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e" }), { vault: personal });
  assert.equal(vaultFor("https://x.example/", DEFAULTS), undefined);
  assert.deepEqual(vaultFor("not an address", base), { vault: personal });
});

test("the app's list of vaults keeps the owner's choices", () => {
  const before = { ...base, vaults: [personal, { ...company, allowed: false }], rules: [{ site: "a.example", vault: "1b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e" }] };
  const merged = mergeVaults(before, [{ id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company Ltd", encrypted: true }, { id: "2b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e", name: "New", encrypted: false }]);
  assert.deepEqual(merged.vaults, [{ id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company Ltd", encrypted: true, allowed: false }, { id: "2b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e", name: "New", encrypted: false, allowed: true }]);
  assert.equal(merged.defaultVault, "2b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e", "the default moves off a vault that is gone, to one that is offered");
  assert.deepEqual(merged.rules, before.rules, "rules stay for a vault that may come back");
  const only = mergeVaults({ ...base, vaults: [{ ...personal, allowed: false }] }, [{ id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", encrypted: true }]);
  assert.equal(only.vaults[0].allowed, true, "there is always one vault to save to");
  assert.deepEqual(mergeVaults(base, []).vaults, []);
});
