use std::path::Path;

/// Language name accepted by gpui-kit's highlighter for `path`, falling back
/// to a `#!` sniff of `first_line`, then `"text"`.
pub fn language_for(path: &Path, first_line: Option<&str>) -> &'static str {
    by_name_or_extension(path)
        .or_else(|| {
            first_line
                .map(|l| l.strip_prefix('\u{feff}').unwrap_or(l))
                .and_then(by_shebang)
        })
        .unwrap_or("text")
}

fn by_name_or_extension(path: &Path) -> Option<&'static str> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match name {
        "Makefile" | "makefile" | "GNUmakefile" => return Some("make"),
        "CMakeLists.txt" => return Some("cmake"),
        _ => {}
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "toml" => "toml",
        "md" | "markdown" => "markdown",
        "json" | "jsonc" => "json",
        "py" | "pyi" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" => "typescript",
        "tsx" => "tsx",
        "sh" | "bash" | "zsh" => "bash",
        "yml" | "yaml" => "yaml",
        "css" | "scss" => "css",
        "html" | "htm" => "html",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        "diff" | "patch" => "diff",
        _ => return None,
    })
}

fn by_shebang(line: &str) -> Option<&'static str> {
    let rest = line.strip_prefix("#!")?;
    let mut words = rest.split_whitespace();
    let mut prog = words.next()?.rsplit('/').next()?;
    if prog == "env" {
        prog = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
    }
    if prog.starts_with("python") {
        Some("python")
    } else if prog.starts_with("node") {
        Some("javascript")
    } else if matches!(prog, "bash" | "sh" | "zsh") {
        Some("bash")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_path(p: &str) -> &'static str {
        language_for(Path::new(p), None)
    }

    #[test]
    fn language_by_extension_and_shebang() {
        assert_eq!(language_for(Path::new("a.rs"), None), "rust");
        assert_eq!(language_for(Path::new("Makefile"), None), "make");
        assert_eq!(
            language_for(Path::new("run"), Some("#!/usr/bin/env bash")),
            "bash"
        );
        assert_eq!(language_for(Path::new("x.unknown"), None), "text");
    }

    #[test]
    fn mapping_table() {
        for (p, l) in [
            ("a.toml", "toml"),
            ("a.md", "markdown"),
            ("a.markdown", "markdown"),
            ("a.json", "json"),
            ("a.jsonc", "json"),
            ("a.py", "python"),
            ("a.pyi", "python"),
            ("a.js", "javascript"),
            ("a.mjs", "javascript"),
            ("a.cjs", "javascript"),
            ("a.ts", "typescript"),
            ("a.tsx", "tsx"),
            ("a.sh", "bash"),
            ("a.bash", "bash"),
            ("a.zsh", "bash"),
            ("a.yml", "yaml"),
            ("a.yaml", "yaml"),
            ("a.css", "css"),
            ("a.scss", "css"),
            ("a.html", "html"),
            ("a.htm", "html"),
            ("a.go", "go"),
            ("a.c", "c"),
            ("a.h", "c"),
            ("a.cc", "cpp"),
            ("a.cpp", "cpp"),
            ("a.cxx", "cpp"),
            ("a.hpp", "cpp"),
            ("a.diff", "diff"),
            ("a.patch", "diff"),
            ("makefile", "make"),
            ("GNUmakefile", "make"),
            ("CMakeLists.txt", "cmake"),
            ("Dockerfile", "text"),
            ("noext", "text"),
        ] {
            assert_eq!(by_path(p), l, "{p}");
        }
    }

    #[test]
    fn extension_is_case_insensitive() {
        assert_eq!(by_path("MAIN.RS"), "rust");
        assert_eq!(by_path("a.Json"), "json");
    }

    #[test]
    fn shebang_rules() {
        let sb = |s| language_for(Path::new("script"), Some(s));
        assert_eq!(sb("#!/bin/sh"), "bash");
        assert_eq!(sb("#!/bin/zsh"), "bash");
        assert_eq!(sb("#!/usr/bin/env python3"), "python");
        assert_eq!(sb("#!/usr/bin/python"), "python");
        assert_eq!(sb("#!/usr/bin/env node"), "javascript");
        assert_eq!(sb("#!/usr/bin/env ruby"), "text");
        assert_eq!(sb("not a shebang bash"), "text");
    }

    #[test]
    fn leading_bom_is_ignored_for_shebang() {
        assert_eq!(
            language_for(Path::new("run"), Some("\u{feff}#!/bin/bash")),
            "bash"
        );
    }

    #[test]
    fn extension_wins_over_shebang() {
        assert_eq!(language_for(Path::new("a.rs"), Some("#!/bin/bash")), "rust");
    }
}
