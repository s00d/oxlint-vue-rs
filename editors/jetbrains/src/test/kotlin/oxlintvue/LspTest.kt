package oxlintvue

import com.intellij.openapi.application.WriteAction
import com.intellij.openapi.command.WriteCommandAction
import com.intellij.openapi.fileTypes.FileTypeManager
import com.intellij.openapi.fileTypes.PlainTextFileType
import com.intellij.openapi.Disposable
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.Disposer
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.platform.lsp.api.LspClient
import com.intellij.platform.lsp.api.LspClientManager
import com.intellij.platform.lsp.api.LspClientManagerListener
import com.intellij.platform.lsp.api.LspIntegrationProvider
import com.intellij.platform.lsp.api.LspServerState
import com.intellij.psi.codeStyle.CodeStyleManager
import com.intellij.testFramework.PlatformTestUtil
import com.intellij.testFramework.PsiTestUtil
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import com.intellij.testFramework.fixtures.CodeInsightTestFixture
import com.intellij.testFramework.fixtures.impl.CodeInsightTestFixtureImpl
import com.intellij.codeInsight.daemon.impl.HighlightInfo
import com.intellij.codeInsight.intention.IntentionAction
import com.intellij.testFramework.fixtures.TempDirTestFixture
import com.intellij.testFramework.fixtures.impl.TempDirTestFixtureImpl
import com.intellij.util.ui.UIUtil
import java.io.File
import javax.swing.JTextField
import java.util.concurrent.CompletableFuture

/** Real `oxlint --lsp` / `oxfmt --lsp` from build/lsp-fixture (npm-installed by the `lspFixture` task). */
class LspTest : BasePlatformTestCase() {
    private val modules = File(System.getProperty("oxlintvue.lspFixture"), "node_modules")

    override fun createTempDirTestFixture(): TempDirTestFixture = TempDirTestFixtureImpl()

    override fun setUp() {
        super.setUp()
        // No JavaScript plugin in this sandbox: the files are plain text; the servers only need their text.
        WriteAction.runAndWait<Throwable> {
            for (e in listOf("js", "ts")) FileTypeManager.getInstance().associateExtension(PlainTextFileType.INSTANCE, e)
        }
        // LSP only serves files in the project content; the light project's root is in-memory.
        PsiTestUtil.addContentRoot(module, myFixture.tempDirFixture.getFile("")!!)
        OxPaths.of(project).apply {
            // The packages' JS entries, as the lookup finds them in a project's node_modules; Node from PATH.
            oxlintPath = File(modules, "oxlint/bin/oxlint").path
            oxfmtPath = File(modules, "oxfmt/bin/oxfmt").path
        }
    }

    override fun tearDown() {
        try {
            LspClientManager.getInstance(project).stopClients(OxlintProvider::class.java)
            LspClientManager.getInstance(project).stopClients(OxfmtProvider::class.java)
            WriteAction.runAndWait<Throwable> {
                for (e in listOf("js", "ts")) FileTypeManager.getInstance().removeAssociatedExtension(PlainTextFileType.INSTANCE, e)
            }
            OxPaths.of(project).apply { oxlintPath = null; oxfmtPath = null }
            PsiTestUtil.removeContentEntry(module, myFixture.tempDirFixture.getFile("")!!)
        } finally {
            super.tearDown()
        }
    }

    private fun <T> await(pick: (LspClient, VirtualFile?, String) -> T?, open: () -> Unit): T = awaitLsp(project, testRootDisposable, pick, open)

    fun testOxlintDiagnostics() {
        myFixture.tempDirFixture.createFile("a.js", "debugger;\n")
        await({ c, f, ev -> if (ev == "diagnostics" && c.providerClass == OxlintProvider::class.java && f?.name == "a.js") true else null }) {
            myFixture.configureFromTempProjectFile("a.js")
        }
        val infos = highlight(myFixture).filter { it.description?.contains("debugger", ignoreCase = true) == true }
        assertEquals(1, infos.size)
        assertEquals(0 to 9, infos[0].startOffset to infos[0].endOffset)
    }

    fun testOxlintQuickFixApplies() {
        myFixture.tempDirFixture.createFile("a.js", "debugger;\nlet x = 1;\n")
        await({ c, f, ev -> if (ev == "diagnostics" && c.providerClass == OxlintProvider::class.java && f?.name == "a.js") true else null }) {
            myFixture.configureFromTempProjectFile("a.js")
        }
        val actions = intentions(myFixture)
        val titles = actions.map { it.text }
        val fix = actions.firstOrNull { it.text.contains("debugger", ignoreCase = true) && !it.text.contains("disable", ignoreCase = true) }
            ?: error("no oxlint fix among $titles")
        myFixture.launchAction(fix)
        assertEquals("\nlet x = 1;\n", myFixture.editor.document.text)
    }

    fun testOxfmtFormats() {
        myFixture.tempDirFixture.createFile("a.ts", "const   x={a:1}\n")
        await({ c, _, ev -> if (ev == "state" && c.providerClass == OxfmtProvider::class.java && c.state == LspServerState.Running) true else null }) {
            myFixture.configureFromTempProjectFile("a.ts")
        }
        WriteCommandAction.runWriteCommandAction(project) { CodeStyleManager.getInstance(project).reformat(myFixture.file) }
        assertEquals("const x = { a: 1 };\n", myFixture.editor.document.text)
    }

    /** Changing oxfmt's path in the settings restarts oxfmt's server and leaves oxlint's running one alone. */
    fun testApplyRestartsOnlyTheChangedEngine() {
        val m = LspClientManager.getInstance(project)
        val running = { p: Class<out LspIntegrationProvider> -> m.getClients(p).any { it.state == LspServerState.Running } }
        myFixture.tempDirFixture.createFile("a.ts", "const x = 1;\n")
        await({ _, _, ev -> if (ev == "state" && running(OxlintProvider::class.java) && running(OxfmtProvider::class.java)) true else null }) {
            myFixture.configureFromTempProjectFile("a.ts")
        }
        val oxlint = m.getClients(OxlintProvider::class.java).toList()
        val oxfmt = m.getClients(OxfmtProvider::class.java).toList()
        val c = OxConfigurable(project)
        try {
            val field = UIUtil.findComponentsOfType(c.createComponent()!!, JTextField::class.java)
                .single { it.text == OxPaths.of(project).oxfmtPath }
            field.text = File(modules, "oxfmt/./bin/oxfmt").path // the same file, another setting
            await({ cl, _, ev ->
                if (ev == "state" && cl.providerClass == OxfmtProvider::class.java && cl !in oxfmt && cl.state == LspServerState.Running) true else null
            }) { c.apply() }
        } finally {
            c.disposeUIResources()
        }
        assertEquals(oxlint, m.getClients(OxlintProvider::class.java).toList())
        assertEquals(LspServerState.Running, oxlint.single().state)
    }
}

/** Completes on the first LSP event [pick] accepts (events, not sleeps; the timeout only bounds a hang). */
internal fun <T> awaitLsp(project: Project, disposable: Disposable, pick: (LspClient, VirtualFile?, String) -> T?, open: () -> Unit): T {
    val f = CompletableFuture<T>()
    val d = Disposer.newDisposable(disposable)
    LspClientManager.getInstance(project).addListener(object : LspClientManagerListener {
        override fun serverStateChanged(lspClient: LspClient) { pick(lspClient, null, "state")?.let(f::complete) }
        override fun diagnosticsReceived(lspClient: LspClient, file: VirtualFile) { pick(lspClient, file, "diagnostics")?.let(f::complete) }
    }, d, false)
    try {
        open()
        return PlatformTestUtil.waitForFuture(f, 60_000)
    } finally {
        Disposer.dispose(d)
    }
}

/**
 * The editor's highlighting. The platform restarts the daemon whenever an LSP server refreshes its features
 * (initialized, a capability registered), at a moment the test does not control: `canChangeDocument = true`
 * lets such a restart happen inside the run (it is redone) instead of failing it. Never `myFixture.doHighlighting()`
 * after an LSP event.
 */
internal fun highlight(f: CodeInsightTestFixture): List<HighlightInfo> =
    CodeInsightTestFixtureImpl.instantiateAndRun(f.file, f.editor, IntArray(0), true)

/** Alt+Enter's actions at the caret, after [highlight] (`myFixture.availableIntentions` highlights the racy way). */
internal fun intentions(f: CodeInsightTestFixture): List<IntentionAction> {
    highlight(f)
    return CodeInsightTestFixtureImpl.getAvailableIntentions(f.editor, f.file)
}
