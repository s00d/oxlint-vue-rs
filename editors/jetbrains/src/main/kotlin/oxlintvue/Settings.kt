package oxlintvue

import com.intellij.ide.trustedProjects.TrustedProjects
import com.intellij.notification.NotificationAction
import com.intellij.notification.NotificationGroupManager
import com.intellij.notification.NotificationType
import com.intellij.openapi.components.BaseState
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.SimplePersistentStateComponent
import com.intellij.openapi.components.State
import com.intellij.openapi.components.Storage
import com.intellij.openapi.components.StoragePathMacros
import com.intellij.openapi.components.service
import com.intellij.openapi.fileChooser.FileChooserDescriptorFactory
import com.intellij.openapi.options.BoundConfigurable
import com.intellij.openapi.options.ShowSettingsUtil
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.Key
import com.intellij.openapi.util.UserDataHolderEx
import com.intellij.ui.dsl.builder.AlignX
import com.intellij.ui.dsl.builder.bindSelected
import com.intellij.ui.dsl.builder.bindText
import com.intellij.ui.dsl.builder.panel
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.application.ModalityState
import com.intellij.openapi.ui.TextFieldWithBrowseButton
import com.intellij.openapi.util.text.StringUtil
import java.util.concurrent.Future
import javax.swing.JLabel
import kotlin.reflect.KMutableProperty0

/** Which engines run: shared with the team in `.idea/oxlintVue.xml`. */
@Service(Service.Level.PROJECT)
@State(name = "OxlintVue", storages = [Storage("oxlintVue.xml")])
class OxSettings : SimplePersistentStateComponent<OxSettings.S>(S()) {
    class S : BaseState() {
        var vueRs by property(true)
        var oxlint by property(true)
        var oxfmt by property(true)
    }

    companion object {
        fun of(project: Project): S = project.service<OxSettings>().state
    }
}

/**
 * Where the tools are: machine-specific, so per user in the workspace file (not committed).
 * Empty = find it in the project / PATH; relative = against the project dir.
 */
@Service(Service.Level.PROJECT)
@State(name = "OxlintVuePaths", storages = [Storage(StoragePathMacros.WORKSPACE_FILE)])
class OxPaths : SimplePersistentStateComponent<OxPaths.S>(S()) {
    class S : BaseState() {
        var vueRsPath by string()
        var oxlintPath by string()
        var oxfmtPath by string()
        var nodePath by string()
        /** "Don't show again" on the oxlint-vue-rs not found balloon. */
        var hideVueRsNotFound by property(false)
    }

    companion object {
        fun of(project: Project): S = project.service<OxPaths>().state
    }
}

/** The tools behind [ENGINES], same order. */
internal val TOOLS = listOf("oxlint-vue-rs", "oxlint", "oxfmt")

/** Nothing of ours runs in a project the user has not trusted. */
internal fun Project.trusted(): Boolean = TrustedProjects.isProjectTrusted(this)

/** The last [SHOWN_MAX] messages shown, oldest first; cleared when the settings are applied. */
internal val SHOWN_ERRORS = Key.create<LinkedHashSet<String>>("oxlintvue.shownErrors")
private const val SHOWN_MAX = 20

/** One balloon per distinct error message per project (a server start is retried on every file opened). */
internal fun notifyOnce(project: Project, message: String) {
    val shown = (project as UserDataHolderEx).putUserDataIfAbsent(SHOWN_ERRORS, LinkedHashSet())
    synchronized(shown) {
        if (!shown.add(message)) return
        if (shown.size > SHOWN_MAX) shown.remove(shown.first())
    }
    NotificationGroupManager.getInstance().getNotificationGroup("Oxlint Vue")
        .createNotification("Oxlint Vue", message, NotificationType.ERROR)
        .notify(project)
}

/** Shown once per project session (unlike [SHOWN_ERRORS], not cleared by Apply / Restart). */
internal val VUE_RS_NOT_FOUND_SHOWN = Key.create<Boolean>("oxlintvue.vueRsNotFoundShown")

/** vue-rs is on but not installed: one balloon per project session with the fix, until "Don't show again". */
internal fun vueRsNotFound(project: Project) {
    if (OxPaths.of(project).hideVueRsNotFound || !(project as UserDataHolderEx).replace(VUE_RS_NOT_FOUND_SHOWN, null, true)) return
    NotificationGroupManager.getInstance().getNotificationGroup("Oxlint Vue")
        .createNotification(
            "Oxlint Vue: oxlint-vue-rs not found",
            "Run <code>npm i -D oxlint-vue-rs</code> in the project or <code>cargo install oxlint-vue-rs</code>, or set its path in the settings.",
            NotificationType.WARNING,
        )
        .addAction(NotificationAction.createSimpleExpiring("Open settings") {
            ShowSettingsUtil.getInstance().showSettingsDialog(project, OxConfigurable::class.java)
        })
        .addAction(NotificationAction.createSimpleExpiring("Don't show again") { OxPaths.of(project).hideVueRsNotFound = true })
        .notify(project)
}

/** A path as typed or pasted ("Copy as path" quotes it): trimmed, unquoted; empty = null. */
internal fun cleanPath(text: String): String? = text.trim().removeSurrounding("\"").trim().ifEmpty { null }

class OxConfigurable(private val project: Project) : BoundConfigurable("Oxlint Vue") {
    private val s = OxSettings.of(project)
    private val p = OxPaths.of(project)

    /** The tools' path fields and their status labels, in [ENGINES] order; the Node.js field. */
    private val fields = mutableListOf<TextFieldWithBrowseButton>()
    private val statuses = mutableListOf<JLabel>()
    private lateinit var node: TextFieldWithBrowseButton
    private var checks = 0 // EDT only: a slower earlier check never overwrites a newer one

    override fun createPanel() = panel {
        group("Status") {
            for (name in TOOLS) row("$name:") { statuses += label("").align(AlignX.FILL).component }
            row { button("Check Again") { check() } }
        }
        engine("vue-rs: Vue template rules in .vue files (oxlint-vue-rs --lsp)", s::vueRs, p::vueRsPath)
        engine("oxlint: diagnostics and quick fixes (oxlint --lsp)", s::oxlint, p::oxlintPath)
        engine("oxfmt: formatting (oxfmt --lsp)", s::oxfmt, p::oxfmtPath)
        row("Node.js for oxlint / oxfmt:") {
            node = textFieldWithBrowseButton(FileChooserDescriptorFactory.singleFile(), project)
                .bindText({ p.nodePath.orEmpty() }, { p.nodePath = cleanPath(it) })
                .align(AlignX.FILL)
                .comment("Empty: node from PATH. Needs ^20.19 or >=22.12")
                .component
        }
    }

    /** The fields hold the saved values now (dialog open, Reset): check them. */
    override fun reset() {
        super.reset()
        check()
    }

    /** Each tool's [Binaries.status] with the fields as they are now (not applied yet), on a pooled thread. */
    internal fun check(): Future<*> {
        val paths = fields.map { cleanPath(it.text) }
        val nodePath = cleanPath(node.text)
        for (l in statuses) l.text = "Checking…"
        val n = ++checks
        return ApplicationManager.getApplication().executeOnPooledThread {
            val lines = TOOLS.zip(paths).map { (name, path) -> Binaries.status(project, name, path, nodePath) }
            ApplicationManager.getApplication().invokeLater({
                if (n == checks) for ((l, line) in statuses.zip(lines)) l.text = "<html>" + StringUtil.escapeXmlEntities(line) + "</html>"
            }, ModalityState.any())
        }
    }

    private fun com.intellij.ui.dsl.builder.Panel.engine(
        title: String,
        on: KMutableProperty0<Boolean>,
        path: KMutableProperty0<String?>,
    ) {
        row { checkBox(title).bindSelected(on) }
        indent {
            row("Binary:") {
                fields += textFieldWithBrowseButton(FileChooserDescriptorFactory.singleFile(), project)
                    .bindText({ path.get().orEmpty() }, { path.set(cleanPath(it)) })
                    .align(AlignX.FILL)
                    .comment("Empty: node_modules in the project dir or a parent (then PATH for vue-rs)")
                    .component
            }
        }
    }

    /** Restarts the engines whose settings changed (Node.js counts for all: any set path may be a JS file run
     * with it) and the ones whose server died. In [ENGINES] order. */
    override fun apply() {
        fun snapshot() = listOf(s.vueRs to p.vueRsPath, s.oxlint to p.oxlintPath, s.oxfmt to p.oxfmtPath).map { it to p.nodePath }
        val before = snapshot()
        super.apply()
        val after = snapshot()
        project.putUserData(SHOWN_ERRORS, null)
        for ((i, provider) in ENGINES.withIndex()) {
            if (before[i] != after[i] || dead(project, provider)) restart(project, provider)
        }
    }
}
