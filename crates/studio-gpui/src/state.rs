//! Toolkit-agnostic studio state: an `Entity<StudioState>` carrying what the
//! former egui `StudioApp` held (minus its egui widgets), plus `spawn_drains` —
//! the event-driven wake-ups that replaced the former 50 ms pump: net/runner
//! events and async scan/status results update state directly, and timers
//! exist only for genuinely periodic duties (connection refresh cadence,
//! reconnect back-off, MCP child supervision).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity};
use serde_json::Value;

use deerpunk_studio::ansi::Stream;
use deerpunk_studio::assets::{self, ScanResult};
use deerpunk_studio::config::StudioConfig;
use deerpunk_studio::gameinfo::GameInfo;
use deerpunk_studio::mcp::{McpManager, fetch_status};
use deerpunk_studio::net::{ConnState, NetClient, NetCmd, NetEvent};
use deerpunk_studio::profiles::Profiles;
use deerpunk_studio::project::Project;
use deerpunk_studio::protocol;
use deerpunk_studio::runner::{self, RunState, Runner, Step, StepState};
use deerpunk_studio::scenarios::{Scenario, load_scenarios, save_scenarios};

const RECONNECT_DELAY: Duration = Duration::from_secs(1);
/// MCP child supervision cadence: respawn/adopt checks. The only periodic
/// timer that exists even with nothing connected — 0.5 Hz, no notify unless
/// something actually changed.
const MCP_WATCHDOG: Duration = Duration::from_secs(2);
/// Refresh cadence while disconnected: just re-check the connection state,
/// no RPC, no notify.
const IDLE_HEARTBEAT: Duration = Duration::from_millis(1000);
const CONSOLE_CAPACITY: usize = 5000;
/// The prefab map is static per engine session: fetched once, then reloaded
/// only on a miss (an unknown `prefabId` in a row), at most this often.
const PREFAB_RELOAD_MIN: Duration = Duration::from_secs(5);

/// Selection in a collection: which row, plus the id string for matching.
pub struct Selection {
    pub col: String,
    pub index_str: String,
}

/// One parsed row of an entity collection (the delta-contract index row:
/// `id`/`name`/`parent`/`rev` plus the legacy `prefab`/`position` fields).
#[derive(Debug, Clone)]
pub struct EntityRow {
    pub id: u64,
    pub name: String,
    /// Native ChildOf target id, `None` for a root.
    pub parent: Option<u64>,
    pub pos: [f32; 3],
    /// Classname: prefabId through the prefab map, else the legacy `prefab`
    /// string. Re-resolved when the (lazily loaded) prefab map lands.
    pub classname: Option<String>,
}

/// Cached detail snapshot for one entity: the raw `{col}.get` payload plus
/// the entity revision it was taken at.
#[derive(Debug, Clone)]
pub struct EntityDetail {
    pub rev: u64,
    /// Untouched `{col}.get` result (generic JSON, as before).
    pub raw: Value,
}

/// Per-entity-collection state maintained incrementally by delta applies.
#[derive(Default)]
struct CollectionData {
    rows: Vec<EntityRow>,
    /// Raw list rows parallel to `rows`: re-parsed when the lazily loaded
    /// prefab map lands so classnames resolve without a full refetch.
    raw: Vec<Value>,
    /// Per-entity revision (wire `rev`, 0 for legacy hosts) for the detail
    /// cache's `(id, rev)` freshness check.
    revs: HashMap<u64, u64>,
    parent_index: HashMap<u64, Vec<u64>>,
    last_rev: u64,
    have_snapshot: bool,
}

impl CollectionData {
    /// Replace the whole snapshot (full reply, reconnect, or a `since` the
    /// server no longer has history for).
    fn replace_full(&mut self, revision: u64, raw_rows: Vec<Value>, map: &HashMap<u32, String>) {
        self.rows = raw_rows
            .iter()
            .filter_map(|r| parse_entity_row(r, map))
            .collect();
        self.raw = raw_rows;
        self.revs = self
            .raw
            .iter()
            .filter_map(|r| protocol::row_id(r).map(|id| (id, protocol::row_rev(r))))
            .collect();
        self.parent_index = index_children(&self.rows);
        self.last_rev = revision;
        self.have_snapshot = true;
    }

    /// Apply one delta incrementally. Unknown ids in `updated`/`removed` are
    /// skipped (the next full snapshot heals any drift).
    fn apply_delta(
        &mut self,
        revision: u64,
        added: &[Value],
        updated: &[Value],
        removed: &[u64],
        map: &HashMap<u32, String>,
    ) {
        for id in removed {
            let Some(pos) = self.rows.iter().position(|r| r.id == *id) else {
                continue;
            };
            self.raw.remove(pos);
            self.revs.remove(id);
            let row = self.rows.remove(pos);
            if let Some(parent) = row.parent {
                if let Some(children) = self.parent_index.get_mut(&parent) {
                    children.retain(|c| *c != row.id);
                }
            }
        }
        for raw in updated {
            let Some(parsed) = parse_entity_row(raw, map) else {
                continue;
            };
            let Some(pos) = self.rows.iter().position(|r| r.id == parsed.id) else {
                continue;
            };
            let old_parent = self.rows[pos].parent;
            if old_parent != parsed.parent {
                if let Some(p) = old_parent {
                    if let Some(children) = self.parent_index.get_mut(&p) {
                        children.retain(|c| *c != parsed.id);
                    }
                }
                if let Some(p) = parsed.parent {
                    self.parent_index.entry(p).or_default().push(parsed.id);
                }
            }
            self.revs.insert(parsed.id, protocol::row_rev(raw));
            self.rows[pos] = parsed;
            self.raw[pos] = raw.clone();
        }
        for raw in added {
            let Some(parsed) = parse_entity_row(raw, map) else {
                continue;
            };
            if let Some(p) = parsed.parent {
                self.parent_index.entry(p).or_default().push(parsed.id);
            }
            self.raw.push(raw.clone());
            self.revs.insert(parsed.id, protocol::row_rev(raw));
            self.rows.push(parsed);
        }
        self.last_rev = revision;
        self.have_snapshot = true;
    }

    /// Re-resolve classnames from a (re)loaded prefab map.
    fn resolve_classnames(&mut self, map: &HashMap<u32, String>) {
        for (row, raw) in self.rows.iter_mut().zip(self.raw.iter()) {
            row.classname = protocol::row_prefab_id(raw)
                .and_then(|pid| map.get(&pid).cloned())
                .or_else(|| protocol::row_prefab(raw));
        }
    }
}

/// Entity collections carry the delta-contract state; other collections stay
/// on the generic `lists` path.
fn is_entity_col(col: &str) -> bool {
    col == "serverentities" || col == "cliententities"
}

fn parse_entity_row(v: &Value, map: &HashMap<u32, String>) -> Option<EntityRow> {
    let id = protocol::row_id(v)?;
    Some(EntityRow {
        id,
        name: protocol::row_name(v).unwrap_or_else(|| format!("0x{id:x}")),
        parent: protocol::row_parent(v),
        pos: protocol::row_position(v).unwrap_or([0.0; 3]),
        classname: protocol::row_prefab_id(v)
            .and_then(|pid| map.get(&pid).cloned())
            .or_else(|| protocol::row_prefab(v)),
    })
}

fn index_children(rows: &[EntityRow]) -> HashMap<u64, Vec<u64>> {
    let mut idx: HashMap<u64, Vec<u64>> = HashMap::new();
    for row in rows {
        if let Some(parent) = row.parent {
            idx.entry(parent).or_default().push(row.id);
        }
    }
    idx
}

/// Test-only: seed an entity collection's rows directly (bypassing the
/// wire), for the UI-layer tests that cannot reach the private
/// [`CollectionData`].
#[cfg(test)]
pub(crate) fn seed_entity_rows(state: &mut StudioState, col: &str, rows: Vec<EntityRow>) {
    let data = state.entity_cols.entry(col.to_string()).or_default();
    data.rows = rows;
    data.parent_index = index_children(&data.rows);
    data.have_snapshot = true;
}

/// Test-only: a bare `StudioState` without the `new()` side effects (config
/// load, project open, inspector auto-connect). The UI-layer tests cannot
/// even name the private [`CollectionData`] inside a struct literal, so the
/// bare state is built here and shared.
#[cfg(test)]
pub(crate) fn bare_test_state() -> StudioState {
    StudioState {
        cfg: StudioConfig::default(),
        project: None,
        gameinfo: None,
        scan: None,
        scan_dir: None,
        scan_gen: 0,
        scan_inflight: false,
        error: None,
        net: NetClient::new(),
        conn_state: ConnState::Disconnected,
        want_connected: false,
        reconnect_pending: false,
        host: "127.0.0.1".into(),
        port: "9000".into(),
        refresh_ms: 250,
        last_refresh: Instant::now(),
        next_rpc_id: 1,
        pending: HashMap::new(),
        collections: Vec::new(),
        lists: HashMap::new(),
        last_fetch: HashMap::new(),
        entity_cols: HashMap::new(),
        detail_cache: HashMap::new(),
        expanded: std::collections::HashSet::new(),
        detail_inflight: false,
        prefab_map_attempt: None,
        prefab_map: HashMap::new(),
        selection: None,
        inspector_built: false,
        profiles: Profiles::default(),
        active_profile: "dev".into(),
        scenarios: Vec::new(),
        active_scenario: "default".into(),
        runner: Runner::new(),
        run_state: RunState::Idle,
        steps: Vec::new(),
        console: Stream::new(CONSOLE_CAPACITY),
        input: String::new(),
        mcp: McpManager::new(9100),
        active_collection: None,
    }
}

pub struct StudioState {
    pub cfg: StudioConfig,
    pub project: Option<Project>,
    pub gameinfo: Option<GameInfo>,
    pub scan: Option<ScanResult>,
    /// Gamedir awaiting an asset scan; `kick_scan` consumes it into a
    /// background task. `open_project` may be called without an executor
    /// context (startup), so the scan is deferred to the first kick.
    pub scan_dir: Option<PathBuf>,
    /// Guard against a stale scan overwriting a newer one (project switched
    /// while the previous scan is still running).
    scan_gen: u64,
    /// A background asset scan is running (status-bar indicator).
    pub scan_inflight: bool,
    pub error: Option<String>,

    // Connection state.
    pub net: NetClient,
    pub conn_state: ConnState,
    pub want_connected: bool,
    /// A reconnect timer task is already pending (one at a time).
    reconnect_pending: bool,
    pub host: String,
    pub port: String,
    pub refresh_ms: u64,
    pub last_refresh: Instant,
    pub next_rpc_id: u64,
    pub pending: HashMap<u64, String>,
    pub collections: Vec<protocol::CollectionDescriptor>,
    pub lists: HashMap<String, Value>,
    pub last_fetch: HashMap<String, Instant>,
    pub selection: Option<Selection>,
    /// Delta-contract state per entity collection (rows, parent index,
    /// revision), plus the detail cache keyed per `(col, id)`.
    pub entity_cols: HashMap<String, CollectionData>,
    pub detail_cache: HashMap<String, HashMap<u64, EntityDetail>>,
    /// Expanded tree nodes (parent ids whose children are visible).
    pub expanded: std::collections::HashSet<u64>,
    /// A `{col}.get` reply is in flight (single-detail reload throttle).
    pub detail_inflight: bool,
    /// Last lazy prefab-map fetch attempt (miss-driven reloads are throttled
    /// to one per [`PREFAB_RELOAD_MIN`], not one per refresh tick).
    pub prefab_map_attempt: Option<Instant>,
    pub prefab_map: HashMap<u32, String>,
    pub inspector_built: bool,

    // Run instance state.
    pub profiles: Profiles,
    pub active_profile: String,
    /// Launch scenarios (engine arg sets) — `.deerpunk/scenarios.toml`. The
    /// egui app kept them on `StudioApp`; here the shared state owns them so
    /// [`StudioState::run_instance`] can pass the active scenario's args to
    /// the engine.
    pub scenarios: Vec<Scenario>,
    pub active_scenario: String,
    pub runner: Runner,
    pub run_state: RunState,
    pub steps: Vec<Step>,
    pub console: Stream,
    pub input: String,

    // MCP server (deerpunk-mcp child process).
    pub mcp: McpManager,

    /// Id of the collection whose list/detail is refreshed (gpui analog of
    /// the egui `View::Live(id)` active view).
    pub active_collection: Option<String>,
}

impl StudioState {
    pub fn new() -> Self {
        let cfg = StudioConfig::load();
        let mut state = Self {
            cfg,
            project: None,
            gameinfo: None,
            scan: None,
            scan_dir: None,
            scan_gen: 0,
            scan_inflight: false,
            error: None,
            net: NetClient::new(),
            conn_state: ConnState::Disconnected,
            want_connected: false,
            reconnect_pending: false,
            host: "127.0.0.1".into(),
            port: "9000".into(),
            refresh_ms: 250,
            last_refresh: Instant::now(),
            next_rpc_id: 1,
            pending: HashMap::new(),
            collections: Vec::new(),
            lists: HashMap::new(),
            last_fetch: HashMap::new(),
            entity_cols: HashMap::new(),
            detail_cache: HashMap::new(),
            expanded: std::collections::HashSet::new(),
            detail_inflight: false,
            prefab_map_attempt: None,
            prefab_map: HashMap::new(),
            selection: None,
            inspector_built: false,
            profiles: Profiles::default(),
            active_profile: "dev".into(),
            scenarios: vec![Scenario {
                id: "default".into(),
                label: "Default".into(),
                args: Vec::new(),
            }],
            active_scenario: "default".into(),
            runner: Runner::new(),
            run_state: RunState::Idle,
            steps: Vec::new(),
            console: Stream::new(CONSOLE_CAPACITY),
            input: String::new(),
            mcp: McpManager::new(9100),
            active_collection: None,
        };
        // Launched inside a game folder with no args: open it; otherwise
        // fall back to the last project.
        let cwd = std::env::current_dir().unwrap_or_default();
        if cwd.join("deerpunk.toml").is_file() {
            state.open_project(cwd);
        } else if let Some(last) = state.cfg.last_project.clone() {
            state.open_project(PathBuf::from(last));
        }
        // Inspector auto-connect even without a project.
        if !state.want_connected {
            state.connect();
        }
        state
    }

    /// Open a game project folder (must contain `deerpunk.toml`) and
    /// auto-connect to its inspector server.
    pub fn open_project(&mut self, root: PathBuf) {
        let root = absolute(&root);
        match Project::load(&root) {
            Ok(project) => {
                self.error = None;
                self.gameinfo = Some(GameInfo::from_gamedir(&project.gamedir));
                self.scan = None;
                self.scan_dir = Some(project.gamedir.clone());
                self.cfg.record_open(&root.to_string_lossy());
                self.cfg.save();
                self.profiles = Profiles::load(&root);
                self.active_profile = self
                    .profiles
                    .order
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "dev".into());
                self.scenarios = load_scenarios(&root);
                self.active_scenario = self
                    .scenarios
                    .first()
                    .map(|s| s.id.clone())
                    .unwrap_or_else(|| "default".into());
                // Restore the last recorded selection when both ids still
                // exist; a stale entry (deleted profile/scenario) keeps the
                // first-row fallback above.
                if let Some(last) = self.cfg.last_run(&root.to_string_lossy()) {
                    if self.profiles.map.contains_key(&last.profile)
                        && self.scenarios.iter().any(|s| s.id == last.scenario)
                    {
                        self.active_profile = last.profile.clone();
                        self.active_scenario = last.scenario.clone();
                    }
                }
                self.console = Stream::new(CONSOLE_CAPACITY);
                self.steps.clear();
                self.project = Some(project);
                self.connect();
            }
            Err(e) => {
                self.error = Some(format!("{}: {e}", root.display()));
            }
        }
    }

    /// Start the deferred asset scan as a background task; the result lands
    /// in `scan` on completion (stale generation dropped). Call after
    /// `open_project` once an executor context is available.
    pub fn kick_scan(&mut self, cx: &mut Context<Self>) {
        let Some(gamedir) = self.scan_dir.take() else {
            return;
        };
        self.scan_gen += 1;
        self.scan_inflight = true;
        let wanted = self.scan_gen;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { assets::scan_gamedir(&gamedir) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.scan_gen == wanted {
                    s.scan = Some(res);
                    s.scan_inflight = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Select the active launch profile from user intent (topbar menu,
    /// launch-settings rows) and record the choice for the open project so
    /// the next session restores it. Without a project the field still
    /// updates but nothing is written to the config.
    pub fn select_profile(&mut self, id: String) {
        self.active_profile = id;
        self.record_last_run();
    }

    /// Select the active launch scenario — see [`Self::select_profile`].
    pub fn select_scenario(&mut self, id: String) {
        self.active_scenario = id;
        self.record_last_run();
    }

    /// Pin the current profile/scenario selection for the open project
    /// (`StudioConfig::record_run` + save); no-op without a project.
    fn record_last_run(&mut self) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let key = project.root.to_string_lossy();
        self.cfg
            .record_run(&key, &self.active_profile, &self.active_scenario);
        self.cfg.save();
    }

    /// Append a new scenario with a unique id (the launch-settings ＋
    /// affordance) and persist the list; the selection is untouched.
    pub fn add_scenario(&mut self) {
        let mut n = self.scenarios.len() + 1;
        while self.scenarios.iter().any(|s| s.id == format!("scenario{n}")) {
            n += 1;
        }
        self.scenarios.push(Scenario {
            id: format!("scenario{n}"),
            label: "New scenario".into(),
            args: Vec::new(),
        });
        self.persist_scenarios();
    }

    /// Delete a scenario by id and persist the list. The last remaining
    /// scenario is never deleted; deleting the active one falls back to the
    /// first remaining (and re-records the selection).
    pub fn delete_scenario(&mut self, id: &str) {
        if self.scenarios.len() <= 1 {
            return;
        }
        let was_active = self.active_scenario == id;
        self.scenarios.retain(|s| s.id != id);
        if was_active {
            if let Some(first) = self.scenarios.first() {
                self.active_scenario = first.id.clone();
                self.record_last_run();
            }
        }
        self.persist_scenarios();
    }

    /// Persist the launch profiles to `.deerpunk/profiles.toml`; a failure
    /// is surfaced in `error` and never reverts the in-memory state. No-op
    /// without an open project.
    pub(crate) fn persist_profiles(&mut self) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        if let Err(e) = self.profiles.save(&project.root) {
            self.error = Some(format!("saving .deerpunk/profiles.toml: {e}"));
        }
    }

    /// Persist the launch scenarios to `.deerpunk/scenarios.toml` — see
    /// [`Self::persist_profiles`].
    pub(crate) fn persist_scenarios(&mut self) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        if let Err(e) = save_scenarios(&project.root, &self.scenarios) {
            self.error = Some(format!("saving .deerpunk/scenarios.toml: {e}"));
        }
    }

    /// Launch the pre_run pipeline + engine instance with the active
    /// profile and the active scenario's extra engine args — the gpui port
    /// of the egui `StudioApp::run_instance` (src/app.rs).
    ///
    /// TopBar currently runs its own private copy (crates/studio-gpui/src/
    /// topbar.rs `run_instance`) which passes `extra_args: Vec::new()`; the
    /// integration pass should switch it to this method so the active
    /// scenario's args reach the engine.
    pub fn run_instance(&mut self) {
        if self.run_state != RunState::Idle {
            return;
        }
        let Some(project) = self.project.as_ref() else {
            return;
        };
        // Copy the plan fields out of the borrow: the console/steps resets
        // below mutate `self`.
        let project_root = project.root.clone();
        let gamedir = project.gamedir.clone();
        let engine_dir = project.engine_dir.clone();
        let gamelibs = project.gamelibs.clone();
        let Some(profile) = self.profiles.get(&self.active_profile).cloned() else {
            self.error = Some(format!("no run profile `{}`", self.active_profile));
            return;
        };
        self.console = Stream::new(CONSOLE_CAPACITY);
        self.steps = runner::STEP_NAMES
            .iter()
            .map(|n| Step {
                name: (*n).to_string(),
                state: StepState::Pending,
            })
            .collect();
        let scenario_args = self
            .scenarios
            .iter()
            .find(|s| s.id == self.active_scenario)
            .map(|s| s.args.clone())
            .unwrap_or_default();
        self.runner.start(runner::InstancePlan {
            project_root,
            gamedir,
            engine_dir,
            profile,
            gamelibs,
            extra_args: scenario_args,
        });
    }

    pub fn connect(&mut self) {
        let host = self.host.trim().to_string();
        let Ok(port) = self.port.trim().parse::<u16>() else {
            self.error = Some(format!("bad port: {:?}", self.port));
            return;
        };
        self.error = None;
        self.want_connected = true;
        self.reconnect_pending = false;
        self.pending.clear();
        self.collections.clear();
        self.lists.clear();
        self.last_fetch.clear();
        // Revisions are unknown after a reconnect: drop the delta state and
        // detail caches so the next tick takes a full snapshot.
        self.entity_cols.clear();
        self.detail_cache.clear();
        self.detail_inflight = false;
        self.inspector_built = false;
        self.net.cmd(NetCmd::Connect { host, port });
    }

    pub fn disconnect(&mut self) {
        self.want_connected = false;
        self.reconnect_pending = false;
        self.net.cmd(NetCmd::Disconnect);
    }

    fn reconnect(&mut self) {
        self.want_connected = true;
        self.reconnect_pending = false;
        self.net.cmd(NetCmd::Disconnect);
        let host = self.host.trim().to_string();
        if let Ok(port) = self.port.trim().parse::<u16>() {
            self.net.cmd(NetCmd::Connect { host, port });
        }
    }

    fn inspector_addr(&self) -> String {
        format!("{}:{}", self.host.trim(), self.port.trim())
    }

    fn rpc(&mut self, method: &str, params: Value) {
        let id = self.next_rpc_id;
        self.next_rpc_id += 1;
        self.pending.insert(id, method.to_string());
        self.net
            .cmd(NetCmd::Send(protocol::request(id, method, params)));
    }

    /// Lazy prefab-map maintenance: fetch once up front, then reload only
    /// when a row carries a `prefabId` the map does not know — throttled to
    /// one attempt per [`PREFAB_RELOAD_MIN`] (never per refresh tick).
    fn ensure_prefab_map(&mut self) {
        if self.conn_state != ConnState::Connected || !self.has_entity_collections() {
            return;
        }
        let map = &self.prefab_map;
        let missing = self
            .entity_cols
            .values()
            .any(|d| d.raw.iter().any(|r| protocol::row_prefab_id(r).is_some_and(|pid| !map.contains_key(&pid))));
        if !self.prefab_map.is_empty() && !missing {
            return;
        }
        if self
            .prefab_map_attempt
            .is_some_and(|t| t.elapsed() < PREFAB_RELOAD_MIN)
        {
            return;
        }
        self.prefab_map_attempt = Some(Instant::now());
        self.rpc("prefabs.list", serde_json::json!({}));
        self.last_fetch
            .insert("prefabs".to_string(), Instant::now());
    }

    fn has_entity_collections(&self) -> bool {
        self.collections
            .iter()
            .any(|c| c.id == "serverentities" || c.id == "cliententities")
    }

    /// Fetch the active collection list (if list-mode). Entity collections
    /// send `{"since": last_rev}` so the server answers with a delta when it
    /// can; the detail snapshot is driven separately by [`Self::ensure_details`].
    pub fn request_refresh(&mut self) {
        if self.conn_state != ConnState::Connected {
            return;
        }
        self.last_refresh = Instant::now();
        self.ensure_prefab_map();
        let Some(id) = self.active_collection.clone() else {
            return;
        };
        if self
            .collections
            .iter()
            .any(|c| c.id == id && c.modes.contains(&protocol::CollectionMode::List))
        {
            let params = match self.entity_cols.get(&id) {
                Some(data) if data.have_snapshot && data.last_rev > 0 => {
                    serde_json::json!({ "since": data.last_rev })
                }
                _ => serde_json::json!({}),
            };
            self.rpc(&format!("{id}.list"), params);
            self.last_fetch.insert(id.clone(), Instant::now());
        }
    }

    /// Activate a collection (live sidebar click): set it active and fetch
    /// immediately when the cached list is stale (egui `ensure_active_list`
    /// parity, surfaced for the UI layer).
    pub fn set_active_collection(&mut self, id: &str) {
        self.active_collection = Some(id.to_string());
        if self.is_stale(id) {
            self.request_refresh();
        }
    }

    /// Flattened entity rows of a collection after the last full/delta apply.
    pub fn collection_rows(&self, col: &str) -> &[EntityRow] {
        match self.entity_cols.get(col) {
            Some(data) => data.rows.as_slice(),
            None => &[],
        }
    }

    /// Parent → direct children, maintained incrementally by delta applies.
    pub fn parent_index(&self, col: &str) -> &HashMap<u64, Vec<u64>> {
        static EMPTY: std::sync::LazyLock<HashMap<u64, Vec<u64>>> =
            std::sync::LazyLock::new(HashMap::new);
        match self.entity_cols.get(col) {
            Some(data) => &data.parent_index,
            None => &EMPTY,
        }
    }

    pub fn toggle_expand(&mut self, id: u64) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
    }

    pub fn expanded(&self, id: u64) -> bool {
        self.expanded.contains(&id)
    }

    /// Visible indent depth of an entity (roots = 0): walks the parent
    /// chain through the current snapshot. Cycles/unknown parents stop at 0.
    pub fn depth_of(&self, col: &str, id: u64) -> usize {
        let Some(data) = self.entity_cols.get(col) else {
            return 0;
        };
        let mut depth = 0;
        let mut cur = id;
        while depth < 64 {
            let Some(row) = data.rows.iter().find(|r| r.id == cur) else {
                break;
            };
            match row.parent {
                Some(parent) if parent != cur => {
                    depth += 1;
                    cur = parent;
                }
                _ => break,
            }
        }
        depth
    }

    /// Cached detail for an entity — only when its revision matches the
    /// current row revision. A stale/missing entry is reloaded by
    /// [`Self::ensure_details`] on the next tick (the UI renders the row
    /// without blocking on it).
    pub fn detail(&self, col: &str, id: u64) -> Option<&EntityDetail> {
        let cached = self.detail_cache.get(col)?.get(&id)?;
        let row_rev = self.entity_cols.get(col)?.revs.get(&id)?;
        (cached.rev == *row_rev).then_some(cached)
    }

    /// True when the collection's cached list is older than `refresh_ms`
    /// (or was never fetched). The staleness knob stays elapsed-based; only
    /// the transport underneath became delta-based.
    pub fn is_stale(&self, col: &str) -> bool {
        match self.last_fetch.get(col) {
            None => true,
            Some(t) => self.refresh_ms > 0 && t.elapsed() >= Duration::from_millis(self.refresh_ms),
        }
    }

    /// Apply a `{col}.list` reply for an entity collection: full replies
    /// replace the snapshot (rebuilding the parent index and pruning detail
    /// caches), deltas apply incrementally.
    fn apply_list_reply(&mut self, col: &str, result: &Value) {
        let Some(reply) = protocol::parse_list_reply(result) else {
            return;
        };
        match reply {
            protocol::ListReply::Full { revision, rows } => {
                let data = self.entity_cols.entry(col.to_string()).or_default();
                data.replace_full(revision, rows, &self.prefab_map);
                let live: std::collections::HashSet<u64> = data.rows.iter().map(|r| r.id).collect();
                if let Some(cache) = self.detail_cache.get_mut(col) {
                    cache.retain(|id, _| live.contains(id));
                }
            }
            protocol::ListReply::Delta {
                revision,
                added,
                updated,
                removed,
            } => {
                let Some(data) = self.entity_cols.get_mut(col) else {
                    return; // no snapshot yet: the next tick takes a full one
                };
                if !data.have_snapshot {
                    return;
                }
                data.apply_delta(revision, &added, &updated, &removed, &self.prefab_map);
                if let Some(cache) = self.detail_cache.get_mut(col) {
                    for id in removed {
                        cache.remove(&id);
                    }
                }
            }
        }
    }

    /// Detail freshness pass (every tick): when the selected entity's row
    /// revision moved past the cached snapshot, re-request `{col}.get`
    /// without touching the UI row (the stale detail keeps rendering until
    /// the fresh one lands).
    fn ensure_details(&mut self) {
        if self.conn_state != ConnState::Connected || self.detail_inflight {
            return;
        }
        let Some(sel) = &self.selection else {
            return;
        };
        let Ok(id) = sel.index_str.parse::<u64>() else {
            return;
        };
        let col = sel.col.clone();
        if !self
            .collections
            .iter()
            .any(|c| c.id == col && c.modes.contains(&protocol::CollectionMode::Get))
        {
            return;
        }
        if is_entity_col(&col) {
            // Entity gone from the snapshot: nothing to fetch.
            if !self
                .entity_cols
                .get(&col)
                .is_some_and(|d| d.revs.contains_key(&id))
            {
                return;
            }
        }
        let cached_rev = self
            .detail_cache
            .get(&col)
            .and_then(|m| m.get(&id))
            .map(|d| d.rev);
        let needs = match cached_rev {
            None => true,
            Some(cached) => self
                .entity_cols
                .get(&col)
                .and_then(|d| d.revs.get(&id))
                .is_some_and(|rev| *rev != cached),
        };
        if needs {
            self.detail_inflight = true;
            self.rpc(&format!("{col}.get"), serde_json::json!({ "index": id }));
        }
    }

    fn ensure_active_list(&mut self) {
        if self.conn_state != ConnState::Connected {
            return;
        }
        let Some(id) = self.active_collection.clone() else {
            return;
        };
        if self.is_stale(&id) {
            self.request_refresh();
        }
    }

    /// Select a row: request the detail snapshot if the `(id, rev)` cache
    /// is not already fresh.
    pub fn select(&mut self, col: String, index_str: String) {
        self.selection = Some(Selection { col, index_str });
        self.ensure_details();
        self.request_refresh();
    }

    fn console_lines_push(&mut self, text: String) {
        self.console.feed(format!("{text}\n").as_bytes());
        self.dump_console(text.as_bytes());
    }

    /// `DEERPUNK_STUDIO_CONSOLE=<path>`: append raw console bytes to a file.
    fn dump_console(&self, bytes: &[u8]) {
        static CONSOLE_DUMP: std::sync::LazyLock<Option<String>> =
            std::sync::LazyLock::new(|| std::env::var("DEERPUNK_STUDIO_CONSOLE").ok());
        if let Some(path) = CONSOLE_DUMP.as_ref() {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                use std::io::Write;
                let _ = f.write_all(bytes);
            }
        }
    }

    /// One inspector WS event, delivered straight from the net thread by
    /// the event-drain task ([`spawn_drains`]) — no polling.
    fn apply_net_event(&mut self, ev: NetEvent, cx: &mut Context<Self>) {
        match ev {
            NetEvent::State(state) => {
                if matches!(state, ConnState::Disconnected | ConnState::Error(_))
                    && self.want_connected
                {
                    self.schedule_reconnect(cx);
                }
                if state == ConnState::Connected {
                    self.rpc(
                        protocol::RPC_INITIALIZE,
                        serde_json::json!({
                            "proto": protocol::PROTO_VERSION,
                            "client": "deerpunk-studio",
                        }),
                    );
                }
                self.conn_state = state;
                cx.notify();
            }
            NetEvent::Line(text) => {
                self.handle_line(&text);
                self.ensure_details();
                cx.notify();
            }
        }
    }

    /// One reconnect retry after [`RECONNECT_DELAY`]; scheduled from the
    /// Disconnected/Error event, at most one pending at a time.
    fn schedule_reconnect(&mut self, cx: &mut Context<Self>) {
        if self.reconnect_pending {
            return;
        }
        self.reconnect_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RECONNECT_DELAY).await;
            let _ = this.update(cx, |s, cx| {
                s.reconnect_pending = false;
                if s.want_connected
                    && matches!(
                        s.conn_state,
                        ConnState::Disconnected | ConnState::Error(_)
                    )
                {
                    s.reconnect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Apply one runner event — the gpui analog of the egui `poll_runner`
    /// match (same order, same per-event handling), with one fix: the
    /// crash paths in src/runner.rs (build failure, engine exit != 0) park
    /// the runner at `Failed` **without** a trailing `Idle` — unlike the
    /// Stop/exit-0 paths, which send one. The idle runner thread ignores
    /// `Cmd::Stop`, so a plain assignment would leave `run_state == Failed`
    /// forever: the launch button then sits on the stop branch (a no-op)
    /// and can never relaunch. egui ground truth treats `Failed` as
    /// transient: surface the reason in the console (the step strip keeps
    /// the per-step ✗ detail) and land in `Idle` so the button returns to
    /// Play.
    fn apply_run_event(&mut self, ev: runner::Event) {
        match ev {
            runner::Event::Console(bytes) => {
                self.console.feed(&bytes);
                self.dump_console(&bytes);
            }
            runner::Event::State(RunState::Failed(err)) => {
                self.console_lines_push(format!("[studio] run failed: {err}"));
                self.run_state = RunState::Idle;
            }
            runner::Event::State(state) => self.run_state = state,
            runner::Event::Step(idx, state) => {
                if let Some(step) = self.steps.get_mut(idx) {
                    step.state = state;
                }
            }
            runner::Event::Note(text) => self.console_lines_push(text),
            runner::Event::Exited(_) => {}
        }
    }

    fn handle_line(&mut self, line: &str) {
        let Some(incoming) = protocol::parse_incoming(line) else {
            return;
        };
        match incoming {
            protocol::Incoming::RpcError { id, code, message } => {
                self.console_lines_push(format!("[rpc error {code}] {message}"));
                if let Some(id) = id {
                    self.pending.remove(&id);
                }
                self.detail_inflight = false;
            }
            protocol::Incoming::Reply { id, result } => {
                let Some(method) = self.pending.remove(&id) else {
                    return;
                };
                if method == protocol::RPC_INITIALIZE {
                    match serde_json::from_value::<protocol::InitializeResult>(result.clone()) {
                        Ok(init) => {
                            self.net.cmd(NetCmd::Send(protocol::notification(
                                protocol::RPC_INITIALIZED,
                                serde_json::json!({}),
                            )));
                            self.collections = init.collections.clone();
                            self.console_lines_push(format!(
                                "[ws] {} v{} — {} collections",
                                init.server,
                                init.server_version.as_deref().unwrap_or("?"),
                                init.collections.len()
                            ));
                            self.inspector_built = true;
                            self.ensure_active_list();
                            self.ensure_prefab_map();
                        }
                        Err(e) => self.console_lines_push(format!("[ws] initialize parse: {e}")),
                    }
                    return;
                }
                if let Some((col_id, action)) = method.rsplit_once('.') {
                    match action {
                        "list" => {
                            if is_entity_col(col_id) {
                                self.apply_list_reply(col_id, &result);
                            } else {
                                self.lists.insert(col_id.to_string(), result.clone());
                            }
                            if col_id == "prefabs" {
                                self.prefab_map = protocol::list_rows(&result)
                                    .iter()
                                    .filter_map(protocol::prefab_row)
                                    .collect();
                                // Classnames of already-snapshotted rows now
                                // resolve without a refetch.
                                for data in self.entity_cols.values_mut() {
                                    data.resolve_classnames(&self.prefab_map);
                                }
                            }
                        }
                        "get" => {
                            let id = result
                                .get("index")
                                .and_then(Value::as_u64)
                                .or_else(|| result.get("id").and_then(Value::as_u64));
                            if let Some(id) = id {
                                let rev = serde_json::from_value::<protocol::EntityGetResult>(
                                    result.clone(),
                                )
                                .map(|get| get.rev)
                                .unwrap_or(0);
                                self.detail_cache
                                    .entry(col_id.to_string())
                                    .or_default()
                                    .insert(id, EntityDetail { rev, raw: result.clone() });
                            }
                            self.detail_inflight = false;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Ask the MCP child for `/status` (throttled, one at a time); the
    /// reply is applied from a background task. The MCP modal calls this
    /// on show and per render tick.
    pub fn refresh_mcp_status(&mut self, cx: &mut Context<Self>) {
        if !self.mcp.is_running() || !self.mcp.status_due() {
            return;
        }
        let port = self.mcp.port();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { fetch_status(port) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.mcp.apply_status(res) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Event-driven replacement for the former 50 ms pump: drains that wake on
/// arrival, plus the only periodic loops (collection refresh cadence while
/// connected, MCP child supervision). Call once after creating the state
/// entity.
pub fn spawn_drains(state: Entity<StudioState>, cx: &mut App) {
    // Inspector WS events: applied as they arrive.
    let net_rx = state.read(cx).net.events();
    let weak = state.downgrade();
    cx.spawn(async move |cx| {
        loop {
            let Ok(ev) = net_rx.recv().await else {
                break;
            };
            let Some(state) = weak.upgrade() else {
                break;
            };
            state.update(cx, |s, cx| s.apply_net_event(ev, cx));
        }
    })
    .detach();

    // Runner events, batched: a build floods console lines, so drain the
    // whole backlog per wake and notify once.
    let run_rx = state.read(cx).runner.events();
    let weak = state.downgrade();
    cx.spawn(async move |cx| {
        loop {
            let Ok(ev) = run_rx.recv().await else {
                break;
            };
            let Some(state) = weak.upgrade() else {
                break;
            };
            state.update(cx, |s, cx| {
                s.apply_run_event(ev);
                while let Ok(ev) = run_rx.try_recv() {
                    s.apply_run_event(ev);
                }
                cx.notify();
            });
        }
    })
    .detach();

    // Collection refresh cadence: RPC loop while connected, quiet heartbeat
    // otherwise (no RPC, no notify).
    let weak = state.downgrade();
    cx.spawn(async move |cx| {
        loop {
            let cadence = weak.upgrade().and_then(|state| {
                state.update(cx, |s, _| match s.conn_state {
                    ConnState::Connected => Some(s.refresh_ms),
                    _ => None,
                })
            });
            let ms = match cadence {
                Some(ms) if ms > 0 => ms,
                _ => IDLE_HEARTBEAT.as_millis() as u64,
            };
            cx.background_executor().timer(Duration::from_millis(ms)).await;
            let Some(state) = weak.upgrade() else {
                break;
            };
            let _ = state.update(cx, |s, cx| {
                if s.conn_state == ConnState::Connected {
                    s.request_refresh();
                    s.ensure_details();
                    cx.notify();
                }
            });
        }
    })
    .detach();

    // MCP child supervision: spawn/adopt/respawn checks; notifies only on
    // an actual change.
    let weak = state.downgrade();
    cx.spawn(async move |cx| {
        loop {
            let Some(state) = weak.upgrade() else {
                break;
            };
            let _ = state.update(cx, |s, cx| {
                if s.mcp.ensure_started(&s.inspector_addr()) {
                    cx.notify();
                }
            });
            cx.background_executor().timer(MCP_WATCHDOG).await;
        }
    })
    .detach();

    // Kick any deferred asset scan (open_project runs without a context).
    let _ = state.update(cx, |s, cx| s.kick_scan(cx));
}

fn absolute(p: &std::path::Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(p)
            .canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::time::Instant;

    use deerpunk_studio::ansi::Stream;
    use deerpunk_studio::config::StudioConfig;
    use deerpunk_studio::mcp::McpManager;
    use deerpunk_studio::net::{ConnState, NetClient};
    use deerpunk_studio::profiles::Profiles;
    use deerpunk_studio::runner::{self, RunState, Runner, Step, StepState};
    use deerpunk_studio::scenarios::load_scenarios;

    use super::{CONSOLE_CAPACITY, StudioState};

    /// A bare `StudioState` without the `new()` side effects (config load,
    /// project open, inspector auto-connect): the pump's run-instance
    /// handling is what's under test.
    fn test_state() -> StudioState {
        super::bare_test_state()
    }

    fn console_text(state: &StudioState) -> String {
        state
            .console
            .lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A throwaway project root, optionally holding a
    /// `.deerpunk/scenarios.toml`.
    fn temp_root(content: Option<&str>) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "deerpunk-studio-scenarios-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock before epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(".deerpunk")).unwrap();
        if let Some(content) = content {
            std::fs::write(root.join(".deerpunk/scenarios.toml"), content).unwrap();
        }
        root
    }

    /// Missing file → the built-in empty `default` scenario (egui parity).
    #[test]
    fn missing_scenarios_file_yields_default() {
        let root = temp_root(None);
        let scenarios = load_scenarios(&root);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(scenarios.len(), 1);
        assert_eq!(scenarios[0].id, "default");
        assert_eq!(scenarios[0].label, "Default");
        assert!(scenarios[0].args.is_empty());
    }

    /// The real-world file format (comments, string-array args) parses like
    /// the egui loader; label falls back to the id when absent.
    #[test]
    fn scenarios_toml_parses() {
        let root = temp_root(Some(
            "# engine arg scenarios\n\
             [scenario.default]\n\
             label = \"Default\"\n\
             \n\
             [scenario.no-inspector]\n\
             label = \"No inspector\"\n\
             args = [\"--inspector-port\", \"0\"]\n\
             \n\
             [scenario.inspector-lan]\n\
             args = [\"--inspector-host\", \"0.0.0.0\", \"--inspector-port\", \"9000\"]\n",
        ));
        let scenarios = load_scenarios(&root);
        std::fs::remove_dir_all(&root).ok();

        assert_eq!(scenarios.len(), 3);
        let default = scenarios.iter().find(|s| s.id == "default").unwrap();
        assert_eq!(default.label, "Default");
        assert!(default.args.is_empty());
        let no_inspector = scenarios.iter().find(|s| s.id == "no-inspector").unwrap();
        assert_eq!(no_inspector.label, "No inspector");
        assert_eq!(no_inspector.args, vec!["--inspector-port", "0"]);
        let lan = scenarios.iter().find(|s| s.id == "inspector-lan").unwrap();
        // Label falls back to the id.
        assert_eq!(lan.label, "inspector-lan");
        assert_eq!(
            lan.args,
            vec!["--inspector-host", "0.0.0.0", "--inspector-port", "9000"]
        );
    }

    /// Unparsable TOML → fallback (egui parity).
    #[test]
    fn broken_scenarios_toml_yields_default() {
        let root = temp_root(Some("this line has no toml structure"));
        let scenarios = load_scenarios(&root);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(scenarios.len(), 1);
        assert_eq!(scenarios[0].id, "default");
    }

    /// A scenarios.toml without a `[scenario.*]` table → fallback.
    #[test]
    fn scenarios_without_table_yields_default() {
        let root = temp_root(Some("[profile.dev]\nlabel = \"Dev\"\n"));
        let scenarios = load_scenarios(&root);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(scenarios.len(), 1);
        assert_eq!(scenarios[0].id, "default");
    }

    /// A crash parks the runner at `Failed` without a trailing `Idle`
    /// (src/runner.rs only sends one after Stop/exit-0): the pump must land
    /// in `Idle` anyway, with the reason visible in the console.
    #[test]
    fn crash_without_trailing_idle_lands_in_idle() {
        let mut state = test_state();
        state.apply_run_event(runner::Event::State(RunState::Building));
        state.apply_run_event(runner::Event::State(RunState::Failed(
            "engine exited with 101".into(),
        )));
        assert_eq!(state.run_state, RunState::Idle);
        assert!(console_text(&state).contains("run failed: engine exited with 101"));
    }

    /// The full Building → Failed → Idle drain applies in order (no event
    /// loss/reorder): the trailing `Idle` wins, step detail survives and
    /// the launch button ends clickable (`run_state == Idle`).
    #[test]
    fn building_failed_idle_drains_in_order() {
        let mut state = test_state();
        state.steps = runner::STEP_NAMES
            .iter()
            .map(|n| Step {
                name: (*n).to_string(),
                state: StepState::Pending,
            })
            .collect();
        state.apply_run_event(runner::Event::State(RunState::Building));
        state.apply_run_event(runner::Event::Console(b"error: could not compile".to_vec()));
        state.apply_run_event(runner::Event::Step(
            2,
            StepState::Failed("exit code 101".into()),
        ));
        state.apply_run_event(runner::Event::State(RunState::Failed(
            "engine build failed".into(),
        )));
        state.apply_run_event(runner::Event::State(RunState::Idle));
        assert_eq!(state.run_state, RunState::Idle);
        assert_eq!(
            state.steps[2].state,
            StepState::Failed("exit code 101".into())
        );
        assert!(console_text(&state).contains("run failed: engine build failed"));
        assert!(console_text(&state).contains("error: could not compile"));
    }
}
