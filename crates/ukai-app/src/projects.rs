//! Projects as the app sees them: the registry from `ukai-core` plus each
//! project's loaded configuration (user `config.toml` layered with its
//! `ukai.toml`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use dioxus::prelude::*;
use ukai_acp::{PaneWorkspace, WorkspaceScope};
use ukai_config::{AgentSpec, Config};
use ukai_core::branch::SessionBranches;
use ukai_core::sidebar::Folds;
use ukai_core::state::AppState;
use ukai_core::{Layout, PaneId, ProjectId, Projects, ReportSource};

use crate::agent_pane::Sessions;
use crate::gateways::{GatewayListings, list_gateways};
use crate::knowledge::KnowledgeListings;
use crate::layout::Drag;
use crate::ports::PortListings;
use crate::remote_reports::Listings;
use crate::schedules::ScheduleListings;

/// Locations resolved at startup.
#[derive(Debug, Clone, PartialEq)]
pub struct Paths {
    /// `~/.config/ukai/config.toml`, shared by every project.
    pub user_config: Option<PathBuf>,
    /// `~/.local/state/ukai/state.json`.
    pub state_file: Option<PathBuf>,
}

/// Each project's configuration, or the error that kept it from loading.
pub type Configs = Signal<HashMap<ProjectId, Result<Config, String>>>;

/// The app-wide state, provided as one context so helpers take a single,
/// copyable argument.
#[derive(Clone, Copy, PartialEq)]
pub struct AppSignals {
    pub projects: Signal<Projects>,
    pub configs: Configs,
    /// What each project's gateways last listed of their agents, kept by
    /// [`crate::gateways::list_gateways`].
    pub gateways: GatewayListings,
    pub layout: Signal<Layout>,
    pub sessions: Sessions,
    /// What each gateway workspace last listed, kept by
    /// [`crate::remote_reports::Follow`].
    pub reports: Listings,
    /// What each gateway workspace last listed of its ports, kept by
    /// [`crate::ports::FollowPorts`].
    pub ports: PortListings,
    /// What each project's gateway agents last listed of their schedules,
    /// kept by [`crate::schedules::FollowSchedules`].
    pub schedules: ScheduleListings,
    /// What each project's gateway agents last listed of their notes, kept
    /// by [`crate::knowledge::FollowKnowledge`].
    pub knowledge: KnowledgeListings,
    /// What of the sidebar's tree is folded.
    pub folds: Signal<Folds>,
    /// Which of the sidebar's columns are hidden.
    pub sidebar_hidden: Signal<ukai_core::sidebar::Hidden>,
    /// The branch each session last worked on (`crate::agent_pane::branch`).
    pub branches: Signal<SessionBranches>,
    /// Whether the command palette is open.
    pub palette: Signal<bool>,
    /// A pane boundary or pane the user is dragging.
    pub drag: Signal<Option<Drag>>,
    /// The names of the gateway schedules the app has listed, for pane titles.
    pub schedule_names: Signal<HashMap<String, String>>,
    /// Bumped after a schedule changes, so its listings read it again.
    pub schedule_revision: Signal<u64>,
    /// Bumped after a note changes, so the knowledge listings read it again.
    pub knowledge_revision: Signal<u64>,
    /// The note panes with a draft, which opening another note leaves alone.
    pub editing_notes: Signal<HashSet<PaneId>>,
    /// Every terminal pane's shell.
    pub terminals: crate::terminal_pane::Terminals,
    /// What each secretary last listed of the running workspaces, kept by
    /// [`crate::secretary::FollowSecretaries`].
    pub secretaries: crate::secretary::Overviews,
    /// What each checkout last listed of its flow runs, kept by
    /// [`crate::flows::FollowFlows`].
    pub flows: crate::flows::FlowListings,
    /// What the flow panes have read of their runs.
    pub flow_runs: crate::flows::FlowRuns,
}

impl AppSignals {
    /// The app's state as it starts, from what was saved.
    pub fn new(state: AppState, configs: HashMap<ProjectId, Result<Config, String>>) -> Self {
        // Owned by the root scope, where a session's own signals are made
        // too (which a `Lease` frees, in `agent_pane`): the tasks
        // that follow sessions run there (`spawn_forever`), and a signal
        // used above its owner is warned about at every use in a dev build,
        // which for a transcript is every chunk.
        fn root<T: 'static>(value: T) -> Signal<T> {
            Signal::new_in_scope(value, ScopeId::ROOT)
        }
        Self {
            projects: root(state.projects),
            configs: root(configs),
            gateways: root(HashMap::new()),
            layout: root(state.layout),
            sessions: root(HashMap::new()),
            reports: root(HashMap::new()),
            ports: root(HashMap::new()),
            schedules: root(HashMap::new()),
            knowledge: root(HashMap::new()),
            folds: root(state.sidebar),
            sidebar_hidden: root(state.sidebar_hidden),
            branches: root(state.branches),
            palette: root(false),
            drag: root(None),
            schedule_names: root(HashMap::new()),
            schedule_revision: root(0),
            knowledge_revision: root(0),
            editing_notes: root(HashSet::new()),
            terminals: root(HashMap::new()),
            secretaries: root(HashMap::new()),
            flows: root(HashMap::new()),
            flow_runs: root(HashMap::new()),
        }
    }

    /// Whether something of the DOM is drawn over the panes, so the native
    /// views of reports and browser panes hide.
    pub fn covered(&self) -> bool {
        (self.palette)() || self.drag.read().as_ref().is_some_and(Drag::covers)
    }
}

/// What a session needs from its project.
pub struct ProjectContext {
    pub root: PathBuf,
    pub config: Config,
}

pub fn load_config(paths: &Paths, root: &Path) -> Result<Config, String> {
    ukai_config::load_layered(paths.user_config.as_deref(), root).map_err(|e| e.to_string())
}

pub fn project_context(
    projects: &Projects,
    configs: &HashMap<ProjectId, Result<Config, String>>,
    id: &ProjectId,
) -> Result<ProjectContext, String> {
    let project = projects
        .get(id)
        .ok_or_else(|| format!("project {id} is no longer open"))?;
    let config = configs
        .get(id)
        .cloned()
        .unwrap_or_else(|| Err(format!("configuration of {} is not loaded", project.name())))?;
    Ok(ProjectContext {
        root: project.root.clone(),
        config,
    })
}

/// Whether `agent` of `project` is a gateway's, working in a pod.
pub fn is_gateway_agent(
    configs: &HashMap<ProjectId, Result<Config, String>>,
    project: &ProjectId,
    agent: &str,
) -> bool {
    matches!(
        configs.get(project),
        Some(Ok(config)) if matches!(config.agent(agent), Some(AgentSpec::Gateway { .. }))
    )
}

/// Whether `agent` of `project` is a process on this machine, which ends
/// with its connection.
pub fn is_local_agent(
    configs: &HashMap<ProjectId, Result<Config, String>>,
    project: &ProjectId,
    agent: &str,
) -> bool {
    matches!(
        configs.get(project),
        Some(Ok(config)) if matches!(config.agent(agent), Some(AgentSpec::Stdio { .. }))
    )
}

/// What `place` names in `project`: `local` makes it of the project's own
/// folder, and `remote` of a gateway agent's workspace, from the agent's
/// declaration, the workspace, and the project's folder; `remote` has
/// nothing for an agent that is no gateway's.
pub fn at_place<T, E: std::fmt::Display>(
    app: AppSignals,
    project: &ProjectId,
    place: &ReportSource,
    local: impl FnOnce(PathBuf) -> Result<T, String>,
    remote: impl FnOnce(&AgentSpec, &PaneWorkspace, &Path) -> Result<Option<T>, E>,
) -> Result<T, String> {
    let context = project_context(&app.projects.peek(), &app.configs.peek(), project)?;
    let ReportSource::Agent { agent, workspace } = place else {
        return local(context.root);
    };
    let spec = context
        .config
        .agent(agent)
        .ok_or_else(|| format!("agent `{agent}` is not declared anymore"))?;
    // A place names the shared workspace by leaving the key out.
    let workspace = workspace.clone().unwrap_or(PaneWorkspace {
        key: String::new(),
        scope: WorkspaceScope::Shared,
    });
    remote(&spec, &workspace, &context.root)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("agent `{agent}` names no gateway agent"))
}

/// Register `root` as a project (or select it if already registered) and
/// load its configuration.
pub fn add_project(paths: &Paths, app: AppSignals, root: &Path) {
    let AppSignals {
        mut projects,
        mut configs,
        ..
    } = app;
    let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let id = projects.write().add(&root);
    configs
        .write()
        .insert(id.clone(), load_config(paths, &root));
    list_gateways(app, &id);
}

/// Re-read a project's configuration files.
pub fn reload_project(paths: &Paths, app: AppSignals, id: &ProjectId) {
    let AppSignals {
        projects,
        mut configs,
        ..
    } = app;
    let Some(root) = projects.peek().get(id).map(|p| p.root.clone()) else {
        return;
    };
    configs
        .write()
        .insert(id.clone(), load_config(paths, &root));
    list_gateways(app, id);
}

/// Forget a project, closing its panes and ending their sessions.
pub fn remove_project(app: AppSignals, id: &ProjectId) {
    let AppSignals {
        mut projects,
        mut configs,
        mut gateways,
        mut layout,
        mut sessions,
        mut folds,
        mut branches,
        ..
    } = app;
    let panes: Vec<_> = layout
        .peek()
        .contents()
        .filter(|(_, content)| content.project() == Some(id))
        .map(|(pane, _)| pane)
        .collect();
    {
        let mut layout = layout.write();
        let mut sessions = sessions.write();
        for pane in panes {
            layout.close_pane(pane);
            sessions.remove(&pane);
        }
    }
    projects.write().remove(id);
    configs.write().remove(id);
    gateways.write().remove(id);
    folds.write().forget(id);
    branches.write().retain_projects(|project| project != id);
}

/// Ask for a folder with the native dialog and open it as a project.
pub fn pick_and_add_project(paths: Paths, app: AppSignals) {
    spawn(async move {
        if let Some(folder) = rfd::AsyncFileDialog::new()
            .set_title("Open project")
            .pick_folder()
            .await
        {
            add_project(&paths, app, folder.path());
        }
    });
}
