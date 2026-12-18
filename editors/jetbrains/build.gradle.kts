import org.jetbrains.intellij.platform.gradle.TestFrameworkType
import org.jetbrains.kotlin.gradle.dsl.KotlinVersion

plugins {
    id("org.jetbrains.kotlin.jvm")
    id("org.jetbrains.intellij.platform")
}

kotlin {
    jvmToolchain(21)
    // 2026.1.4 bundles the Kotlin 2.3 stdlib.
    compilerOptions { apiVersion = KotlinVersion.KOTLIN_2_3; languageVersion = KotlinVersion.KOTLIN_2_3 }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    intellijPlatform {
        // Lowest build with the renamed LSP API (LspIntegrationProvider & co.): 2026.1.4 = 261.26222.
        // `-PlocalIde=/Applications/PhpStorm.app` builds against an installed IDE, no download.
        val localIde = providers.gradleProperty("localIde")
        if (localIde.isPresent) local(localIde) else intellijIdea("2026.1.4")
        testFramework(TestFrameworkType.Platform)
        pluginVerifier()
    }
}

intellijPlatform {
    pluginConfiguration {
        // Marketplace "What's New": this version's section of the repo's CHANGELOG.md as HTML.
        val version = project.version.toString()
        changeNotes = providers.fileContents(layout.projectDirectory.file("../../CHANGELOG.md")).asText.map { md ->
            val section = md.substringAfter("\n## $version ", "").substringAfter('\n').substringBefore("\n## ")
            val html = { s: String ->
                s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
                    .replace(Regex("\\[([^]]+)]\\([^)]+\\)"), "$1")
                    .replace(Regex("`([^`]+)`"), "<code>$1</code>")
            }
            // Blocks: "- " starts a list item, a blank line ends a paragraph, other lines continue the block.
            val blocks = mutableListOf<String>()
            for (line in section.lines()) when {
                line.startsWith("- ") -> blocks += line
                line.isBlank() -> blocks += ""
                blocks.isEmpty() || blocks.last().isEmpty() -> blocks += line.trim()
                else -> blocks[blocks.lastIndex] += " " + line.trim()
            }
            blocks.filter { it.isNotEmpty() }.joinToString("\n") {
                if (it.startsWith("- ")) "<li>${html(it.drop(2))}</li>" else "<p>${html(it)}</p>"
            }.replace(Regex("(<li>.*</li>\n?)+")) { "<ul>\n${it.value.trimEnd()}\n</ul>\n" }.trim()
        }
        ideaVersion {
            sinceBuild = "261.26222"
            untilBuild = provider { null }
        }
    }
    pluginVerification {
        ides { recommended() }
    }
}

// oxlint / oxfmt for the LSP tests, installed by npm into build/ (never committed).
val lspFixtureDir = layout.buildDirectory.dir("lsp-fixture").get().asFile
val lspFixture = tasks.register<Exec>("lspFixture") {
    val dir = lspFixtureDir // a local: the configuration cache cannot serialize script references
    workingDir(dir)
    outputs.dir(dir.resolve("node_modules"))
    doFirst {
        dir.mkdirs()
        // Its own package.json, so npm does not walk up to the repo's.
        dir.resolve("package.json").writeText("""{ "private": true }""")
    }
    commandLine("npm", "install", "--no-audit", "--no-fund", "oxlint@1.98.0", "oxfmt@0.83.0")
}

tasks.test {
    // The linter built from this repo (`cargo build` at the repo root), or `-Poxlintvue.binary=<path>`.
    val linter = file(providers.gradleProperty("oxlintvue.binary").getOrElse("../../target/debug/oxlint-vue-rs")).canonicalFile
    inputs.files(lspFixture)
    inputs.file(linter).withPropertyName("linter") // a rebuilt linter re-runs the tests, never a cached result
    systemProperty("oxlintvue.lspFixture", lspFixtureDir.path)
    systemProperty("oxlintvue.binary", linter.path)
}
