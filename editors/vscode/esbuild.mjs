// Bundles the extension (dist/) and the tests (out/test/); `vscode` is provided by the editor.
import { build } from 'esbuild'
import { readdirSync } from 'node:fs'

const prod = process.argv.includes('--production')
const common = { bundle: true, platform: 'node', format: 'cjs', target: 'node20', external: ['vscode'], sourcemap: !prod, logLevel: 'info' }
await build({ ...common, entryPoints: ['src/extension.ts'], outfile: 'dist/extension.js', minify: prod })
if (!prod) {
  const tests = readdirSync('test').filter((f) => f.endsWith('.test.ts')).map((f) => `test/${f}`)
  await build({ ...common, entryPoints: tests, outdir: 'out/test' })
}
