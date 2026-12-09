//! Live-detail view (center pane of the Live zone / Inspector tab): the
//! selected entity as a masonry of component cards with editable value
//! boxes, per the React/Tailwind mock spec; payloads that are not an
//! entity render the same property-row tree without the card frames.
//!
//! Rendering is virtualized with gpui-base's [`v_virtual_list`] (variable
//! item heights): the filter/collapse state folds the masonry into
//! *bands* — horizontal slices across all columns — and only the on-screen
//! bands are built. Each band lays out one *piece* per column (card header,
//! property row, pad) absolutely positioned at the column's x offset. A
//! piece spanning several bands renders whole at its top band and simply
//! overflows the band box downward over the (empty) continuation bands:
//! `virtual_list` masks only at the scroll viewport, never per item, so
//! nothing is clipped. The layout rebuilds only on state changes (filter,
//! collapse, column-count change) — a multi-thousand-property entity keeps
//! the same per-frame cost as a small one.
//!
//! Value edits are local overrides keyed `"<slug>.<path>.<index>"` (the
//! protocol has no write RPC); the text lives in a lazily created
//! [`InputState`] kept for the view's lifetime, so edits survive collapse,
//! filtering and scrolling.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::base::input::{Input, InputState};
use gpui_kit::base::{Scrollbar, ScrollbarMode, VirtualListScrollHandle, v_virtual_list};
use gpui_kit::component::input::InputEvent;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use deerpunk_studio::protocol::{ComponentSnapshot, EntityGetResult, component_icon as proto_icon};

use crate::{component_icon, theme};

// ── mock palette (hex literals from the reference design) ───────────────

const C_BG: &str = "#1e1b24";
const C_TEXT: &str = "#d9d5e0";
const C_META: &str = "#a49dad";
const C_HEADER_BORDER: &str = "#38323f";
const C_DOT: &str = "#78a878";
const C_FILTER_BG: &str = "#211d29";
const C_FILTER_BORDER: &str = "#443c4e";
const C_FOCUS: &str = "#a38ad9";
const C_CARD_BORDER: &str = "#3c3546";
const C_CARD_BG: &str = "#2b2535";
const C_HEAD_BG: &str = "#302a3a";
const C_HEAD_HOVER: &str = "#383143";
const C_HEAD_TEXT: &str = "#e2dce9";
const C_CHEVRON: &str = "#9a91a7";
const C_BOX_BORDER: &str = "#494052";
const C_BOX_BG: &str = "#211d29";
const C_NAME: &str = "#bfc7d8";
const C_VECTOR: &str = "#e2dce9";
const C_SCALAR: &str = "#e6bd87";
const C_PREFAB: &str = "#9dd5aa";
const C_NO_MATCH: &str = "#a29aaf";
const AXIS_TEXT: [&str; 4] = ["#ef8b93", "#91cda0", "#86b8f4", "#d2a1ee"];
const AXIS_BG: [&str; 4] = ["#422b36", "#293d35", "#29364c", "#3c304b"];
const AXIS_LABELS: [&str; 4] = ["X", "Y", "Z", "W"];

/// `#rrggbb` → gpui color; a malformed value parses as black.
fn hex(s: &str) -> Hsla {
    let n = u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0);
    Rgba {
        r: ((n >> 16) & 0xff) as f32 / 255.,
        g: ((n >> 8) & 0xff) as f32 / 255.,
        b: (n & 0xff) as f32 / 255.,
        a: 1.,
    }
    .into()
}

// ── layout metrics ──────────────────────────────────────────────────────

/// Card header button height (py 8 × 2 + one 12px mono line).
const HEADER_H: f32 = 34.;
/// Muted hint line under a field-less card's header.
const HINT_H: f32 = 24.;
/// Property row slot: the 26px box plus the 6px body gap below it.
const ROW_H: f32 = 32.;
/// The 26px value box inside a property row (also the group label line).
const ROW_BOX_H: f32 = 26.;
/// The card's last property row carries no trailing gap.
const LAST_ROW_H: f32 = 26.;
/// Body padding top/bottom inside a card (px 12).
const PAD_H: f32 = 12.;
/// Vertical gap between stacked cards in a column.
const GAP_H: f32 = 12.;
/// Card corner radius.
const CARD_R: f32 = 5.;
/// Body padding around the masonry.
const BODY_PAD: f32 = 12.;
/// Property-name column width.
const NAME_W: f32 = 84.;
/// Indent per JSON nesting level.
const LEVEL_INDENT: f32 = 14.;

/// Measured column count for a body content width (mock breakpoints).
fn column_count(width: f32) -> usize {
    if width >= 1100. {
        3
    } else if width >= 820. {
        2
    } else {
        1
    }
}

/// Column widths (px): percentage of the body width clamped by the mock's
/// maxima; the wide column is always column 0.
fn column_widths(width: f32, cols: usize) -> Vec<f32> {
    match cols {
        1 => vec![width.min(480.)],
        2 => vec![(width * 0.52).min(480.), (width * 0.48).min(320.)],
        _ => vec![
            (width * 0.52).min(480.),
            (width * 0.24).min(320.),
            (width * 0.24).min(320.),
        ],
    }
}

// ── payload model ───────────────────────────────────────────────────────

/// One visible content line of a card body: a property row (scalar or
/// vector), a collapsible group label, or the bare root scalar of a raw
/// payload. All of a card's cells are built once, in document order;
/// visibility applies at layout time through the group depths.
#[derive(Clone)]
struct Cell {
    label: String,
    label_color: Hsla,
    depth: usize,
    kind: CellKind,
    /// Collapsible group id (chevron toggles it through `open`).
    group_id: Option<String>,
    /// Dotted value path for editable cells; boxes append `.{index}`
    /// (`"<slug>.<field>.<index>"`, index 0 for scalars).
    edit_prefix: Option<String>,
}

#[derive(Clone, PartialEq)]
enum CellKind {
    Scalar(Value),
    /// 2..=4 numbers → XYZW boxes.
    Vector(Vec<Value>),
    Group,
}

/// One component card (entity mode), or the single frameless card that
/// carries a non-entity payload.
struct Card {
    slug: String,
    /// Server-registered component icon: a Font Awesome solid *name*
    /// (protocol `icon`, optional `fa-` prefix) and its `icon_color`
    /// tint. Empty on the frameless raw card.
    icon: Option<String>,
    icon_color: Option<String>,
    /// Id the chevron toggles (`comp_{i}`); empty on the raw card.
    open_id: String,
    /// TransformComponent always deals into column 0.
    pinned: bool,
    kind: CardKind,
}

enum CardKind {
    Tag,
    Unregistered,
    /// Registered component data as the flat cell list.
    Data { cells: Vec<Cell> },
    /// Non-entity payload: property rows without a card frame.
    Raw { cells: Vec<Cell> },
}

impl Card {
    fn disabled(&self) -> bool {
        match &self.kind {
            CardKind::Tag | CardKind::Unregistered => true,
            CardKind::Data { cells } => cells.is_empty(),
            CardKind::Raw { .. } => false,
        }
    }

    fn hint(&self) -> Option<&'static str> {
        match &self.kind {
            CardKind::Tag => Some("tag"),
            CardKind::Unregistered => Some("no properties registered"),
            _ => None,
        }
    }
}

// ── virtualization model ────────────────────────────────────────────────

/// One masonry piece: a fixed-height rectangle in one column. `framed` is
/// false for the frameless rows of a raw payload. The four flags carry the
/// card frame slice this piece draws (rounded corners + which borders) —
/// the frame is reconstructed across the pieces of a card exactly like the
/// old `CardEdge` trick.
#[derive(Clone)]
struct Piece {
    card: usize,
    framed: bool,
    h: f32,
    rt: bool,
    rb: bool,
    bt: bool,
    bb: bool,
    kind: PieceKind,
}

#[derive(Clone)]
enum PieceKind {
    Header,
    Hint(&'static str),
    Row { cell: usize },
    Pad,
}

/// A horizontal slice of the masonry: per column, the piece covering this
/// slice and whether it *starts* here (only starting pieces render; the
/// rest are painted by the piece's own overflow from its top band).
struct Band {
    h: f32,
    cells: Vec<Option<(Piece, bool)>>,
}

struct Layout {
    cols: usize,
    widths: Vec<f32>,
    xs: Vec<f32>,
    bands: Vec<Band>,
    /// Stacked (real) height of each column — bands tile the max exactly.
    /// Read by the band-tiling unit test only.
    #[cfg_attr(not(test), allow(dead_code))]
    col_heights: Vec<f32>,
}

/// Build the Live-zone detail view for `detail`: a masonry of component
/// cards with a filter field and editable value boxes. Payloads that are not
/// an [`EntityGetResult`] fall back to the raw property-row tree;
/// `Value::Null` renders the centered "Select an item" placeholder.
/// `prefab_map` is part of the callers' contract and currently unused.
///
/// Each call builds a fresh view (default-open collapse state) — callers
/// should create it when the selection changes and keep the returned view,
/// not call this every frame.
pub fn detail(
    detail: &Value,
    prefab_map: &HashMap<u32, String>,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let _ = window;
    cx.new(|_| LiveDetail::new(detail, prefab_map)).into()
}

pub struct LiveDetail {
    entity: Option<EntityGetResult>,
    /// The untouched payload for the raw-JSON fallback.
    raw: Value,
    /// Entity components in payload order, or the single raw card.
    cards: Vec<Card>,
    /// Ids of expanded cards/groups, prefilled the egui way
    /// (`default_open(depth < 2)` for groups, every card open).
    open: HashSet<String>,
    /// Case-insensitive substring over slugs and field names.
    filter: String,
    filter_input: Option<Entity<InputState>>,
    /// Lazily created inputs keyed by edit key — the text itself lives
    /// here, so edits survive collapse/filter/scroll.
    inputs: HashMap<String, Entity<InputState>>,
    /// Local edit overrides (`"<slug>.<path>.<index>"` → text). The
    /// protocol has no write RPC; this is display state only.
    overrides: HashMap<String, String>,
    scroll: VirtualListScrollHandle,
    /// One stable focus handle per collapsible card (Tab order); field-less
    /// cards never get one.
    focus_handles: HashMap<usize, FocusHandle>,
    /// Last measured body content width (from the body canvas); drives the
    /// column count.
    body_width: f32,
    dirty: bool,
    layout: Option<Layout>,
}

impl LiveDetail {
    /// The chevron click handler body for cards and groups: flip the id's
    /// membership in the open set, invalidate the layout, re-render.
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        self.flip_open(id);
        cx.notify();
    }

    /// The context-free half of [`Self::toggle`] — what the unit tests walk.
    fn flip_open(&mut self, id: &str) {
        if !self.open.remove(id) {
            self.open.insert(id.to_owned());
        }
        self.dirty = true;
    }

    /// The card header's focus handle; `None` for field-less cards, which
    /// are not in the Tab order at all (nothing to skip at traversal time).
    #[cfg(test)]
    pub(crate) fn card_focus(&self, card_ix: usize) -> Option<FocusHandle> {
        self.focus_handles.get(&card_ix).cloned()
    }

    /// The filter input's focus handle — a legitimate tab stop alongside
    /// the card headers.
    #[cfg(test)]
    pub(crate) fn filter_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.filter_input.as_ref().map(|input| input.focus_handle(cx))
    }

    /// The body scrollbar's overflow: positive when the masonry is taller
    /// than the viewport (the scrollbar shows), zero or less when it fits
    /// (gpui-base skips painting the track entirely).
    #[cfg(test)]
    pub(crate) fn scroll_overflow(&self) -> f32 {
        f32::from(self.scroll.max_offset().y)
    }

    /// The filter input's Change handler body (what the subscription runs).
    fn set_filter(&mut self, text: String) {
        if text != self.filter {
            self.filter = text;
            self.dirty = true;
        }
    }

    /// A value input's Change handler body (what the subscription runs).
    fn record_override(&mut self, key: &str, text: String) {
        self.overrides.insert(key.to_owned(), text);
    }

    /// Build the view from a payload with default-open collapse state.
    /// Crate-visible: `detail()` wraps it, and the headless tests render it
    /// directly.
    pub(crate) fn new(detail: &Value, prefab_map: &HashMap<u32, String>) -> Self {
        let entity = serde_json::from_value::<EntityGetResult>(detail.clone()).ok();
        let mut cards = Vec::new();
        let mut open = HashSet::new();
        // The prefab map stays a `detail()` contract parameter (callers
        // still pass it), but the mock's header shows no classname meta.
        let _ = prefab_map;
        match &entity {
            Some(entity) => {
                for (i, comp) in entity.components.iter().enumerate() {
                    let slug = comp.slug().to_string();
                    let (icon, icon_color) = proto_icon(comp);
                    let open_id = format!("comp_{i}");
                    let kind = match comp {
                        ComponentSnapshot::Tag { .. } => CardKind::Tag,
                        ComponentSnapshot::Unregistered { .. } => CardKind::Unregistered,
                        ComponentSnapshot::Data { data, .. } if is_unregistered(data) => {
                            CardKind::Unregistered
                        }
                        ComponentSnapshot::Data { data, .. } => {
                            // Component cards default open (egui parity);
                            // their groups follow the depth defaults.
                            open.insert(open_id.clone());
                            let mut cells = Vec::new();
                            collect_cells(data, &open_id, &slug, 0, &mut cells, &mut open);
                            CardKind::Data { cells }
                        }
                    };
                    cards.push(Card {
                        pinned: slug == "TransformComponent",
                        slug,
                        icon: icon.map(str::to_owned),
                        icon_color: icon_color.map(str::to_owned),
                        open_id,
                        kind,
                    });
                }
            }
            None => {
                let mut cells = Vec::new();
                collect_cells(detail, "detail", "", 0, &mut cells, &mut open);
                cards.push(Card {
                    slug: String::new(),
                    icon: None,
                    icon_color: None,
                    open_id: String::new(),
                    pinned: false,
                    kind: CardKind::Raw { cells },
                });
            }
        }
        Self {
            entity,
            raw: detail.clone(),
            cards,
            open,
            filter: String::new(),
            filter_input: None,
            inputs: HashMap::new(),
            overrides: HashMap::new(),
            scroll: VirtualListScrollHandle::new(),
            focus_handles: HashMap::new(),
            body_width: 0.,
            dirty: true,
            layout: None,
        }
    }

    /// Cards surviving the filter (raw payloads always show their card).
    fn visible_cards(&self) -> Vec<usize> {
        if self.entity.is_none() {
            return (0..self.cards.len()).collect();
        }
        let f = self.filter.to_lowercase();
        self.cards
            .iter()
            .enumerate()
            .filter(|(_, card)| {
                f.is_empty()
                    || card.slug.to_lowercase().contains(&f)
                    || match &card.kind {
                        CardKind::Data { cells } => cells
                            .iter()
                            .any(|cell| cell.label.to_lowercase().contains(&f)),
                        _ => false,
                    }
            })
            .map(|(ix, _)| ix)
            .collect()
    }

    /// Indices of `cells` visible under the current collapse state: a
    /// closed group's whole subtree (deeper cells) drops out.
    fn visible_cell_indices(cells: &[Cell], open: &HashSet<String>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < cells.len() {
            let cell = &cells[i];
            out.push(i);
            if cell.kind == CellKind::Group && !open.contains(cell.group_id.as_deref().unwrap()) {
                let depth = cell.depth;
                i += 1;
                while i < cells.len() && cells[i].depth > depth {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        out
    }

    /// Estimated card height for column balancing (mock formula).
    fn card_est(&self, ix: usize) -> f32 {
        let card = &self.cards[ix];
        match &card.kind {
            CardKind::Data { cells } => {
                let rows = Self::visible_cell_indices(cells, &self.open).len();
                if rows > 0 && self.open.contains(&card.open_id) {
                    48. + 32. * rows as f32
                } else {
                    40.
                }
            }
            _ => 40.,
        }
    }

    /// The card's fixed-height pieces, top to bottom.
    fn card_pieces(&self, ix: usize) -> Vec<Piece> {
        let card = &self.cards[ix];
        let header = |rt: bool, rb: bool| Piece {
            card: ix,
            framed: true,
            h: HEADER_H,
            rt,
            rb,
            bt: true,
            bb: rb,
            kind: PieceKind::Header,
        };
        match &card.kind {
            CardKind::Raw { cells } => self.row_pieces(ix, false, cells),
            CardKind::Data { cells } if cells.is_empty() => vec![header(true, true)],
            CardKind::Data { cells } => {
                if !self.open.contains(&card.open_id) {
                    return vec![header(true, true)];
                }
                let mut pieces = vec![
                    header(true, false),
                    Piece {
                        card: ix,
                        framed: true,
                        h: PAD_H,
                        rt: false,
                        rb: false,
                        bt: true,
                        bb: false,
                        kind: PieceKind::Pad,
                    },
                ];
                let rows = self.row_pieces(ix, true, cells);
                if rows.is_empty() {
                    // Every visible row collapsed away (nested groups all
                    // closed): the header closes the card frame itself.
                    return vec![header(true, true)];
                }
                pieces.extend(rows);
                pieces.push(Piece {
                    card: ix,
                    framed: true,
                    h: PAD_H,
                    rt: false,
                    rb: true,
                    bt: false,
                    bb: true,
                    kind: PieceKind::Pad,
                });
                pieces
            }
            CardKind::Tag | CardKind::Unregistered => {
                let hint = card.hint().unwrap_or_default();
                vec![
                    header(true, false),
                    Piece {
                        card: ix,
                        framed: true,
                        h: HINT_H,
                        rt: false,
                        rb: true,
                        bt: true,
                        bb: true,
                        kind: PieceKind::Hint(hint),
                    },
                ]
            }
        }
    }

    /// Property-row pieces for a card body (frameless for raw payloads).
    /// The last row drops its trailing gap.
    fn row_pieces(&self, card: usize, framed: bool, cells: &[Cell]) -> Vec<Piece> {
        let visible = Self::visible_cell_indices(cells, &self.open);
        let count = visible.len();
        visible
            .into_iter()
            .enumerate()
            .map(|(row, cell)| Piece {
                card,
                framed,
                h: if row + 1 == count { LAST_ROW_H } else { ROW_H },
                rt: false,
                rb: false,
                bt: false,
                bb: false,
                kind: PieceKind::Row { cell },
            })
            .collect()
    }

    /// Deal the visible cards into columns (shortest estimated column
    /// wins; TransformComponent pins to column 0) and slice the columns
    /// into bands at every piece boundary.
    fn build_layout(&self, width: f32) -> Layout {
        let cols = column_count(width);
        let widths = column_widths(width, cols);
        let mut xs = Vec::with_capacity(cols);
        let mut x = 0.;
        for w in &widths {
            xs.push(x);
            x += w + GAP_H;
        }
        let mut col_pieces: Vec<Vec<(f32, Piece)>> = (0..cols).map(|_| Vec::new()).collect();
        let mut col_est = vec![0f32; cols];
        let mut col_h = vec![0f32; cols];
        for ix in self.visible_cards() {
            let col = if self.cards[ix].pinned {
                0
            } else {
                // First column with the smallest estimate (the mock's
                // `heights.indexOf(Math.min(...))`).
                (1..cols).fold(0, |best, c| {
                    if col_est[c] < col_est[best] { c } else { best }
                })
            };
            let gap = if col_pieces[col].is_empty() { 0. } else { GAP_H };
            col_est[col] += self.card_est(ix) + gap;
            let mut y = col_h[col] + gap;
            for piece in self.card_pieces(ix) {
                let h = piece.h;
                col_pieces[col].push((y, piece));
                y += h;
            }
            col_h[col] = y;
        }

        // Cut points: every piece boundary across all columns.
        let mut cuts: Vec<f32> = col_pieces
            .iter()
            .flatten()
            .flat_map(|(y, p)| [*y, y + p.h])
            .collect();
        cuts.sort_by(f32::total_cmp);
        cuts.dedup();

        // Walk the bands, keeping a per-column cursor: pieces are
        // y-sorted, so the piece covering a band is at/after the cursor.
        let mut cursors = vec![0usize; cols];
        let mut bands = Vec::with_capacity(cuts.len().saturating_sub(1));
        for pair in cuts.windows(2) {
            let (y0, y1) = (pair[0], pair[1]);
            let mut cells = Vec::with_capacity(cols);
            for col in 0..cols {
                let list = &col_pieces[col];
                while matches!(list.get(cursors[col]), Some((y, p)) if y + p.h <= y0) {
                    cursors[col] += 1;
                }
                cells.push(match list.get(cursors[col]) {
                    Some((y, p)) if *y <= y0 && y + p.h >= y1 => Some((p.clone(), *y == y0)),
                    _ => None,
                });
            }
            bands.push(Band { h: y1 - y0, cells });
        }
        Layout {
            cols,
            widths,
            xs,
            bands,
            col_heights: col_h,
        }
    }

    // ── rendering ───────────────────────────────────────────────────────

    fn ensure_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.filter_input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter components…"));
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    this.set_filter(text);
                    cx.notify();
                }
            },
        )
        .detach();
        self.filter_input = Some(input.clone());
        input
    }

    /// The editable box's input, created lazily on first paint with the
    /// override (or the formatted value) as its initial text.
    fn ensure_input(
        &mut self,
        key: &str,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(state) = self.inputs.get(key) {
            return state.clone();
        }
        let initial = self.input_initial_text(key, value);
        let state = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        let owned = key.to_owned();
        cx.subscribe_in(&state, window, move |this, input, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                let text = input.read(cx).value().to_string();
                this.record_override(&owned, text);
            }
        })
        .detach();
        self.inputs.insert(key.to_owned(), state.clone());
        state
    }

    /// What a box starts out showing: the local override when one exists,
    /// else the payload value (strings unquoted).
    fn input_initial_text(&self, key: &str, value: &Value) -> String {
        self.overrides
            .get(key)
            .cloned()
            .unwrap_or_else(|| value_text(value))
    }

    fn render_band(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (h, cells) = {
            let layout = self.layout.as_ref().expect("layout built before bands");
            (layout.bands[ix].h, layout.bands[ix].cells.clone())
        };
        let mut band = div().w_full().h(px(h)).relative();
        let (layout_x, layout_w) = {
            let layout = self.layout.as_ref().unwrap();
            (layout.xs.clone(), layout.widths.clone())
        };
        for (col, cell) in cells.iter().enumerate() {
            let Some((piece, true)) = cell else { continue };
            let piece = piece.clone();
            let child = self.render_piece(&piece, window, cx);
            band = band.child(
                div()
                    .absolute()
                    .left(px(layout_x[col]))
                    .top(px(0.))
                    .w(px(layout_w[col]))
                    .h(px(piece.h))
                    .child(child),
            );
        }
        band.into_any_element()
    }

    /// One masonry piece: the card-frame slice (bg, side borders, rounded
    /// caps per flags) plus its content.
    fn render_piece(&mut self, piece: &Piece, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let bg = match piece.kind {
            PieceKind::Header => hex(C_HEAD_BG),
            _ => hex(C_CARD_BG),
        };
        let mut box_ = div().w_full().h_full();
        if piece.framed {
            box_ = box_
                .bg(bg)
                .border_x_1()
                .border_color(hex(C_CARD_BORDER))
                .when(piece.rt, |d| d.border_t_1().rounded_t(px(CARD_R)))
                .when(piece.rb, |d| d.border_b_1().rounded_b(px(CARD_R)))
                .when(piece.bt, |d| d.border_t_1())
                .when(piece.bb, |d| d.border_b_1());
        }
        let content = match &piece.kind {
            PieceKind::Header => self.render_card_header(piece.card, window, cx),
            PieceKind::Hint(text) => h_flex()
                .h_full()
                .items_center()
                .pl(px(BODY_PAD))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hex(C_CHEVRON))
                        .child(*text),
                )
                .into_any_element(),
            PieceKind::Pad => div().into_any_element(),
            PieceKind::Row { cell } => {
                // Clone just the one cell (a Value clone), never the whole
                // card body — render_band runs per visible row.
                let cell = {
                    let card = &self.cards[piece.card];
                    match &card.kind {
                        CardKind::Data { cells } | CardKind::Raw { cells } => cells[*cell].clone(),
                        _ => unreachable!("Row piece only on cell-bearing cards"),
                    }
                };
                let depth = cell.depth;
                self.render_row(&cell, depth, window, cx)
            }
        };
        box_.child(content).into_any_element()
    }

    /// Card title button: icon, slug, chevron (mock spec). Field-less cards
    /// render no chevron and don't handle clicks. Collapsible headers are
    /// tab stops with a stable focus handle: focus draws an inset ring and
    /// Enter/Space toggle (clicks focus the handle first — gpui's
    /// `track_focus` mouse-down behavior, same as the kit's `Button`).
    fn render_card_header(
        &mut self,
        card_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (slug, icon, icon_color, open_id, disabled) = {
            let card = &self.cards[card_ix];
            (
                card.slug.clone(),
                card.icon.clone(),
                card.icon_color.clone(),
                card.open_id.clone(),
                card.disabled(),
            )
        };
        let open = !disabled && self.open.contains(&open_id);
        let mut button = h_flex()
            .w_full()
            .h_full()
            .relative()
            .items_center()
            .gap(px(8.))
            .pl(px(BODY_PAD))
            .pr(px(BODY_PAD))
            .id(ElementId::Name(open_id.clone().into()))
            .debug_selector({
                let sel = format!("ld-card-{slug}");
                move || sel.clone()
            })
            .child(component_icon::component_icon(
                &slug,
                icon.as_deref(),
                icon_color.as_deref(),
            ))
            // shortcut: slugs truncate instead of break-words — pieces have
            // fixed heights; revisit if long slugs must wrap to two lines.
            .child(
                div()
                    .font_family(mono(cx))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(C_HEAD_TEXT))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(slug.clone()),
            );
        if !disabled {
            let focus_handle = self
                .focus_handles
                .entry(card_ix)
                .or_insert_with(|| cx.focus_handle())
                .clone();
            let view = cx.entity();
            let id = open_id.clone();
            let key_id = open_id.clone();
            let key_view = view.clone();
            let focused = focus_handle.is_focused(window);
            button = button
                .track_focus(&focus_handle)
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.bg(hex(C_HEAD_HOVER)))
                .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                    // Enter/Space toggle, like the mock's button; swallow the
                    // key so it never reaches other handlers.
                    if event.keystroke.key != "enter" && event.keystroke.key != "space" {
                        return;
                    }
                    cx.stop_propagation();
                    key_view.update(cx, |this, cx| this.toggle(&key_id, cx));
                })
                .on_click(move |_, _, cx| view.update(cx, |this, cx| this.toggle(&id, cx)))
                .child(chevron(open, cx))
                // Inset focus ring, absolutely positioned — no layout shift.
                .when(focused, |btn| {
                    btn.child(
                        div()
                            .absolute()
                            .inset(px(2.))
                            .border_2()
                            .border_color(hex(C_FOCUS))
                            .rounded(px(3.))
                            .flex_none(),
                    )
                });
        }
        button.into_any_element()
    }

    /// Property row: 84px name column + value box(es). Group cells render
    /// as collapsible label lines instead.
    fn render_row(
        &mut self,
        cell: &Cell,
        depth: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pl = BODY_PAD + LEVEL_INDENT * depth as f32;
        if cell.kind == CellKind::Group {
            let open = self.open.contains(cell.group_id.as_deref().unwrap());
            let id = cell.group_id.clone().unwrap();
            let view = cx.entity();
            return h_flex()
                .h(px(LAST_ROW_H))
                .items_center()
                .gap(px(4.))
                .pl(px(pl))
                .id(ElementId::Name(id.clone().into()))
                .cursor_pointer()
                .on_click(move |_, _, cx| view.update(cx, |this, cx| this.toggle(&id, cx)))
                .child(chevron(open, cx))
                .child(
                    div()
                        .font_family(mono(cx))
                        .text_size(px(12.))
                        .text_color(cell.label_color)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(cell.label.clone()),
                )
                .into_any_element();
        }
        let mut row = h_flex()
            .h(px(ROW_BOX_H))
            .items_center()
            .gap(px(8.))
            .pl(px(pl))
            .pr(px(BODY_PAD))
            .child(
                div()
                    .w(px(NAME_W))
                    .flex_shrink_0()
                    .font_family(mono(cx))
                    .text_size(px(12.))
                    .text_color(hex(C_NAME))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(cell.label.clone()),
            );
        let values = h_flex().flex_1().min_w_0().gap(px(8.));
        let values = match &cell.kind {
            CellKind::Vector(items) => {
                let mut v = values;
                for (i, item) in items.iter().enumerate() {
                    v = v.child(self.render_value_box(
                        cell.edit_prefix.as_deref().unwrap_or(""),
                        Some(i),
                        item,
                        hex(C_VECTOR),
                        window,
                        cx,
                    ));
                }
                v
            }
            CellKind::Scalar(value) => {
                let color = if cell.label == "prefab" {
                    hex(C_PREFAB)
                } else if value.is_null() {
                    theme::J_NULL
                } else {
                    hex(C_SCALAR)
                };
                values.child(self.render_value_box(
                    cell.edit_prefix.as_deref().unwrap_or(""),
                    None,
                    value,
                    color,
                    window,
                    cx,
                ))
            }
            CellKind::Group => unreachable!("handled above"),
        };
        row = row.child(values);
        row.into_any_element()
    }

    /// One value box: border/bg/radius per the mock, an optional 17px
    /// XYZW leading label, and a transparent borderless text input whose
    /// text color follows the value kind. The border turns accent while
    /// the input is focused.
    #[allow(clippy::too_many_arguments)]
    fn render_value_box(
        &mut self,
        prefix: &str,
        index: Option<usize>,
        value: &Value,
        color: Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = format!("{prefix}.{}", index.unwrap_or(0));
        let state = self.ensure_input(&key, value, window, cx);
        let focused = state.read(cx).has_selection_focus(window, cx);
        let selector = format!("ld-box-{key}");
        let mut box_ = h_flex()
            .h(px(ROW_BOX_H))
            .flex_1()
            .min_w_0()
            .rounded(px(3.))
            .border_1()
            .overflow_hidden()
            .items_center()
            .bg(hex(C_BOX_BG))
            .border_color(if focused {
                hex(C_FOCUS)
            } else {
                hex(C_BOX_BORDER)
            })
            .debug_selector(move || selector.clone())
            .font_family(mono(cx))
            .text_size(px(12.))
            .text_color(color);
        if let Some(i) = index {
            box_ = box_.child(
                h_flex()
                    .w(px(17.))
                    .h_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .bg(hex(AXIS_BG[i]))
                    .text_color(hex(AXIS_TEXT[i]))
                    .text_size(px(11.))
                    .child(AXIS_LABELS[i]),
            );
        }
        box_.child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .pl(px(6.))
                .child(Input::new(&state)),
        )
    }

    fn render_body(&mut self, view: Entity<Self>) -> Div {
        // `body_width` is already the content width: the measurer canvas
        // spans the body's padding box and takes the padding off itself.
        let width = self.body_width.max(0.);
        let stale = self
            .layout
            .as_ref()
            .is_none_or(|layout| layout.cols != column_count(width) || self.dirty);
        if stale {
            self.layout = Some(self.build_layout(width));
            self.dirty = false;
        }
        let mut body = div()
            .flex_1()
            .min_h_0()
            .relative()
            .p(px(BODY_PAD))
            .when(
                self.entity.is_some() && !self.filter.is_empty() && self.visible_cards().is_empty(),
                |body| {
                    body.child(
                        div()
                            .px(px(16.))
                            .text_color(hex(C_NO_MATCH))
                            .child("No matching components"),
                    )
                },
            );
        let sizes: Rc<Vec<Size<Pixels>>> = Rc::new(
            self.layout
                .as_ref()
                .unwrap()
                .bands
                .iter()
                .map(|band| size(px(0.), px(band.h)))
                .collect(),
        );
        let list = v_virtual_list(view.clone(), "detail-bands", sizes, |this, range, window, cx| {
            range
                .map(|ix| this.render_band(ix, window, cx))
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll);
        // Thin overlay scrollbar driven by the list's own scroll handle
        // (thumb length/position from the masonry's content size); it draws
        // nothing while the content fits. `mode(Always)` keeps it visible
        // while the content overflows instead of fading after idle.
        let mut scroll_area = div().relative().size_full().child(list).child(
            Scrollbar::vertical(&self.scroll)
                .id(ElementId::Name("detail-scrollbar".into()))
                .mode(ScrollbarMode::Always),
        );
        // Marker for headless bounds assertions; plain hitbox, so it never
        // blocks the scrollbar's own drag/click handling.
        scroll_area = scroll_area.child(
            div()
                .absolute()
                .inset_0()
                .debug_selector(|| "ld-scrollbar".into()),
        );
        body = body.child(scroll_area);
        // Track the body width so the column count follows resizes.
        let measurer = view.clone();
        body.child(
            canvas(
                move |bounds, _, cx| {
                    let w = f32::from(bounds.size.width) - 2. * BODY_PAD;
                    measurer.update(cx, |this, cx| {
                        if (this.body_width - w.max(0.)).abs() > f32::EPSILON {
                            this.body_width = w.max(0.);
                            this.dirty = true;
                            cx.notify();
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }

    fn render_header(&mut self, entity: &EntityGetResult, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let filter = self.ensure_filter(window, cx);
        let filter_focused = filter.read(cx).has_selection_focus(window, cx);
        let mut header = h_flex()
            .px(px(14.))
            .py(px(10.))
            .gap(px(10.))
            .items_center()
            .debug_selector(|| "ld-header".into())
            .child(
                div()
                    .size(px(8.))
                    .rounded_full()
                    .bg(hex(C_DOT))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .font_family(mono(cx))
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hex(C_TEXT))
                    .child(entity.name.clone()),
            );
        header = header
            .child(meta_text(format!("#{}", entity.index)))
            .child(meta_text(format!("{} components", entity.components.len())))
            .child(div().flex_1());
        let filter_box = h_flex()
            .w(px(230.))
            .max_w_full()
            .h(px(ROW_BOX_H))
            .flex_shrink_0()
            .rounded(px(4.))
            .border_1()
            .overflow_hidden()
            .items_center()
            .bg(hex(C_FILTER_BG))
            .border_color(if filter_focused {
                hex(C_FOCUS)
            } else {
                hex(C_FILTER_BORDER)
            })
            .debug_selector(|| "ld-filter".into())
            .font_family(mono(cx))
            .text_size(px(12.))
            .text_color(hex(C_TEXT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl(px(6.))
                    .pr(px(6.))
                    .child(Input::new(&filter)),
            );
        header.child(filter_box)
    }
}

impl Render for LiveDetail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // No selection: the caller passes Value::Null (centered placeholder).
        if self.entity.is_none() && self.raw.is_null() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(theme::TEXT_DIM)
                .child("Select an item")
                .into_any_element();
        }
        let view = cx.entity();
        let root = v_flex()
            .size_full()
            .overflow_hidden()
            .bg(hex(C_BG))
            .text_color(hex(C_TEXT))
            .text_size(px(13.));
        if let Some(entity) = self.entity.clone() {
            root.child(self.render_header(&entity, window, cx))
                .child(div().h(px(1.)).w_full().flex_shrink_0().bg(hex(C_HEADER_BORDER)))
                .child(self.render_body(view))
                .into_any_element()
        } else {
            root.child(self.render_body(view))
                .into_any_element()
        }
    }
}

/// Muted meta text in the entity header ("#495", "6 components").
fn meta_text(text: String) -> Div {
    div()
        .text_size(px(13.))
        .text_color(hex(C_META))
        .child(text)
}

fn chevron(open: bool, cx: &App) -> Div {
    div()
        .font_family(mono(cx))
        .text_size(px(12.))
        .text_color(hex(C_CHEVRON))
        .flex_shrink_0()
        .child(if open { "⌄" } else { "›" })
}

fn mono(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// True when the engine marked a component as having no registered inspect
/// properties (`{"_unregistered": true}` as the whole `data` object).
fn is_unregistered(data: &Value) -> bool {
    data.as_object()
        .is_some_and(|o| o.len() == 1 && o.get("_unregistered") == Some(&Value::Bool(true)))
}

/// 2..=4 numbers → the XYZW vector split; anything else falls back to
/// per-index rows / groups.
fn as_vector(v: &Value) -> Option<Vec<Value>> {
    let items = v.as_array()?;
    if !(2..=4).contains(&items.len()) || !items.iter().all(Value::is_number) {
        return None;
    }
    Some(items.clone())
}

/// Flat cell list for a JSON value (document order), prefilling `open`
/// the egui way: groups at depth < 2 default open. Group ids follow the
/// egui `id_salt` scheme (`{salt}_{key}` under objects, `{salt}_a{i}`
/// under arrays); edit prefixes are dotted value paths.
fn collect_cells(
    v: &Value,
    salt: &str,
    prefix: &str,
    depth: usize,
    cells: &mut Vec<Cell>,
    open: &mut HashSet<String>,
) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                push_cell(
                    val,
                    k.clone(),
                    hex(C_NAME),
                    format!("{salt}_{k}"),
                    &format!("{prefix}.{k}"),
                    depth,
                    cells,
                    open,
                );
            }
        }
        Value::Array(items) => {
            for (i, val) in items.iter().enumerate() {
                push_cell(
                    val,
                    format!("[{i}]"),
                    hex(C_META),
                    format!("{salt}_a{i}"),
                    &format!("{prefix}.{i}"),
                    depth,
                    cells,
                    open,
                );
            }
        }
        // Bare root scalar (raw payload fallback).
        scalar => cells.push(Cell {
            label: String::new(),
            label_color: hex(C_SCALAR),
            depth,
            kind: CellKind::Scalar(scalar.clone()),
            group_id: None,
            edit_prefix: Some(prefix.to_owned()),
        }),
    }
}

/// One cell for `val` plus, for containers, their recursive children.
/// 2..=4-number arrays become vector cells; other arrays expand to
/// per-index rows (`[i]`, no group label) per the mock; objects become
/// collapsible groups.
#[allow(clippy::too_many_arguments)]
fn push_cell(
    val: &Value,
    label: String,
    label_color: Hsla,
    id: String,
    prefix: &str,
    depth: usize,
    cells: &mut Vec<Cell>,
    open: &mut HashSet<String>,
) {
    if let Some(items) = as_vector(val) {
        cells.push(Cell {
            label,
            label_color,
            depth,
            kind: CellKind::Vector(items),
            group_id: None,
            edit_prefix: Some(prefix.to_owned()),
        });
        return;
    }
    match val {
        Value::Object(_) => {
            if depth < 2 {
                open.insert(id.clone());
            }
            cells.push(Cell {
                label,
                label_color,
                depth,
                kind: CellKind::Group,
                group_id: Some(id.clone()),
                edit_prefix: None,
            });
            collect_cells(val, &id, prefix, depth + 1, cells, open);
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                push_cell(
                    item,
                    format!("[{i}]"),
                    hex(C_META),
                    format!("{id}_a{i}"),
                    &format!("{prefix}.{i}"),
                    depth,
                    cells,
                    open,
                );
            }
        }
        scalar => cells.push(Cell {
            label,
            label_color,
            depth,
            kind: CellKind::Scalar(scalar.clone()),
            group_id: None,
            edit_prefix: Some(prefix.to_owned()),
        }),
    }
}

/// Value text inside a box: strings unquoted, numbers/bools/null verbatim.
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        _ => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    // All `#[test]`s below are spelled `#[::core::prelude::v1::test]`: the
    // file's `use gpui_kit::*` glob re-exports gpui's `test` proc macro,
    // which would otherwise shadow the builtin (same reason tests/ui.rs
    // imports Kit types explicitly).
    use std::collections::{HashMap, HashSet};

    use serde_json::{Value, json};

    use super::{CardKind, CellKind, LiveDetail, as_vector, collect_cells, is_unregistered,
        value_text};

    /// The acceptance payload: worldspawn, #495, six components.
    fn worldspawn() -> Value {
        json!({
            "index": 495,
            "name": "worldspawn",
            "prefabId": 7,
            "components": [
                { "slug": "TransformComponent", "data": {
                    "position": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0] } },
                { "slug": "NetworkEntity", "data": {
                    "cold_count": 1, "hot_count": 0, "net_id": 1, "prefab": "worldspawn" } },
                { "slug": "PrefabId", "data": { "id": 1310351030 } },
                { "slug": "Worldspawn", "data": {} },
                { "slug": "WorldTransformComponent", "data": {} },
                { "slug": "NetworkInterp", "data": {} }
            ]
        })
    }

    fn map() -> HashMap<u32, String> {
        [(7u32, "worldspawn".to_string())].into_iter().collect()
    }

    /// Which column each visible card landed in (by its Header piece), in
    /// card order — "card i → column".
    fn dealt_columns(view: &LiveDetail, width: f32) -> Vec<usize> {
        let layout = view.build_layout(width);
        let mut cols = vec![usize::MAX; view.visible_cards().len()];
        for band in &layout.bands {
            for (col, cell) in band.cells.iter().enumerate() {
                if let Some((piece, true)) = cell {
                    if let super::PieceKind::Header = piece.kind {
                        cols[piece.card] = col;
                    }
                }
            }
        }
        assert!(
            cols.iter().all(|&c| c != usize::MAX),
            "every card must have a header piece in some column"
        );
        cols
    }

    #[::core::prelude::v1::test]
    fn value_text_renders_json_scalars_unquoted() {
        assert_eq!(value_text(&json!("worldspawn")), "worldspawn");
        assert_eq!(value_text(&json!(42)), "42");
        assert_eq!(value_text(&json!(1.5)), "1.5");
        assert_eq!(value_text(&json!(true)), "true");
        assert_eq!(value_text(&json!(false)), "false");
        assert_eq!(value_text(&json!(null)), "null");
    }

    #[::core::prelude::v1::test]
    fn as_vector_splits_two_to_four_numbers_only() {
        assert_eq!(as_vector(&json!([0, 0, 0])).map(|v| v.len()), Some(3));
        assert_eq!(as_vector(&json!([0, 0, 0, 1])).map(|v| v.len()), Some(4));
        // 5 numbers and mixed-type arrays fall back.
        assert_eq!(as_vector(&json!([1, 2, 3, 4, 5])), None);
        assert_eq!(as_vector(&json!([1, "a"])), None);
        assert_eq!(as_vector(&json!([1])), None);
    }

    #[::core::prelude::v1::test]
    fn cells_split_vectors_and_fallback_rows() {
        let v = json!({
            "position": [0, 0, 0],
            "rotation": [0, 0, 0, 1],
            "five": [1, 2, 3, 4, 5],
            "mixed": [1, "a"],
            "pair": [{"x": 1}, {"x": 2}]
        });
        let mut cells = Vec::new();
        let mut open = HashSet::new();
        collect_cells(&v, "comp_0", "TransformComponent", 0, &mut cells, &mut open);
        // serde_json object keys sort alphabetically: five, mixed, pair,
        // position, rotation — look cells up by label, not by index.
        let find = |label: &str| {
            cells
                .iter()
                .position(|c| c.label == label)
                .unwrap_or_else(|| panic!("missing cell {label}"))
        };
        let five0 = find("[0]");
        // 5 numbers → per-index scalar rows directly under the field (no
        // group label), editable, at the field's own depth.
        for i in 0..5 {
            let cell = &cells[five0 + i];
            assert!(matches!(cell.kind, CellKind::Scalar(_)), "{}", cell.label);
            assert_eq!(cell.label, format!("[{i}]"));
            assert_eq!(cell.depth, 0);
            assert_eq!(
                cell.edit_prefix.as_deref(),
                Some(&*format!("TransformComponent.five.{i}"))
            );
        }
        // Mixed array → per-index scalar rows (no vector, no group): they
        // directly follow five's five rows.
        assert!(matches!(cells[five0 + 5].kind, CellKind::Scalar(Value::Number(_))));
        assert!(matches!(cells[five0 + 6].kind, CellKind::Scalar(Value::String(_))));
        // Array of containers → per-index groups with their children (the
        // field label itself yields no extra group row): pair follows
        // five's 5 + mixed's 2 rows.
        let pg0 = five0 + 7;
        assert!(matches!(cells[pg0].kind, CellKind::Group) && cells[pg0].label == "[0]");
        assert!(matches!(cells[pg0 + 1].kind, CellKind::Scalar(_)) && cells[pg0 + 1].label == "x");
        assert!(matches!(cells[pg0 + 2].kind, CellKind::Group) && cells[pg0 + 2].label == "[1]");
        assert!(matches!(cells[pg0 + 3].kind, CellKind::Scalar(_)) && cells[pg0 + 3].label == "x");
        // 3- and 4-number arrays → vector cells.
        assert!(matches!(&cells[find("position")].kind, CellKind::Vector(v) if v.len() == 3));
        assert!(matches!(&cells[find("rotation")].kind, CellKind::Vector(v) if v.len() == 4));
    }

    #[::core::prelude::v1::test]
    fn vector_edit_keys_follow_slug_field_index() {
        let mut cells = Vec::new();
        let mut open = HashSet::new();
        collect_cells(
            &json!({"position": [1, 2, 3], "hp": 10}),
            "comp_0",
            "TransformComponent",
            0,
            &mut cells,
            &mut open,
        );
        let prefix = |label: &str| {
            cells
                .iter()
                .find(|c| c.label == label)
                .expect("cell")
                .edit_prefix
                .clone()
                .unwrap()
        };
        assert_eq!(prefix("position"), "TransformComponent.position");
        assert_eq!(prefix("hp"), "TransformComponent.hp");
        // Box keys append the index; scalars use index 0.
        assert_eq!(format!("{}.0", prefix("hp")), "TransformComponent.hp.0");
    }

    #[::core::prelude::v1::test]
    fn filter_matches_slug_and_field_names_case_insensitive() {
        let mut view = LiveDetail::new(&worldspawn(), &map());
        assert_eq!(view.visible_cards().len(), 6);

        view.set_filter("transform".into());
        let got = view.visible_cards();
        assert_eq!(got.len(), 2, "Transform* slugs match case-insensitively");

        view.set_filter("NET_ID".into());
        assert_eq!(view.visible_cards(), vec![1], "field name match hits NetworkEntity");

        view.set_filter("PREFAB".into());
        assert_eq!(
            view.visible_cards(),
            vec![1, 2],
            "prefab field on NetworkEntity + PrefabId slug"
        );

        view.set_filter("zzz".into());
        assert!(view.visible_cards().is_empty(), "empty result on no match");
    }

    #[::core::prelude::v1::test]
    fn masonry_deals_shortest_column_and_pins_transform() {
        let view = LiveDetail::new(&worldspawn(), &map());
        // Estimates: T 144, NE 176, Pid 80, Ws/WT/NI 40; the first card in
        // a column adds no gap, later ones +12. Deal: T→0 (pinned, 144),
        // NE→1 (176), Pid→2 (80), Ws→2 (80+52=132 < 144), WT→2
        // (132+52=184 < 144 < 176), NI→0 (144 < 176 < 184).
        assert_eq!(dealt_columns(&view, 1200.), vec![0, 1, 2, 2, 2, 0]);
    }

    #[::core::prelude::v1::test]
    fn column_counts_follow_body_width() {
        let view = LiveDetail::new(&worldspawn(), &map());
        let one = view.build_layout(800.);
        assert_eq!(one.cols, 1);
        assert_eq!(one.widths, vec![480.]);
        let two = view.build_layout(900.);
        assert_eq!(two.cols, 2);
        let close = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(close(two.widths[0], 468.) && close(two.widths[1], 320.), "{:?}", two.widths);
        let three = view.build_layout(1600.);
        assert_eq!(three.cols, 3);
        // Percentage widths clamp at the mock maxima.
        assert_eq!(three.widths, vec![480., 320., 320.]);
    }

    #[::core::prelude::v1::test]
    fn bands_render_every_piece_exactly_once() {
        let view = LiveDetail::new(&worldspawn(), &map());
        let layout = view.build_layout(1200.);
        let mut starts = 0;
        let mut total_h = 0.;
        for band in &layout.bands {
            assert!(band.h > 0., "bands are non-degenerate slices");
            total_h += band.h;
            for cell in &band.cells {
                if let Some((piece, true)) = cell {
                    starts += 1;
                    assert!(piece.h >= band.h - f32::EPSILON, "starting piece covers the band");
                }
            }
        }
        let pieces: usize = view
            .visible_cards()
            .iter()
            .map(|&ix| view.card_pieces(ix).len())
            .sum();
        assert_eq!(starts, pieces, "each piece renders at exactly one band");
        // Bands tile the tallest column exactly (gaps included).
        let max_col = layout.col_heights.iter().cloned().fold(0., f32::max);
        assert!((total_h - max_col).abs() < 0.01, "{total_h} vs {max_col}");
    }

    #[::core::prelude::v1::test]
    fn collapse_toggles_pieces_and_keeps_overrides() {
        let mut view = LiveDetail::new(&worldspawn(), &map());
        let key = "NetworkEntity.net_id.0";
        view.record_override(key, "42".into());
        assert_eq!(view.overrides.get(key).map(String::as_str), Some("42"));

        // Collapse + reopen (the chevron's toggle body): the override and
        // the input's initial text survive.
        view.flip_open("comp_1");
        assert_eq!(view.card_pieces(1).len(), 1, "closed card = header only");
        view.flip_open("comp_1");
        assert_eq!(view.overrides.get(key).map(String::as_str), Some("42"));
        let card = &view.cards[1];
        let CardKind::Data { cells } = &card.kind else { panic!("data card") };
        let value = &cells[2];
        assert_eq!(
            view.input_initial_text(
                &format!("{}.0", value.edit_prefix.clone().unwrap()),
                match &value.kind {
                    CellKind::Scalar(v) => v,
                    _ => panic!("scalar"),
                }
            ),
            "42",
            "reopened box shows the override, not the payload value"
        );
    }

    #[::core::prelude::v1::test]
    fn closed_card_shows_only_its_header() {
        let mut view = LiveDetail::new(&worldspawn(), &map());
        view.flip_open("comp_0"); // now closed
        let pieces = view.card_pieces(0);
        assert_eq!(pieces.len(), 1);
        assert!((pieces[0].h - 34.).abs() < f32::EPSILON);
        // Field-less cards are header-only from the start.
        assert_eq!(view.card_pieces(3).len(), 1);
    }


    #[::core::prelude::v1::test]
    fn is_unregistered_needs_exact_marker() {
        assert!(is_unregistered(&json!({"_unregistered": true})));
        assert!(!is_unregistered(&json!({"_unregistered": false})));
        assert!(!is_unregistered(&json!({"_unregistered": true, "hp": 1})));
        assert!(!is_unregistered(&json!({"hp": 1})));
    }

    #[::core::prelude::v1::test]
    fn new_prefills_cards_and_group_depth_defaults() {
        let v = json!({
            "index": 3,
            "name": "chicken",
            "prefabId": 7,
            "components": [
                { "slug": "health", "data": { "hp": 10, "flags": { "regen": true } } },
                { "slug": "mover", "_unregistered": true }
            ]
        });
        // The prefab map is accepted (contract) but drives nothing anymore.
        let view = LiveDetail::new(&v, &[(7u32, "player".to_string())].into_iter().collect());
        assert_eq!(view.entity.as_ref().unwrap().name, "chicken");
        // Every card starts open; groups follow the depth < 2 default.
        assert!(view.open.contains("comp_0"));
        assert!(view.open.contains("comp_0_flags"));
        assert!(!view.open.contains("comp_0_flags_regen"));
        // The unregistered marker renders as the muted card.
        assert!(matches!(view.cards[1].kind, CardKind::Unregistered));
    }
}


