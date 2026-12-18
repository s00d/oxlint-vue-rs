import * as assert from 'node:assert'
import { spawnSync } from 'node:child_process'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import * as vscode from 'vscode'
import type { Api } from '../src/extension'
import type { Failure } from '../src/lsp'
import { activate, applyAll, BIN, restarted, revert, setting, waitDiagnostics } from './util'

interface Span { line: number; column: number; endLine: number; endColumn: number }
interface CliDiag { code: string; severity: string; labels: { span: Span }[] }

/** Only this engine's diagnostics. */
const ours = (ds: vscode.Diagnostic[]) => ds.filter((d) => d.source === 'oxlint-vue-rs')

/** waitDiagnostics on this engine's diagnostics only. */
const waitVr = (uri: vscode.Uri, ok: (d: vscode.Diagnostic[]) => boolean, onlyNew = false) =>
  waitDiagnostics(uri, (d) => ok(ours(d)), onlyNew).then(ours)

/** What the CLI reports for `text`, as "code@line:col-line:col" (0-based, UTF-16 columns from the CLI). */
function cli(file: string, text: string): string[] {
  const r = spawnSync(BIN, ['--stdin-filename', file, '-f', 'json'], { input: text, cwd: path.dirname(file), encoding: 'utf8' })
  assert.ok(r.status === 0 || r.status === 1, `cli exit ${r.status}: ${r.stderr}`)
  return (JSON.parse(r.stdout).diagnostics as CliDiag[])
    .map((d) => {
      const s = d.labels[0].span
      return `${d.code}@${s.line - 1}:${s.column - 1}-${s.endLine - 1}:${s.endColumn - 1}`
    })
    .sort()
}

function shown(ds: vscode.Diagnostic[]): string[] {
  return ds
    .map((d) => {
      const r = d.range
      return `${(d.code as { value: string }).value}@${r.start.line}:${r.start.character}-${r.end.line}:${r.end.character}`
    })
    .sort()
}

/** Waits for a fresh lint (a diagnostics change after this call) that matches the CLI on the current text. */
function relinted(doc: vscode.TextDocument): Promise<vscode.Diagnostic[]> {
  return waitVr(doc.uri, (d) => JSON.stringify(shown(d)) === JSON.stringify(cli(doc.uri.fsPath, doc.getText())), true)
}

/** `oxlint-vue-rs --fix` on a copy of `text` next to `file` (same config). */
function cliFix(text: string, file: string): string {
  const copy = path.join(path.dirname(file), 'fixall-copy.vue')
  fs.writeFileSync(copy, text)
  try {
    const r = spawnSync(BIN, ['--fix', '--no-oxlint', copy], { cwd: path.dirname(file), encoding: 'utf8' })
    assert.ok(r.status === 0 || r.status === 1, `--fix exit ${r.status}: ${r.stderr}`)
    return fs.readFileSync(copy, 'utf8')
  } finally {
    fs.rmSync(copy, { force: true })
  }
}

suite('oxlint-vue-rs engine', () => {
  const folder = () => vscode.workspace.workspaceFolders![0].uri.fsPath
  let doc: vscode.TextDocument
  let original: string
  let api: Api

  suiteSetup(async () => {
    assert.ok(fs.existsSync(BIN), `build the binary first (cargo build): ${BIN}`)
    api = await activate()
    await setting('vueRs.path', BIN) // user setting, so tests can swap the binary
    doc = await vscode.workspace.openTextDocument(vscode.Uri.file(path.join(folder(), 'App.vue')))
    original = doc.getText()
  })

  suiteTeardown(() => setting('vueRs.path', undefined))

  /** The report of the oxlintVueRs.showStatus command; its quick pick is closed. */
  async function statusReport(): Promise<string> {
    const report = await vscode.commands.executeCommand<string>('oxlintVueRs.showStatus')
    await vscode.commands.executeCommand('workbench.action.closeQuickOpen')
    return report
  }

  test('status: running, with the server version', async () => {
    await vscode.window.showTextDocument(doc)
    await waitVr(doc.uri, (d) => d.length > 0)
    assert.match(await statusReport(), /^vue-rs: running — \S*oxlint-vue-rs \(oxlint-vue-rs \d+\.\d+\.\d+\)$/m)
    assert.strictEqual(api.status.item.text, '$(check) Oxlint Vue')
    assert.ok(api.status.visible, 'no status item for a .vue file')
  })

  test('diagnostics match the CLI ranges (multibyte, CRLF)', async () => {
    const want = cli(doc.uri.fsPath, doc.getText())
    assert.deepStrictEqual(want, [
      'vue-rs/html-self-closing@3:10-3:19',
      'vue-rs/html-self-closing@4:22-4:30',
      'vue-rs/no-child-content@2:20-2:27',
    ])
    const ds = await waitVr(doc.uri, (d) => d.length > 0)
    assert.deepStrictEqual(shown(ds), want)
    const d = ds.find((x) => (x.code as { value: string }).value === 'vue-rs/no-child-content')!
    assert.strictEqual(d.severity, vscode.DiagnosticSeverity.Error)
    assert.strictEqual((d.code as { target: vscode.Uri }).target.toString(), 'https://eslint.vuejs.org/rules/no-child-content.html')
    assert.strictEqual(doc.getText(d.range), '😀 дети')
  })

  async function actionsAt(range: vscode.Range): Promise<vscode.CodeAction[]> {
    return (await vscode.commands.executeCommand<vscode.CodeAction[]>('vscode.executeCodeActionProvider', doc.uri, range)) ?? []
  }

  async function applyAndRevert(title: string, want: string) {
    const ds = await waitVr(doc.uri, (d) => d.length === 3)
    const all = (await Promise.all(ds.map((d) => actionsAt(d.range)))).flat()
    const a = all.find((x) => x.title === title)
    assert.ok(a?.edit, `action not found among: ${all.map((x) => x.title).join(' | ')}`)
    assert.ok(await vscode.workspace.applyEdit(a.edit))
    assert.strictEqual(doc.getText(), want)
    const back = relinted(doc)
    await revert(doc)
    assert.strictEqual(doc.getText(), original)
    await back
  }

  test('quick fix applies exactly', async () => {
    await applyAndRevert('Fix: Require self-closing on Vue.js custom components (<MyComp>).', original.replace('<MyComp></MyComp>', '<MyComp />'))
  })

  test('suggestion applies exactly', async () => {
    await applyAndRevert('Remove child content.', original.replace('😀 дети', ''))
  })

  test('edits: the diagnostics follow the final text', async () => {
    const seen: string[][] = []
    const rec = vscode.languages.onDidChangeDiagnostics(() => seen.push(shown(ours(vscode.languages.getDiagnostics(doc.uri)))))
    try {
      const done = waitVr(doc.uri, (d) => d.length === 11, true)
      for (let i = 0; i < 8; i++) {
        await applyAll(doc, [vscode.TextEdit.insert(doc.positionAt(doc.getText().indexOf('</template>')), `  <C${i}></C${i}>\r\n`)])
      }
      const final = await done
      assert.deepStrictEqual(shown(final), cli(doc.uri.fsPath, doc.getText()))
      assert.deepStrictEqual(seen.at(-1), shown(final))
    } finally {
      rec.dispose()
    }
    const back = relinted(doc)
    await revert(doc)
    await back
  })

  test('fix all on save (editor.codeActionsOnSave) equals oxlint-vue-rs --fix (23 passes here)', async () => {
    const order = path.join(folder(), 'passes', 'Order.vue')
    const text = fs.readFileSync(order, 'utf8')
    const want = cliFix(text, order)
    assert.notStrictEqual(want, text)
    const copy = path.join(folder(), 'passes', 'save-copy.vue')
    fs.writeFileSync(copy, '')
    await vscode.workspace.getConfiguration('editor').update('codeActionsOnSave', { 'source.fixAll.oxlint-vue-rs': 'explicit' }, vscode.ConfigurationTarget.Global)
    try {
      const d = (await vscode.window.showTextDocument(vscode.Uri.file(copy))).document
      const linted = relinted(d)
      await applyAll(d, [vscode.TextEdit.insert(d.positionAt(0), text)]) // dirty, as typed
      await linted // the diagnostics of this text are in, as when a user saves after typing
      assert.ok(await d.save(), 'not saved')
      assert.strictEqual(d.getText(), want)
      assert.strictEqual(fs.readFileSync(copy, 'utf8'), want)
    } finally {
      await vscode.workspace.getConfiguration('editor').update('codeActionsOnSave', undefined, vscode.ConfigurationTarget.Global)
      await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor') // no unsaved copy left behind on a failure
      fs.rmSync(copy, { force: true })
    }
  })

  test('turning the engine off clears its diagnostics, on brings them back', async () => {
    await waitVr(doc.uri, (d) => d.length === 3)
    let back: Promise<unknown> | undefined
    try {
      await setting('vueRs.enable', 'off')
      await waitVr(doc.uri, (d) => d.length === 0)
      assert.deepStrictEqual(api.commands('vueRs'), [])
      back = relinted(doc)
    } finally {
      await setting('vueRs.enable', undefined) // settings outlive the test
    }
    await back
  })

  suite('config files', () => {
    const dir = () => path.join(folder(), 'nested')
    const file = () => path.join(dir(), '.oxlintrc.json')
    const config = (rules: string) => fs.writeFileSync(file(), rules)
    // The fixture's content, restored before and after: a run that died mid-suite leaves an edited one.
    const CONFIG = '{\n  "rules": {\n    "vue-rs/html-self-closing": "warn",\n    "vue-rs/no-child-content": "error"\n  }\n}\n'
    let copy: vscode.TextDocument

    suiteSetup(async () => {
      config(CONFIG)
      copy = await vscode.workspace.openTextDocument(path.join(dir(), 'App.vue'))
      await waitVr(copy.uri, (d) => d.length === 3)
      // The server's config watchers come with each (re)start, and on Linux VS Code delivers a new watcher's
      // events only seconds after it is made. Wait until it does: the same config written again until the
      // server re-reads it (it republishes on every config change).
      const live = waitVr(copy.uri, () => true, true)
      const again = setInterval(() => config(CONFIG), 250)
      await live.finally(() => clearInterval(again))
    })

    suiteTeardown(async () => {
      const back = waitVr(copy.uri, (d) => d.length === 3, true)
      config(CONFIG)
      await back
    })

    test('editing .oxlintrc.json re-lints open .vue files, no restart', async () => {
      await waitVr(copy.uri, (d) => d.length === 3)
      const restarts = api.restarts.vueRs
      const changed = waitVr(copy.uri, (d) => d.length === 2, true)
      config('{ "rules": { "vue-rs/html-self-closing": "warn" } }')
      await changed
      assert.strictEqual(api.restarts.vueRs, restarts)
    })

    test('a broken config clears the diagnostics', async () => {
      await waitVr(copy.uri, (d) => d.length > 0)
      const cleared = waitVr(copy.uri, (d) => d.length === 0, true)
      config('{ bad')
      await cleared
    })
  })

  suite('server lifecycle (a fake server)', () => {
    // A minimal language server run by VS Code's Node. Each run appends its pid to `pids` and behaves as the
    // next word of `plan`: ok (answers), crash-on-open (answers, exits on didOpen), exit-on-change (answers, exits on
    // didChange), silent (never answers).
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'vue-rs fake '))
    const fake = path.join(dir, 'server.js')
    fs.writeFileSync(fake, `
const fs = require('fs'), path = require('path')
const dir = path.dirname(process.argv[1])
fs.appendFileSync(path.join(dir, 'pids'), process.pid + '\\n')
const run = fs.readFileSync(path.join(dir, 'pids'), 'utf8').trim().split('\\n').length
const plan = fs.readFileSync(path.join(dir, 'plan'), 'utf8').trim().split(',')
const mode = plan[Math.min(run, plan.length) - 1]
const send = (m) => { const b = JSON.stringify({ jsonrpc: '2.0', ...m }); process.stdout.write('Content-Length: ' + Buffer.byteLength(b) + '\\r\\n\\r\\n' + b) }
let buf = Buffer.alloc(0)
process.stdin.on('data', (d) => {
  buf = Buffer.concat([buf, d])
  for (;;) {
    const h = buf.indexOf('\\r\\n\\r\\n'); if (h < 0) return
    const n = +/Content-Length: *(\\d+)/i.exec(buf.subarray(0, h).toString())[1]
    if (buf.length < h + 4 + n) return
    const m = JSON.parse(buf.subarray(h + 4, h + 4 + n).toString()); buf = buf.subarray(h + 4 + n)
    if (mode === 'silent') continue
    if (m.method === 'exit') process.exit(0)
    if (m.method === 'textDocument/didOpen' && mode === 'crash-on-open') process.exit(1)
    if (m.method === 'textDocument/didChange' && mode === 'exit-on-change') process.exit(1)
    if (m.id !== undefined && m.method) send({ id: m.id, result: m.method === 'initialize' ? { capabilities: { textDocumentSync: 1 } } : null })
  }
})
`)
    const pids = () => (fs.existsSync(path.join(dir, 'pids')) ? fs.readFileSync(path.join(dir, 'pids'), 'utf8').trim().split('\n').map(Number) : [])
    const alive = (pid: number) => {
      try {
        process.kill(pid, 0)
        return true
      } catch {
        return false
      }
    }
    /** Resolves once `ok()` holds, checked on each change in `dir`. */
    const until = (ok: () => boolean, what: string) =>
      new Promise<void>((resolve, reject) => {
        const w = fs.watch(dir, () => ok() && done())
        const timer = setTimeout(() => (w.close(), reject(new Error(`never happened: ${what}`))), 30000)
        const done = () => (w.close(), clearTimeout(timer), resolve())
        if (ok()) done()
      })

    setup(() => fs.rmSync(path.join(dir, 'pids'), { force: true }))

    suiteTeardown(async () => {
      await setting('vueRs.path', BIN)
      await setting('vueRs.enable', undefined)
      fs.rmSync(dir, { recursive: true, force: true })
    })

    test('a restart while the client restarts a crashed server, then off: no server left', async () => {
      fs.writeFileSync(path.join(dir, 'plan'), 'crash-on-open,silent,ok')
      await setting('vueRs.enable', undefined)
      await setting('vueRs.path', fake) // run 1 answers, then exits on the open App.vue; the client restarts it
      await until(() => pids().length >= 2, 'the client restarting the crashed server (run 2)')
      await setting('vueRs.enable', 'on') // a restart of ours while run 2 is still starting
      await setting('vueRs.enable', 'off')
      assert.deepStrictEqual(pids().filter(alive), [], `alive of ${pids().join(', ')}`)
      assert.strictEqual(pids().length, 3, 'a server started after the restart')
    })

    test('a server that stops mid-session turns the status item to a warning, without a restart or an editor switch', async () => {
      fs.writeFileSync(path.join(dir, 'plan'), 'exit-on-change,ok') // run 2 (the client's own restart) stays up
      await vscode.window.showTextDocument(doc)
      await setting('vueRs.enable', undefined)
      await setting('vueRs.path', fake)
      assert.strictEqual(api.status.item.text, '$(check) Oxlint Vue')
      const restarts = api.restarts.vueRs
      const warned = new Promise<void>((resolve, reject) => {
        const sub = api.status.onDidUpdate(() => {
          if (api.status.item.text !== '$(warning) Oxlint Vue') return
          sub.dispose()
          clearTimeout(timer)
          resolve()
        })
        const timer = setTimeout(() => (sub.dispose(), reject(new Error('the status item never turned to a warning'))), 30000)
      })
      try {
        await applyAll(doc, [vscode.TextEdit.insert(new vscode.Position(0, 0), ' ')]) // run 1 exits
        await warned
        assert.match(api.status.report(), /^vue-rs: failed — the server stopped/m)
        assert.strictEqual(api.restarts.vueRs, restarts, 'restarted by us')
      } finally {
        await revert(doc)
      }
    })

    test('a server that never answers initialize: one failure, it is ended, and later restarts still work', async () => {
      fs.writeFileSync(path.join(dir, 'plan'), 'silent')
      await setting('vueRs.path', BIN) // the real server, before the engine may be turned on
      await setting('vueRs.enable', undefined)
      const fails: Failure[] = []
      const sub = api.onDidFail((f) => fails.push(f))
      api.timing.startMs = 300
      try {
        await setting('vueRs.path', fake) // settles only because the start gives up
      } finally {
        api.timing.startMs = 30000
        sub.dispose()
      }
      assert.deepStrictEqual(fails.map((f) => f.engine), ['vueRs'])
      assert.match(fails[0].why, /no answer to initialize/)
      assert.deepStrictEqual(pids().filter(alive), [], 'the silent server is left running')
      const back = waitVr(doc.uri, (d) => d.length === 3, true)
      await setting('vueRs.path', BIN)
      await back
    })
  })

  suite('installed into node_modules', () => {
    // As `npm install oxlint-vue-rs` lays it out: the package with its JS launcher, the platform package
    // with the binary, the .bin link to the launcher.
    const nm = () => path.join(folder(), 'node_modules')
    const lock = () => path.join(folder(), 'package-lock.json')
    const libc = process.platform === 'linux'
      ? ((process.report?.getReport() as { header?: { glibcVersionRuntime?: string } }).header?.glibcVersionRuntime ? '-gnu' : '-musl')
      : ''
    const exe = process.platform === 'win32' ? 'oxlint-vue-rs.exe' : 'oxlint-vue-rs'

    function install(): void {
      const pkg = path.join(nm(), 'oxlint-vue-rs')
      fs.mkdirSync(path.join(pkg, 'bin'), { recursive: true })
      fs.writeFileSync(path.join(pkg, 'package.json'), JSON.stringify({ name: 'oxlint-vue-rs', type: 'module', bin: { 'oxlint-vue-rs': 'bin/oxlint-vue-rs.js' } }))
      fs.copyFileSync(path.resolve(__dirname, '../../../../npm/bin/oxlint-vue-rs.js'), path.join(pkg, 'bin', 'oxlint-vue-rs.js'))
      const plat = path.join(nm(), '@oxlint-vue-rs', `${process.platform}-${process.arch}${libc}`)
      fs.mkdirSync(plat, { recursive: true })
      fs.symlinkSync(BIN, path.join(plat, exe))
      fs.mkdirSync(path.join(nm(), '.bin'), { recursive: true })
      fs.symlinkSync('../oxlint-vue-rs/bin/oxlint-vue-rs.js', path.join(nm(), '.bin', 'oxlint-vue-rs'))
      fs.writeFileSync(lock(), '{}') // what the package manager's change looks like to the watcher
    }

    suiteSetup(async () => {
      // Leftovers of an aborted run would be found before the install.
      for (const p of [nm(), lock()]) fs.rmSync(p, { recursive: true, force: true })
      await setting('vueRs.path', undefined) // auto: nothing in node_modules, nothing on PATH
      await waitVr(doc.uri, (d) => d.length === 0)
      assert.deepStrictEqual(api.commands('vueRs'), [], 'a binary found before the install')
    })

    suiteTeardown(async () => {
      await setting('vueRs.path', BIN)
      fs.rmSync(nm(), { recursive: true, force: true })
      fs.rmSync(lock(), { force: true })
    })

    const restartAll = () => restarted('vueRs', () => vscode.commands.executeCommand('oxlintVueRs.restart'))

    /** Runs `body` with the notification answered by `answer`; returns the messages shown. */
    async function notices(answer: string | undefined, body: () => Promise<void>): Promise<string[]> {
      const shown: string[] = []
      const warn = api.notice.warn
      api.notice.warn = async (m) => (shown.push(m), answer)
      api.notice.asked = false // a new session
      try {
        await body()
      } finally {
        api.notice.warn = warn
      }
      return shown
    }

    test('not found: a warning in the status with the fix, one notification per session', async () => {
      await vscode.window.showTextDocument(doc)
      const shown = await notices(undefined, async () => {
        await restartAll()
        await restartAll()
      })
      assert.deepStrictEqual(shown, [
        'Oxlint Vue: oxlint-vue-rs not found — run `npm i -D oxlint-vue-rs` in the project or `cargo install oxlint-vue-rs`, or set oxlintVueRs.vueRs.path.',
      ])
      assert.strictEqual(api.status.item.text, '$(warning) Oxlint Vue')
      assert.ok(api.status.visible)
      const report = await statusReport()
      assert.match(report, /^vue-rs: not found\n  Fix: run `npm i -D oxlint-vue-rs` in the project or `cargo install oxlint-vue-rs`, or set oxlintVueRs\.vueRs\.path$/m)
      assert.match(report, /^oxlint: not found\n  Fix: run `npm i -D oxlint` in the project, or set oxlintVueRs\.oxlint\.path \(optional: only to use it\)$/m)
    })

    test("\"Don't show again\" holds in later sessions", async () => {
      const shown = await notices("Don't show again", async () => {
        await restartAll() // shown and answered
        api.notice.asked = false // a later session
        await restartAll()
      })
      assert.strictEqual(shown.length, 1)
    })

    test('found after an install, without a restart by hand', async () => {
      const linted = waitVr(doc.uri, (d) => d.length === 3, true)
      await restarted('vueRs', install)
      await linted
      assert.deepStrictEqual(api.commands('vueRs'), [{ command: fs.realpathSync(BIN), args: [] }])
    })

    test('a node_modules/.bin path runs the native binary, not the JS launcher', async () => {
      const back = waitVr(doc.uri, (d) => d.length === 3, true)
      await setting('vueRs.path', 'node_modules/.bin/oxlint-vue-rs')
      await back
      assert.deepStrictEqual(api.commands('vueRs'), [{ command: fs.realpathSync(BIN), args: [] }])
    })
  })
})
