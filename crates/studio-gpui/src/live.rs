//! Live inspector panel (left sidebar): collection picker, the active
//! collection's entity list, and the filter box. Ported from the egui Live
//! tab — src/panels.rs `collection_sidebar`/`entity_row`/`prefab_glyph`/
//! `name_or_first` and the `detail_panel` scaffolding; src/app.rs `select`
//! + the `ensure_active_list` lazy fetch (activating a collection fetches
//! immediately when the cached list is stale instead of waiting for the
//! refresh timer). Row clicks apply the selection to the shared
//! `StudioState` (`select` / `detail`) and ping [`LiveBus`]; the workspace
//! answers by summoning the Inspector center tab
//! ([`crate::inspector::InspectorPanel`], hosted view:
//! `crate::live_detail::detail`).

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use serde_json::Value;

use deerpunk_studio::net::ConnState;
use deerpunk_studio::protocol::{self, CollectionDescriptor, CollectionMode};

use crate::fa;
use crate::state::{EntityRow, StudioState};
use crate::theme;

/// Sidebar column width (egui `Panel::left("sidebar").default_size(250.0)`).
const SIDEBAR_W: f32 = 250.;
/// Entity row height: a single line — name plus right-aligned position
/// (egui entity_row's plain 20). `uniform_list` lays every row out with
/// this one measured height.
const ROW_PLAIN: f32 = 20.;
/// Row text density, matching the files panel rows (egui used 13 px names).
const NAME_SIZE: f32 = 12.5;
/// Monospace "x y z" line under the entity name (egui: monospace 10).
const POS_SIZE: f32 = 10.;
/// Small header/pill text (egui `theme::small`).
const LABEL_SIZE: f32 = 11.;
/// Tree indent per depth level: one chevron cell wide, so children line up
/// under their parent's chevron.
const INDENT_STEP: f32 = 12.;
/// Base left/right padding of an entity row (the old `px_2`).
const ROW_PAD: f32 = 8.;
/// Width of the chevron/spacer tree cell.
const ARROW_W: f32 = 12.;
/// FA6 solid chevron-right — the collapsed-tree glyph; `fa::CHEVRON_DOWN`
/// is its expanded counterpart. Exported by the embedded font's cmap
/// (same candidate set as the glyphs above).
const CHEVRON_RIGHT: char = '\u{f054}';

// FA6 solid glyphs not yet exported by `crate::fa`, verified against the
// embedded font's cmap (candidates to migrate into fa.rs).
const SEARCH: char = '\u{f002}';
const USER: char = '\u{f007}';
const PACKAGE: char = '\u{f487}';
const IMAGE: char = '\u{f03e}';
const CUBE: char = '\u{f1b2}';
const STACK: char = '\u{e4e3}';
const USERS: char = '\u{f0c0}';
const GAUGE: char = '\u{f625}';
const MUSIC: char = '\u{f001}';
const LIST: char = '\u{f0ca}';

/// Fallback glyph for entities whose prefab has no texture icon: a couple of
/// well-known prefabs get a fitting glyph, everything else a cube (egui
/// `prefab_glyph`, Phosphor → FA6 solid).
fn prefab_glyph(prefab: &str) -> char {
    match prefab {
        "player" => USER,
        "item_drop" => PACKAGE,
        "main_menu" | "loading_screen" => IMAGE,
        _ => CUBE,
    }
}

/// Collection glyph — FA analogs of the egui rail's Phosphor `live_glyph`.
fn collection_glyph(id: &str) -> char {
    match id {
        "entities" => CUBE,
        "assets" => STACK,
        "players" => USERS,
        "systems" => GAUGE,
        "fmod_events" => MUSIC,
        "methoddb" => LIST,
        _ => fa::DATABASE,
    }
}

/// Space-joined mode names of a collection ("list get …").
fn mode_names(c: &CollectionDescriptor) -> String {
    c.modes
        .iter()
        .map(|m| match m {
            CollectionMode::List => "list",
            CollectionMode::Get => "get",
            CollectionMode::Stream => "stream",
            CollectionMode::Catalog => "catalog",
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn name_or_first(name: &str, first: &str) -> String {
    if name.is_empty() {
        first.to_string()
    } else {
        name.to_string()
    }
}

/// One visible row's precomputed render data (the egui sidebar recomputed
/// these per frame too).
struct RowModel {
    /// Click index, stringified cell of the collection's `id_field` (legacy
    /// path) or the entity id (entity-tree path).
    index_str: String,
    display_name: String,
    /// Classname: prefabId through `prefab_map`, legacy `prefab` string.
    classname: Option<String>,
    position: Option<[f32; 3]>,
    /// Tree depth for the visual indent (entity path only; legacy rows sit
    /// at depth 0). Uniform list stays flat — the depth is pure padding.
    depth: usize,
    /// The entity has children in `parent_index` — the arrow slot renders
    /// an actual chevron instead of a spacer.
    has_children: bool,
    /// Current expand state of this row's children (entity path only).
    expanded: bool,
}

/// Everything the sidebar renders for the active collection's list.
struct SidebarData {
    label: String,
    get_mode: bool,
    /// Unfiltered row count — the header badge (egui showed `rows.len()`).
    total: usize,
    models: Vec<RowModel>,
    /// Entity-tree mode: rows carry depth/children and get the ▸/▾ slot.
    tree: bool,
}

/// Visible rows for a collection. Get-mode collections (the entity trees)
/// read the delta-synced [`crate::state`] API: `collection_rows` for the
/// flat entity list, `parent_index` for children, `expanded`/`depth_of`
/// for the visible tree — an empty filter renders the depth-first tree
/// (roots = `parent == None`, an expanded parent splices its direct
/// children right after it at depth+1), a non-empty filter renders the
/// flat filtered list like the legacy path. Other collections keep the
/// legacy raw-JSON resolution (first cell, display name through the
/// prefab map, `id_field` click index, position) with the filter applied
/// over `{first} {name} {display_name}`. `None` when the collection has
/// no cached list yet (egui's early-return header branch).
fn snapshot(state: &StudioState, id: &str, filter: &str) -> Option<SidebarData> {
    let desc = state.collections.iter().find(|c| c.id == id);
    let get_mode = desc
        .map(|c| c.modes.contains(&CollectionMode::Get))
        .unwrap_or(false);
    let label = desc
        .map(|c| c.label.clone())
        .unwrap_or_else(|| id.to_string());
    // Entity collections serve from the delta-synced rows (empty until the
    // first snapshot lands); other collections stay gated on the cached
    // legacy list (egui's early-return header branch).
    if get_mode {
        return Some(entity_snapshot(state, id, filter, label, get_mode));
    }
    if state.lists.contains_key(id) {
        return legacy_snapshot(state, id, filter, label, get_mode);
    }
    None
}

/// Entity-tree snapshot over the delta-synced state API (see [`snapshot`]).
fn entity_snapshot(
    state: &StudioState,
    id: &str,
    filter: &str,
    label: String,
    get_mode: bool,
) -> SidebarData {
    let lowered = filter.to_lowercase();
    let rows = state.collection_rows(id);
    let children = state.parent_index(id);

    // (row index into `rows`, depth, has children, expanded)
    let mut visible: Vec<(usize, usize, bool, bool)> = Vec::new();
    if lowered.is_empty() {
        // Depth-first walk: roots in row order; an expanded parent
        // splices its direct children right after it (uniform_list
        // stays flat — the depth is only a visual indent).
        fn walk(
            state: &StudioState,
            rows: &[EntityRow],
            children: &HashMap<u64, Vec<u64>>,
            id: u64,
            depth: usize,
            out: &mut Vec<(usize, usize, bool, bool)>,
        ) {
            let Some(ix) = rows.iter().position(|r| r.id == id) else {
                return;
            };
            let kids = children.get(&id).map_or(false, |c| !c.is_empty());
            let expanded = state.expanded(id);
            out.push((ix, depth, kids, expanded));
            if kids && expanded {
                for child in &children[&id] {
                    walk(state, rows, children, *child, depth + 1, out);
                }
            }
        }
        for (ix, row) in rows.iter().enumerate() {
            if row.parent.is_none() {
                walk(state, rows, children, row.id, 0, &mut visible);
            }
        }
    } else {
        // Flat filtered list, like the legacy path (no arrows, no indent).
        for (ix, row) in rows.iter().enumerate() {
            let hay = format!(
                "{} {}",
                row.name,
                row.classname.as_deref().unwrap_or("")
            )
            .to_lowercase();
            if hay.contains(&lowered) {
                visible.push((ix, 0, false, false));
            }
        }
    }

    let models = visible
        .iter()
        .map(|&(ix, depth, has_children, expanded)| {
            let row = &rows[ix];
            RowModel {
                index_str: row.id.to_string(),
                display_name: row.name.clone(),
                classname: row.classname.clone(),
                // The engine reports a position only when the entity has
                // one; missing arrives as the zero vector.
                position: if row.pos == [0.; 3] {
                    None
                } else {
                    Some(row.pos)
                },
                depth,
                has_children,
                expanded,
            }
        })
        .collect();
    SidebarData {
        label,
        get_mode,
        total: rows.len(),
        models,
        tree: true,
    }
}

/// Legacy raw-JSON snapshot (non-entity collections): display data
/// resolved like the egui sidebar.
fn legacy_snapshot(
    state: &StudioState,
    id: &str,
    filter: &str,
    label: String,
    get_mode: bool,
) -> Option<SidebarData> {
    let result = state.lists.get(id)?;
    let desc = state.collections.iter().find(|c| c.id == id);
    let rows = protocol::list_rows(result);
    let keys = protocol::row_keys(&rows);
    let id_field = desc.map(|c| c.id_field.as_str()).unwrap_or("index");
    let lowered = filter.to_lowercase();

    let mut models = Vec::new();
    for row in rows.iter() {
        let first = keys
            .first()
            .and_then(|k| row.get(k.as_str()))
            .map(protocol::cell)
            .unwrap_or_default();
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let index_str = row.get(id_field).map(protocol::cell).unwrap_or_default();
        let classname = protocol::row_prefab_id(row)
            .and_then(|pid| state.prefab_map.get(&pid).cloned())
            .or_else(|| protocol::row_prefab(row));
        let display_name = classname
            .clone()
            .unwrap_or_else(|| name_or_first(name, &first));
        if !lowered.is_empty()
            && !format!("{first} {name} {display_name}")
                .to_lowercase()
                .contains(&lowered)
        {
            continue;
        }
        models.push(RowModel {
            index_str,
            display_name,
            classname,
            position: protocol::row_position(row),
            depth: 0,
            has_children: false,
            expanded: false,
        });
    }
    Some(SidebarData {
        label,
        get_mode,
        total: rows.len(),
        models,
        tree: false,
    })
}

/// Activate a collection — the egui rail-switch path: set the active id and
/// fetch immediately when the cached list is stale (`ensure_active_list`).
fn activate(state: &Entity<StudioState>, id: &str, cx: &mut App) {
    state.update(cx, |s, _| s.set_active_collection(id));
}

// ----------------------------------------------------------------- inspect bus

/// Event emitted by [`LiveBus`]: an entity row was clicked. The workspace
/// answers by summoning/activating the shared Inspector center tab; the
/// selection snapshot itself rides in `StudioState::detail`, so the event
/// carries no payload.
pub struct InspectEntity;

/// Click bus between the Live panel's entity list and the workspace's
/// Inspector tab (the `ViewerBus`/`OpenFile` pattern).
pub struct LiveBus;

impl LiveBus {
    pub fn new() -> Self {
        Self
    }

    /// Report that the user inspected an entity row.
    pub fn inspect(&mut self, cx: &mut Context<Self>) {
        cx.emit(InspectEntity);
    }
}

impl EventEmitter<InspectEntity> for LiveBus {}

/// Body of the entity-row click (shared with the headless tests, which
/// cannot synthesize mouse events): apply the selection to `state` — the
/// detail snapshot itself rides in the state's `(col, id, rev)` cache, the
/// state reloads stale entries on the next tick — and ping `bus` so the
/// workspace summons the Inspector center tab.
pub(crate) fn select_row(
    state: &Entity<StudioState>,
    bus: &Entity<LiveBus>,
    col: &str,
    index_str: &str,
    cx: &mut App,
) {
    state.update(cx, |s, cx| {
        s.select(col.to_string(), index_str.to_string());
        // Immediate redraw of the selection (the 50ms pump would catch up,
        // but the click should show without a beat).
        cx.notify();
    });
    bus.update(cx, |b, cx| b.inspect(cx));
}

pub struct LivePanel {
    focus_handle: FocusHandle,
    state: Entity<StudioState>,
    /// Click bus to the workspace's Inspector tab; every entity-row click
    /// pings it so the tab is (re)activated.
    bus: Entity<LiveBus>,
    /// Single-line filter input; created lazily in `render` (needs `Window`).
    filter_input: Option<Entity<InputState>>,
    /// Per-collection filter text (egui `app.filters[id]`; the gpui
    /// `StudioState` has no filters field, so it lives on the panel).
    filters: HashMap<String, String>,
    /// Collection the filter input currently mirrors, so `set_value` fires
    /// only on a collection switch (a repeated set would notify forever).
    filter_col: Option<String>,
}

impl LivePanel {
    pub fn new(state: Entity<StudioState>, bus: Entity<LiveBus>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            focus_handle: cx.focus_handle(),
            state,
            bus,
            filter_input: None,
            filters: HashMap::new(),
            filter_col: None,
        }
    }

    fn ensure_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.filter_input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("filter…"));
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let value = input.read(cx).value().to_string();
                    let col = this.state.read(cx).active_collection.clone();
                    if let Some(col) = col {
                        this.filters.insert(col, value);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        self.filter_input = Some(input.clone());
        input
    }

    /// Filter box (egui `filter_box`): magnifier glyph + single-line input
    /// whose value mirrors the active collection's filter.
    fn filter_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = self.ensure_filter_input(window, cx);
        let col = self.state.read(cx).active_collection.clone();
        if self.filter_col != col {
            let value = col
                .as_ref()
                .and_then(|id| self.filters.get(id).cloned())
                .unwrap_or_default();
            input.update(cx, |st, cx| st.set_value(value, window, cx));
            self.filter_col = col;
        }
        h_flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .text_color(theme::MUTED)
                    .child(fa::sized(SEARCH, px(11.))),
            )
            .child(Input::new(&input).flex_1().min_w_0())
            .into_any_element()
    }

    /// The whole sidebar: header + pills + filter + rows for the active
    /// collection, the collection picker when none is active (egui's rail
    /// buttons owned collection switching; the gpui panel owns it).
    fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        let (collections, active, connected, data) = {
            let st = self.state.read(cx);
            let data = st.active_collection.as_deref().and_then(|id| {
                let filter = self.filters.get(id).cloned().unwrap_or_default();
                snapshot(st, id, &filter)
            });
            (
                st.collections.clone(),
                st.active_collection.clone(),
                st.conn_state == ConnState::Connected,
                data,
            )
        };

        let mut sidebar = v_flex()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_shrink_0()
            .bg(theme::PANEL)
            .px_2()
            .py_1p5()
            .gap_1p5()
            .overflow_hidden();

        match (active.as_deref(), data) {
            // Cached list: header(label, count) + pills + filter + rows.
            (Some(id), Some(d)) => {
                sidebar = sidebar.child(header(&d.label, &d.total.to_string()));
                if collections.len() > 1 {
                    sidebar = sidebar.child(pills(&collections, active.as_deref(), &self.state));
                }
                sidebar = sidebar.child(self.filter_row(window, cx));
                sidebar = sidebar.child(rows(id, d, mono, self.state.clone(), self.bus.clone()));
            }
            // Active but not fetched yet: egui's early-return header branch
            // (id as the title, connection status as the badge).
            (Some(id), None) => {
                sidebar = sidebar.child(header(
                    id,
                    if connected {
                        "no data"
                    } else {
                        "not connected"
                    },
                ));
                if collections.len() > 1 {
                    sidebar = sidebar.child(pills(&collections, active.as_deref(), &self.state));
                }
            }
            // No active collection: the picker replaces the egui rail.
            (None, _) => {
                if collections.is_empty() {
                    sidebar = sidebar
                        .child(header(
                            "Live",
                            if connected {
                                "no collections"
                            } else {
                                "not connected"
                            },
                        ))
                        .child(hint(if connected {
                            "the inspector reports no collections"
                        } else {
                            "connect to the inspector to browse collections"
                        }));
                } else {
                    sidebar = sidebar
                        .child(header("Live", "select a collection"))
                        .child(picker(&collections, &self.state, mono));
                }
            }
        }
        sidebar.into_any_element()
    }
}

impl EventEmitter<PanelEvent> for LivePanel {}

impl Focusable for LivePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BasePanel for LivePanel {
    fn panel_name(&self) -> &'static str {
        "LivePanel"
    }
}

impl Panel for LivePanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "Live"
    }
}

impl Render for LivePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Sidebar only: the detail view lives in the Inspector center tab
        // (summoned by the workspace on entity clicks), not beside the list.
        self.render_sidebar(window, cx)
    }
}

/// Section header (egui `sidebar_header`): small title, muted badge.
fn header(title: &str, right: &str) -> Div {
    h_flex()
        .justify_between()
        .items_center()
        .child(
            div()
                .text_size(px(LABEL_SIZE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::TEXT)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(LABEL_SIZE))
                .text_color(theme::MUTED)
                .child(right.to_string()),
        )
}

fn hint(text: &str) -> Div {
    div()
        .text_size(px(LABEL_SIZE))
        .text_color(theme::FAINT)
        .child(text.to_string())
}

/// Compact collection switcher, shown when more than one collection exists
/// (the egui rail had one button per collection; here they are pills).
fn pills(
    collections: &[CollectionDescriptor],
    active: Option<&str>,
    state: &Entity<StudioState>,
) -> AnyElement {
    let mut bar = h_flex().flex_wrap().gap_1();
    for (ix, c) in collections.iter().enumerate() {
        let on = active == Some(c.id.as_str());
        let (bg, fg) = if on {
            (theme::ACCENT, theme::ACCENT_TEXT)
        } else {
            (theme::PANEL_ALT, theme::TEXT_DIM)
        };
        let mut pill = div()
            .id(("live-col", ix))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_1()
            .px_1p5()
            .py_0p5()
            .rounded(px(3.))
            .bg(bg)
            .text_color(fg)
            .text_size(px(LABEL_SIZE))
            .child(fa::sized(collection_glyph(&c.id), px(10.)))
            .child(c.label.clone());
        if !on {
            pill = pill.hover(|s| s.bg(theme::HOVER));
        }
        pill = pill.on_click({
            let state = state.clone();
            let id = c.id.clone();
            move |_, _, cx| activate(&state, &id, cx)
        });
        bar = bar.child(pill);
    }
    bar.into_any_element()
}

/// The no-active-collection picker (replaces the egui rail buttons).
fn picker(
    collections: &[CollectionDescriptor],
    state: &Entity<StudioState>,
    mono: SharedString,
) -> AnyElement {
    let mut list = v_flex()
        .id("live-picker")
        .gap_0p5()
        .overflow_y_scroll()
        .flex_1()
        .min_h_0();
    for (ix, c) in collections.iter().enumerate() {
        let mut row = div()
            .id(("live-pick", ix))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(px(2.))
            .hover(|s| s.bg(theme::HOVER))
            .child(
                div()
                    .flex()
                    .w(px(16.))
                    .justify_center()
                    .text_color(theme::ACCENT)
                    .child(fa::sized(collection_glyph(&c.id), px(12.))),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(NAME_SIZE))
                            .text_color(theme::TEXT)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(c.label.clone()),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(POS_SIZE))
                            .text_color(theme::MUTED)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(format!("{} · {}", c.id, mode_names(c))),
                    ),
            );
        row = row.on_click({
            let state = state.clone();
            let id = c.id.clone();
            move |_, _, cx| activate(&state, &id, cx)
        });
        list = list.child(row);
    }
    list.into_any_element()
}

/// The active collection's visible rows as a virtual list (egui
/// ScrollArea over entity_row/sidebar_row rows). Every row is the same
/// single-line slot.
fn rows(
    id: &str,
    d: SidebarData,
    mono: SharedString,
    state: Entity<StudioState>,
    bus: Entity<LiveBus>,
) -> AnyElement {
    let get_mode = d.get_mode;
    let tree = d.tree;
    let models = Arc::new(d.models);
    let col = id.to_string();

    uniform_list("live-rows", models.len().max(1), move |range, _, cx| {
        let selected = state
            .read(cx)
            .selection
            .as_ref()
            .filter(|s| s.col == col)
            .map(|s| s.index_str.clone());
        range
            .map(|ix| match models.get(ix) {
                Some(m) => {
                    let selected = selected.as_deref() == Some(m.index_str.as_str());
                    entity_row(
                        ix,
                        m,
                        selected,
                        tree,
                        &col,
                        &state,
                        &bus,
                        mono.clone(),
                    )
                    .into_any_element()
                }
                // Keeps the measured slot when the list is empty.
                None => div().h(px(ROW_PLAIN)).into_any_element(),
            })
            .collect::<Vec<_>>()
    })
    .flex_1()
    .min_h_0()
    .w_full()
    .into_any_element()
}

/// Entity list row: one line — in tree mode a 12px ▸/▾ slot (the chevron
/// toggles the children; leaves keep an empty spacer so names line up),
/// then the 16px prefab icon, the display name (flex, ellipsis), and a
/// right-aligned muted monospace "x y z" when the entity has a position
/// (egui `entity_row`). Tree depth only shifts the left padding — the
/// `uniform_list` slot itself stays flat. Selected rows invert to the
/// accent background; missing icon/prefab degrades to a plain name row
/// (egui `sidebar_row`).
#[allow(clippy::too_many_arguments)]
fn entity_row(
    ix: usize,
    m: &RowModel,
    selected: bool,
    tree: bool,
    col: &str,
    state: &Entity<StudioState>,
    bus: &Entity<LiveBus>,
    mono: SharedString,
) -> AnyElement {
    let (name_color, pos_color, icon_color) = if selected {
        (theme::ACCENT_TEXT, theme::ACCENT_TEXT, theme::ACCENT_TEXT)
    } else {
        (theme::TEXT, theme::FAINT, theme::MUTED)
    };

    let mut row = div()
        .id(("live-row", ix))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1p5()
        .pl(px(ROW_PAD + m.depth as f32 * INDENT_STEP))
        .pr(px(ROW_PAD))
        .h(px(ROW_PLAIN))
        .rounded(px(2.))
        .when(selected, |d| d.bg(theme::ACCENT))
        .when(!selected, |d| d.hover(|s| s.bg(theme::HOVER)));

    // Tree slot: a fixed 12px cell — either the ▸/▾ chevron (clickable,
    // toggles the entity's children) or an empty spacer so leaves line up
    // with their branched siblings. Flat/legacy rows render neither.
    if tree && m.has_children {
        let glyph = if m.expanded {
            fa::CHEVRON_DOWN
        } else {
            CHEVRON_RIGHT
        };
        let (chevron_color, hover) = if selected {
            (theme::ACCENT_TEXT, false)
        } else {
            (theme::MUTED, true)
        };
        let mut chevron = div()
            .id(("live-chevron", ix))
            .flex()
            .w(px(ARROW_W))
            .items_center()
            .justify_center()
            .text_color(chevron_color)
            .child(fa::sized(glyph, px(9.)));
        if hover {
            chevron = chevron.hover(|s| s.text_color(theme::TEXT));
        }
        chevron = chevron.on_click({
            let state = state.clone();
            let id: u64 = m.index_str.parse().unwrap_or(0);
            move |_, _, cx| {
                state.update(cx, |s, cx| {
                    s.toggle_expand(id);
                    cx.notify();
                });
            }
        });
        row = row.child(chevron);
    } else if tree {
        row = row.child(div().w(px(ARROW_W)));
    }

    if let Some(classname) = &m.classname {
        row = row.child(
            div()
                .flex()
                .w(px(16.))
                .justify_center()
                .text_color(icon_color)
                .child(fa::sized(prefab_glyph(classname), px(12.))),
        );
    }

    // The name flexes as the spacer: the position always hugs the row's
    // right edge. Both halves ellipsize when the sidebar runs out of width.
    row = row.child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_size(px(NAME_SIZE))
            .text_color(name_color)
            .child(m.display_name.clone()),
    );

    if let Some(p) = m.position {

        row = row.child(
            div()
                .font_family(mono)
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(POS_SIZE))
                .text_color(pos_color)
                .child(protocol::format_position(&p)),
        );
    }

    row = row.on_click({
        let state = state.clone();
        let bus = bus.clone();
        let col = col.to_string();
        let index_str = m.index_str.clone();
        move |_, _, cx| select_row(&state, &bus, &col, &index_str, cx)
    });
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use deerpunk_studio::protocol::{CollectionDescriptor, CollectionGroup, CollectionMode};

    use super::{collection_glyph, name_or_first, prefab_glyph, snapshot};
    use crate::state::{EntityRow, StudioState, bare_test_state, seed_entity_rows};

    /// A bare `StudioState` without the `new()` side effects (config load,
    /// project open, inspector auto-connect).
    fn test_state() -> StudioState {
        bare_test_state()
    }

    fn entities_descriptor() -> CollectionDescriptor {
        CollectionDescriptor {
            id: "serverentities".into(),
            label: "Entities".into(),
            group: CollectionGroup::Runtime,
            modes: vec![CollectionMode::List, CollectionMode::Get],
            id_field: "index".into(),
            nested_in: None,
        }
    }

    fn row(id: u64, name: &str, parent: Option<u64>, classname: &str) -> EntityRow {
        EntityRow {
            id,
            name: name.into(),
            parent,
            pos: [0.; 3],
            classname: Some(classname.into()),
        }
    }

    /// The empty-filter view is the depth-first tree: collapsed parents hide
    /// their children, an expanded parent splices them right after it at
    /// depth+1; the non-empty filter flattens over `{name} {classname}`.
    #[test]
    fn snapshot_builds_tree_and_filter_flattens() {
        let mut state = test_state();
        state.collections = vec![entities_descriptor()];
        seed_entity_rows(
            &mut state,
            "serverentities",
            vec![
                row(1, "player", None, "player"),
                row(2, "child", Some(1), "item_drop"),
                row(3, "misc ent", None, ""),
            ],
        );

        // Collapsed by default: the child is hidden, roots in row order.
        let tree = snapshot(&state, "serverentities", "").expect("tree");
        assert_eq!(tree.tree, true);
        assert_eq!(tree.total, 3);
        let ids: Vec<&str> = tree.models.iter().map(|m| m.display_name.as_str()).collect();
        assert_eq!(ids, vec!["player", "misc ent"]);
        assert_eq!(tree.models[0].index_str, "1");
        assert!(tree.models[0].has_children);
        assert!(!tree.models[0].expanded);
        assert_eq!(tree.models[0].depth, 0);

        // Expanding the root splices its child right after it, depth+1.
        state.toggle_expand(1);
        let tree = snapshot(&state, "serverentities", "").expect("tree");
        let depths: Vec<usize> = tree.models.iter().map(|m| m.depth).collect();
        assert_eq!(
            tree.models
                .iter()
                .map(|m| m.display_name.as_str())
                .collect::<Vec<_>>(),
            vec!["player", "child", "misc ent"]
        );
        assert_eq!(depths, vec![0, 1, 0]);
        assert!(tree.models[0].expanded);
        assert!(!tree.models[1].has_children);

        // Non-empty filter: the flat view — no arrows, no indent.
        let flat = snapshot(&state, "serverentities", "PLAY").expect("filter result");
        assert_eq!(flat.models.len(), 1);
        assert_eq!(flat.models[0].display_name, "player");
        assert!(!flat.models[0].has_children);
        assert_eq!(flat.models[0].depth, 0);
        assert!(
            snapshot(&state, "serverentities", "zzz")
                .expect("filter result")
                .models
                .is_empty()
        );
    }

    /// Classname resolution rides on the seeded rows (the prefab map is
    /// re-resolved by the state layer); position renders only when non-zero.
    #[test]
    fn snapshot_resolves_classname_and_position() {
        let mut state = test_state();
        state.collections = vec![entities_descriptor()];
        let mut positioned = row(7, "shooter", None, "player");
        positioned.pos = [1.5, 0.0, -3.25];
        seed_entity_rows(&mut state, "serverentities", vec![positioned]);

        let snap = snapshot(&state, "serverentities", "").expect("tree");
        assert_eq!(snap.models[0].classname.as_deref(), Some("player"));
        assert_eq!(snap.models[0].position, Some([1.5, 0.0, -3.25]));
        assert_eq!(snap.models[0].index_str, "7");
    }

    /// Legacy `prefab` strings and custom `id_field`s resolve like egui:
    /// classname falls back to the row's `prefab`, the click index comes
    /// from the descriptor's `id_field`.
    #[test]
    fn snapshot_falls_back_to_legacy_prefab_and_id_field() {
        let mut state = test_state();
        state.collections = vec![CollectionDescriptor {
            id: "methoddb".into(),
            label: "Methods".into(),
            group: CollectionGroup::Definitions,
            modes: vec![CollectionMode::List],
            id_field: "name".into(),
            nested_in: None,
        }];
        state.lists.insert(
            "methoddb".into(),
            json!({"count": 1, "entries": [
                {"name": "cam_shake", "prefab": "item_drop"}
            ]}),
        );

        let snap = snapshot(&state, "methoddb", "").expect("cached list");
        assert!(!snap.get_mode, "list-only collection: no .get fetch");
        assert_eq!(snap.models.len(), 1);
        let m = &snap.models[0];
        assert_eq!(m.classname.as_deref(), Some("item_drop"));
        assert_eq!(m.display_name, "item_drop");
        assert_eq!(m.index_str, "cam_shake");
    }

    /// No cached list → `None` (the header-only branch). Entity
    /// collections render the empty tree instead (the first fetch is
    /// imminent), so this only holds for the legacy path.
    #[test]
    fn snapshot_without_cached_list_is_none() {
        let mut state = test_state();
        state.collections = vec![CollectionDescriptor {
            id: "methoddb".into(),
            label: "Methods".into(),
            group: CollectionGroup::Definitions,
            modes: vec![CollectionMode::List],
            id_field: "name".into(),
            nested_in: None,
        }];
        assert!(snapshot(&state, "methoddb", "").is_none());
    }

    /// Glyph tables keep the egui mapping (Phosphor → FA6 solid).
    #[test]
    fn glyph_tables_match_egui_mapping() {
        assert_eq!(prefab_glyph("player"), '\u{f007}');
        assert_eq!(prefab_glyph("item_drop"), '\u{f487}');
        assert_eq!(prefab_glyph("main_menu"), '\u{f03e}');
        assert_eq!(prefab_glyph("loading_screen"), '\u{f03e}');
        assert_eq!(prefab_glyph("whatever"), '\u{f1b2}');

        assert_eq!(collection_glyph("entities"), '\u{f1b2}');
        assert_eq!(collection_glyph("assets"), '\u{e4e3}');
        assert_eq!(collection_glyph("players"), '\u{f0c0}');
        assert_eq!(collection_glyph("systems"), '\u{f625}');
        assert_eq!(collection_glyph("fmod_events"), '\u{f001}');
        assert_eq!(collection_glyph("methoddb"), '\u{f0ca}');
        assert_eq!(collection_glyph("unknown"), '\u{f1c0}');
    }

    /// `name` wins over the first cell only when non-empty (egui
    /// `name_or_first`).
    #[test]
    fn name_or_first_prefers_non_empty_name() {
        assert_eq!(name_or_first("named", "first"), "named");
        assert_eq!(name_or_first("", "first"), "first");
    }
}
