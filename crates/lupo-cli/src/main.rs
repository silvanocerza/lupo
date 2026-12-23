mod builtins;
mod logging;

use std::sync::Arc;

use color_eyre::eyre::{Result, eyre};
use lupo_agent::{Agent, AgentEvent};
use lupo_core::{ContentBlock, Message, Model, Paths, Settings, UserMessage, now_millis};
use lupo_plugins::{Discovery, HooksPlugin, PluginRegistry, RemotePlugin, TrustStore};
use lupo_tools::ToolRegistry;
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

    let mut providers = lupo_ai::registry_from_settings(&settings)?;

    // Project-local plugins load only when the project is already trusted.
    let trust = TrustStore::load(paths.trust_file())?;
    let project_trusted = project_root
        .as_deref()
        .is_some_and(|root| trust.is_trusted(root));

    let plugins = load_plugins(&paths, project_root.as_deref(), &settings, project_trusted).await;
    for provider in plugins.providers() {
        providers.register(provider.clone());
    }

    let mut tools = ToolRegistry::new();
    for tool in plugins.tools() {
        tools.register(tool.clone());
    }
    let definitions = tools.definitions();
    let bus = Arc::new(plugins.build_bus());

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
    let provider = providers.get(provider_name).ok_or_else(|| {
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

    let cwd = project_root.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let executor = Arc::new(builtins::RegistryExecutor {
        registry: Arc::new(tools),
        cwd: cwd.clone(),
    });
    let mut agent = Agent::new(model, provider, executor)
        .with_events(bus)
        .with_tools(definitions)
        .with_cwd(cwd);
    if let Some(system) = &settings.system_prompt {
        agent = agent.with_system(system.clone());
    }
    if let Some(append) = &settings.append_system_prompt {
        agent = agent.with_append_system(append.clone());
    }

    let model_label = format!("{provider_name}/{model_id}");
    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    tokio::spawn(run_agent(agent, input_rx, event_tx));

    lupo_tui::run(input_tx, event_rx, Some(model_label)).await
}

/// Register built-in and discovered plugins, then apply enablement settings.
async fn load_plugins(
    paths: &Paths,
    project_root: Option<&std::path::Path>,
    settings: &Settings,
    project_trusted: bool,
) -> PluginRegistry {
    let mut plugins = PluginRegistry::new();

    let builtins: [(&str, Arc<dyn lupo_plugins::Plugin>); 2] = [
        ("tools", Arc::new(builtins::ToolsPlugin)),
        ("hooks", Arc::new(HooksPlugin::new(settings.hooks.clone()))),
    ];
    for (name, plugin) in builtins {
        if let Err(err) = plugins.register(plugin, true).await {
            tracing::warn!(plugin = %name, error = %err, "failed to register builtin plugin");
        }
    }

    let discovery = Discovery::new(paths, project_root, settings, project_trusted);
    for found in discovery.discover() {
        if let Some(spec) = &found.manifest.command {
            match RemotePlugin::spawn(found.name.clone(), spec).await {
                Ok(plugin) => {
                    if let Err(err) = plugins.register(Arc::new(plugin), false).await {
                        tracing::warn!(plugin = %found.name, error = %err, "failed to register plugin");
                    }
                }
                Err(err) => {
                    tracing::warn!(plugin = %found.name, error = %err, "failed to start plugin");
                }
            }
        } else if found.manifest.native.is_some() {
            tracing::warn!(plugin = %found.name, "compiled-in plugin manifests are not wired yet");
        } else {
            tracing::debug!(plugin = %found.name, "declarative plugin has no entry point yet");
        }
    }

    // `plugins.enabled`, when set, acts as an allowlist; `plugins.disabled`
    // always wins.
    let names: Vec<String> = plugins.names().collect();
    if !settings.plugins.enabled.is_empty() {
        for name in &names {
            if !settings
                .plugins
                .enabled
                .iter()
                .any(|enabled| enabled == name)
            {
                plugins.disable(name);
            }
        }
    }
    for name in &settings.plugins.disabled {
        plugins.disable(name);
    }

    plugins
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
