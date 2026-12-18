// The status bar item, the status report (command oxlintVueRs.showStatus) with what to do for each problem,
// and the one "oxlint-vue-rs not found" notification per session.
import * as vscode from 'vscode'
import type { Engine } from './locate'
import { type EngineStatus, EXTENSIONS, type Lsp } from './lsp'

const NAME: Record<Engine, string> = { vueRs: 'vue-rs', oxlint: 'oxlint', oxfmt: 'oxfmt' }
const INSTALL: Record<Engine, string> = { vueRs: 'npm i -D oxlint-vue-rs', oxlint: 'npm i -D oxlint', oxfmt: 'npm i -D oxfmt' }
const ICON: Record<EngineStatus['state'], string> = { running: '$(check)', off: '$(circle-slash)', missing: '$(question)', failed: '$(error)' }
const LABEL: Record<EngineStatus['state'], string> = { running: 'running', off: 'off', missing: 'not found', failed: 'failed' }
const HOW = 'How to install'
const DONT = "Don't show again"
const SILENCED = 'oxlintVueRs.missingNotice.off' // workspaceState: "Don't show again" was picked

/** The notification's UI (the tests replace `warn`); `asked`: it was shown in this session. */
export const notice = {
  warn: (message: string, ...items: string[]): Thenable<string | undefined> => vscode.window.showWarningMessage(message, ...items),
  asked: false,
}

/** What to do about `s`, or undefined when nothing is wrong. */
function fix(s: EngineStatus): string | undefined {
  const e = s.engine
  const install = e === 'vueRs' ? `run \`${INSTALL.vueRs}\` in the project or \`cargo install oxlint-vue-rs\`` : `run \`${INSTALL[e]}\` in the project`
  if (s.state === 'missing') return `${install}, or set oxlintVueRs.${e}.path${e === 'vueRs' ? '' : ' (optional: only to use it)'}`
  if (s.state !== 'failed') return undefined
  const node = e === 'vueRs' ? '' : '; it runs with Node ^20.19 or >=22.12: set oxlintVueRs.nodePath to such a node'
  return `check oxlintVueRs.${e}.path, or ${install} (a version with --lsp)${node}; then Oxlint Vue: Restart`
}

/** Worth a warning: vue-rs not running (unless off), or any engine failed. oxlint/oxfmt are optional. */
const bad = (s: EngineStatus) => s.state === 'failed' || (s.engine === 'vueRs' && s.state === 'missing')

export class Status implements vscode.Disposable {
  readonly item = vscode.window.createStatusBarItem('oxlintVueRs.status', vscode.StatusBarAlignment.Right, 100)
  visible = false
  private readonly updated = new vscode.EventEmitter<void>()
  /** Fires after each refresh of the item. */
  readonly onDidUpdate = this.updated.event

  constructor(
    private readonly lsps: Lsp[],
    private readonly state: vscode.Memento,
  ) {
    this.item.name = 'Oxlint Vue'
    this.item.command = 'oxlintVueRs.showStatus'
  }

  /** One line per engine, plus a "Fix:" line under each problem. */
  report(): string {
    return this.lsps
      .map((l) => l.status())
      .map((s) => {
        const f = fix(s)
        return `${NAME[s.engine]}: ${LABEL[s.state]}${s.state === 'running' || s.state === 'failed' ? ` — ${s.detail}` : ''}${f ? `\n  Fix: ${f}` : ''}`
      })
      .join('\n')
  }

  /** Refreshes the item; shown only for a .vue file or a file a running engine serves. */
  update(): void {
    const all = this.lsps.map((l) => l.status())
    this.item.text = `${all.some(bad) ? '$(warning)' : '$(check)'} Oxlint Vue`
    this.item.tooltip = this.report()
    const doc = vscode.window.activeTextEditor?.document
    const ext = doc?.uri.scheme === 'file' ? /\.([^./\\]+)$/.exec(doc.fileName)?.[1]?.toLowerCase() : undefined
    this.visible = !!ext && (ext === 'vue' || all.some((s) => s.state === 'running' && EXTENSIONS[s.engine].split(',').includes(ext)))
    if (this.visible) this.item.show()
    else this.item.hide()
    this.updated.fire()
  }

  /** Once per session, while a .vue file is open and vue-rs (auto) is not found; never after "Don't show again". */
  notify(): void {
    const vueRs = this.lsps.find((l) => l.engine === 'vueRs')!.status()
    if (notice.asked || vueRs.state !== 'missing' || this.state.get(SILENCED)) return
    if (!vscode.workspace.textDocuments.some((d) => d.uri.scheme === 'file' && d.fileName.toLowerCase().endsWith('.vue'))) return
    notice.asked = true
    void Promise.resolve(notice.warn(`Oxlint Vue: oxlint-vue-rs not found — ${fix(vueRs)}.`, HOW, DONT)).then((a) => {
      if (a === HOW) this.show()
      else if (a === DONT) return this.state.update(SILENCED, true)
    })
  }

  /** Shows the report with actions in a quick pick (not awaited); returns the report. */
  show(): string {
    const all = this.lsps.map((l) => l.status())
    type Item = vscode.QuickPickItem & { run?: () => unknown }
    const items: Item[] = all.map((s) => ({ label: `${ICON[s.state]} ${NAME[s.engine]}`, description: LABEL[s.state], detail: [s.detail, fix(s)].filter(Boolean).join(' — ') }))
    items.push({ label: '', kind: vscode.QuickPickItemKind.Separator })
    for (const s of all.filter((x) => x.state === 'missing' || x.state === 'failed')) {
      items.push({ label: `$(copy) Copy: ${INSTALL[s.engine]}`, run: () => vscode.env.clipboard.writeText(INSTALL[s.engine]) })
    }
    items.push(
      { label: '$(gear) Open settings', run: () => vscode.commands.executeCommand('workbench.action.openSettings', 'oxlintVueRs') },
      { label: '$(refresh) Restart', run: () => vscode.commands.executeCommand('oxlintVueRs.restart') },
      { label: '$(output) Show output', run: () => vscode.commands.executeCommand('oxlintVueRs.showOutput') },
    )
    const qp = vscode.window.createQuickPick<Item>()
    qp.title = 'Oxlint Vue: Status'
    qp.items = items
    qp.onDidAccept(() => {
      const run = qp.selectedItems[0]?.run
      qp.hide()
      void run?.()
    })
    qp.onDidHide(() => qp.dispose())
    qp.show()
    return this.report()
  }

  dispose(): void {
    this.item.dispose()
    this.updated.dispose()
  }
}
