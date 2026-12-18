// A JS plugin, loaded by .oxlintrc.json's jsPlugins: VS Code's own Node (Electron) cannot load it, so this
// rule's problem proves oxlint runs on a real node.
export default {
  meta: { name: 'probe' },
  rules: { mark: { create: (context) => ({ Program: (node) => context.report({ node, message: 'from a js plugin' }) }) } },
}
