mod builtins;
mod logging;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use color_eyre::eyre::{Result, eyre};
use lupo_agent::{Agent, AgentEvent};
use lupo_ai::{CompactContext, Compactor, Provider};
use lupo_core::{ContentBlock, Message, Model, Paths, Settings, UserMessage, now_millis};
use lupo_plugins::{
    ClaudeCompatPlugin, CommandsPlugin, CompactionPlugin, Discovery, HooksPlugin, McpPlugin,
    MemoryPlugin, PermissionsPlugin, PluginRegistry, RemotePlugin, SkillsPlugin, TrustStore,
    WebPlugin,
};
use lupo_store::Store;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const HELP: &str = "\
Lupo - a coding agent.

USAGE:
    lupo [--continue | --resume <id> | --sessions | --help]

OPTIONS:
    -c, --continue      Resume the most recent session for this directory
        --resume <id>   Resume a session by id
        --sessions      List stored sessions and exit
        --import-pi <path>
                        Import a Pi session `.jsonl` file, or every `.jsonl`
                        under a directory (for example ~/.pi/agent/sessions),
                        then exit
    -h, --help          Show this help
";

/// A parsed command-line invocation.
enum Cli {
    /// Start a new session, or resume the given session id.
    Run(Option<String>),
    /// Resume the most recent session for the working directory.
    Continue,
    /// List stored sessions and exit.
    List,
    /// Import Pi session files and exit.
    Import(PathBuf),
    /// Print help and exit.
    Help,
}

fn parse_args() -> Result<Cli> {
    let mut args = std::env::args().skip(1);
    let mut resume = None;
    let mut import = None;
    let mut list = false;
    let mut continue_session = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--continue" => continue_session = true,
            "--resume" => {
                resume = Some(
                    args.next()
                        .ok_or_else(|| eyre!("--resume needs a session id"))?,
                );
            }
            "--import-pi" => {
                let path = args
                    .next()
                    .ok_or_else(|| eyre!("--import-pi needs a path"))?;
                import = Some(PathBuf::from(path));
            }
            "--sessions" => list = true,
            "-h" | "--help" => return Ok(Cli::Help),
            other => return Err(eyre!("unknown argument `{other}` (try --help)")),
        }
    }

    if list {
        Ok(Cli::List)
    } else if let Some(path) = import {
        Ok(Cli::Import(path))
    } else if let Some(id) = resume {
        Ok(Cli::Run(Some(id)))
    } else if continue_session {
        Ok(Cli::Continue)
    } else {
        Ok(Cli::Run(None))
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install()?;

    let command = parse_args()?;
    if matches!(command, Cli::Help) {
        print!("{HELP}");
        return Ok(());
    }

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

    let store = Arc::new(Store::open(&paths.sessions_db()).await?);

    if let Cli::List = command {
        for session in store.list_sessions().await? {
            println!(
                "{}\t{}\t{}\t{}",
                session.id,
                session.updated_at,
                session.cwd,
                session.name.unwrap_or_default()
            );
        }
        return Ok(());
    }

    if let Cli::Import(path) = &command {
        return import_pi_sessions(&store, path).await;
    }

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

    let tools = plugins.tools();
    let compactor = plugins.compactor();
    let bus = Arc::new(plugins.build_bus());
    let commands: Vec<lupo_tui::CommandInfo> = plugins
        .commands()
        .map(|command| lupo_tui::CommandInfo {
            name: command.name.clone(),
            description: command.description.clone(),
            argument_hint: command.argument_hint.clone(),
            arguments: command.arguments.clone(),
            kind: lupo_tui::CommandKind::Prompt {
                body: command.body.clone(),
            },
        })
        .collect();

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
    let model_label = format!("{provider_name}/{model_id}");

    let cwd = project_root.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let cwd_label = cwd.to_string_lossy().into_owned();

    let session = match command {
        Cli::Run(Some(id)) => store
            .get_session(&id)
            .await?
            .ok_or_else(|| eyre!("no session `{id}`"))?,
        Cli::Continue => store
            .list_sessions()
            .await?
            .into_iter()
            .find(|session| session.cwd == cwd_label)
            .ok_or_else(|| eyre!("no session to continue in {cwd_label}"))?,
        _ => store.create_session(&cwd_label, None).await?,
    };
    tracing::info!(session = %session.id, "session ready");

    let history = store.context(&session.id).await?;
    let executor = Arc::new(builtins::RegistryExecutor {
        registry: tools.clone(),
        cwd: cwd.clone(),
    });
    let compaction = compactor.map(|compactor| {
        // Compact before the model's window fills up: the window minus the output
        // reserve, unless a threshold is configured.
        let threshold = settings
            .compaction
            .threshold_override()
            .unwrap_or_else(|| model.context_window.saturating_sub(model.max_tokens));
        Arc::new(Compaction {
            compactor,
            provider: provider.clone(),
            model: model.clone(),
            threshold,
            keep_recent: settings.compaction.keep_recent(),
        })
    });
    let (approval_tx, approval_rx) = mpsc::unbounded_channel();
    let mut agent = Agent::new(model, provider, executor)
        .with_events(bus)
        .with_registry(tools.clone())
        .with_cwd(cwd)
        .with_messages(history.clone())
        .with_approver(Arc::new(builtins::ChannelApprover::new(approval_tx)));
    if let Some(system) = &settings.system_prompt {
        agent = agent.with_system(system.clone());
    }
    if let Some(append) = &settings.append_system_prompt {
        agent = agent.with_append_system(append.clone());
    }

    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let worker = run_agent(
        agent,
        store.clone(),
        session.id.clone(),
        input_rx,
        event_tx,
        compaction,
    );
    tokio::spawn(worker);

    lupo_tui::run(
        input_tx,
        event_rx,
        approval_rx,
        Some(model_label),
        history,
        commands,
    )
    .await
}

/// Import a Pi session file, or every `.jsonl` under a directory.
async fn import_pi_sessions(store: &Store, path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(eyre!("path does not exist: {}", path.display()));
    }
    let files = if path.is_dir() {
        jsonl_files(path)
    } else {
        vec![path.to_path_buf()]
    };
    if files.is_empty() {
        eprintln!("no .jsonl files found under {}", path.display());
        return Ok(());
    }

    let mut imported = 0usize;
    let mut entries = 0usize;
    let mut failed = 0usize;
    for file in &files {
        match store.import_pi_session(file).await {
            Ok(outcome) => {
                imported += 1;
                entries += outcome.entries;
                println!(
                    "imported {} ({} entries) from {}",
                    outcome.session_id,
                    outcome.entries,
                    file.display()
                );
            }
            Err(err) => {
                failed += 1;
                eprintln!("skipped {}: {err}", file.display());
            }
        }
    }
    println!("imported {imported} session(s), {entries} entries; {failed} failed");
    Ok(())
}

/// Collect `*.jsonl` files under `root`, sorted.
fn jsonl_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Register built-in and discovered plugins, then apply enablement settings.
async fn load_plugins(
    paths: &Paths,
    project_root: Option<&std::path::Path>,
    settings: &Settings,
    project_trusted: bool,
) -> PluginRegistry {
    let mut plugins = PluginRegistry::new();

    let cwd = project_root
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let mut command_roots = vec![paths.config_dir.join("commands")];
    let mut skill_roots = vec![paths.config_dir.join("skills")];
    if let Some(root) = project_root {
        command_roots.push(root.join(".lupo").join("commands"));
        skill_roots.push(root.join(".lupo").join("skills"));
    }
    let builtins: [(&str, Arc<dyn lupo_plugins::Plugin>); 10] = [
        ("tools", Arc::new(builtins::ToolsPlugin)),
        (
            "memory",
            Arc::new(MemoryPlugin::new(
                cwd.clone(),
                Some(paths.config_dir.clone()),
            )),
        ),
        ("commands", Arc::new(CommandsPlugin::new(command_roots))),
        ("skills", Arc::new(SkillsPlugin::new(skill_roots))),
        ("web", Arc::new(WebPlugin::new(settings.web.clone()))),
        (
            "compaction",
            Arc::new(CompactionPlugin::new(settings.compaction.clone())),
        ),
        (
            "claude-compat",
            Arc::new(ClaudeCompatPlugin::new(
                cwd.clone(),
                paths.claude_dir(),
                paths.config_dir.clone(),
            )),
        ),
        (
            "mcp",
            Arc::new(McpPlugin::new(
                settings.mcp.clone(),
                cwd.clone(),
                paths.config_dir.clone(),
            )),
        ),
        (
            "permissions",
            Arc::new(PermissionsPlugin::new(settings.permissions.clone())),
        ),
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

    // `builtin:claude-compat` is opt-in: reading someone else's config layout
    // should never happen unless asked. It is enabled only by naming it in
    // `plugins.enabled`.
    if !settings
        .plugins
        .enabled
        .iter()
        .any(|name| name == "builtin:claude-compat")
    {
        plugins.disable("builtin:claude-compat");
    }

    plugins
}

/// Owns the agent and runs one turn per submitted message, persisting the new
/// messages after each turn.
async fn run_agent(
    mut agent: Agent,
    store: Arc<Store>,
    session: String,
    mut input: UnboundedReceiver<lupo_tui::Input>,
    events: UnboundedSender<AgentEvent>,
    compaction: Option<Arc<Compaction>>,
) {
    let mut parent = store
        .get_session(&session)
        .await
        .ok()
        .flatten()
        .and_then(|session| session.active_leaf_id);

    while let Some(input) = input.recv().await {
        let text = match input {
            lupo_tui::Input::Message(text) => text,
            lupo_tui::Input::Compact => {
                match &compaction {
                    Some(compaction) => {
                        compact(compaction, &mut agent, &store, &session, &events).await
                    }
                    None => {
                        let _ = events.send(AgentEvent::Error("compaction is not enabled".into()));
                        let _ = events.send(AgentEvent::Done);
                    }
                }
                continue;
            }
        };
        let before = agent.messages().len();
        let message = Message::User(UserMessage {
            content: vec![ContentBlock::text(text)],
            timestamp: now_millis(),
        });
        let mut emit = |event| {
            let _ = events.send(event);
        };
        let result = agent.run(message, &mut emit).await;

        // Persist whatever the turn added (the user message, the assistant
        // message, and any tool results).
        let new_messages: Vec<Message> = agent.messages()[before..].to_vec();
        for message in &new_messages {
            match store
                .append_message(&session, parent.as_deref(), message)
                .await
            {
                Ok(id) => parent = Some(id),
                Err(err) => tracing::warn!(error = %err, "failed to persist message"),
            }
        }

        if let Err(err) = result {
            let _ = events.send(AgentEvent::Error(err.to_string()));
            let _ = events.send(AgentEvent::Done);
        } else if let Some(compaction) = &compaction
            && compaction.needed(&agent)
        {
            // Compact between turns, so the persisted entries are complete.
            compact(compaction, &mut agent, &store, &session, &events).await;
        }
    }
}

/// Compact the agent's history, persist the compaction, and reload the messages.
async fn compact(
    compaction: &Compaction,
    agent: &mut Agent,
    store: &Store,
    session: &str,
    events: &UnboundedSender<AgentEvent>,
) {
    match compaction.run(agent, store, session).await {
        Ok(messages) => {
            let _ = events.send(AgentEvent::History(messages));
        }
        Err(err) => {
            let _ = events.send(AgentEvent::Error(format!("compaction failed: {err}")));
            let _ = events.send(AgentEvent::Done);
        }
    }
}

/// The session's compactor, plus the provider and model to summarize with.
struct Compaction {
    compactor: Arc<dyn Compactor>,
    provider: Arc<dyn Provider>,
    model: Model,
    threshold: u64,
    keep_recent: usize,
}

impl Compaction {
    /// Whether the history has grown past the threshold.
    fn needed(&self, agent: &Agent) -> bool {
        estimated_tokens(agent.messages()) > self.threshold
    }

    /// Summarize the older history, record it, and reload the messages.
    async fn run(
        &self,
        agent: &mut Agent,
        store: &Store,
        session: &str,
    ) -> Result<Vec<Message>, String> {
        let context = CompactContext {
            provider: self.provider.as_ref(),
            model: self.model.clone(),
            keep_recent: self.keep_recent,
        };
        let compacted = self
            .compactor
            .compact(agent.messages().to_vec(), context)
            .await
            .map_err(|err| err.to_string())?;
        store
            .compact(session, &compacted.summary, compacted.kept.len())
            .await
            .map_err(|err| err.to_string())?;
        let messages = store
            .context(session)
            .await
            .map_err(|err| err.to_string())?;
        agent.set_messages(messages.clone());
        Ok(messages)
    }
}

/// A rough token estimate: a quarter of the JSON length of the history.
fn estimated_tokens(messages: &[Message]) -> u64 {
    messages
        .iter()
        .filter_map(|message| serde_json::to_string(message).ok())
        .map(|text| text.len() as u64)
        .sum::<u64>()
        / 4
}
