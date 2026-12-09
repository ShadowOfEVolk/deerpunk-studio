//! Behavioral headless UI tests for the studio gpui frontend.
//!
//! `studio-gpui` is a bin-only crate (no lib target), so an integration test
//! cannot import it — the production module tree is mirrored here via
//! `#[path]` includes instead, and the real `Workspace` is built in a
//! headless window exactly the way `src/main.rs` builds it.
//!
//! A headless window is still opened through the same gpui-kit recipe the
//! render tests used (a `HeadlessAppContext` with the kit asset source and
//! the platform's offscreen renderer,
//! `gpui_kit::platform::current_headless_renderer`), so click handlers run
//! against real element trees. Assertions are behavioral: application and
//! entity state, plus element bounds through `debug_selector` (gpui's
//! test-support) — never rasterized pixel statistics. The earlier
//! pixel-statistical assertions (distinct colors, bright pixels, frame
//! diffs) only helped while authoring a component and are renderer-fragile:
//! Metal and WGPU antialiasing quantize differently, which already caused a
//! false CI failure.
//!
//! The text system is gpui's `NoopTextSystem` — the real platform text
//! systems require main-thread platform creation, which the cargo test
//! harness does not provide; noop glyphs lay out with deterministic
//! advances and rasterize to nothing, so nothing here depends on glyph
//! pixels.
//!
//! Element lookup through gpui-kit's `TestWindowExt::find` is unavailable —
//! the kit's `test` module is gated behind the kit's own `test-support`
//! feature, which this crate deliberately does not enable (taffy pin
//! conflict through gpui-fast) — so synthetic clicks run on gpui's own
//! `TestAppContext` instead.

#![allow(dead_code)] // mirrored modules carry more surface than this test uses

#[path = "../src/app.rs"]
mod app;
#[path = "../src/component_icon.rs"]
mod component_icon;
#[path = "../src/console.rs"]
mod console;
#[path = "../src/cvars.rs"]
mod cvars;
#[path = "../src/diagnostics.rs"]
mod diagnostics;
#[path = "../src/fa.rs"]
mod fa;
#[path = "../src/files.rs"]
mod files;
#[path = "../src/inspector.rs"]
mod inspector;
#[path = "../src/launch_settings.rs"]
mod launch_settings;
#[path = "../src/live.rs"]
mod live;
#[path = "../src/live_detail.rs"]
mod live_detail;
#[path = "../src/modals.rs"]
mod modals;
#[path = "../src/puffin.rs"]
mod puffin;
#[path = "../src/puffin_flame.rs"]
mod puffin_flame;
#[path = "../src/rail.rs"]
mod rail;
#[path = "../src/rml.rs"]
mod rml;
#[path = "../src/rmlui.rs"]
mod rmlui;
#[path = "../src/state.rs"]
mod state;
#[path = "../src/statusbar.rs"]
mod statusbar;
#[path = "../src/theme.rs"]
mod theme;
#[path = "../src/topbar.rs"]
mod topbar;
#[path = "../src/viewers.rs"]
mod viewers;

use std::{collections::HashMap, sync::Arc};

/// Synthetic entity with `components × props` scalar properties (plus the
/// transform group each component carries) — around 200 logical rows with
/// the default call.
fn big_entity(components: usize, props: usize) -> serde_json::Value {
    let comps: Vec<serde_json::Value> = (0..components)
        .map(|c| {
            let kv: serde_json::Map<String, serde_json::Value> = (0..props)
                .map(|p| {
                    let v = if p % 10 == 0 {
                        serde_json::json!(format!("long-value-{}-{}", p, "x".repeat(80)))
                    } else {
                        serde_json::json!(p * 3)
                    };
                    (format!("prop_{p}"), v)
                })
                .collect();
            serde_json::json!({
                "slug": format!("comp_{c}"),
                "data": {
                    "transform": { "x": c, "y": c * 7, "z": 0 },
                    "props": kv,
                },
            })
        })
        .collect();
    serde_json::json!({ "index": 1, "name": "bench_entity", "prefabId": 7, "components": comps })
}

use deerpunk_studio::protocol::{CollectionDescriptor, CollectionGroup, CollectionMode};

/// A `serverentities` collection descriptor (id_field `index`, egui parity
/// with the entity rail button); `get_mode` adds the Get mode.
fn entities_descriptor(get_mode: bool) -> CollectionDescriptor {
    CollectionDescriptor {
        id: "serverentities".into(),
        label: "Entities".into(),
        group: CollectionGroup::Runtime,
        modes: if get_mode {
            vec![CollectionMode::List, CollectionMode::Get]
        } else {
            vec![CollectionMode::List]
        },
        id_field: "index".into(),
        nested_in: None,
    }
}

// ===== Entity Inspector: center-tab summon + single-line entity rows =====
//
// The Live sidebar's detail host moved to a shared Inspector center tab:
// every entity-row click applies the selection to `StudioState` and pings
// `LiveBus`; the workspace summons (first click) or re-activates (later
// clicks) that one tab. There is no mouse synthesis without gpui-kit's
// test-support feature (taffy pin conflict, deliberately off), so the
// "click" is the exact body the row's on_click runs: `live::select_row`.

#[test]
fn entity_click_summons_inspector_center_tab() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    render_entity_click_summons();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    eprintln!("inspector summon: skipped; GPUI has no headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn render_entity_click_summons() {
    use gpui_kit::{
        AppContext as _, Bounds, HeadlessAppContext, NoopTextSystem, Point, WindowBounds,
        WindowOptions, assets::Assets, px, size,
    };

    let row1 = big_entity(3, 20);
    let mut row2 = big_entity(2, 12);
    row2["name"] = serde_json::json!("second_entity");
    row2["index"] = serde_json::json!(2);

    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(NoopTextSystem::new()),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });

    let (window, workspace) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1600.), px(900.)),
                })),
                focus: false,
                show: false,
                ..gpui_kit::component::TitleBar::window_options()
            },
            cx,
            |window, cx| cx.new(|cx| app::Workspace::new(window, cx)),
        )
        .expect("open headless studio window")
    });

    let (state, bus) = cx.update(|cx| {
        let ws = workspace.read(cx);
        (
            ws.studio_state_for_test().clone(),
            ws.live_bus_for_test().clone(),
        )
    });

    // The real list state a Live session would hold: cached rows for a
    // list-only collection, one of them selected by a click.
    cx.update(|cx| {
        state.update(cx, |s, _| {
            s.collections = vec![entities_descriptor(false)];
            s.active_collection = Some("serverentities".into());
            s.prefab_map = HashMap::from([(7u32, "player".to_string())]);
            s.lists.insert(
                "serverentities".into(),
                serde_json::json!({"time": 0, "count": 2, "rows": [row1, row2]}),
            );
        })
    });

    let tab = |cx: &mut gpui_kit::HeadlessAppContext| {
        cx.update(|cx| workspace.read(cx).inspector_tab_for_test(cx))
    };
    assert_eq!(
        tab(&mut cx),
        (false, false),
        "the Inspector tab must not exist before any entity click"
    );

    let selection = |cx: &mut gpui_kit::HeadlessAppContext| {
        cx.update(|cx| {
            state
                .read(cx)
                .selection
                .as_ref()
                .map(|s| (s.col.clone(), s.index_str.clone()))
        })
    };

    // First click: summons the Inspector as a center tab (an add activates
    // it) and records the selection (the detail snapshot rides in the
    // state's `(col, id, rev)` cache, reloaded by the state pump).
    cx.update_window(window, |_, window, cx| {
        live::select_row(&state, &bus, "serverentities", "1", cx);
        window.refresh();
    })
    .expect("first entity click");
    assert_eq!(
        tab(&mut cx),
        (true, true),
        "the first entity click must summon and select the Inspector center tab"
    );
    assert_eq!(selection(&mut cx), Some(("serverentities".into(), "1".into())));

    // Second click on another row: the same tab stays selected (one tab,
    // not one per entity) and the selection follows the new click.
    cx.update_window(window, |_, window, cx| {
        live::select_row(&state, &bus, "serverentities", "2", cx);
        window.refresh();
    })
    .expect("second entity click");
    assert_eq!(tab(&mut cx), (true, true));
    assert_eq!(selection(&mut cx), Some(("serverentities".into(), "2".into())));
}

#[test]
fn live_rows_headless_click_selects() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    run_live_rows_click();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    eprintln!("live rows: skipped; GPUI has no headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_live_rows_click() {
    use gpui_kit::{
        AppContext as _, Bounds, HeadlessAppContext, NoopTextSystem, Point, WindowBounds,
        WindowOptions, assets::Assets, px, size,
    };

    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(NoopTextSystem::new()),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });

    let state = cx.update(|cx| cx.new(|_| state::StudioState::new()));
    let bus = cx.update(|cx| cx.new(|_| live::LiveBus::new()));
    let (window, _panel) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1200.), px(800.)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|cx| live::LivePanel::new(state.clone(), bus.clone(), cx)),
        )
        .expect("open headless live window")
    });

    // One list+get collection with three positioned rows.
    let rows: Vec<serde_json::Value> = (0..3)
        .map(|i| {
            serde_json::json!({
                "index": i + 1,
                "name": format!("ent_{i}"),
                "prefabId": 7,
                "position": [i as f32 * 2.0, 0.0, -i as f32],
                "components": [],
            })
        })
        .collect();
    cx.update(|cx| {
        state.update(cx, |s, _| {
            s.collections = vec![entities_descriptor(true)];
            s.active_collection = Some("serverentities".into());
            s.prefab_map = HashMap::from([(7u32, "player".to_string())]);
            s.lists.insert(
                "serverentities".into(),
                serde_json::json!({"time": 0, "count": 3, "rows": rows}),
            );
        })
    });

    // Click the second row (get-mode): the selection is recorded the same
    // way the row's on_click records it.
    cx.update_window(window, |_, _, cx| {
        live::select_row(&state, &bus, "serverentities", "2", cx);
    })
    .expect("entity click");
    let selection = cx.update(|cx| {
        state
            .read(cx)
            .selection
            .as_ref()
            .map(|s| (s.col.clone(), s.index_str.clone()))
    });
    assert_eq!(
        selection,
        Some(("serverentities".into(), "2".into())),
        "the click must record the get-mode selection"
    );
}

// ===== Live detail: entity header, filter, masonry cards, value boxes =====
//
// The redesigned detail view renders the acceptance payload (worldspawn,
// #495, six components) in a headless window: the entity header and filter
// paint, every component card paints in the masonry columns (two columns at
// the default 1024px test window), and the transform's vector box renders
// its X-led input. Clicking a card header collapses it — which also proves
// hit-testing reaches pieces that overflow their band row inside the
// virtual list.

#[gpui::test]
fn live_detail_headless_renders_spec(cx: &mut gpui::TestAppContext) {
    // TestPlatform itself is portable; the FA/theme init mirrors the
    // headless panels.
    use gpui::{IntoElement, Modifiers};
    use gpui_kit::{ParentElement as _, Styled as _, div};
    use gpui_kit::AppContext as _;

    struct Host(gpui::Entity<live_detail::LiveDetail>);

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    let payload = serde_json::json!({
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
    });

    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let detail = cx.update(|cx| {
        let map = HashMap::from([(7u32, "worldspawn".to_string())]);
        cx.new(|_| live_detail::LiveDetail::new(&payload, &map))
    });
    let (_host, window) = cx.add_window_view(|_, _| Host(detail.clone()));

    let draw = |window: &mut gpui::VisualTestContext| {
        window.update(|window, cx| window.draw(cx).clear(cx));
    };
    // Frame 1 lays the bands out at the initial (unknown) body width; the
    // width canvas notifies, frame 2 relayouts with the measured width.
    draw(window);
    window.run_until_parked();
    draw(window);
    window.run_until_parked();
    draw(window);

    window
        .debug_bounds("ld-header")
        .expect("entity header paints");
    window
        .debug_bounds("ld-filter")
        .expect("filter input paints");
    const CARD_SELECTORS: [&str; 6] = [
        "ld-card-TransformComponent",
        "ld-card-NetworkEntity",
        "ld-card-PrefabId",
        "ld-card-Worldspawn",
        "ld-card-WorldTransformComponent",
        "ld-card-NetworkInterp",
    ];
    for sel in CARD_SELECTORS {
        if window.debug_bounds(sel).is_none() {
            panic!("component card {sel} must paint");
        }
    }
    let x_box = window
        .debug_bounds("ld-box-TransformComponent.position.0")
        .expect("transform position vector box (X) paints");

    // Click a card header: the property boxes of that card disappear while
    // the header itself stays — and the piece's click target works even
    // though it overflows its band row.
    let head = window
        .debug_bounds("ld-card-NetworkEntity")
        .expect("network card header");
    window
        .simulate_click(head.center(), Modifiers::default());
    window.run_until_parked();
    draw(window);
    draw(window);

    assert!(
        f32::from(x_box.size.width) > 0.,
        "the vector box must have a non-degenerate size"
    );
    assert!(
        window
            .debug_bounds("ld-box-NetworkEntity.net_id.0")
            .is_none(),
        "collapsing the card must hide its value boxes"
    );
    assert!(
        window.debug_bounds("ld-card-NetworkEntity").is_some(),
        "the card header stays after collapsing"
    );
    assert!(
        window
            .debug_bounds("ld-box-TransformComponent.position.0")
            .is_some(),
        "other cards keep their boxes"
    );
}

// ===== Live detail: keyboard access + body scrollbar =====
//
// (a) Collapsible card headers are tab stops with stable focus handles:
//     focusing one and dispatching Enter/Space toggles the card exactly
//     like a click, and field-less cards have no handle at all, so focus
//     traversal cannot reach them.
// (b) The body's overlay scrollbar exists whenever the masonry is taller
//     than the viewport and draws nothing when the content fits. The track
//     and thumb are painted quads inside gpui-base's Scrollbar element with
//     no debug selectors of their own, so what is observable headlessly is
//     the marker region around the element plus the scroll handle's real
//     overflow (`max_offset`), which is what drives the thumb geometry.

fn spec_payload() -> serde_json::Value {
    serde_json::json!({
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

#[gpui::test]
fn live_detail_keyboard_toggles_and_skips_disabled(cx: &mut gpui::TestAppContext) {
    use gpui::IntoElement;
    use gpui_kit::{ParentElement as _, Styled as _, div};
    use gpui_kit::AppContext as _;

    struct Host(gpui::Entity<live_detail::LiveDetail>);

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let detail = cx.update(|cx| {
        let map = HashMap::from([(7u32, "worldspawn".to_string())]);
        cx.new(|_| live_detail::LiveDetail::new(&spec_payload(), &map))
    });
    let (_host, window) = cx.add_window_view(|_, _| Host(detail.clone()));

    let draw = |window: &mut gpui::VisualTestContext| {
        window.update(|window, cx| window.draw(cx).clear(cx));
    };
    draw(window);
    window.run_until_parked();
    draw(window);
    window.run_until_parked();
    draw(window);

    // Field-less cards (indices 3-5: `{}` data) have no handle at all. A
    // header can only be focused through its handle, and gpui registers
    // tab stops exclusively from tracked handles — so "skipped by
    // traversal" holds by construction and is checked exhaustively here.
    // The window borrow owns the context from here on: read view state
    // through `window.update`.
    let disabled_skipped = window.update(|_, cx| {
        (3..6).all(|ix| detail.read(cx).card_focus(ix).is_none())
    });
    assert!(disabled_skipped, "field-less cards must not be tab stops");

    let net_handle = window
        .update(|_, cx| detail.read(cx).card_focus(1))
        .expect("NetworkEntity header must be focusable");
    let transform_handle = window
        .update(|_, cx| detail.read(cx).card_focus(0))
        .expect("Transform header must be focusable");

    // Traversal: start at the transform card and walk focus_next across
    // the view's tab chain (headers, the filter input and visible value
    // inputs are all legitimate stops). Focus must stay live through the
    // walk; field-less cards can never appear because they hold no handle.
    window.update(|window, cx| window.focus(&transform_handle, cx));
    draw(window);
    let traversal_ok = window.update(|window, cx| {
        for _ in 0..6 {
            window.focus_next(cx);
            if window.focused(cx).is_none() {
                return false;
            }
        }
        true
    });
    assert!(traversal_ok, "focus traversal must keep a live tab stop");

    // Enter toggles: NetworkEntity collapses, others keep their boxes.
    window.update(|window, cx| window.focus(&net_handle, cx));
    draw(window);
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    draw(window);
    draw(window);
    assert!(
        window.debug_bounds("ld-box-NetworkEntity.net_id.0").is_none(),
        "Enter must collapse the focused card"
    );
    assert!(
        window
            .debug_bounds("ld-box-TransformComponent.position.0")
            .is_some(),
        "other cards keep their boxes"
    );

    // Space reopens the same card.
    window.simulate_keystrokes("space");
    window.run_until_parked();
    draw(window);
    draw(window);
    assert!(
        window.debug_bounds("ld-box-NetworkEntity.net_id.0").is_some(),
        "Space must reopen the card"
    );
}

#[gpui::test]
fn live_detail_scrollbar_follows_content(cx: &mut gpui::TestAppContext) {
    use gpui::{IntoElement, div};
    use gpui_kit::{ParentElement as _, Styled as _};

    struct Host(gpui::Entity<live_detail::LiveDetail>);

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });

    // Overflowing: six components with 60 props each is far taller than the
    // 768px test viewport.
    let tall = detail_from(big_entity(6, 60), cx);
    let (_host, window) = cx.add_window_view(|_, _| Host(tall.clone()));
    let draw = |window: &mut gpui::VisualTestContext| {
        window.update(|window, cx| window.draw(cx).clear(cx));
    };
    draw(window);
    window.run_until_parked();
    draw(window);
    window.run_until_parked();
    draw(window);

    // The scroll handle's real overflow drives the kit scrollbar's thumb
    // geometry; with the content this tall it is clearly positive, so the
    // scrollbar paints (mode Always).
    let overflow = window.update(|_, cx| tall.read(cx).scroll_overflow());
    assert!(overflow > 1000., "tall entity must overflow: {overflow}");
    assert!(
        window.debug_bounds("ld-scrollbar").is_some(),
        "the scrollbar overlay region must paint when the content overflows"
    );

    // Fitting: the demo entity in a 768px window fits (two columns, ~600px
    // of cards). gpui-base's scrollbar geometry skips painting entirely
    // when `scroll_area_size <= scroll_viewport_size` (scrollbar.rs "Hide
    // scrollbar, if the scroll area is smaller than the container"), which
    // the zero overflow here triggers.
    let fits = detail_from(spec_payload(), cx);
    let (_host2, window2) = cx.add_window_view(|_, _| Host(fits.clone()));
    draw(window2);
    window2.run_until_parked();
    draw(window2);
    window2.run_until_parked();
    draw(window2);
    let fits_overflow = window2.update(|_, cx| fits.read(cx).scroll_overflow());
    assert!(
        fits_overflow <= 0.,
        "demo entity must fit the viewport: {fits_overflow}"
    );
}

fn detail_from(
    payload: serde_json::Value,
    cx: &mut gpui::TestAppContext,
) -> gpui::Entity<live_detail::LiveDetail> {
    use gpui_kit::AppContext as _;
    cx.update(|cx| {
        let map = HashMap::from([(7u32, "worldspawn".to_string())]);
        cx.new(|_| live_detail::LiveDetail::new(&payload, &map))
    })
}

// ===== Files tree: folder click-toggle + persistence across rebuilds =====
//
// gpui-kit's tree expands/collapses a folder row on click (TreeState's own
// entry on_click — the panel supplies only content). The Files panel records
// those toggles and re-applies them when a new scan rebuilds the items
// (`set_items` resets expansion otherwise). Rows are located through the
// per-row `debug_selector` ("files-row-<rel>"), recorded only with gpui's
// test-support; this needs synthetic clicks, so it runs on gpui's
// `TestAppContext` (TestPlatform) instead of the headless renderer —
// assertions are element-level (painted row bounds).

/// Expands into a gpui test running the body on macOS/Linux, skipping
/// elsewhere (TestPlatform itself is portable, but the FA/theme init used
/// below mirrors the headless panels).
#[gpui::test]
fn files_tree_folder_click_toggles_and_persists(cx: &mut gpui::TestAppContext) {
    use deerpunk_studio::assets::{AssetEntry, AssetKind, ScanResult};
    use gpui::Modifiers;
    use gpui_kit::AppContext as _;

    fn entry(rel: &str) -> AssetEntry {
        AssetEntry {
            rel: rel.into(),
            kind: AssetKind::Config,
            size: 1,
            pack: None,
        }
    }
    let scan_full = || {
        vec![
            entry("a.txt"),
            entry("textures/blocks/stone.png"),
            entry("textures/ui.png"),
        ]
    };

    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let state = cx.update(|cx| cx.new(|_| state::StudioState::new()));
    let bus = cx.update(|cx| cx.new(|_| viewers::ViewerBus::new()));
    let (_panel, window) =
        cx.add_window_view(|_, cx| files::FilesPanel::new(state.clone(), bus.clone(), cx));

    fn set_scan(
        window: &mut gpui::VisualTestContext,
        state: &gpui::Entity<state::StudioState>,
        entries: Vec<AssetEntry>,
    ) {
        window.update(|_, cx| {
            state.update(cx, |s, cx| {
                s.scan = Some(ScanResult {
                    entries,
                    errors: Vec::new(),
                });
                cx.notify();
            });
        });
        window.run_until_parked();
        window.update(|window, cx| window.draw(cx).clear(cx));
    }

    set_scan(window, &state, scan_full());
    let blocks = window
        .debug_bounds("files-row-textures/blocks")
        .expect("nested folder row painted");
    assert!(
        window
            .debug_bounds("files-row-textures/blocks/stone.png")
            .is_none(),
        "deeper folder must start collapsed (top level expanded)"
    );

    // Click 1: the nested folder opens and its file appears below it.
    window.simulate_click(blocks.center(), Modifiers::default());
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let stone = window
        .debug_bounds("files-row-textures/blocks/stone.png")
        .expect("click on folder must reveal its children");
    assert!(
        stone.origin.y > blocks.origin.y,
        "revealed child must render below the folder row"
    );

    // Click 2: the same folder collapses again.
    window.simulate_click(blocks.center(), Modifiers::default());
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window
            .debug_bounds("files-row-textures/blocks/stone.png")
            .is_none(),
        "second click must collapse the folder"
    );

    // Re-open, then force a tree rebuild (new scan with one more file): the
    // expansion must survive `set_items`.
    window.simulate_click(blocks.center(), Modifiers::default());
    window.run_until_parked();
    let mut rescan = scan_full();
    rescan.push(entry("textures/blocks/moss.png"));
    set_scan(window, &state, rescan);
    window
        .debug_bounds("files-row-textures/blocks/stone.png")
        .expect("expanded folder survives a rebuild");
    window
        .debug_bounds("files-row-textures/blocks/moss.png")
        .expect("new file appears inside the remembered expansion");

    // A folder that vanishes from a scan drops its stale toggle: rescanning
    // without `blocks/`, then back, leaves the folder collapsed by default.
    set_scan(
        window,
        &state,
        vec![entry("a.txt"), entry("textures/ui.png")],
    );
    set_scan(window, &state, scan_full());
    let blocks_again = window
        .debug_bounds("files-row-textures/blocks")
        .expect("folder row back");
    assert!(
        window
            .debug_bounds("files-row-textures/blocks/stone.png")
            .is_none(),
        "stale expansion must not leak across scans"
    );
    assert!(
        blocks_again.origin.y == blocks.origin.y,
        "folder row position unchanged after the round-trip"
    );
}

// ===== Live detail: column widths follow the body's content width =====
//
// The mock sizes the masonry columns off the body's content box (inside
// its 12px padding). At a 1280px host that is 1256px, so the third column
// is min(24%, 320px) and the first min(52%, 480px); at 900px there are two
// columns, min(52%, 480px) and min(48%, 320px). Debug bounds exclude the
// card's 1px side borders, so they are added back here.

#[gpui::test]
fn live_detail_column_widths_follow_body_content_width(cx: &mut gpui::TestAppContext) {
    use gpui::{IntoElement, px, size};
    use gpui_kit::{ParentElement as _, Styled as _, div};
    use gpui_kit::AppContext as _;

    struct Host(gpui::Entity<live_detail::LiveDetail>);
    impl gpui::Render for Host {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    let payload = serde_json::json!({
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
    });
    cx.update(|cx| {
        fa::register(cx);
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let detail = cx.update(|cx| {
        let map = HashMap::new();
        cx.new(|_| live_detail::LiveDetail::new(&payload, &map))
    });
    let (_host, window) = cx.add_window_view(|_, _| Host(detail.clone()));

    fn card_width(window: &mut gpui::VisualTestContext, sel: &'static str) -> f32 {
        f32::from(
            window
                .debug_bounds(sel)
                .unwrap_or_else(|| panic!("{sel} must paint"))
                .size.width,
        ) + 2.
    }
    let relayout = |window: &mut gpui::VisualTestContext, w: f32| {
        window.simulate_resize(size(px(w), px(720.)));
        for _ in 0..4 {
            window.update(|window, cx| window.draw(cx).clear(cx));
            window.run_until_parked();
        }
    };

    relayout(window, 1280.);
    let content = 1280. - 24.;
    let got = card_width(window, "ld-card-TransformComponent");
    assert!((got - 480.).abs() < 0.5, "first column clamps at 480px: {got}");
    for sel in ["ld-card-NetworkEntity", "ld-card-PrefabId"] {
        let got = card_width(window, sel);
        assert!((got - 0.24 * content).abs() < 0.5, "{sel} is 24% of the body: {got}");
    }

    relayout(window, 900.);
    let content = 900. - 24.;
    let got = card_width(window, "ld-card-TransformComponent");
    assert!((got - 0.52 * content).abs() < 0.5, "first column is 52% of the body: {got}");
    let got = card_width(window, "ld-card-NetworkEntity");
    assert!((got - 320.).abs() < 0.5, "second column clamps at 320px: {got}");
}
