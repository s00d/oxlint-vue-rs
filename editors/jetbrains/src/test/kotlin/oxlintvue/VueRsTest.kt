package oxlintvue

import com.google.gson.JsonObject
import com.google.gson.JsonParser
import com.intellij.codeInsight.intention.IntentionAction
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.notification.Notification
import com.intellij.notification.Notifications
import com.intellij.openapi.application.WriteAction
import com.intellij.openapi.components.State
import com.intellij.openapi.components.StoragePathMacros
import com.intellij.openapi.fileTypes.FileTypeManager
import com.intellij.openapi.fileTypes.PlainTextFileType
import com.intellij.openapi.vfs.VfsUtil
import com.intellij.openapi.util.registry.Registry
import com.intellij.platform.lsp.api.LspClientDescriptor
import com.intellij.platform.lsp.api.LspClientManager
import com.intellij.platform.lsp.api.LspIntegrationProvider
import com.intellij.testFramework.PsiTestUtil
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import com.intellij.testFramework.fixtures.TempDirTestFixture
import com.intellij.testFramework.fixtures.impl.TempDirTestFixtureImpl
import junit.framework.TestCase
import java.io.File
import java.nio.charset.StandardCharsets.UTF_8
import java.nio.file.Files
import java.nio.file.Path

class NodeVersionTest : TestCase() {
    fun testEngines() {
        for (ok in listOf("v20.19.0", "v20.30.1", "v22.12.0", "v22.23.4", "v24.1.0")) assertTrue(ok, Binaries.nodeSupported(ok))
        for (bad in listOf("v18.20.0", "v20.18.9", "v21.7.0", "v22.11.0", "", "garbage")) assertFalse(bad, Binaries.nodeSupported(bad))
    }
}

class LookupTest : TestCase() {
    private lateinit var tmp: Path

    override fun setUp() { tmp = Files.createTempDirectory("oxlintvue-lookup").toRealPath() }
    override fun tearDown() { tmp.toFile().deleteRecursively() }

    private fun mk(rel: String) = tmp.resolve(rel).also { Files.createDirectories(it) }

    fun testStopsAtTheRepoRoot() {
        mk("node_modules/oxfmt") // a stray one above the repo (~/node_modules)
        mk("repo/.git")
        val app = mk("repo/packages/app")
        assertNull(Binaries.inNodeModules(app, "oxfmt"))
        val inRepo = mk("repo/node_modules/oxfmt") // a monorepo's root install
        assertEquals(inRepo, Binaries.inNodeModules(app, "oxfmt"))
    }

    fun testSubmoduleWalksOnToTheSuperproject() {
        mk("repo/.git")
        val inRepo = mk("repo/node_modules/oxfmt")
        val sub = mk("repo/libs/sub")
        Files.writeString(sub.resolve(".git"), "gitdir: ../../.git/modules/sub\n") // a `.git` file
        assertEquals(inRepo, Binaries.inNodeModules(sub, "oxfmt"))
    }

    private fun file(rel: String, text: String = "#!/bin/sh\n", exec: Boolean = false) = tmp.resolve(rel).also {
        Files.createDirectories(it.parent)
        Files.writeString(it, text)
        it.toFile().setExecutable(exec)
    }

    /** The shims package managers write, mapped to what they run by reading them (no layout guessed). */
    fun testShimsMapToTheRealTarget() {
        mk("p/node_modules/oxlint-vue-rs/bin")
        file("p/node_modules/oxlint-vue-rs/bin/oxlint-vue-rs.js", "#!/usr/bin/env node\n")
        val native = file("p/node_modules/@oxlint-vue-rs/${Binaries.platformPackages().first()}/oxlint-vue-rs", "bin", exec = true)
        val oxfmt = file("p/node_modules/oxfmt/bin/oxfmt", "#!/usr/bin/env node\n")
        // npm `.cmd` (cmd-shim)
        val npmCmd = """@ECHO off
            |IF EXIST "%dp0%\node.exe" (
            |  SET "_prog=%dp0%\node.exe"
            |)
            |endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\..\oxlint-vue-rs\bin\oxlint-vue-rs.js" %*
            |""".trimMargin()
        assertEquals(native, Binaries.shimTarget(file("p/node_modules/.bin/oxlint-vue-rs.cmd", npmCmd)))
        // pnpm sh shim in .bin, and its ps1
        val sh = "#!/bin/sh\nbasedir=x\nif [ -x \"\$basedir/node\" ]; then\n  exec \"\$basedir/node\"  \"\$basedir/../oxfmt/bin/oxfmt\" \"\$@\"\nfi\n"
        assertEquals(oxfmt, Binaries.shimTarget(file("p/node_modules/.bin/oxfmt", sh, exec = true)))
        val ps1 = "& \"\$basedir/node\$exe\"  \"\$basedir/../oxfmt/bin/oxfmt\" \$args\n"
        assertEquals(oxfmt, Binaries.shimTarget(file("p/node_modules/.bin/OXFMT.ps1", ps1)))
        // pnpm global on Windows: %LOCALAPPDATA%\pnpm\oxlint.cmd, the package under global\5\node_modules
        val global = file("pnpm/global/5/node_modules/oxlint/bin/oxlint", "#!/usr/bin/env node\n")
        val pnpmCmd = "@SETLOCAL\n\"%~dp0\\node.exe\" \"%~dp0\\global\\5\\node_modules\\oxlint\\bin\\oxlint\" %*\n"
        assertEquals(global, Binaries.shimTarget(file("pnpm/oxlint.cmd", pnpmCmd)))
        // npm on Unix: .bin/<tool> is a symlink to the JS entry
        val link = tmp.resolve("p/node_modules/.bin/oxlint-vue-rs")
        Files.createSymbolicLink(link, tmp.resolve("p/node_modules/oxlint-vue-rs/bin/oxlint-vue-rs.js"))
        assertEquals(native, Binaries.shimTarget(link))
        // A shim whose target is missing, or that names none, is not run.
        assertNull(Binaries.shimTarget(file("q/node_modules/.bin/oxlint", sh.replace("oxfmt", "oxlint"), exec = true)))
        assertNull(Binaries.shimTarget(file("q/node_modules/.bin/oxfmt.cmd", "@echo off\n")))
        assertNull(Binaries.usable(tmp.resolve("q/node_modules/.bin/oxlint")))
        // Anything else is itself.
        val own = file("tools/oxlint", exec = true)
        assertEquals(own, Binaries.shimTarget(own))
        assertEquals(own, Binaries.usable(own))
        val other = file("p/node_modules/.bin/eslint.cmd")
        assertEquals(other, Binaries.shimTarget(other))
    }

    fun testPastedPathIsCleaned() {
        assertEquals("C:\\Tools\\oxlint.cmd", cleanPath("  \"C:\\Tools\\oxlint.cmd\" "))
        assertEquals("a b", cleanPath(" a b "))
        assertNull(cleanPath(" \"\" "))
    }

    fun testDirectoryIsNotUsable() {
        assertNull(Binaries.usable(mk("dir")))
        assertNull(Binaries.usable(mk("p/node_modules/.bin/oxlint-vue-rs"))) // no package: null too
    }

    fun testOutsideARepoOnlyTheProjectDir() {
        mk("node_modules/oxfmt")
        val app = mk("app")
        assertNull(Binaries.inNodeModules(app, "oxfmt"))
        assertEquals(mk("app/node_modules/oxfmt"), Binaries.inNodeModules(app, "oxfmt"))
    }
}

class StorageTest : TestCase() {
    private fun storage(c: Class<*>) = c.getAnnotation(State::class.java).storages.single().value

    fun testPathsArePerUser() {
        assertEquals("oxlintVue.xml", storage(OxSettings::class.java))
        assertEquals(StoragePathMacros.WORKSPACE_FILE, storage(OxPaths::class.java))
    }
}

/**
 * The real `oxlint-vue-rs --lsp` on App.vue written with CRLF line ends (Cyrillic and an emoji in it); the
 * CLI on the same bytes is the oracle. No Vue.js plugin in this sandbox: `.vue` is plain text here.
 */
class VueRsTest : BasePlatformTestCase() {
    private val bin = System.getProperty("oxlintvue.binary")

    override fun createTempDirTestFixture(): TempDirTestFixture = TempDirTestFixtureImpl()

    override fun setUp() {
        super.setUp()
        assertTrue("build the linter first (cargo build): $bin", File(bin).canExecute())
        WriteAction.runAndWait<Throwable> { FileTypeManager.getInstance().associateExtension(PlainTextFileType.INSTANCE, "vue") }
        PsiTestUtil.addContentRoot(module, myFixture.tempDirFixture.getFile("")!!)
        OxPaths.of(project).vueRsPath = bin
        val data = File("src/test/testData/vue")
        myFixture.tempDirFixture.createFile(".oxlintrc.json", File(data, ".oxlintrc.json").readText())
        myFixture.tempDirFixture.createFile("App.vue", File(data, "App.vue").readText().replace("\n", "\r\n"))
    }

    override fun tearDown() {
        try {
            LspClientManager.getInstance(project).stopClients(VueRsProvider::class.java)
            OxSettings.of(project).vueRs = true // the light project is shared between tests
            OxPaths.of(project).vueRsPath = null
            project.putUserData(SHOWN_ERRORS, null)
            WriteAction.runAndWait<Throwable> { FileTypeManager.getInstance().removeAssociatedExtension(PlainTextFileType.INSTANCE, "vue") }
            PsiTestUtil.removeContentEntry(module, myFixture.tempDirFixture.getFile("")!!)
        } finally {
            super.tearDown()
        }
    }

    private val file get() = File(myFixture.tempDirFixture.getFile("App.vue")!!.path)

    /** Opens App.vue and waits for vue-rs's diagnostics of it. */
    private fun open() = diagnosticsAfter { myFixture.configureFromTempProjectFile("App.vue") }

    private fun diagnosticsAfter(action: () -> Unit) = awaitLsp(project, testRootDisposable, { c, f, ev ->
        if (ev == "diagnostics" && c.providerClass == VueRsProvider::class.java && f?.name == "App.vue") true else null
    }, action)

    private fun ours() = highlight(myFixture).filter { it.severity == HighlightSeverity.ERROR || it.severity == HighlightSeverity.WARNING }

    private fun run(vararg args: String, input: ByteArray? = null): String {
        val p = ProcessBuilder(bin, *args).directory(file.parentFile).start()
        p.outputStream.use { if (input != null) it.write(input) }
        val out = p.inputStream.readBytes().toString(UTF_8)
        p.waitFor()
        return out
    }

    private fun cliDiagnostics(): List<JsonObject> =
        JsonParser.parseString(run("--stdin-filename", file.path, "-f", "json", input = file.readBytes()))
            .asJsonObject["diagnostics"].asJsonArray.map { it.asJsonObject }

    /** The editor's text of the file's bytes: the document has `\n` line ends. */
    private fun doc(bytes: ByteArray) = bytes.toString(UTF_8).replace("\r\n", "\n")

    /** A byte offset of the CRLF file -> the document offset (independent of the plugin and the server). */
    private fun chars(byte: Int) = doc(file.readBytes().copyOf(byte)).length

    private fun applyBytes(fix: JsonObject): String {
        val b = file.readBytes()
        val off = fix["offset"].asInt
        return doc(b.copyOf(off) + fix["text"].asString.toByteArray(UTF_8) + b.copyOfRange(off + fix["length"].asInt, b.size))
    }

    /** The Alt+Enter action [title] with the caret at [offset]. */
    private fun action(title: String, offset: Int): IntentionAction {
        myFixture.editor.caretModel.moveToOffset(offset)
        val actions = intentions(myFixture)
        return actions.firstOrNull { it.text == title } ?: error("no '$title' among ${actions.map { it.text }}")
    }

    private fun span(d: JsonObject) = d["labels"].asJsonArray[0].asJsonObject["span"].asJsonObject

    fun testDiagnosticsAtTheCliRanges() {
        assertTrue(Files.readString(file.toPath()).contains("\r\n"))
        open()
        val expected = cliDiagnostics().map {
            val off = span(it)["offset"].asInt
            val sev = if (it["severity"].asString == "error") HighlightSeverity.ERROR else HighlightSeverity.WARNING
            listOf(chars(off), chars(off + span(it)["length"].asInt), it["message"].asString, sev)
        }.sortedBy { it.toString() }
        val actual = ours().map { listOf(it.startOffset, it.endOffset, it.description, it.severity) }.sortedBy { it.toString() }
        assertEquals(7, expected.size)
        assertEquals(expected, actual)
    }

    fun testQuickFixAppliesTheRuleFix() {
        open()
        val d = cliDiagnostics().first { it.has("fix") && it["code"].asString.endsWith("attributes-order") }
        val expected = applyBytes(d["fix"].asJsonObject)
        myFixture.launchAction(action("Fix: " + d["message"].asString, chars(span(d)["offset"].asInt)))
        assertEquals(expected, myFixture.editor.document.text)
    }

    fun testSuggestionApplies() {
        open()
        val d = cliDiagnostics().first { it["code"].asString.endsWith("require-explicit-emits") }
        val s = d["suggestions"].asJsonArray[1].asJsonObject
        val expected = applyBytes(s["fix"].asJsonObject)
        myFixture.launchAction(action(s["desc"].asString, chars(span(d)["offset"].asInt)))
        assertEquals(expected, myFixture.editor.document.text)
    }

    fun testFixAllEqualsCliFix() {
        open()
        val copy = File(file.parentFile, "Copy.vue")
        file.copyTo(copy)
        run("--fix", "--no-oxlint", copy.path)
        val expected = doc(copy.readBytes())
        copy.delete()
        assertFalse(expected == myFixture.editor.document.text)
        myFixture.launchAction(action("Fix all vue-rs problems", 0))
        assertEquals(expected, myFixture.editor.document.text)
    }

    fun testConfigChangeOnDiskChangesDiagnostics() {
        open()
        assertEquals(7, ours().size)
        // A second publish: by then the client has taken the server's config watcher registration
        // (sent right after the first diagnostics, and the client handles messages in order).
        diagnosticsAfter { myFixture.type(" ") }
        val cfg = File(file.parentFile, ".oxlintrc.json")
        diagnosticsAfter {
            cfg.writeText("""{"rules":{"vue-rs/no-use-v-if-with-v-for":"error"}}""")
            VfsUtil.markDirtyAndRefresh(false, false, false, cfg)
        }
        assertEquals(1, ours().size)
    }

    /** What the platform asks the provider when a file opens: start a server or not. */
    private fun started(name: String): List<LspClientDescriptor> {
        val vf = myFixture.tempDirFixture.getFile(name)!!
        val got = mutableListOf<LspClientDescriptor>()
        VueRsProvider().fileOpened(project, vf, object : LspIntegrationProvider.LspClientStarter {
            override fun ensureClientStarted(descriptor: LspClientDescriptor) { got.add(descriptor) }
        })
        return got
    }

    fun testDisabledStartsNoServer() {
        assertEquals(1, started("App.vue").size)
        assertTrue(started(".oxlintrc.json").isEmpty())
        OxSettings.of(project).vueRs = false
        assertTrue(started("App.vue").isEmpty())
    }

    fun testUnparsablePathIsReported() {
        val got = notifications()
        val bad = "a\u0000b"
        OxPaths.of(project).vueRsPath = bad
        assertTrue(started("App.vue").isEmpty())
        assertEquals(listOf("Oxlint Vue: not a usable file: $bad"), got)
        assertNull(Binaries.nodeTool(project, "oxfmt", bad))
    }

    fun testDirectoryPathIsReported() {
        val got = notifications()
        val dir = file.parentFile.path
        OxPaths.of(project).vueRsPath = dir
        assertTrue(started("App.vue").isEmpty())
        assertEquals(listOf("Oxlint Vue: not a usable file: $dir"), got)
    }

    /** The next notification after [action] (an event, not a sleep). */
    private fun notificationAfter(action: () -> Unit): String {
        val f = java.util.concurrent.CompletableFuture<String>()
        val c = project.messageBus.connect(testRootDisposable)
        c.subscribe(Notifications.TOPIC, object : Notifications {
            override fun notify(notification: Notification) { f.complete(notification.content) }
        })
        try {
            action()
            return com.intellij.testFramework.PlatformTestUtil.waitForFuture(f, 60_000)
        } finally {
            c.disconnect()
        }
    }

    /** A server that starts and dies is reported once; Apply (no change) and the Restart action start it again. */
    fun testCrashIsReportedAndRestarted() {
        val crash = File(file.parentFile, "crash.sh")
        crash.writeText("#!/bin/sh\nexit 3\n")
        crash.setExecutable(true)
        OxPaths.of(project).vueRsPath = crash.path
        val all = notifications()
        // The platform reports a start-up death once more after its connect timeout: make that come soon.
        Registry.get("lsp.server.connect.timeout").setValue(1, testRootDisposable)
        val first = notificationAfter { myFixture.configureFromTempProjectFile("App.vue") }
        assertTrue(first, first.contains("oxlint-vue-rs stopped unexpectedly (exit code 3"))
        val client = LspClientManager.getInstance(project).getClients(VueRsProvider::class.java).single().descriptor as OxcClient
        assertFalse(com.intellij.testFramework.PlatformTestUtil.waitForFuture(client.stopped, 60_000))
        com.intellij.testFramework.PlatformTestUtil.dispatchAllInvocationEventsInIdeEventQueue() // a balloon it queued
        assertEquals(listOf(first), all)
        val c = OxConfigurable(project)
        try {
            c.createComponent()
            assertFalse(c.isModified)
            assertEquals(first, notificationAfter { c.apply() })
        } finally {
            c.disposeUIResources()
        }
        assertEquals(first, notificationAfter { myFixture.testAction(OxRestartAction()) })
        assertEquals(listOf(first, first, first), all)
    }

    /** vue-rs may be a JS launcher run with Node: a changed Node.js path restarts it. */
    fun testNodePathChangeRestartsVueRs() {
        open()
        val old = LspClientManager.getInstance(project).getClients(VueRsProvider::class.java).toList()
        assertEquals(1, old.size)
        val c = OxConfigurable(project)
        try {
            val node = com.intellij.util.ui.UIUtil.findComponentsOfType(c.createComponent()!!, javax.swing.JTextField::class.java).last()
            assertEquals("", node.text)
            node.text = "/opt/node/bin/node"
            awaitLsp(project, testRootDisposable, { cl, _, ev ->
                if (ev == "state" && cl.providerClass == VueRsProvider::class.java && cl !in old &&
                    cl.state == com.intellij.platform.lsp.api.LspServerState.Running) true else null
            }) { c.apply() }
        } finally {
            c.disposeUIResources()
            OxPaths.of(project).nodePath = null
        }
    }

    fun testWrongPathIsReportedOnce() {
        val got = notifications()
        OxPaths.of(project).vueRsPath = "no/such/oxlint-vue-rs"
        repeat(2) { assertTrue(started("App.vue").isEmpty()) }
        assertEquals(listOf("Oxlint Vue: not a usable file: no/such/oxlint-vue-rs"), got)
    }

    private fun notifications(): MutableList<String> {
        val got = mutableListOf<String>()
        project.messageBus.connect(testRootDisposable).subscribe(Notifications.TOPIC, object : Notifications {
            override fun notify(notification: Notification) { got.add(notification.content) }
        })
        return got
    }

    fun testAlternatingErrorsAreShownOnce() {
        val got = notifications()
        for (m in listOf("a", "b", "a", "b", "a")) notifyOnce(project, m)
        assertEquals(listOf("a", "b"), got)
    }

    /** [Binaries.status] on a pooled thread, as the settings page runs it. */
    private fun status(name: String, path: String?): String =
        com.intellij.openapi.application.ApplicationManager.getApplication()
            .executeOnPooledThread<String> { Binaries.status(project, name, path, null) }.get(60, java.util.concurrent.TimeUnit.SECONDS)

    private val vueRsFix = "Fix: run `npm i -D oxlint-vue-rs` in the project, or `cargo install oxlint-vue-rs`, or set the path below"

    private fun fakeVueRs() = File(file.parentFile, "fake-vue-rs").apply {
        writeText("#!/bin/sh\necho 'oxlint-vue-rs 9.9.9'\n")
        setExecutable(true)
    }

    fun testStatusOfAUsableBinary() {
        val fake = fakeVueRs()
        assertEquals("${fake.path}: oxlint-vue-rs 9.9.9", status("oxlint-vue-rs", fake.path))
    }

    fun testStatusOfAMissingPath() {
        assertEquals("not usable: no/such/oxlint-vue-rs (no such file). $vueRsFix", status("oxlint-vue-rs", "no/such/oxlint-vue-rs"))
        assertEquals("not found. Fix: run `npm i -D oxlint` in the project, or set the path below", status("oxlint", null))
    }

    fun testStatusOfADirectory() {
        val dir = file.parentFile.path
        assertEquals("not usable: $dir (a directory). $vueRsFix", status("oxlint-vue-rs", dir))
    }

    /** The probe runs the tool: on the EDT it refuses. */
    fun testStatusNeverOnTheEdt() {
        assertTrue(com.intellij.util.ui.EDT.isCurrentThreadEdt())
        val e = try {
            Binaries.status(project, "oxlint-vue-rs", fakeVueRs().path, null)
            null
        } catch (t: Throwable) {
            t
        }
        assertNotNull("ran on the EDT", e)
        assertTrue(e!!.message, e.message!!.contains("EDT"))
    }

    /** The page shows the saved path's status; Check Again uses the field as typed (not applied). */
    fun testSettingsPageShowsStatus() {
        val fake = fakeVueRs()
        OxPaths.of(project).vueRsPath = fake.path
        val c = OxConfigurable(project)
        try {
            val root = c.createComponent()
            c.reset()
            fun shown(): String {
                c.check().get(60, java.util.concurrent.TimeUnit.SECONDS)
                com.intellij.testFramework.PlatformTestUtil.dispatchAllInvocationEventsInIdeEventQueue()
                return com.intellij.util.ui.UIUtil.findComponentsOfType(root, javax.swing.JLabel::class.java)
                    .map { it.text.orEmpty() }.first { it.startsWith("<html>") }
            }
            assertEquals("<html>${fake.path}: oxlint-vue-rs 9.9.9</html>", shown())
            val dir = file.parentFile.path
            com.intellij.util.ui.UIUtil.findComponentsOfType(root, javax.swing.JTextField::class.java).first().text = dir
            assertTrue(shown(), shown().contains("$dir (a directory)"))
            assertEquals(fake.path, OxPaths.of(project).vueRsPath)
        } finally {
            c.disposeUIResources()
        }
    }

    /** vue-rs on but not installed: one balloon per session; "Don't show again" persists. */
    fun testNotFoundBalloonOnceThenNeverAgain() {
        val got = mutableListOf<Notification>()
        project.messageBus.connect(testRootDisposable).subscribe(Notifications.TOPIC, object : Notifications {
            override fun notify(notification: Notification) { got.add(notification) }
        })
        try {
            repeat(2) { vueRsNotFound(project) }
            assertEquals(listOf("Oxlint Vue: oxlint-vue-rs not found"), got.map { it.title })
            assertEquals(listOf("Open settings", "Don't show again"), got[0].actions.map { it.templateText })
            Notification.fire(got[0], got[0].actions[1], null)
            assertTrue(OxPaths.of(project).hideVueRsNotFound)
            project.putUserData(VUE_RS_NOT_FOUND_SHOWN, null) // a new session
            vueRsNotFound(project)
            assertEquals(1, got.size)
        } finally {
            OxPaths.of(project).hideVueRsNotFound = false
            project.putUserData(VUE_RS_NOT_FOUND_SHOWN, null)
        }
    }

    fun testSettingsPageBuilds() {
        val c = OxConfigurable(project)
        try {
            assertNotNull(c.createComponent())
            assertFalse(c.isModified)
        } finally {
            c.disposeUIResources()
        }
    }
}
