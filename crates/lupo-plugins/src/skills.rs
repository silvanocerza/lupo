//! `builtin:skills`: Agent Skills advertised to the model, loaded on demand.
//!
//! Skills are directories containing `SKILL.md` (see [`crate::skill`]). The
//! plugin (a) advertises each skill's name and description in the system prompt
//! (unless the skill sets `disable-model-invocation`), (b) registers a `skill`
//! tool the model calls to load a skill's instructions, and (c) registers a
//! `/skill:<name>` command so the user can load one explicitly.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use lupo_core::ToolDefinition;
use lupo_tools::{Tool, ToolContext, ToolResult};
use serde_json::{Value, json};

use crate::bus::{Decision, EventHandler};
use crate::command::Command;
use crate::event::Event;
use crate::frontmatter::Frontmatter;
use crate::plugin::{Plugin, PluginApi, PluginResult};
use crate::skill::{Skill, load_skills};

/// The `builtin:skills` plugin.
pub struct SkillsPlugin {
    roots: Vec<PathBuf>,
}

impl SkillsPlugin {
    /// Discover skills under `roots`; later roots override earlier ones by name.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    fn load(&self) -> Vec<Loaded> {
        let mut by_name: BTreeMap<String, Loaded> = BTreeMap::new();
        for root in &self.roots {
            for skill in load_skills(root) {
                let instructions = instructions(&skill);
                by_name.insert(
                    skill.name.clone(),
                    Loaded {
                        skill,
                        instructions,
                    },
                );
            }
        }
        by_name.into_values().collect()
    }
}

#[async_trait]
impl Plugin for SkillsPlugin {
    fn name(&self) -> &str {
        "skills"
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        let skills = Arc::new(self.load());
        api.register_tool(Arc::new(SkillTool {
            skills: skills.clone(),
        }));
        api.on(Arc::new(SkillListing {
            skills: skills.clone(),
        }));
        for loaded in skills.iter() {
            api.register_command(Command {
                name: format!("skill:{}", loaded.skill.name),
                description: loaded.skill.description.clone(),
                argument_hint: None,
                arguments: loaded.skill.arguments.clone(),
                body: loaded.instructions.clone(),
                path: loaded.skill.path.clone(),
            });
        }
        Ok(())
    }
}

/// A discovered skill and its instructions (the `SKILL.md` body).
struct Loaded {
    skill: Skill,
    instructions: String,
}

/// The instructions in a skill's `SKILL.md` (its body, past any frontmatter).
fn instructions(skill: &Skill) -> String {
    match std::fs::read_to_string(&skill.path) {
        Ok(contents) => match Frontmatter::parse(&contents) {
            Ok(frontmatter) => frontmatter.body.trim().to_string(),
            Err(_) => contents.trim().to_string(),
        },
        Err(err) => {
            tracing::warn!(path = %skill.path.display(), error = %err, "failed to read skill");
            String::new()
        }
    }
}

/// The `skill` tool: load a skill's instructions by name.
struct SkillTool {
    skills: Arc<Vec<Loaded>>,
}

#[async_trait]
impl Tool for SkillTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "skill",
            "Load the full instructions for a named skill before starting a task it covers.",
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "The skill name." },
                    "arguments": { "type": "string", "description": "Optional text to substitute for $ARGUMENTS in the instructions." }
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, arguments: &Value, _context: &ToolContext) -> ToolResult {
        let name = arguments.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(loaded) = self.skills.iter().find(|loaded| loaded.skill.name == name) else {
            let available: Vec<&str> = self
                .skills
                .iter()
                .map(|loaded| loaded.skill.name.as_str())
                .collect();
            return ToolResult::error(format!(
                "unknown skill `{name}`; available: {}",
                available.join(", ")
            ));
        };
        let args = arguments
            .get("arguments")
            .and_then(Value::as_str)
            .unwrap_or("");
        let body = lupo_core::substitute(&loaded.instructions, args, &loaded.skill.arguments);
        if body.trim().is_empty() {
            return ToolResult::text(format!("skill `{name}` has no instructions"));
        }
        ToolResult::text(body)
    }
}

/// Advertise the available skills in the system prompt.
struct SkillListing {
    skills: Arc<Vec<Loaded>>,
}

#[async_trait]
impl EventHandler for SkillListing {
    fn accepts(&self, event: &Event) -> bool {
        matches!(event, Event::BeforeAgentStart(_))
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        let Event::BeforeAgentStart(start) = event else {
            return Decision::Continue;
        };
        let listed: Vec<&Loaded> = self
            .skills
            .iter()
            .filter(|loaded| !loaded.skill.disable_model_invocation)
            .collect();
        if listed.is_empty() {
            return Decision::Continue;
        }

        let mut section = String::from(
            "The following skills are available. When a task matches a skill's \
             description, load its instructions with the `skill` tool before \
             proceeding.\n\n<available-skills>\n",
        );
        for loaded in listed {
            section.push_str("- ");
            section.push_str(&loaded.skill.name);
            section.push_str(": ");
            section.push_str(&loaded.skill.description);
            section.push('\n');
        }
        section.push_str("</available-skills>");

        let mut system = start.system.take().unwrap_or_default();
        system.push_str("\n\n");
        system.push_str(&section);
        start.system = Some(system);
        Decision::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &std::path::Path, name: &str, description: &str, body: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n{body}\n"),
        )
        .unwrap();
    }

    async fn plugin(root: &std::path::Path) -> PluginApi {
        let mut api = PluginApi::new(
            "skills",
            "builtin:skills",
            Arc::new(lupo_tools::ToolRegistry::new()),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        SkillsPlugin::new(vec![root.to_path_buf()])
            .init(&mut api)
            .await
            .unwrap();
        api
    }

    fn before_agent_start(system: &str) -> Event {
        Event::BeforeAgentStart(crate::event::BeforeAgentStart {
            system: Some(system.into()),
            messages: Vec::new(),
        })
    }

    #[tokio::test]
    async fn registers_a_tool_a_listing_and_commands() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "pdf", "Work with PDFs", "Use pdfplumber.");
        let api = plugin(dir.path()).await;
        let tools = api.tools();
        let (handlers, _, commands) = api.into_parts();

        let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["skill:pdf"]);

        let tool = tools.get("skill").unwrap();
        let result = tool
            .execute(&json!({ "name": "pdf" }), &ToolContext::new("."))
            .await;
        assert!(!result.is_error);
        assert!(
            result.content[0]
                .as_text()
                .unwrap()
                .contains("Use pdfplumber.")
        );

        let handler = handlers.first().unwrap();
        let mut event = before_agent_start("base");
        handler.handle(&mut event).await;
        let Event::BeforeAgentStart(start) = event else {
            panic!("wrong event");
        };
        let system = start.system.unwrap();
        assert!(system.starts_with("base"));
        assert!(system.contains("- pdf: Work with PDFs"));
    }

    #[tokio::test]
    async fn hides_model_disabled_skills_from_the_listing() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("secret");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: secret\ndescription: Hidden\ndisable-model-invocation: true\n---\nshh\n",
        )
        .unwrap();

        let api = plugin(dir.path()).await;
        let (handlers, _, commands) = api.into_parts();
        assert!(commands.iter().any(|c| c.name == "skill:secret"));

        let handler = handlers.first().unwrap();
        let mut event = before_agent_start("base");
        handler.handle(&mut event).await;
        let Event::BeforeAgentStart(start) = event else {
            panic!("wrong event");
        };
        assert_eq!(start.system.as_deref(), Some("base"));
    }

    #[tokio::test]
    async fn tool_substitutes_arguments() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "fix", "Fix things", "Fix $0 in $1.");
        let api = plugin(dir.path()).await;
        let tools = api.tools();
        let tool = tools.get("skill").unwrap();

        let result = tool
            .execute(
                &json!({ "name": "fix", "arguments": "auth main" }),
                &ToolContext::new("."),
            )
            .await;
        assert_eq!(result.content[0].as_text().unwrap(), "Fix auth in main.");
    }
}
