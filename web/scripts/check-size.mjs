import { readdir, readFile } from 'node:fs/promises'
import { gzipSync } from 'node:zlib'
const root = new URL('../../config/web/', import.meta.url)
async function files(dir) {
  const entries = await readdir(dir, { withFileTypes: true })
  return (
    await Promise.all(
      entries.map((entry) =>
        entry.isDirectory()
          ? files(new URL(`${entry.name}/`, dir))
          : new URL(entry.name, dir),
      ),
    )
  ).flat()
}
const entries = await Promise.all(
  (await files(root)).map(async (file) => {
    const data = await readFile(file)
    return {
      name: file.pathname,
      bytes: data.length,
      gzip: gzipSync(data).length,
    }
  }),
)
const total = entries.reduce((sum, file) => sum + file.bytes, 0)
const gzip = entries.reduce((sum, file) => sum + file.gzip, 0)
// Include every initial modulepreload as well as the main entry, not just index-*.js.
const html = await readFile(new URL('index.html', root), 'utf8')
const initialJs = new Set(
  [...html.matchAll(/(?:src|href)="([^"?#]+\.js)"/g)].map(
    (m) => new URL(m[1].replace(/^\//, ''), root).pathname,
  ),
)
const entry = entries
  .filter((file) => initialJs.has(file.name))
  .reduce((sum, file) => sum + file.gzip, 0)
console.log(
  `${entries.length} files; total ${(total / 1000).toFixed(2)} kB; gzip sum ${(gzip / 1000).toFixed(2)} kB; entry JS gzip ${(entry / 1000).toFixed(2)} kB`,
)
if (total > 4_000_000 || entry > 40_000) {
  console.error('Bundle budget exceeded: total ≤ 4 MB, entry JS gzip ≤ 40 kB.')
  process.exitCode = 1
}
