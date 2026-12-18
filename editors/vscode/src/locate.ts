// Finds an engine's command for a workspace folder, honouring its enable/path settings.
import * as fs from 'node:fs'
import * as path from 'node:path'
import { createRequire } from 'node:module'
import * as vscode from 'vscode'

export type Engine = 'vueRs' | 'oxlint' | 'oxfmt'

/** What to spawn (never through a shell): `command` with `args` before the engine's own arguments. */
export interface Cmd {
  command: string
  args: string[]
  env?: Record<string, string>
}

const win = process.platform === 'win32'

/** The command to run for `engine` in `folder`, or undefined when the engine is off or not found (`fail`
 * is told when a path is set or the engine is `on`). */
export function locate(engine: Engine, folder: vscode.WorkspaceFolder, fail: (why: string) => void): Cmd | undefined {
  const cfg = vscode.workspace.getConfiguration('oxlintVueRs', folder.uri)
  const enable = cfg.get<string>(`${engine}.enable`, 'auto')
  if (enable === 'off') return undefined
  const setting = cfg.get<string>(`${engine}.path`, '')
  const root = folder.uri.fsPath
  const found = setting
    ? binTarget(path.resolve(root, setting))
    : engine === 'vueRs'
      ? fromPackage(root) ?? onPath(win ? 'oxlint-vue-rs.exe' : 'oxlint-vue-rs')
      : packageBin(root, engine)
  if (found && fs.existsSync(found)) return isNodeScript(found) ? node(found, cfg.get<string>('nodePath', '')) : { command: found, args: [] }
  if (setting || enable === 'on') fail(`binary not found${found ? ` at ${found}` : ''} (folder ${root}).`)
  return undefined
}

/** A package manager's `node_modules/.bin/<name>` (a symlink, an sh/cmd/ps1 shim, none runnable
 * without a shell on Windows) mapped to what it runs: the native binary of oxlint-vue-rs, the JS
 * file of oxlint/oxfmt. Any other path, or a missing package: unchanged. */
function binTarget(file: string): string {
  const m = /[\\/]node_modules[\\/]\.bin[\\/](oxlint-vue-rs|oxlint|oxfmt)(\.cmd|\.ps1)?$/i.exec(file)
  if (!m) return file
  const root = path.dirname(path.dirname(path.dirname(file)))
  const name = m[1].toLowerCase()
  return (name === 'oxlint-vue-rs' ? fromPackage(root) : packageBin(root, name)) ?? file
}

/** `node_modules/<dir>` in `root` or the nearest ancestor that has it (as the CLI finds oxlint), up to the
 * repository root (the first ancestor with a .git directory or .hg; a .git file, as in a submodule or a
 * worktree, is not a root; `root` itself outside a repository): a stray
 * `~/node_modules` must not take over every project under home. */
function upward(root: string, dir: string): string | undefined {
  const stop = repoRoot(root) ?? root
  for (let d = root; ; d = path.dirname(d)) {
    const p = path.join(d, 'node_modules', dir)
    if (fs.existsSync(p)) return p
    if (d === stop || path.dirname(d) === d) return undefined
  }
}

function repoRoot(root: string): string | undefined {
  for (let d = root; ; d = path.dirname(d)) {
    if (fs.statSync(path.join(d, '.git'), { throwIfNoEntry: false })?.isDirectory() || fs.existsSync(path.join(d, '.hg'))) return d
    if (path.dirname(d) === d) return undefined
  }
}

/** The JS file of package `name`'s `bin` entry of the same name (oxlint, oxfmt). */
function packageBin(root: string, name: string): string | undefined {
  try {
    const pkg = fs.realpathSync(upward(root, name)!)
    const bin = JSON.parse(fs.readFileSync(path.join(pkg, 'package.json'), 'utf8')).bin
    return path.join(pkg, typeof bin === 'string' ? bin : bin[name])
  } catch {
    return undefined
  }
}

/** The platform package's binary, resolved from the real location of node_modules/oxlint-vue-rs
 * (npm, yarn and pnpm layouts), as npm/bin/oxlint-vue-rs.js does. */
function fromPackage(root: string): string | undefined {
  try {
    const pkg = fs.realpathSync(upward(root, 'oxlint-vue-rs')!)
    const libc = process.platform === 'linux' ? (isMusl() ? '-musl' : '-gnu') : ''
    const exe = win ? 'oxlint-vue-rs.exe' : 'oxlint-vue-rs'
    return createRequire(path.join(pkg, 'package.json')).resolve(`@oxlint-vue-rs/${process.platform}-${process.arch}${libc}/${exe}`)
  } catch {
    return undefined
  }
}

/** A .js/.mjs/.cjs file or a `#!...node` script: run with Node, not directly (no shebang support on
 * Windows, and `env node` needs node on PATH). */
function isNodeScript(file: string): boolean {
  if (/\.[cm]?js$/i.test(file)) return true
  try {
    const fd = fs.openSync(file, 'r')
    const head = Buffer.alloc(128)
    const n = fs.readSync(fd, head, 0, head.length, 0)
    fs.closeSync(fd)
    const line = head.subarray(0, n).toString('utf8').split('\n')[0]
    return line.startsWith('#!') && /\bnode\b/.test(line)
  } catch {
    return false
  }
}

/** `script` run by `nodePath`; empty: by `node` on PATH, and only without one by VS Code's own Node
 * (Electron as Node), which cannot load oxlint's JS plugins (`jsPlugins` in .oxlintrc.json fails there). */
function node(script: string, nodePath: string): Cmd {
  const real = fs.realpathSync(script)
  const command = nodePath || onPath(win ? 'node.exe' : 'node')
  return command ? { command, args: [real] } : { command: process.execPath, args: [real], env: { ELECTRON_RUN_AS_NODE: '1' } }
}

function isMusl(): boolean {
  try {
    return !(process.report?.getReport() as { header?: { glibcVersionRuntime?: string } }).header?.glibcVersionRuntime
  } catch {
    return false
  }
}

function onPath(exe: string): string | undefined {
  for (const dir of (process.env.PATH ?? '').split(path.delimiter)) {
    if (dir && fs.existsSync(path.join(dir, exe))) return path.join(dir, exe)
  }
  return undefined
}
