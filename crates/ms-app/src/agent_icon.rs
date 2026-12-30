//! The logo of the agent running in a terminal tab.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use ms_term_core::Agent;

/// The embedded image for an agent's logo, drawn for a light or dark theme.
fn path(agent: Agent, light: bool) -> &'static str {
    let (dark_path, light_path) = match agent {
        Agent::ClaudeCode => return "material-icons/claude.png",
        Agent::Codex => return "agent-icons/codex.png",
        Agent::Gemini => return "material-icons/gemini-ai.png",
        Agent::Antigravity => return "agent-icons/antigravity.png",
        Agent::OpenCode => (
            "material-icons/opencode.png",
            "material-icons/opencode_light.png",
        ),
        Agent::Copilot => (
            "material-icons/copilot.png",
            "material-icons/copilot_light.png",
        ),
        Agent::Cursor => (
            "material-icons/cursor.png",
            "material-icons/cursor_light.png",
        ),
    };
    if light { light_path } else { dark_path }
}

pub fn agent(agent: Agent, cx: &App) -> Img {
    let path: SharedString = path(agent, !cx.theme().is_dark()).into();
    img(ImageSource::Resource(Resource::Embedded(path)))
        .size(px(14.))
        .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn every_agent_logo_is_an_embedded_png_in_both_themes() {
        for agent in [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Gemini,
            Agent::OpenCode,
            Agent::Copilot,
            Agent::Cursor,
            Agent::Antigravity,
        ] {
            for light in [false, true] {
                let path = path(agent, light);
                let image = crate::file_icon::Assets.load(path).unwrap();
                assert!(
                    image.is_some_and(|image| image.starts_with(b"\x89PNG\r\n\x1a\n")),
                    "{agent:?} light={light}: {path}"
                );
            }
        }
    }
}
