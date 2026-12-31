plugins {
    java
}

group = "dev.bukkitrust"
version = "0.1.0"

java {
    toolchain {
        languageVersion.set(JavaLanguageVersion.of(25))
    }
}

dependencies {
    val paperJar = providers.gradleProperty("paperJar")
        .orElse(layout.projectDirectory.file("../paper-plugin/libs/paper-26.3-278.jar").asFile.absolutePath)
    compileOnly(files(paperJar))
}

tasks.withType<JavaCompile> {
    options.release.set(25)
    options.encoding = "UTF-8"
}
