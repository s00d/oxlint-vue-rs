package oxlintvue

import com.intellij.execution.ExecutionException
import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.openapi.project.Project
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.openapi.actionSystem.AnActionEvent
import com.intellij.openapi.project.DumbAwareAction
import com.intellij.platform.lsp.api.LspClientManager
import com.intellij.platform.lsp.api.LspIntegrationProvider
import com.intellij.platform.lsp.api.LspServerListener
import com.intellij.platform.lsp.api.LspServerState
import com.intellij.execution.process.BaseProcessHandler
import com.intellij.execution.process.ProcessEvent
import com.intellij.execution.process.ProcessListener
import org.eclipse.lsp4j.InitializeResult
import com.intellij.platform.lsp.api.ProjectWideLspClientDescriptor
import com.intellij.platform.lsp.api.customization.*
import java.io.IOException
import java.util.concurrent.CompletableFuture
import java.nio.file.Path

private val VUE_EXT = setOf("vue")
private val LINT_EXT = setOf("js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte", "astro")
private val FORMAT_EXT = setOf(
    "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "json", "jsonc", "json5", "css", "scss", "less",
    "md", "markdown", "yaml", "yml", "toml", "html", "vue", "graphql", "gql",
)

/** oxlint-vue-rs's server (`oxlint-vue-rs --lsp`): Vue template rules in `.vue` files, diagnostics and code actions. */
class VueRsProvider : LspIntegrationProvider {
    override fun fileOpened(project: Project, file: VirtualFile, clientStarter: LspIntegrationProvider.LspClientStarter) {
        if (!OxSettings.of(project).vueRs || file.extension !in VUE_EXT || !project.trusted()) return
        val path = OxPaths.of(project).vueRsPath
        val bin = Binaries.vueRs(project, path) ?: return if (path.isNullOrBlank()) vueRsNotFound(project) else missing(project, path)
        clientStarter.ensureClientStarted(OxcClient(project, "oxlint-vue-rs", Path.of(bin), VUE_EXT, lint = true))
    }
}

/** oxlint's own server (`oxlint --lsp`): diagnostics and code actions only. */
class OxlintProvider : LspIntegrationProvider {
    override fun fileOpened(project: Project, file: VirtualFile, clientStarter: LspIntegrationProvider.LspClientStarter) {
        if (!OxSettings.of(project).oxlint || file.extension !in LINT_EXT || !project.trusted()) return
        val path = OxPaths.of(project).oxlintPath
        val tool = Binaries.nodeTool(project, "oxlint", path) ?: return missing(project, path)
        clientStarter.ensureClientStarted(OxcClient(project, "oxlint", tool, LINT_EXT, lint = true))
    }
}

/** oxfmt's server (`oxfmt --lsp`): formatting only. */
class OxfmtProvider : LspIntegrationProvider {
    override fun fileOpened(project: Project, file: VirtualFile, clientStarter: LspIntegrationProvider.LspClientStarter) {
        if (!OxSettings.of(project).oxfmt || file.extension !in FORMAT_EXT || !project.trusted()) return
        val path = OxPaths.of(project).oxfmtPath
        val tool = Binaries.nodeTool(project, "oxfmt", path) ?: return missing(project, path)
        clientStarter.ensureClientStarted(OxcClient(project, "oxfmt", tool, FORMAT_EXT, lint = false))
    }
}

/** Not installed is normal (the engine just stays off); a set path that is wrong is reported. */
private fun missing(project: Project, path: String?) {
    if (!path.isNullOrBlank()) notifyOnce(project, "Oxlint Vue: not a usable file: $path")
}

internal class OxcClient(
    project: Project,
    name: String,
    private val tool: Path,
    private val exts: Set<String>,
    lint: Boolean,
) : ProjectWideLspClientDescriptor(project, name) {
    override fun isSupportedFile(file: VirtualFile) = file.extension in exts

    // Runs on a pooled thread when the server starts; a too-old / missing Node is reported once and fails the start.
    // A native binary (oxlint-vue-rs) runs directly, a Node script with Node.
    override fun createCommandLine(): GeneralCommandLine = try {
        Binaries.nodeToolCommand(project, tool, OxPaths.of(project).nodePath)
            .withParameters("--lsp")
            .withWorkingDirectory(projectDir(project))
    } catch (e: ExecutionException) {
        notifyOnce(project, e.message ?: "cannot start $presentableName")
        throw e
    } catch (e: IOException) {
        notifyOnce(project, "Oxlint Vue: cannot start $presentableName: ${e.message}")
        throw ExecutionException(e)
    }

    // A server that dies is not restarted by the platform: say so, once until a restart. A death before `initialize`
    // has answered is its non-zero exit code; the platform reports that one again much later (`serverStopped(false)`,
    // after its connect timeout), which must not show a second balloon, so `serverStopped` counts only after
    // initialization. A stop the platform asks for never counts (its exit is after initialization, normally).
    @Volatile private var initialized = false

    /** Completes when the platform reports the server stopped (for tests: an event to wait on). */
    internal val stopped = CompletableFuture<Boolean>()

    private fun died(how: String) = notifyOnce(project, "Oxlint Vue: $presentableName stopped unexpectedly ($how; details: " +
        "Help | Show Log). Apply the settings or run Restart Oxlint Vue Servers to start it again.")

    override fun startServerProcess(): BaseProcessHandler<*> = super.startServerProcess().also {
        it.addProcessListener(object : ProcessListener {
            override fun processTerminated(event: ProcessEvent) {
                if (!initialized && event.exitCode != 0) died("exit code ${event.exitCode}")
            }
        })
    }

    override val lspServerListener = object : LspServerListener {
        override fun serverInitialized(params: InitializeResult) { initialized = true }
        override fun serverStopped(shutdownNormally: Boolean) {
            if (!shutdownNormally && initialized) died("after start")
            stopped.complete(shutdownNormally)
        }
    }

    override val lspCustomization: LspCustomization = OnlyCustomization(lint)
}

/** The engines, in the settings page's order. */
internal val ENGINES = listOf(VueRsProvider::class.java, OxlintProvider::class.java, OxfmtProvider::class.java)

/** [provider]'s servers stopped and started again for the open files (with the current settings). */
internal fun restart(project: Project, provider: Class<out LspIntegrationProvider>) =
    LspClientManager.getInstance(project).stopAndRestartClientsIfNeeded(provider)

/** A server of [provider] died. */
internal fun dead(project: Project, provider: Class<out LspIntegrationProvider>) =
    LspClientManager.getInstance(project).getClients(provider).any { it.state == LspServerState.ShutdownUnexpectedly }

/** Find Action "Restart Oxlint Vue Servers": every engine, errors shown again. */
class OxRestartAction : DumbAwareAction() {
    override fun actionPerformed(e: AnActionEvent) {
        val project = e.project ?: return
        project.putUserData(SHOWN_ERRORS, null)
        for (p in ENGINES) restart(project, p)
    }
}

/** Everything off except diagnostics + code actions (lint) or formatting (format). */
private class OnlyCustomization(lint: Boolean) : LspCustomization() {
    override val diagnosticsCustomizer = if (lint) LspDiagnosticsSupport() else LspDiagnosticsDisabled
    override val codeActionsCustomizer = if (lint) LspCodeActionsSupport() else LspCodeActionsDisabled
    override val commandsCustomizer = if (lint) LspCommandsSupport() else LspCommandsDisabled
    override val formattingCustomizer = if (lint) LspFormattingDisabled else object : LspFormattingSupport() {
        // oxfmt is what the user turned on for these files: it formats them, not the IDE's formatter.
        override fun shouldFormatThisFileExclusivelyByServer(
            file: VirtualFile, ideCanFormatThisFileItself: Boolean, serverExplicitlyWantsToFormatThisFile: Boolean,
        ) = true
    }
    override val onTypeFormattingCustomizer = LspOnTypeFormattingDisabled
    override val goToDefinitionCustomizer = LspGoToDefinitionDisabled
    override val goToTypeDefinitionCustomizer = LspGoToTypeDefinitionDisabled
    override val hoverCustomizer = LspHoverDisabled
    override val completionCustomizer = LspCompletionDisabled
    override val semanticTokensCustomizer = LspSemanticTokensDisabled
    override val findReferencesCustomizer = LspFindReferencesDisabled
    override val optimizeImportsCustomizer = LspOptimizeImportsDisabled
    override val documentColorCustomizer = LspDocumentColorDisabled
    override val documentLinkCustomizer = LspDocumentLinkDisabled
    override val foldingRangeCustomizer = LspFoldingRangeDisabled
    override val inlayHintCustomizer = LspInlayHintDisabled
    override val documentHighlightsCustomizer = LspDocumentHighlightsDisabled
    override val signatureHelpCustomizer = LspSignatureHelpDisabled
    override val documentSymbolCustomizer = LspDocumentSymbolDisabled
    override val workspaceSymbolCustomizer = LspWorkspaceSymbolDisabled
    override val callHierarchyCustomizer = LspCallHierarchyDisabled
    override val typeHierarchyCustomizer = LspTypeHierarchyDisabled
    override val selectionRangeCustomizer = LspSelectionRangeDisabled
    override val codeLensCustomizer = LspCodeLensDisabled
    override val renameCustomizer = LspRenameDisabled
}
