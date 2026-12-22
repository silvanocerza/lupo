mod logging;

use std::sync::Arc;

use color_eyre::eyre::{Result, eyre};
use lupo_agent::{Agent, AgentEvent, NoTools};
use lupo_core::{ContentBlock, Message, Model, Paths, Settings, UserMessage, now_millis};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install()?;

    let paths = Paths::discover();

    // Logging is best-effort: a bad log path must not prevent the app from
    // starting. Without a logger, `tracing` calls become no-ops.
    let _logging = match logging::init(&paths.log_file()) {
        Ok(guard) => Some(guard),
        Err(err) => {
            eprintln!("lupo: logging disabled: {err}");
            None
        }
    };
    tracing::info!(config_dir = %paths.config_dir.display(), "lupo starting");

    let project_root = std::env::current_dir().ok();
    let settings = Settings::load(&paths, project_root.as_deref())?;
    let registry = lupo_ai::registry_from_settings(&settings)?;

    let (provider_name, model_id) = settings
        .model
        .as_deref()
        .and_then(|reference| reference.split_once('/'))
        .ok_or_else(|| {
            eyre!(
                "no model configured; set `model = \"provider/model\"` in {}",
                paths.settings_file().display()
            )
        })?;
    let provider = registry.get(provider_name).ok_or_else(|| {
        eyre!(
            "provider `{provider_name}` is not configured in {}",
            paths.settings_file().display()
        )
    })?;

    let model = Model {
        provider: provider_name.to_string(),
        id: model_id.to_string(),
        name: model_id.to_string(),
        context_window: 128_000,
        max_tokens: 16_384,
        reasoning: false,
    };
    let agent = Agent::new(model, provider, Arc::new(NoTools));

    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    tokio::spawn(run_agent(agent, input_rx, event_tx));

    lupo_tui::run(input_tx, event_rx).await
}

/// Owns the agent and runs one turn per submitted message.
async fn run_agent(
    mut agent: Agent,
    mut input: UnboundedReceiver<String>,
    events: UnboundedSender<AgentEvent>,
) {
    while let Some(text) = input.recv().await {
        let message = Message::User(UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp: now_millis(),
        });
        let mut emit = |event| {
            let _ = events.send(event);
        };
        if let Err(err) = agent.run(message, &mut emit).await {
            let _ = events.send(AgentEvent::Error(err.to_string()));
            let _ = events.send(AgentEvent::Done);
        }
    }
}
