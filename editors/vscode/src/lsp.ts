// The engines: the project's own `oxlint-vue-rs --lsp` / `oxlint --lsp` / `oxfmt --lsp`, one client per
// outermost workspace folder that has one (a nested folder's files are already served by the folder that
// contains it).
import * as path from 'node:path'
import * as vscode from 'vscode'
import { CloseAction, ErrorAction, type ErrorHandler, LanguageClient, RevealOutputChannelOn } from 'vscode-languageclient/node'
import { type Cmd, type Engine, locate } from './locate'

export const EXTENSIONS: Record<Engine, string> = {
  vueRs: 'vue',
  oxlint: 'js,jsx,ts,tsx,mjs,cjs,mts,cts,vue,svelte,astro',
  oxfmt: 'js,jsx,ts,tsx,mjs,cjs,mts,cts,json,jsonc,json5,css,scss,less,md,markdown,yaml,yml,toml,html,vue,graphql,gql',
}

/** An engine that could not run: its binary is not found, or its server did not start. */
export interface Failure {
  engine: Engine
  why: string
}

/** An engine's state for the status item: running (`detail`: what runs, with the server's name and version),
 * off (in every folder), missing (auto, nothing found) or failed (`detail`: why). */
export interface EngineStatus {
  engine: Engine
  state: 'running' | 'off' | 'missing' | 'failed'
  detail: string
}

const warned = new Set<string>()

/** How long a server may take to answer `initialize` (the tests shorten it). */
export const timing = { startMs: 30000 }

export class Lsp {
  private clients: LanguageClient[] = []
  private started: [vscode.WorkspaceFolder, Cmd][] = [] // what the running clients were started with
  private queue: Promise<void> = Promise.resolve() // restarts/stops run one at a time
  private up: [LanguageClient, string][] = [] // clients that answered initialize, with what they run
  private problems: string[] = [] // failures of the last start
  private watches: vscode.Disposable[] = [] // the clients' state subscriptions

  constructor(
    readonly engine: Engine,
    private readonly out: vscode.LogOutputChannel,
    private readonly failures: vscode.EventEmitter<Failure>,
    private readonly states: vscode.EventEmitter<Engine>, // a client's state changed (e.g. its server stopped)
  ) {}

  restart(): Promise<void> {
    return (this.queue = this.queue.then(() => this.stopNow()).then(() => this.start()).catch((e) => this.failed('restart', e)))
  }

  /** Whether the binaries found now differ from the running ones (e.g. after `npm install`). */
  changed(): boolean {
    return key(this.commands(() => {})) !== key(this.started)
  }

  /** The commands the running clients were started with. */
  found(): Cmd[] {
    return this.started.map(([, c]) => c)
  }

  stop(): Promise<void> {
    return (this.queue = this.queue.then(() => this.stopNow()).catch((e) => this.failed('stop', e)))
  }

  status(): EngineStatus {
    const running = this.up
      .filter(([c]) => c.isRunning())
      .map(([c, shown]) => {
        const info = c.initializeResult?.serverInfo
        return info ? `${shown} (${[info.name, info.version].filter(Boolean).join(' ')})` : shown
      })
    const is = (state: EngineStatus['state'], detail: string): EngineStatus => ({ engine: this.engine, state, detail })
    if (this.problems.length) return is('failed', this.problems.join('; '))
    if (running.length) return is('running', running.join('; '))
    if (this.up.length) return is('failed', 'the server stopped (see Output)')
    const off = (vscode.workspace.workspaceFolders ?? []).every(
      (f) => vscode.workspace.getConfiguration('oxlintVueRs', f.uri).get<string>(`${this.engine}.enable`, 'auto') === 'off',
    )
    return off ? is('off', 'turned off') : is('missing', 'not found')
  }

  /** Logged, and the queue goes on: one throw must not stop every later restart. */
  private failed(what: string, e: unknown): void {
    this.out.appendLine(`${this.engine}: ${what} failed: ${(e as Error)?.message ?? e}`)
  }

  /** Logged, fired, and shown once per message when `show`. */
  private fail(why: string, show: boolean): void {
    const msg = `${this.engine}: ${why}`
    this.out.appendLine(msg)
    this.problems.push(why)
    if (show && !warned.has(msg)) {
      warned.add(msg)
      void vscode.window.showWarningMessage(`Oxlint Vue: ${msg}`)
    }
    this.failures.fire({ engine: this.engine, why })
  }

  private commands(fail = (why: string) => this.fail(why, true)): [vscode.WorkspaceFolder, Cmd][] {
    const folders = vscode.workspace.workspaceFolders ?? []
    const inside = (f: vscode.WorkspaceFolder, o: vscode.WorkspaceFolder) => {
      const r = path.relative(o.uri.fsPath, f.uri.fsPath)
      return r !== '' && !r.startsWith('..') && !path.isAbsolute(r)
    }
    const found = folders.flatMap((f): [vscode.WorkspaceFolder, Cmd][] => {
      const cmd = locate(this.engine, f, fail)
      return cmd ? [[f, cmd]] : []
    })
    return found.filter(([f]) => !found.some(([o]) => inside(f, o)))
  }

  private async start(): Promise<void> {
    this.problems = []
    const commands = (this.started = this.commands())
    for (const [folder, cmd] of commands) {
      const shown = [cmd.command, ...cmd.args].join(' ')
      // A server that dies or breaks its pipe before it is up (not a server, an old version without --lsp) is one failure,
      // shown once by the client ("couldn't create connection"): not restarted 4 times, each with its
      // own notifications. Once up, the client's default handling (restart after a crash) applies.
      let up = false
      const errorHandler: ErrorHandler = {
        error: (e, m, n) => (up ? defaults.error(e, m, n) : { action: ErrorAction.Shutdown, handled: true }),
        // A client we let go (stopped, or still starting when restarted) never starts a server again.
        closed: () => (up && this.clients.includes(client) ? defaults.closed() : { action: CloseAction.DoNotRestart, handled: true }),
      }
      const client = new LanguageClient(
        `oxlintVueRs.${this.engine}`,
        `${this.engine} (${folder.name})`,
        { command: cmd.command, args: [...cmd.args, '--lsp'], options: { cwd: folder.uri.fsPath, env: cmd.env && { ...process.env, ...cmd.env } } },
        {
          documentSelector: [{ scheme: 'file', pattern: { baseUri: folder.uri.toString(), pattern: `**/*.{${EXTENSIONS[this.engine]}}` } }],
          workspaceFolder: folder,
          outputChannel: this.out,
          revealOutputChannelOn: RevealOutputChannelOn.Never,
          errorHandler,
          initializationFailedHandler: () => false,
        },
      )
      const defaults = client.createDefaultErrorHandler()
      this.watches.push(client.onDidChangeState(() => this.states.fire(this.engine)))
      this.clients.push(client)
      // A server that never answers `initialize` must not hold up every later restart of the engine.
      let timer: NodeJS.Timeout | undefined
      const started = client.start()
      const late = new Promise<'late'>((resolve) => (timer = setTimeout(() => resolve('late'), timing.startMs)))
      try {
        if ((await Promise.race([started, late])) === 'late') {
          started.catch(() => {}) // fails once the server is gone; reported here instead
          this.clients = this.clients.filter((c) => c !== client)
          await release(client)
          this.fail(`no answer to initialize in ${timing.startMs / 1000} s from ${shown}`, false) // the client shows it failed
          continue
        }
        up = true
        this.up.push([client, shown])
        this.out.appendLine(`${this.engine}: started ${shown} for ${folder.uri.fsPath}`)
      } catch (e) {
        this.fail(`failed to start ${shown}: ${(e as Error).message}`, false) // the client has shown it
      } finally {
        clearTimeout(timer)
      }
    }
  }

  private async stopNow(): Promise<void> {
    const clients = this.clients
    this.clients = []
    this.up = []
    for (const w of this.watches.splice(0)) w.dispose()
    await Promise.all(clients.map(release))
  }
}

/** Disposes `client` (it can no longer start a server, not even one restart it has under way) and ends its
 * server: a running one is shut down, one still starting is killed. Resolves when that process is gone. */
async function release(client: LanguageClient): Promise<void> {
  const server = client.serverProcess
  await client.dispose().catch(() => {}) // throws for a client that is not running
  if (!server || server.exitCode !== null || server.signalCode !== null) return
  const gone = new Promise((resolve) => server.once('exit', resolve))
  server.kill('SIGKILL')
  await gone
}

const key = (commands: [vscode.WorkspaceFolder, Cmd][]) => JSON.stringify(commands.map(([f, c]) => [f.uri.toString(), c]))
