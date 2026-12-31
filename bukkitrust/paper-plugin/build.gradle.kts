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
    // Point directly to your local Paper 26.3 server jar (paper-26.3-278.jar)
    // Place paper-26.3-278.jar in paper-plugin/libs/ or pass -PpaperJar=/path/to/paper-26.3-278.jar
    val paperJar = providers.gradleProperty("paperJar")
        .orElse(layout.projectDirectory.file("libs/paper-26.3-278.jar").asFile.absolutePath)
    compileOnly(files(paperJar))
}

sourceSets {
    main {
        java {
            srcDirs("src/main/java", "../java-bridge/src/main/java")
        }
    }
}

tasks.withType<JavaCompile> {
    options.release.set(25)
    options.encoding = "UTF-8"
}
