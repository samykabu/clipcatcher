import assert from "node:assert/strict"
import { world, seed, bridge, until, shot } from "./kit.mjs"

export async function protectedFolders(a) {
  await world(a)
  const { vaultId, v } = await seed(a, { plain: true })
  const page = a.page
  const password = "six green beads fall into water"
  const path = "Design"
  const tree = page.getByRole("tree", { name: "Clip folders" })
  const row = tree.getByText(path, { exact: true })
  const openRow = tree.getByRole("treeitem").filter({ has: page.getByText(path, { exact: true }) }).getByText(/, open$/)
  const menu = async name => {
    await row.click({ button: "right" })
    await page.getByRole("menu").getByText(name, { exact: true }).click()
  }
  const button = name => page.getByRole("button", { name, exact: true }).click()
  const fill = (name, value) => page.getByLabel(name, { exact: true }).fill(value)
  await row.click()
  await menu("Protect")
  await fill("Folder password", password)
  await fill("Type it again", password)
  await button("Protect folder")
  const key = await page.locator(".pref-key code").innerText()
  await page.getByText("I saved the key somewhere else").click()
  await fill("Type the recovery key back", key)
  await button("Confirm recovery key")
  await button("Done")
  await openRow.waitFor()
  await menu("Lock")
  await page.locator(".folder-gate").waitFor()
  const saved = bridge(a, { vaultId, protectedFolders: true, targetFolder: path, title: "Waiting example", url: a.web.base + "/a/9", markdown: "Saved while locked." })
  assert.ok(saved.waiting && saved.waitingIn === "folder")
  const list = () => v("clips_page", { query: { folder: path } })
  assert.ok(!(await list()).total)
  await shot(a, "folder-locked")
  await fill("Current folder password", password)
  await button("Unlock folder")
  await until(async () => (await list()).items.some(c => c.sealed && c.title === "Waiting example"), "file the waiting clip")
  await openRow.waitFor()
  await menu("Remove protection")
  await fill("Current folder password", password)
  await button("Remove protection")
  await button("Done")
  assert.ok((await list()).items.some(c => !c.sealed && c.title === "Waiting example"))
}
