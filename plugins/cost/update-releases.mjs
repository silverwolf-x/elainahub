// 用 cost 已筛选并校验的 feeds/cost.releases.data 更新离线日期。
import { deepStrictEqual } from "node:assert"
import { readFileSync, writeFileSync } from "node:fs"

const dates = JSON.parse(readFileSync(process.argv[2], "utf8"))
const path = new URL("prices.json", import.meta.url)
const before = readFileSync(path, "utf8")
const table = JSON.parse(before)
const { models } = table
let official = 0, dated = 0

function valid(date) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || date.startsWith("0000")) return false
  const parsed = new Date(date)
  return Number.isFinite(parsed.valueOf()) && parsed.toISOString().slice(0, 10) === date
}

for (const [name, model] of Object.entries(models)) {
  const id = name.toLowerCase()
  const { vendor } = model
  let date = dates[vendor]?.[id] ?? (vendor === "zai" ? dates.zhipuai?.[id] : undefined)
  if (date !== undefined) {
    if (!valid(date)) throw Error(`${vendor}/${name}: ${date}`)
    official++
  } else {
    const tail = /-(\d{4})(-?)(\d{2})\2(\d{2})$/.exec(id)
    if (tail) date = `${tail[1]}-${tail[3]}-${tail[4]}`
    if (valid(date)) dated++
    else date = null
  }
  const about = model.about ?? [0, 0, 0, 0, 0, 0, 0, null, null]
  about[8] = date
  if (about.some(Boolean)) model.about = about
  else delete model.about
}

if (!official) throw Error("No matching official models")
const rows = Object.entries(models).map(([name, model]) => `    ${JSON.stringify(name)}: ${JSON.stringify(model)}`)
const after = before.slice(0, before.indexOf('  "models": {')) + '  "models": {\n' + rows.join(",\n") + '\n  }\n}\n'
deepStrictEqual(JSON.parse(after), table)
writeFileSync(path, after)
console.log({ official, dated, total: rows.length, before: Buffer.byteLength(before), after: Buffer.byteLength(after) })
