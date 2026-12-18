package oxlintvue

import com.intellij.execution.ExecutionException
import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.execution.process.CapturingProcessHandler
import com.intellij.util.concurrency.ThreadingAssertions
import com.intellij.openapi.project.Project
import com.intellij.openapi.util.SystemInfo
import com.intellij.util.EnvironmentUtil
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.InvalidPathException
import java.nio.file.Path

/** The project's base dir, if it exists on disk (the tools' working dir). */
internal fun projectDir(project: Project): Path? = project.basePath?.let { Path.of(it) }?.takeIf { Files.isDirectory(it) }

/**
 * Where the tools come from: the settings path, else `node_modules` in the project dir or a parent up to the
 * VCS root (monorepos), else PATH (vue-rs only). Looked up on every use: nothing "not found" is remembered.
 */
internal object Binaries {
    /**
     * `<dir>/node_modules/<rel>` for [start] and its parents up to the first one with a `.git` dir / `.hg` (the
     * repo holding the project), nearest first; outside a repo only [start]. A stray `~/node_modules` never counts.
     * A `.git` file (submodule, worktree) is not a root: the walk goes on to the superproject's node_modules.
     */
    internal fun inNodeModules(start: Path?, rel: String): Path? {
        val dirs = generateSequence(start) { it.parent }.toList()
        val root = dirs.indexOfFirst { Files.isDirectory(it.resolve(".git")) || Files.exists(it.resolve(".hg")) }
        return dirs.take(if (root < 0) 1 else root + 1).map { it.resolve("node_modules").resolve(rel) }
            .firstOrNull { Files.exists(it) }
    }

    /**
     * A path from the settings; a relative one is against the project dir (not the IDE's cwd). Null if empty or
     * not a path at all (e.g. a NUL in it): callers with a set path report null as "not a usable file".
     */
    fun setPath(project: Project, path: String?): Path? {
        if (path.isNullOrBlank()) return null
        val p = try {
            Path.of(path)
        } catch (_: InvalidPathException) {
            return null
        }
        return projectDir(project)?.resolve(p) ?: p
    }

    /**
     * oxlint-vue-rs: the native binary of the platform package next to the `oxlint-vue-rs` npm package
     * (the npm launcher is a node script; running the binary directly skips node), else PATH.
     * A set path that is not a usable file gives null (the caller reports it).
     */
    fun vueRs(project: Project, path: String?): String? {
        if (!path.isNullOrBlank()) return setPath(project, path)?.let(::usable)?.toString()
        inNodeModules(projectDir(project), "oxlint-vue-rs")?.let { pkg -> platformBinary(pkg)?.let { return it.toString() } }
        return inPath("oxlint-vue-rs")?.let(::usable)?.toString()
    }

    /** A file to run: a regular file that is executable or a Node script, after [shimTarget]. */
    internal fun usable(p: Path): Path? = shimTarget(p)?.takeIf { Files.isRegularFile(it) && (Files.isExecutable(it) || isNodeScript(it)) }

    /**
     * A package manager's shim of one of the tools (`node_modules/.bin/<name>[.cmd|.ps1]`, npm / pnpm / yarn global
     * `<prefix>/<name>.cmd`) mapped to what it runs: oxlint-vue-rs's native binary, oxlint / oxfmt's JS entry.
     * The target is read from the shim itself (a symlink's target; else the quoted `%~dp0\…` / `%dp0%\…` /
     * `$basedir/…` path the sh / cmd / ps1 script runs), so every layout works. A shim is never run directly:
     * null when its target is missing. Any other path: unchanged.
     */
    internal fun shimTarget(p: Path): Path? {
        val m = SHIM.matchEntire(p.fileName?.toString() ?: return p) ?: return p
        val name = m.groupValues[1].lowercase()
        val dir = p.toAbsolutePath().parent ?: return null
        if (dir.fileName?.toString() != ".bin" && m.groupValues[2].isEmpty()) return p // e.g. /usr/local/bin/oxlint: a symlink to the JS entry
        val target = try {
            if (Files.isSymbolicLink(p)) p.toRealPath() else shimScriptTarget(dir, Files.readString(p))
        } catch (_: IOException) {
            null
        } ?: return null
        if (name != "oxlint-vue-rs") return target.takeIf { Files.isRegularFile(it) }
        // The npm launcher (a JS file): the native binary of its package instead.
        val pkg = generateSequence(target) { it.parent }.firstOrNull { it.fileName?.toString() == name && it.parent?.fileName?.toString() == "node_modules" }
        return pkg?.takeIf { Files.isDirectory(it) }?.let(::platformBinary)
    }

    /** The script a shim's text runs, against the shim's [dir]; `node[.exe]` itself is skipped. */
    private fun shimScriptTarget(dir: Path, text: String): Path? {
        val rel = SHIM_TARGET.findAll(text).map { it.groupValues[1] }.lastOrNull { !Regex("""node(\.exe|\${'$'}exe)?""").matches(it.substringAfterLast('\\').substringAfterLast('/')) }
            ?: return null
        return try {
            dir.resolve(rel.replace('\\', '/')).normalize()
        } catch (_: InvalidPathException) {
            null
        }
    }

    private val SHIM = Regex("""(oxlint-vue-rs|oxlint|oxfmt)(\.cmd|\.ps1)?""", RegexOption.IGNORE_CASE)

    /** `"%~dp0\x"`, `"%dp0%\x"` (cmd), `"$basedir/x"` (sh, ps1): the shim's path relative to its own dir. */
    private val SHIM_TARGET = Regex(""""(?:%~dp0|%dp0%|\${'$'}basedir)[\\/]([^"]+)"""")

    /**
     * The native binary of the platform package of the `oxlint-vue-rs` package at [pkg], by Node resolution from
     * its real dir: `<ancestor>/node_modules/@oxlint-vue-rs/<platform>/` (npm: next to the package; pnpm: inside
     * `.pnpm/oxlint-vue-rs@x/node_modules`).
     */
    internal fun platformBinary(pkg: Path): Path? {
        val exe = if (SystemInfo.isWindows) "oxlint-vue-rs.exe" else "oxlint-vue-rs"
        for (dir in generateSequence(pkg.toRealPath()) { it.parent }) {
            for (p in platformPackages()) {
                val bin = dir.resolve("node_modules/@oxlint-vue-rs/$p/$exe")
                if (Files.isRegularFile(bin) && Files.isExecutable(bin)) return bin
            }
        }
        return null
    }

    /**
     * oxlint / oxfmt: the package's JS entry (`node_modules/<name>/bin/<name>`, a NAPI wrapper run by Node),
     * or the set path ([shimTarget] applied). Only file checks: cheap enough for `fileOpened`.
     */
    fun nodeTool(project: Project, name: String, path: String?): Path? =
        (if (!path.isNullOrBlank()) setPath(project, path)?.let(::shimTarget) else inNodeModules(projectDir(project), "$name/bin/$name"))
            ?.takeIf { Files.isRegularFile(it) }

    /**
     * The command line for a [nodeTool]: a Node script runs with Node (never through a shell, so paths with
     * spaces or `&` are plain arguments); anything else (a native binary set by the user) runs directly.
     * Starts `node --version`: call off the EDT.
     */
    fun nodeToolCommand(project: Project, tool: Path, nodePath: String?): GeneralCommandLine {
        if (!isNodeScript(tool)) return GeneralCommandLine(tool.toString())
        val node = if (!nodePath.isNullOrBlank()) {
            setPath(project, nodePath)?.toString() ?: throw ExecutionException("Oxlint Vue: not a usable Node.js path: $nodePath")
        } else {
            inPath("node")?.toString()
        }
            ?: throw ExecutionException("Node.js not found in PATH: set it in Settings | Languages & Frameworks | Oxlint Vue")
        val out = try {
            CapturingProcessHandler(GeneralCommandLine(node, "--version")).runProcess(5_000, true)
        } catch (e: ExecutionException) {
            throw ExecutionException("Cannot run Node.js ($node): ${e.message}")
        }
        val version = out.stdout.trim()
        if (out.exitCode != 0 || !nodeSupported(version)) {
            throw ExecutionException("${tool.fileName} needs Node.js ^20.19 or >=22.12, $node is ${version.ifEmpty { "unusable" }}")
        }
        return GeneralCommandLine(node, tool.toString())
    }

    /**
     * One line for the settings page: where [name] (`oxlint-vue-rs`, `oxlint`, `oxfmt`) is found with [path] and
     * its `--version`, or what is wrong and how to fix it. Runs the tool (and Node): never on the EDT.
     */
    fun status(project: Project, name: String, path: String?, nodePath: String?): String {
        ThreadingAssertions.assertBackgroundThread()
        val fix = if (name == "oxlint-vue-rs") {
            "run `npm i -D oxlint-vue-rs` in the project, or `cargo install oxlint-vue-rs`, or set the path below"
        } else {
            "run `npm i -D $name` in the project, or set the path below"
        }
        val tool = (if (name == "oxlint-vue-rs") vueRs(project, path)?.let { Path.of(it) } else nodeTool(project, name, path))
            ?: return if (path.isNullOrBlank()) "not found. Fix: $fix" else "not usable: $path (${whyNot(project, path)}). Fix: $fix"
        val cmd = try {
            nodeToolCommand(project, tool, nodePath)
        } catch (e: ExecutionException) {
            return "$tool: ${e.message}. Fix: install Node.js ^20.19 or >=22.12, or set its path below"
        }
        val out = try {
            CapturingProcessHandler(cmd.withParameters("--version").withWorkingDirectory(projectDir(project))).runProcess(5_000, true)
        } catch (e: ExecutionException) {
            return "$tool: cannot run it: ${e.message}"
        }
        if (out.isTimeout) return "$tool: no answer to --version in 5 s"
        val first = (out.stdout.ifBlank { out.stderr }).trim().lineSequence().firstOrNull().orEmpty()
        return if (out.exitCode == 0) "$tool: $first" else "$tool: --version failed (exit code ${out.exitCode}) $first".trim()
    }

    /** Why a set [path] is not usable. */
    private fun whyNot(project: Project, path: String): String {
        val p = setPath(project, path) ?: return "not a path"
        return when {
            !Files.exists(p) -> "no such file"
            Files.isDirectory(p) -> "a directory"
            else -> "not an executable file or Node script"
        }
    }

    /** PATH as the user's shell sets it (the IDE loads it on macOS / Linux); on Windows also npm's `<name>.cmd`. */
    private fun inPath(name: String): Path? {
        val exes = if (SystemInfo.isWindows) listOf("$name.exe", "$name.cmd") else listOf(name)
        return EnvironmentUtil.getValue("PATH").orEmpty().split(File.pathSeparatorChar).filter { it.isNotBlank() }
            .flatMap { d -> exes.map { Path.of(d, it) } }.firstOrNull { Files.isRegularFile(it) }
    }

    /** oxlint / oxfmt's `engines`: `^20.19.0 || >=22.12.0`. */
    internal fun nodeSupported(version: String): Boolean {
        val (major, minor) = Regex("""^v?(\d+)\.(\d+)""").find(version)?.destructured ?: return false
        val m = major.toInt()
        val n = minor.toInt()
        return (m == 20 && n >= 19) || (m == 22 && n >= 12) || m > 22
    }

    private fun isNodeScript(p: Path): Boolean {
        val name = p.fileName.toString()
        if (name.endsWith(".js") || name.endsWith(".mjs") || name.endsWith(".cjs")) return true
        val head = try {
            Files.newInputStream(p).use { it.readNBytes(128) }.toString(Charsets.UTF_8)
        } catch (_: IOException) {
            return false // a directory, unreadable, gone
        }
        return head.startsWith("#!") && head.lineSequence().first().contains("node")
    }

    /** `@oxlint-vue-rs/<os>-<cpu>[-gnu|-musl]` with Node's names (see npm/bin/oxlint-vue-rs.js). */
    internal fun platformPackages(): List<String> {
        val os = when {
            SystemInfo.isWindows -> "win32"
            SystemInfo.isMac -> "darwin"
            else -> "linux"
        }
        val cpu = when (System.getProperty("os.arch")) {
            "aarch64", "arm64" -> "arm64"
            "amd64", "x86_64" -> "x64"
            else -> System.getProperty("os.arch")
        }
        if (os != "linux") return listOf("$os-$cpu")
        // ponytail: musl when its loader exists (Alpine & co.), else gnu; the npm launcher asks Node instead.
        val musl = File("/lib").list()?.any { it.startsWith("ld-musl-") } == true
        return listOf("$os-$cpu-" + if (musl) "musl" else "gnu")
    }
}
