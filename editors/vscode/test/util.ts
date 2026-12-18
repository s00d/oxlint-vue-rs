import * as vscode from 'vscode'
import type { Api } from '../src/extension'
import type { Engine } from '../src/locate'

import * as path from 'node:path'

export const GUARD_MS = 30000

/** The oxlint-vue-rs binary under test: OXLINT_VUE_RS_BIN, else the repository's debug build. */
export const BIN = process.env.OXLINT_VUE_RS_BIN ?? path.resolve(__dirname, '../../../../target/debug/oxlint-vue-rs')

let api: Api
const settled: Record<Engine, number> = { vueRs: 0, oxlint: 0, oxfmt: 0 }

export async function activate(): Promise<Api> {
  if (api) return api
  api = await vscode.extensions.getExtension<Api>('s00d.oxlint-vue-rs')!.activate()
  api.onDidRestart((e) => settled[e]++)
  return api
}

/** Runs `change`, then waits until the restart of `engine` it causes has settled. Restarts of an engine
 * settle in the order they are asked for: one asked for earlier (and still running) is not mistaken for it. */
export async function restarted(engine: Engine, change: () => unknown): Promise<void> {
  const want = api.restarts[engine] + 1
  await change()
  await new Promise<void>((resolve, reject) => {
    const check = () => {
      if (settled[engine] < want) return false
      sub.dispose()
      clearTimeout(timer)
      resolve()
      return true
    }
    const sub = api.onDidRestart(check)
    const timer = setTimeout(() => {
      sub.dispose()
      reject(new Error(`never happened: ${engine} restart #${want}`))
    }, GUARD_MS)
    check()
  })
}

/** Resolves with `uri`'s diagnostics once `ok` accepts them: checked now (unless `onlyNew`) and on each
 * diagnostics change of `uri`. Rejects after GUARD_MS with the last diagnostics seen. */
export function waitDiagnostics(
  uri: vscode.Uri,
  ok: (d: vscode.Diagnostic[]) => boolean,
  onlyNew = false,
): Promise<vscode.Diagnostic[]> {
  return new Promise((resolve, reject) => {
    const check = () => {
      const d = vscode.languages.getDiagnostics(uri)
      if (!ok(d)) return
      sub.dispose()
      clearTimeout(timer)
      resolve(d)
    }
    const sub = vscode.languages.onDidChangeDiagnostics((e) => {
      if (e.uris.some((u) => u.toString() === uri.toString())) check()
    })
    const timer = setTimeout(() => {
      sub.dispose()
      reject(new Error(`diagnostics of ${uri.fsPath} never matched; last: ${JSON.stringify(vscode.languages.getDiagnostics(uri).map((d) => d.message))}`))
    }, GUARD_MS)
    if (!onlyNew) check()
  })
}

export async function revert(doc: vscode.TextDocument): Promise<void> {
  await vscode.window.showTextDocument(doc)
  await vscode.commands.executeCommand('workbench.action.files.revert')
}

/** Changes a user setting and waits until the restart of its engine (the key's first part) settles. */
export async function setting(key: string, value: string | undefined): Promise<void> {
  const cfg = vscode.workspace.getConfiguration('oxlintVueRs')
  if (cfg.inspect(key)?.globalValue === value) return // no change, no restart
  await restarted(key.split('.')[0] as Engine, () => cfg.update(key, value, vscode.ConfigurationTarget.Global))
}

export async function applyAll(doc: vscode.TextDocument, edits: vscode.TextEdit[]): Promise<void> {
  const we = new vscode.WorkspaceEdit()
  we.set(doc.uri, edits)
  if (!(await vscode.workspace.applyEdit(we))) throw new Error('edit not applied')
}
