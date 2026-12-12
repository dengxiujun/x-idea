use std::path::Path;
use x_idea_workspace::NodeKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileIconKind {
    Directory,
    Symlink,
    Java,
    Rust,
    Maven,
    Gradle,
    Xml,
    Json,
    Yaml,
    Markdown,
    Html,
    Css,
    Text,
    Generic,
}

impl FileIconKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Directory => "",
            Self::Symlink => "↗",
            Self::Java => "J",
            Self::Rust => "R",
            Self::Maven => "M",
            Self::Gradle => "G",
            Self::Xml => "X",
            Self::Json => "{}",
            Self::Yaml => "Y",
            Self::Markdown => "M↓",
            Self::Html => "H",
            Self::Css => "C",
            Self::Text => "T",
            Self::Generic => "·",
        }
    }
}

pub fn classify_file_icon(path: &Path, kind: NodeKind) -> FileIconKind {
    match kind {
        NodeKind::Directory => return FileIconKind::Directory,
        NodeKind::Symlink => return FileIconKind::Symlink,
        NodeKind::Other => return FileIconKind::Generic,
        NodeKind::File => {}
    }

    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name == "pom.xml" || name == "mvnw" || name == "mvnw.cmd" {
        return FileIconKind::Maven;
    }
    if matches!(
        name.as_str(),
        "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
            | "gradlew"
            | "gradlew.bat"
    ) {
        return FileIconKind::Gradle;
    }

    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "java" => FileIconKind::Java,
        "rs" => FileIconKind::Rust,
        "xml" => FileIconKind::Xml,
        "json" => FileIconKind::Json,
        "yaml" | "yml" => FileIconKind::Yaml,
        "md" | "markdown" => FileIconKind::Markdown,
        "html" | "htm" => FileIconKind::Html,
        "css" | "scss" | "sass" | "less" => FileIconKind::Css,
        "txt" | "properties" | "conf" | "cfg" | "ini" | "log" => FileIconKind::Text,
        _ => FileIconKind::Generic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_build_files_before_extensions() {
        assert_eq!(
            classify_file_icon(Path::new("pom.xml"), NodeKind::File),
            FileIconKind::Maven
        );
        assert_eq!(
            classify_file_icon(Path::new("BUILD.GRADLE.KTS"), NodeKind::File),
            FileIconKind::Gradle
        );
        assert_eq!(
            classify_file_icon(Path::new("gradlew.bat"), NodeKind::File),
            FileIconKind::Gradle
        );
    }

    #[test]
    fn classifies_requested_file_types_case_insensitively() {
        let cases = [
            ("Main.JAVA", FileIconKind::Java),
            ("lib.rs", FileIconKind::Rust),
            ("data.JSON", FileIconKind::Json),
            ("config.yml", FileIconKind::Yaml),
            ("README.md", FileIconKind::Markdown),
            ("index.html", FileIconKind::Html),
            ("app.scss", FileIconKind::Css),
            ("application.properties", FileIconKind::Text),
        ];
        for (path, expected) in cases {
            assert_eq!(
                classify_file_icon(Path::new(path), NodeKind::File),
                expected
            );
        }
    }

    #[test]
    fn node_kind_wins_over_extension() {
        assert_eq!(
            classify_file_icon(Path::new("src.java"), NodeKind::Directory),
            FileIconKind::Directory
        );
        assert_eq!(
            classify_file_icon(Path::new("linked.json"), NodeKind::Symlink),
            FileIconKind::Symlink
        );
    }
}
