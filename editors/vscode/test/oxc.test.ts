import * as assert from 'node:assert'
import { spawnSync } from 'node:child_process'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import * as vscode from 'vscode'
import type { Api } from '../src/extension'
import type { Failure } from '../src/lsp'
import { locate } from '../src/locate'
import { activate, applyAll, restarted, revert, setting, waitDiagnostics } from './util'

/** `node` on PATH, as the extension finds it when oxlintVueRs.nodePath is empty. */
const pathNode = () =>
  (process.env.PATH ?? '')
    .split(path.delimiter)
    .map((d) => path.join(d, process.platform === 'win32' ? 'node.exe' : 'node'))
    .find((p) => fs.existsSync(p))

suite('oxlint and oxfmt engines', () => {
  const folder = () => vscode.workspace.workspaceFolders![0].uri.fsPath
  // Shown, not just opened: oxlint uses pull diagnostics, which VS Code requests for visible documents.
  const open = async (name: string) => (await vscode.window.showTextDocument(vscode.Uri.file(path.join(folder(), name)))).document
  const hasDebugger = (d: vscode.Diagnostic[]) => d.some((x) => x.message.includes('debugger'))
  const format = (doc: vscode.TextDocument) =>
    vscode.commands.executeCommand<vscode.TextEdit[] | undefined>('vscode.executeFormatDocumentProvider', doc.uri, {
      tabSize: 2,
      insertSpaces: true,
    })

  let api: Api
  suiteSetup(async () => {
    api = await activate()
  })

  test('oxlint reports problems in a .ts file', async () => {
    const doc = await open('lint.ts')
    await waitDiagnostics(doc.uri, hasDebugger)
  })

  test('oxfmt formats like its CLI', async () => {
    const doc = await open('ugly.ts')
    const r = spawnSync(path.join(folder(), 'node_modules/.bin/oxfmt'), ['--stdin-filepath=ugly.ts'], {
      cwd: folder(),
      input: doc.getText(),
      encoding: 'utf8',
    })
    assert.strictEqual(r.status, 0, r.stderr)
    assert.notStrictEqual(r.stdout, doc.getText())
    const edits = await format(doc)
    assert.ok(edits?.length, 'no formatting edits')
    await applyAll(doc, edits)
    assert.strictEqual(doc.getText(), r.stdout)
    await revert(doc)
  })

  test('oxlint off stops its diagnostics, on brings them back', async () => {
    const doc = await open('lint.ts')
    await waitDiagnostics(doc.uri, hasDebugger)
    await setting('oxlint.enable', 'off')
    await waitDiagnostics(doc.uri, (d) => d.length === 0)
    await setting('oxlint.enable', undefined)
    await waitDiagnostics(doc.uri, hasDebugger)
  })

  test('oxfmt off stops formatting, on brings it back; only oxfmt restarts', async () => {
    const doc = await open('ugly.ts')
    const before = { ...api.restarts }
    await setting('oxfmt.enable', 'off')
    assert.ok(!(await format(doc))?.length, 'still formatting while off')
    await setting('oxfmt.enable', undefined)
    assert.ok((await format(doc))?.length, 'not formatting after turning it back on')
    assert.deepStrictEqual(api.restarts, { ...before, oxfmt: before.oxfmt + 2 })
  })

  test('oxlint from a node_modules/.bin path with a space: its JS run by node from PATH (no shell)', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'fixture ox '))
    try {
      fs.cpSync(path.join(folder(), 'node_modules'), path.join(dir, 'node_modules'), { recursive: true })
      // A shim, as pnpm writes on POSIX (and npm's .cmd on Windows): not runnable without a shell there.
      const shim = path.join(dir, 'node_modules', '.bin', 'oxlint')
      fs.rmSync(shim)
      fs.writeFileSync(shim, '#!/bin/sh\nexec node "$(dirname "$0")/../oxlint/bin/oxlint" "$@"\n', { mode: 0o755 })
      const doc = await open('lint.ts')
      await setting('oxlint.path', shim)
      assert.deepStrictEqual(api.commands('oxlint'), [
        // node from PATH, not VS Code's Electron: Electron cannot load oxlint's jsPlugins.
        { command: pathNode(), args: [fs.realpathSync(path.join(dir, 'node_modules', 'oxlint', 'bin', 'oxlint'))] },
      ])
      await waitDiagnostics(doc.uri, hasDebugger)
    } finally {
      await setting('oxlint.path', undefined)
      fs.rmSync(dir, { recursive: true, force: true })
    }
  })

  test('nodePath "node" (from PATH) runs oxlint', async () => {
    // nodePath restarts every engine: wait for all, so none settles inside a later test.
    const nodePath = async (value: string | undefined) => {
      const update = vscode.workspace.getConfiguration('oxlintVueRs').update('nodePath', value, vscode.ConfigurationTarget.Global)
      await Promise.all((['vueRs', 'oxlint', 'oxfmt'] as const).map((e) => restarted(e, () => update)))
    }
    try {
      const doc = await open('lint.ts')
      await nodePath('node')
      assert.deepStrictEqual(api.commands('oxlint'), [{ command: 'node', args: [fs.realpathSync(path.join(folder(), 'node_modules', 'oxlint', 'bin', 'oxlint'))] }])
      await waitDiagnostics(doc.uri, hasDebugger)
    } finally {
      await nodePath(undefined)
    }
  })

  test('jsPlugins in .oxlintrc.json load (oxlint runs on node from PATH, not Electron)', async () => {
    // The fixture's .oxlintrc.json loads js-plugin.mjs; Electron as Node fails to build that config.
    const doc = await open('lint.ts')
    await waitDiagnostics(doc.uri, (d) => d.some((x) => x.message.includes('from a js plugin')))
  })

  /** Failures and notifications (errors, warnings) while vueRs.path is `bad`, until it is reset. */
  async function badVueRsPath(bad: string): Promise<{ fails: Failure[]; shown: string[] }> {
    const fails: Failure[] = []
    const shown: string[] = []
    const w = vscode.window as { showErrorMessage: unknown; showWarningMessage: unknown }
    const orig = { error: w.showErrorMessage, warning: w.showWarningMessage }
    const spy = (f: unknown) => (m: string, ...rest: unknown[]) => (shown.push(m), (f as (...a: unknown[]) => unknown)(m, ...rest))
    w.showErrorMessage = spy(orig.error)
    w.showWarningMessage = spy(orig.warning)
    const sub = api.onDidFail((f) => fails.push(f))
    try {
      await setting('vueRs.path', bad) // a failure is reported before the restart settles
    } finally {
      await setting('vueRs.path', undefined)
      sub.dispose()
      w.showErrorMessage = orig.error
      w.showWarningMessage = orig.warning
    }
    return { fails, shown }
  }

  /** oxlint still reports, oxfmt still formats. */
  async function othersWork(): Promise<void> {
    await waitDiagnostics((await open('lint.ts')).uri, hasDebugger)
    assert.ok((await format(await open('ugly.ts')))?.length, 'oxfmt not formatting')
  }

  test('a vueRs.path that does not exist: one failure, one notification, oxlint and oxfmt unaffected', async () => {
    await othersWork()
    const before = { ...api.restarts }
    const { fails, shown } = await badVueRsPath('no/such/oxlint-vue-rs')
    assert.deepStrictEqual(fails.map((f) => f.engine), ['vueRs'])
    assert.match(fails[0].why, /binary not found/)
    assert.strictEqual(shown.length, 1, shown.join(' | '))
    assert.deepStrictEqual(api.restarts, { ...before, vueRs: before.vueRs + 2 })
    await othersWork()
  })

  test('a vueRs.path that is no server (exits at once, as a version without --lsp): one failure, one notification, one run', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'not a server '))
    try {
      const bin = path.join(dir, 'oxlint-vue-rs')
      fs.writeFileSync(bin, `#!/bin/sh\necho run >> "$(dirname "$0")/runs"\necho "unknown option: --lsp" >&2\nexit 2\n`, { mode: 0o755 })
      const { fails, shown } = await badVueRsPath(bin)
      assert.deepStrictEqual(fails.map((f) => f.engine), ['vueRs'])
      assert.strictEqual(shown.length, 1, shown.join(' | '))
      assert.strictEqual(fs.readFileSync(path.join(dir, 'runs'), 'utf8'), 'run\n', 'restarted')
      await othersWork()
    } finally {
      fs.rmSync(dir, { recursive: true, force: true })
    }
  })

  test('node_modules above the repository root is not used (auto)', () => {
    // tmp/node_modules/oxfmt (+ .bin/oxfmt) above tmp/ws, the workspace folder, which has no node_modules.
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'ox boundary '))
    try {
      const pkg = path.join(tmp, 'node_modules', 'oxfmt')
      fs.mkdirSync(path.join(pkg, 'bin'), { recursive: true })
      fs.writeFileSync(path.join(pkg, 'package.json'), JSON.stringify({ name: 'oxfmt', bin: { oxfmt: 'bin/oxfmt' } }))
      fs.writeFileSync(path.join(pkg, 'bin', 'oxfmt'), '#!/usr/bin/env node\n')
      fs.mkdirSync(path.join(tmp, 'node_modules', '.bin'))
      fs.symlinkSync('../oxfmt/bin/oxfmt', path.join(tmp, 'node_modules', '.bin', 'oxfmt'))
      const ws = path.join(tmp, 'ws')
      fs.mkdirSync(path.join(ws, '.git'), { recursive: true })
      const folder: vscode.WorkspaceFolder = { uri: vscode.Uri.file(ws), name: 'ws', index: 0 }
      const out = () => {}
      assert.strictEqual(locate('oxfmt', folder, out), undefined, 'found above the .git boundary')
      // Control: the same node_modules inside the repository (.git above it) is found.
      fs.rmSync(path.join(ws, '.git'), { recursive: true })
      fs.mkdirSync(path.join(tmp, '.git'))
      assert.strictEqual(locate('oxfmt', folder, out)?.args[0], fs.realpathSync(path.join(pkg, 'bin', 'oxfmt')))
      // A .git file (submodule, worktree) in the folder is not the repository root: the walk goes on.
      fs.writeFileSync(path.join(ws, '.git'), 'gitdir: ../.git/modules/ws\n')
      assert.strictEqual(locate('oxfmt', folder, out)?.args[0], fs.realpathSync(path.join(pkg, 'bin', 'oxfmt')), 'stopped at a .git file')
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true })
    }
  })
})
