// Entry point: wires the three language servers (oxlint-vue-rs, oxlint, oxfmt) to settings, commands and
// the project's installed binaries.
import * as vscode from 'vscode'
import type { Cmd, Engine } from './locate'
import { type Failure, Lsp, timing } from './lsp'
import { notice, Status } from './status'

/** Returned by `activate` for the tests: how often each engine was restarted, when a restart settles,
 * engine failures (binary not found, server not started), the commands each engine runs, the start timeout. */
export interface Api {
  restarts: Record<Engine, number>
  commands: (e: Engine) => Cmd[]
  onDidRestart: vscode.Event<Engine>
  onDidFail: vscode.Event<Failure>
  timing: typeof timing
  /** The status item and report (also returned by the oxlintVueRs.showStatus command). */
  status: Status
  /** The "not found" notification: its UI and whether it was shown this session. */
  notice: typeof notice
}

const RECHECK_MS = 500 // debounce of binary re-checks while a package manager installs

let lsps: Lsp[] = []

export async function activate(ctx: vscode.ExtensionContext): Promise<Api> {
  const out = vscode.window.createOutputChannel('Oxlint Vue', { log: true })
  const restarted = new vscode.EventEmitter<Engine>()
  const failed = new vscode.EventEmitter<Failure>()
  const changed = new vscode.EventEmitter<Engine>()
  const engines = {
    vueRs: new Lsp('vueRs', out, failed, changed),
    oxlint: new Lsp('oxlint', out, failed, changed),
    oxfmt: new Lsp('oxfmt', out, failed, changed),
  }
  lsps = Object.values(engines)
  const status = new Status(lsps, ctx.workspaceState)
  const api: Api = {
    restarts: { vueRs: 0, oxlint: 0, oxfmt: 0 },
    commands: (e) => engines[e].found(),
    onDidRestart: restarted.event,
    onDidFail: failed.event,
    timing,
    status,
    notice,
  }
  const restart = async (e: Engine) => {
    api.restarts[e]++
    await engines[e].restart()
    status.update()
    status.notify()
    restarted.fire(e)
  }
  const all = () => Promise.all(lsps.map((l) => restart(l.engine)))
  let recheck: NodeJS.Timeout | undefined
  const binaries = vscode.workspace.createFileSystemWatcher(
    '**/{node_modules/.bin/oxlint,node_modules/.bin/oxfmt,node_modules/.bin/oxlint-vue-rs,package.json,package-lock.json,yarn.lock,pnpm-lock.yaml,bun.lock,bun.lockb}',
  )
  const onBinaries = () => {
    clearTimeout(recheck)
    recheck = setTimeout(() => {
      for (const l of lsps) if (l.changed()) void restart(l.engine)
    }, RECHECK_MS)
  }
  ctx.subscriptions.push(
    out,
    status,
    changed,
    changed.event(() => status.update()), // a server that stops mid-session
    restarted,
    failed,
    binaries,
    binaries.onDidCreate(onBinaries),
    binaries.onDidChange(onBinaries),
    binaries.onDidDelete(onBinaries),
    { dispose: () => clearTimeout(recheck) },
    vscode.commands.registerCommand('oxlintVueRs.restart', all),
    vscode.commands.registerCommand('oxlintVueRs.showOutput', () => out.show()),
    vscode.commands.registerCommand('oxlintVueRs.showStatus', () => status.show()),
    vscode.window.onDidChangeActiveTextEditor(() => status.update()),
    vscode.workspace.onDidChangeConfiguration((e) => {
      const node = e.affectsConfiguration('oxlintVueRs.nodePath')
      for (const l of lsps) if (node || e.affectsConfiguration(`oxlintVueRs.${l.engine}`)) void restart(l.engine)
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(all),
  )
  await Promise.all(lsps.map((l) => l.restart()))
  status.update()
  status.notify()
  ctx.subscriptions.push(vscode.workspace.onDidOpenTextDocument(() => status.notify())) // after the first start: no status before
  return api
}

export async function deactivate(): Promise<void> {
  await Promise.all(lsps.map((l) => l.stop()))
  lsps = []
}
