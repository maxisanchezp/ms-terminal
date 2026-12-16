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
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let name = name.as_str();
    match name {
        "makefile" | "gnumakefile" | "bsdmakefile" => return Some("make"),
        "cmakelists.txt" => return Some("cmake"),
        "jenkinsfile" => return Some("groovy"),
        "go.mod" => return Some("gomod"),
        "dockerfile" | "containerfile" => return Some("dockerfile"),
        "gemfile" | "rakefile" | "guardfile" | "podfile" | "vagrantfile" | "fastfile"
        | "brewfile" => return Some("ruby"),
        ".bashrc" | ".bash_profile" | ".bash_logout" | ".profile" | ".zshrc" | ".zprofile"
        | ".zshenv" | ".zlogin" | ".envrc" | "pkgbuild" => return Some("bash"),
        ".gitignore" | ".ignore" | ".rgignore" | ".dockerignore" | ".npmignore"
        | ".prettierignore" | ".eslintignore" | ".vscodeignore" => return Some("gitignore"),
        ".gitconfig" | ".gitmodules" | ".editorconfig" | ".npmrc" | ".yarnrc" | "pip.conf"
        | "php.ini" => return Some("ini"),
        "config" if path.parent()?.ends_with(".git") || path.parent()?.ends_with("git") => {
            return Some("ini");
        }
        "nginx.conf" => return Some("nginx"),
        "cargo.lock" | "poetry.lock" | "uv.lock" | "pdm.lock" | "gopkg.lock" => {
            return Some("toml");
        }
        "composer.lock" | "pipfile.lock" | "flake.lock" | "deno.lock" | ".bowerrc"
        | ".jshintrc" | ".babelrc" | ".swcrc" | ".nycrc" => return Some("json5"),
        "config" if path.parent()?.ends_with(".cargo") => return Some("toml"),
        "pipfile" => return Some("toml"),
        ".prettierrc" | ".eslintrc" | ".stylelintrc" | ".clang-format" | ".clang-tidy"
        | "pubspec.lock" => return Some("yaml"),
        ".env" => return Some("properties"),
        _ if name.starts_with(".env.") => return Some("properties"),
        _ if name.starts_with("dockerfile.") || name.starts_with("containerfile.") => {
            return Some("dockerfile");
        }
        _ if name.starts_with("makefile.") => return Some("make"),
        _ if name.ends_with(".cmake.in") => return Some("cmake"),
        _ => {}
    }
    let (_, ext) = name.rsplit_once('.')?;
    Some(match ext {
        "asm" | "s" => "asm",
        "clj" | "cljs" | "cljc" | "edn" => "clojure",
        "erl" | "hrl" => "erlang",
        "f" | "f90" | "f95" | "f03" | "f08" | "for" => "fortran",
        "gradle" | "groovy" | "gvy" => "groovy",
        "tex" | "sty" | "cls" | "latex" => "latex",
        "ml" => "ocaml",
        "sol" => "solidity",
        "rs" => "rust",
        "toml" => "toml",
        "md" | "markdown" | "mdx" | "mdown" | "mkd" | "rmd" | "qmd" => "markdown",
        "json" | "geojson" | "topojson" | "webmanifest" | "ipynb" | "map" => "json",
        "json5" | "jsonc" | "code-workspace" | "code-snippets" => "json5",
        "py" | "pyi" | "pyw" | "pyx" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "sh" | "bash" | "zsh" | "ksh" | "bashrc" | "zshrc" => "bash",
        "fish" => "fish",
        "ps1" | "psm1" | "psd1" => "powershell",
        "yaml" | "yml" => "yaml",
        "css" => "css",
        "scss" => "scss",
        "html" | "htm" => "html",
        "xml" | "svg" | "xsl" | "xslt" | "xsd" | "xaml" | "plist" | "csproj" | "fsproj"
        | "vbproj" | "props" | "targets" | "pom" | "rss" | "atom" | "xhtml" | "ui" => "xml",
        "dtd" => "dtd",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "hh" | "ipp" | "tpp" | "inl" | "cu" | "cuh" => "cpp",
        "m" | "mm" => "objc",
        "cs" | "csx" => "csharp",
        "diff" | "patch" => "diff",
        "java" => "java",
        "kt" | "kts" | "ktm" => "kotlin",
        "scala" | "sc" | "sbt" => "scala",
        "swift" => "swift",
        "zig" | "zon" => "zig",
        "lua" => "lua",
        "rb" | "rbw" | "rake" | "gemspec" | "ru" | "podspec" => "ruby",
        "php" | "php3" | "php4" | "php5" | "php7" | "php8" | "phtml" => "php",
        "ex" | "exs" => "elixir",
        "sql" | "psql" | "ddl" | "dml" => "sql",
        "graphql" | "gql" | "graphqls" => "graphql",
        "proto" => "proto",
        "astro" => "astro",
        "ejs" => "ejs",
        "erb" => "erb",
        "vue" => "vue",
        "svelte" => "svelte",
        "dart" => "dart",
        "hs" => "haskell",
        "perl" | "pl" | "pm" | "t" => "perl",
        "jl" => "julia",
        "r" | "rprofile" => "r",
        "mk" | "mak" | "make" => "make",
        "cmake" => "cmake",
        "dockerfile" | "containerfile" => "dockerfile",
        "hcl" | "tf" | "tfvars" => "hcl",
        "nix" => "nix",
        "ini" | "cfg" | "conf" | "cnf" | "desktop" | "service" | "timer" | "socket" | "mount"
        | "target" | "path" | "network" | "link" | "netdev" | "gitconfig" | "gitmodules"
        | "editorconfig" => "ini",
        "properties" | "env" => "properties",
        "gitignore" | "dockerignore" => "gitignore",
        "nginx" => "nginx",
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
    } else {
        Some(match prog {
            "node" | "nodejs" | "bun" => "javascript",
            "deno" | "ts-node" | "ts-node-esm" => "typescript",
            "tsx" => "tsx",
            "bash" | "sh" | "zsh" | "dash" | "ksh" => "bash",
            "ruby" | "jruby" => "ruby",
            "php" => "php",
            "perl" => "perl",
            "fish" => "fish",
            "lua" | "luajit" => "lua",
            "pwsh" | "powershell" => "powershell",
            "Rscript" => "r",
            "julia" => "julia",
            "elixir" => "elixir",
            "swift" => "swift",
            "runhaskell" | "runghc" => "haskell",
            _ => return None,
        })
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
            ("a.jsonc", "json5"),
            ("a.py", "python"),
            ("a.pyi", "python"),
            ("a.js", "javascript"),
            ("a.mjs", "javascript"),
            ("a.cjs", "javascript"),
            ("a.ts", "typescript"),
            ("a.tsx", "tsx"),
            ("App.JSX", "jsx"),
            ("Dockerfile.dev", "dockerfile"),
            (".env.production.local", "properties"),
            (".git/config", "ini"),
            ("go.mod", "gomod"),
            ("Cargo.lock", "toml"),
            ("main.tf", "hcl"),
            ("App.vue", "vue"),
            (".editorconfig", "ini"),
            (".gitignore", "gitignore"),
            ("config.fish", "fish"),
            ("schema.graphql", "graphql"),
            ("a.sh", "bash"),
            ("a.bash", "bash"),
            ("a.zsh", "bash"),
            ("a.yml", "yaml"),
            ("a.yaml", "yaml"),
            ("a.css", "css"),
            ("a.scss", "scss"),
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
            ("Dockerfile", "dockerfile"),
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
        assert_eq!(sb("#!/usr/bin/env ruby"), "ruby");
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
