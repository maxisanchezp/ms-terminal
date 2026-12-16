//! Grammars shared by the editor, minimap and syntax diagnostics.
use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};

pub(crate) fn register() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(install);
}

fn install() {
    let registry = LanguageRegistry::singleton();
    // TypeScript ships only the captures it adds to JavaScript. JSX tags
    // and attributes also live in a separate upstream query.
    let js = registry.language("javascript").unwrap();
    for name in ["javascript", "jsx", "typescript", "tsx"] {
        let mut config = registry.language(name).unwrap_or_else(|| js.clone());
        config.name = name.into();
        // GPUI keeps the first capture for an identical byte range.
        let mut query = String::new();
        if name != "typescript" {
            query.push_str(tree_sitter_javascript::JSX_HIGHLIGHT_QUERY);
            query.push_str(
                r#"
                (jsx_opening_element (identifier) @constructor)
                (jsx_closing_element (identifier) @constructor)
                (jsx_self_closing_element (identifier) @constructor)
            "#,
            );
        }
        if matches!(name, "typescript" | "tsx") {
            query.push_str(&config.highlights);
            query.push('\n');
        }
        query.push_str(&js.highlights);
        config.highlights = query.into();
        registry.register(name, &config);
    }

    // GPUI 0.11 registers these parsers with empty highlight queries.
    for (name, query) in [
        ("csharp", tree_sitter_c_sharp::HIGHLIGHTS_QUERY),
        ("swift", tree_sitter_swift::HIGHLIGHTS_QUERY),
        ("cmake", tree_sitter_cmake::HIGHLIGHTS_QUERY),
        ("graphql", include_str!("queries/graphql.scm")),
        ("proto", include_str!("queries/proto.scm")),
    ] {
        let mut config = registry.language(name).unwrap();
        config.highlights = query.into();
        registry.register(name, &config);
    }

    let add = |name: &'static str, grammar, query: &str| {
        registry.register(
            name,
            &GrammarConfig::new(name, grammar, vec![], query, "", ""),
        );
    };
    macro_rules! grammar {
        ($name:literal, $parser:ident) => {
            add($name, $parser::LANGUAGE.into(), $parser::HIGHLIGHTS_QUERY);
        };
    }
    grammar!("asm", tree_sitter_asm);
    grammar!("clojure", tree_sitter_clojure_orchard);
    grammar!("erlang", tree_sitter_erlang);
    grammar!("fortran", tree_sitter_fortran);
    add(
        "solidity",
        tree_sitter_solidity::LANGUAGE.into(),
        // Solidity 1.2.13 puts a trailing anchor outside the expression node.
        &tree_sitter_solidity::HIGHLIGHT_QUERY.replace(
            "((expression(identifier)) @type .)",
            "(expression (identifier) @type)",
        ),
    );
    add(
        "ocaml",
        tree_sitter_ocaml::LANGUAGE_OCAML.into(),
        tree_sitter_ocaml::HIGHLIGHTS_QUERY,
    );
    add(
        "latex",
        tree_sitter_latex::LANGUAGE.into(),
        include_str!("queries/latex.scm"),
    );
    add(
        "groovy",
        tree_sitter_groovy::LANGUAGE.into(),
        include_str!("queries/groovy.scm"),
    );
    grammar!("dart", tree_sitter_dart);
    grammar!("dockerfile", tree_sitter_containerfile);
    grammar!("gitignore", konomanoasa_tree_sitter_gitignore);
    grammar!("gomod", tree_sitter_gomod_orchard);
    grammar!("haskell", tree_sitter_haskell);
    grammar!("ini", tree_sitter_ini);
    grammar!("json5", tree_sitter_json5_orchard);
    grammar!("nix", tree_sitter_nix);
    grammar!("objc", tree_sitter_objc);
    add(
        "perl",
        tree_sitter_perl::LANGUAGE.into(),
        include_str!("queries/perl.scm"),
    );
    grammar!("powershell", tree_sitter_powershell);
    grammar!("properties", tree_sitter_properties);
    grammar!("r", tree_sitter_r);
    add(
        "fish",
        tree_sitter_fish::language(),
        tree_sitter_fish::HIGHLIGHTS_QUERY,
    );
    add(
        "scss",
        tree_sitter_scss::language(),
        tree_sitter_scss::HIGHLIGHTS_QUERY,
    );
    add(
        "xml",
        tree_sitter_xml::LANGUAGE_XML.into(),
        tree_sitter_xml::XML_HIGHLIGHT_QUERY,
    );
    add(
        "dtd",
        tree_sitter_xml::LANGUAGE_DTD.into(),
        tree_sitter_xml::DTD_HIGHLIGHT_QUERY,
    );
    add(
        "hcl",
        tree_sitter_hcl::LANGUAGE.into(),
        include_str!("queries/hcl.scm"),
    );
    add(
        "nginx",
        tree_sitter_nginx::LANGUAGE.into(),
        include_str!("queries/nginx.scm"),
    );
    add(
        "julia",
        tree_sitter_julia::LANGUAGE.into(),
        include_str!("queries/julia.scm"),
    );
    registry.register(
        "vue",
        &GrammarConfig::new(
            "vue",
            tree_sitter_vue_updated::language(),
            vec![
                "javascript".into(),
                "typescript".into(),
                "tsx".into(),
                "css".into(),
                "scss".into(),
            ],
            tree_sitter_vue_updated::HIGHLIGHTS_QUERY,
            tree_sitter_vue_updated::INJECTIONS_QUERY,
            "",
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::StreamingIterator;

    #[test]
    fn registered_queries_compile() {
        register();
        let registry = LanguageRegistry::singleton();
        for name in registry.languages() {
            if name == "text" {
                continue;
            }
            let config = registry.language(&name).unwrap();
            assert!(!config.highlights.trim().is_empty(), "{name}");
            let highlighter = gpui_kit::component::highlighter::SyntaxHighlighter::new(&name);
            assert_eq!(
                highlighter.language(),
                &name,
                "{name} fell back to plain text"
            );
        }
    }

    #[test]
    fn highlight_examples() {
        register();
        for (file, source, expected) in [
            ("App.jsx", "const A = () => <div title=\"ok\" />;", "tag"),
            (
                "App.tsx",
                "const A = () => <div title=\"ok\" />;",
                "attribute",
            ),
            ("Dockerfile", "FROM alpine\n", "keyword"),
            ("main.tf", "resource \"example\" \"demo\" {}\n", "keyword"),
            (".env.local", "HOST=localhost\n", "property"),
            (".editorconfig", "[*]\nindent_size = 4\n", "property"),
            ("app.vue", "<template><div>Hello</div></template>", "tag"),
        ] {
            let name = ms_files::language_for(file.as_ref(), None);
            let config = LanguageRegistry::singleton().language(name).unwrap();
            let grammar = config.language.unwrap();
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(&grammar).unwrap();
            let tree = parser.parse(source, None).unwrap();
            assert!(
                !tree.root_node().has_error(),
                "{file}: {}",
                tree.root_node().to_sexp()
            );
            let query = tree_sitter::Query::new(&grammar, &config.highlights).unwrap();
            let mut cursor = tree_sitter::QueryCursor::new();
            let mut captures = cursor.captures(&query, tree.root_node(), source.as_bytes());
            let mut names = Vec::new();
            while let Some((m, i)) = captures.next() {
                names.push(query.capture_names()[m.captures[*i].index as usize]);
            }
            assert!(names.contains(&expected), "{file}: {names:?}");
        }
    }
}
