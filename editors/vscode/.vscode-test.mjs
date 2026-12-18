import { rmSync } from 'node:fs'
import { defineConfig } from '@vscode/test-cli'

// A fresh profile each run: settings and unsaved editors (hot exit backups) of a failed run must not leak into the next.
rmSync('.vscode-test/user-data', { recursive: true, force: true })

// Linux containers run as root, where Electron needs --no-sandbox.
const launchArgs = process.platform === 'linux' ? ['--no-sandbox', '--disable-gpu'] : []

export default defineConfig([
  { label: 'vue-rs', files: 'out/test/vueRs.test.js', workspaceFolder: 'test/fixture', launchArgs, mocha: { timeout: 60000 } },
  { label: 'oxc', files: 'out/test/oxc.test.js', workspaceFolder: 'test/fixture-ox', launchArgs, mocha: { timeout: 60000 } },
])
