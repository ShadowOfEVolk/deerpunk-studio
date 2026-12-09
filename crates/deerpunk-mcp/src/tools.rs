//! MCP tool surface: definitions and handlers that proxy inspector RPCs.
//!
//! Read-only collection tools (`inspector_status`, `collections_list`,
//! `collection_items`) mirror the inspector protocol v1 session methods.
//! The control tools (`console_cmd`, `frame_step`, `frame_resume`,
//! `screenshot`, `log_tail`) proxy the `# Control methods` of
//! `engine-inspector-protocol` (see the deerpunk repo): they run on the
//! engine's main thread between frames and may take minutes, so they wait
//! with [`crate::inspector::CONTROL_TIMEOUT`].

use serde_json::{json, Value};

use crate::inspector::{Inspector, CONTROL_TIMEOUT};

const ITEM_CAP: usize = 200;

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "inspector_status",
            description: "Connection status of the deerpunk engine inspector and its session info.",
            input_schema: json!({"type": "object", "properties": {}}),
        },
        ToolDef {
            name: "collections_list",
            description: "List collection descriptors exposed by the engine inspector.",
            input_schema: json!({"type": "object", "properties": {}}),
        },
        ToolDef {
            name: "collection_items",
            description:
                "List rows of a collection (e.g. `entities`). Supports offset/limit paging over \
                 filtered rows, plus incremental deltas via `since` (collection revision). \
                 Without `since` returns a full snapshot page; with `since` returns \
                 added/updated/removed filtered through the same offset/limit window.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "collection": {"type": "string", "description": "Collection id from collections_list"},
                    "offset": {"type": "integer", "description": "Skip the first N filtered rows (default 0)"},
                    "limit": {"type": "integer", "description": "Max rows to return (1..=200, default 200)"},
                    "parent": {"type": "integer", "description": "Only rows whose `parent` field equals this entity id"},
                    "name": {"type": "string", "description": "Only rows whose `name` contains this substring"},
                    "since": {"type": "integer", "description": "Collection revision from a previous list call; >0 requests an incremental delta (added/updated/removed)"}
                },
                "required": ["collection"]
            }),
        },
        ToolDef {
            name: "collection_item_get",
            description: "Fetch a single row of a collection by its id field \
                 (e.g. a server entity with full component snapshots).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "collection": {"type": "string", "description": "Collection id from collections_list"},
                    "index": {"type": "integer", "description": "Row id (the collection's idField value, e.g. entity index)"}
                },
                "required": ["collection", "index"]
            }),
        },
        ToolDef {
            name: "console_cmd",
            description: "Run one deerpunk console command line (cvar set/toggle, \
                 `map`, `connect`, `quit`, ...). The `output` array holds only the \
                 log lines the engine appended while the command ran; prints that \
                 bypass the engine log (some gamelib prints) are not captured. \
                 Pair with `log_tail` to read the log itself.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "line": {"type": "string", "description": "Console command line to execute"}
                },
                "required": ["line"]
            }),
        },
        ToolDef {
            name: "frame_step",
            description: "Advance the game loop by N frames, rendered offscreen, and \
                 optionally return the last frame as a PNG image. Frames never \
                 acquire or present the swapchain, so stepping works with the window \
                 hidden, minimized or behind a locked screen. The loop stays paused \
                 (runs no frames of its own) until `frame_resume`. A scene load \
                 triggered by `console_cmd` completes inside the steps and blocks the \
                 main thread (~45 s per affected frame in a debug build), so issue \
                 enough frames (e.g. 30) after a load command. With `capture` the \
                 reply carries the last rendered frame: `ui` includes menu and HUD \
                 (default true, false = scene only), `max_width` downscales from the \
                 native 2560x1440 (0 = native).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "frames": {"type": "integer", "description": "Frames to advance (0..=600, default 1)"},
                    "capture": {"type": "boolean", "description": "Return the last frame as a PNG image (default false)"},
                    "ui": {"type": "boolean", "description": "Capture includes menu and HUD (default true)"},
                    "name": {"type": "string", "description": "Capture file name (engine default when absent)"},
                    "inline": {"type": "boolean", "description": "Return the PNG inline in the reply instead of only saving it (default true)"},
                    "max_width": {"type": "integer", "description": "Downscale the capture to this width (default 1280 when capturing, 0 = native)"}
                }
            }),
        },
        ToolDef {
            name: "frame_resume",
            description: "Resume the normal frame loop after `frame_step` — the loop \
                 stays paused and renders nothing on its own until this is called.",
            input_schema: json!({"type": "object", "properties": {}}),
        },
        ToolDef {
            name: "screenshot",
            description: "Capture one offscreen-rendered frame as a PNG image \
                 (shorthand for `frame_step {frames: 1, capture: true}`). Works with \
                 the window hidden, minimized or behind a locked screen because the \
                 frame never touches the swapchain. `ui` includes menu and HUD \
                 (default true, false = scene only); `max_width` downscales from the \
                 native 2560x1440 (default 1280).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Capture file name (engine default when absent)"},
                    "ui": {"type": "boolean", "description": "Include menu and HUD (default true)"},
                    "max_width": {"type": "integer", "description": "Downscale to this width (default 1280, 0 = native)"}
                }
            }),
        },
        ToolDef {
            name: "screenshot_at",
            description: "Capture one offscreen-rendered frame from an arbitrary camera \
                 pose: moves the dev fly camera to `pos`/`angles`, steps `frames` frames \
                 so the view settles, and returns the capture inline. Angles are \
                 `[yaw_deg, pitch_deg]`, engine convention: forward = \
                 `(sin yaw, cos yaw)`, positive pitch looks up (same as the `cam` \
                 console command). `hud: false` (default) returns a scene-only image — \
                 the whole UI pass (RmlUi documents incl. `hud_base`/`hud_inventory`/\
                 menu/loading plus the Nuklear debug infobox) is excluded from the \
                 capture at copy time, no cvar changes; `hud: true` captures the frame \
                 as rendered. Restores what it touched: freecam is enabled once when \
                 the view is possessed and switched back afterwards (the pawn view \
                 angles are saved and handed back), an already-on flycam gets its \
                 pose restored, and the loop is resumed only when it was running \
                 before the call. Headless-safe (never touches the swapchain).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pos": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3,
                            "description": "Camera position [x, y, z] (world units, Z-up)"},
                    "angles": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2,
                               "description": "View angles [yaw_deg, pitch_deg]; forward = (sin yaw, cos yaw), positive pitch = up"},
                    "hud": {"type": "boolean", "description": "Include the UI pass in the capture as rendered (default false = scene-only image)"},
                    "frames": {"type": "integer", "description": "Frames to advance after the move so the camera settles (0..=600, default 2)"},
                    "name": {"type": "string", "description": "Capture file name (engine default when absent)"},
                    "max_width": {"type": "integer", "description": "Downscale the capture to this width (default 1280, 0 = native)"}
                },
                "required": ["pos", "angles"]
            }),
        },
        ToolDef {
            name: "log_tail",
            description: "Newest lines of the engine log ring (keeps the last 512 \
                 lines). Pass the `mark` from a previous reply as `since` to get only \
                 the lines appended after that call — the usual way to check what a \
                 `console_cmd` actually logged.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "since": {"type": "integer", "description": "Mark from a previous log_tail reply; only lines after it are returned (default 0 = newest max_lines)"},
                    "max_lines": {"type": "integer", "description": "Max lines to return (default 128, engine cap 512)"}
                }
            }),
        },
    ]
}

/// True when a row passes the optional `parent` (row field equals id) and
/// `name` (substring, case-sensitive) filters.
fn row_matches(row: &Value, parent: Option<u64>, name_sub: Option<&str>) -> bool {
    if let Some(p) = parent {
        if row.get("parent").and_then(Value::as_u64) != Some(p) {
            return false;
        }
    }
    if let Some(sub) = name_sub {
        let matches = row
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.contains(sub));
        if !matches {
            return false;
        }
    }
    true
}

/// Run a tool; `Err` means the engine/inspector is unreachable.
pub fn run_tool(inspector: &Inspector, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "inspector_status" => {
            // Probe so status reflects liveness rather than the last use.
            let _ = inspector.call("inspector.initialize", json!({"proto": 1}));
            let session = inspector.session();
            Ok(json!({
                "connected": inspector.is_connected(),
                "addr": inspector.addr(),
                "server": session.as_ref().map(|s| s.server.as_str()).unwrap_or(""),
                "server_version": session.as_ref().and_then(|s| s.server_version.clone()),
                "protocol": 1,
            }))
        }
        "collections_list" => {
            let result = inspector.call("inspector.initialize", json!({"proto": 1}))?;
            let mut collections = result.get("collections").cloned().unwrap_or(Value::Null);
            if collections.is_null() {
                collections = Value::Array(vec![]);
            }
            Ok(json!({
                "server": result.get("server").cloned().unwrap_or(Value::Null),
                "server_version": result.get("serverVersion").cloned().unwrap_or(Value::Null),
                "collections": collections,
            }))
        }
        "collection_items" => {
            let Some(col) = args.get("collection").and_then(Value::as_str) else {
                return Err("missing required argument: collection".into());
            };
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = match args.get("limit").and_then(Value::as_u64) {
                Some(n) => (n as usize).clamp(1, ITEM_CAP),
                None => ITEM_CAP,
            };
            let parent = args.get("parent").and_then(Value::as_u64);
            let name_sub = args
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let since = args.get("since").and_then(Value::as_u64).unwrap_or(0);

            let result = if since > 0 {
                inspector.call(&format!("{col}.list"), json!({"since": since}))?
            } else {
                inspector.call(&format!("{col}.list"), json!({}))?
            };

            if since > 0 && result.get("full").and_then(Value::as_bool) == Some(false) {
                // Incremental delta: filter added/updated rows by parent/name, then
                // slice the combined [added, updated, removed] stream through the
                // same offset/limit window so an agent can page incrementally.
                let mut added: Vec<Value> = result
                    .get("added")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut updated: Vec<Value> = result
                    .get("updated")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let removed: Vec<Value> = result
                    .get("removed")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                added.retain(|row| row_matches(row, parent, name_sub));
                updated.retain(|row| row_matches(row, parent, name_sub));

                // Removed entries are bare ids; they carry no row fields, so the
                // parent/name filters do not apply to them.
                let stream_len = added.len() + updated.len() + removed.len();
                let end = offset.saturating_add(limit);
                let mut window: Vec<(u8, Value)> = Vec::new();
                for (tag, list) in [(0u8, &added), (1, &updated), (2, &removed)] {
                    for v in list {
                        let idx = window.len();
                        if idx >= end {
                            break;
                        }
                        if idx >= offset {
                            window.push((tag, v.clone()));
                        }
                    }
                }
                let mut out_added = Vec::new();
                let mut out_updated = Vec::new();
                let mut out_removed = Vec::new();
                for (tag, v) in window {
                    match tag {
                        0 => out_added.push(v),
                        1 => out_updated.push(v),
                        _ => out_removed.push(v),
                    }
                }
                Ok(json!({
                    "collection": col,
                    "since": since,
                    "revision": result.get("revision").cloned().unwrap_or(Value::Null),
                    "full": false,
                    "added": out_added,
                    "updated": out_updated,
                    "removed": out_removed,
                    "total_count": stream_len,
                    "has_more": stream_len > end,
                }))
            } else {
                // Full snapshot (either requested or a fallback when `since` is
                // unknown/stale). Every list collection replies with
                // `{time, count, <key>: [rows]}`; rows live in the first array
                // field other than the meta entries.
                let rows = result
                    .as_object()
                    .and_then(|obj| {
                        obj.iter()
                            .find(|(k, v)| v.is_array() && *k != "time" && *k != "count")
                            .map(|(_, v)| v)
                    })
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let count = result
                    .get("count")
                    .and_then(Value::as_u64)
                    .unwrap_or(rows.len() as u64);
                let filtered: Vec<Value> = rows
                    .into_iter()
                    .filter(|row| row_matches(row, parent, name_sub))
                    .collect();
                // With filters applied, the row count itself is the accurate
                // total; fall back to the server-provided count otherwise.
                let total = if parent.is_some() || name_sub.is_some() {
                    filtered.len() as u64
                } else {
                    count
                };
                let end = offset.saturating_add(limit);
                let page: Vec<Value> = filtered.into_iter().skip(offset).take(limit).collect();
                Ok(json!({
                    "collection": col,
                    "revision": result.get("revision").cloned().unwrap_or(Value::Null),
                    "full": true,
                    "total_count": total,
                    "returned": page.len(),
                    "has_more": total as usize > end,
                    "items": page,
                }))
            }
        }
        "collection_item_get" => {
            let Some(col) = args.get("collection").and_then(Value::as_str) else {
                return Err("missing required argument: collection".into());
            };
            let Some(index) = args.get("index").and_then(Value::as_u64) else {
                return Err("missing required argument: index".into());
            };
            // Engine maps not-found to an rpc error; `call` surfaces it as Err.
            let result = inspector.call(&format!("{col}.get"), json!({"index": index}))?;
            Ok(json!({
                "collection": col,
                "item": result,
            }))
        }
        // Control methods run on the engine's main thread and can take minutes
        // (a frame step may absorb a scene load plus up to 600 frames), so they
        // wait with CONTROL_TIMEOUT; collections keep the short READ_TIMEOUT.
        "console_cmd" => {
            let Some(line) = args.get("line").and_then(Value::as_str) else {
                return Err("missing required argument: line".into());
            };
            inspector.call_with_timeout("cmd.execute", json!({"line": line}), CONTROL_TIMEOUT)
        }
        "frame_step" => {
            let result =
                inspector.call_with_timeout("frame.step", frame_step_params(args), CONTROL_TIMEOUT);
            if result.is_ok() {
                inspector.set_tool_loop_paused(true);
            }
            result
        }
        "frame_resume" => {
            let result =
                inspector.call_with_timeout("frame.resume", json!({}), CONTROL_TIMEOUT);
            if result.is_ok() {
                inspector.set_tool_loop_paused(false);
            }
            result
        }
        "screenshot" => {
            let result = inspector.call_with_timeout(
                "frame.step",
                screenshot_params(args),
                CONTROL_TIMEOUT,
            );
            if result.is_ok() {
                inspector.set_tool_loop_paused(true);
            }
            result
        }
        "screenshot_at" => run_screenshot_at(inspector, args),
        "log_tail" => {
            let mut params = serde_json::Map::new();
            for key in ["since", "max_lines"] {
                if let Some(v) = args.get(key) {
                    params.insert(key.into(), v.clone());
                }
            }
            inspector.call_with_timeout("log.tail", Value::Object(params), CONTROL_TIMEOUT)
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

/// Downscale width applied to captures unless the caller picks one; the native
/// frame is 2560x1440 and its raw PNG is needlessly large for a chat reply.
const DEFAULT_CAPTURE_MAX_WIDTH: u64 = 1280;

/// Build `frame.step` params from `frame_step` tool args; caller-set values
/// pass through untouched. A capture defaults to inline with a 1280px
/// downscale (native frame is 2560x1440).
fn frame_step_params(args: &Value) -> Value {
    let mut params = serde_json::Map::new();
    for key in ["frames", "capture", "ui", "name", "inline", "max_width"] {
        if let Some(v) = args.get(key) {
            params.insert(key.into(), v.clone());
        }
    }
    if params.get("capture").and_then(Value::as_bool) == Some(true) {
        params.entry("inline").or_insert_with(|| json!(true));
        params
            .entry("max_width")
            .or_insert_with(|| json!(DEFAULT_CAPTURE_MAX_WIDTH));
    }
    Value::Object(params)
}

/// Build `frame.step` params for `screenshot`: one frame, captured inline,
/// downscaled to [`DEFAULT_CAPTURE_MAX_WIDTH`] unless told otherwise.
fn screenshot_params(args: &Value) -> Value {
    let mut params = json!({
        "frames": 1,
        "capture": true,
        "inline": true,
        "max_width": args
            .get("max_width")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_CAPTURE_MAX_WIDTH),
    });
    if let Some(ui) = args.get("ui") {
        params["ui"] = ui.clone();
    }
    if let Some(name) = args.get("name") {
        params["name"] = name.clone();
    }
    params
}

/// Tools whose result may embed a base64 PNG capture (`capture.png`).
const IMAGE_TOOLS: &[&str] = &["frame_step", "screenshot", "screenshot_at"];

/// Parsed `screenshot_at` arguments: the `frame.step` params to run plus the
/// `cam` console line that moves the fly camera.
#[derive(Debug)]
struct ShotAt {
    step_params: Value,
    cam_line: String,
}

/// Parse `screenshot_at` args into a captured `frame.step` and the `cam`
/// placement line. `hud: false` captures scene-only (`ui: false` on the
/// engine side: the pre-UI copy excludes every UI-pass draw — RmlUi documents
/// and the Nuklear infobox — without touching any cvar).
fn screenshot_at_params(args: &Value) -> Result<ShotAt, String> {
    let numbers = |v: &Value, what: &str, n: usize| -> Result<Vec<f64>, String> {
        let arr = v
            .as_array()
            .ok_or_else(|| format!("'{what}' must be an array of {n} numbers"))?;
        if arr.len() != n {
            return Err(format!("'{what}' must hold exactly {n} numbers"));
        }
        arr.iter()
            .map(|x| {
                x.as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| format!("'{what}' must hold finite numbers"))
            })
            .collect()
    };
    let pos = numbers(
        args.get("pos").ok_or("missing required argument: pos")?,
        "pos",
        3,
    )?;
    let angles = numbers(
        args.get("angles")
            .ok_or("missing required argument: angles")?,
        "angles",
        2,
    )?;
    let hud = args.get("hud").and_then(Value::as_bool).unwrap_or(false);
    let frames = args.get("frames").and_then(Value::as_u64).unwrap_or(2);
    let max_width = args
        .get("max_width")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_CAPTURE_MAX_WIDTH);

    let mut step_params = json!({
        "frames": frames,
        "capture": true,
        "inline": true,
        "ui": hud,
        "max_width": max_width,
    });
    if let Some(name) = args.get("name") {
        step_params["name"] = name.clone();
    }
    // Degrees with 4 decimals: HL-unit precision far beyond a camera move.
    let cam_line = format!(
        "cam {:.4} {:.4} {:.4} {:.4} {:.4}",
        pos[0], pos[1], pos[2], angles[0], angles[1]
    );
    Ok(ShotAt {
        step_params,
        cam_line,
    })
}

/// Newest freecam state from the toggle log lines (`freecam ON` / `freecam
/// OFF`); `false` when the ring holds no toggle line (default is possessed).
fn freecam_on_from_log(lines: &[&str]) -> bool {
    lines
        .iter()
        .rev()
        .find_map(|l| {
            if l.contains("freecam ON") {
                Some(true)
            } else if l.contains("freecam OFF") {
                Some(false)
            } else {
                None
            }
        })
        .unwrap_or(false)
}

/// Camera pose saved/restored around the move: world position plus the view
/// angles in the `cam` command's degree convention.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CamPose {
    pos: [f64; 3],
    yaw_deg: f64,
    pitch_deg: f64,
}

impl CamPose {
    fn cam_line(&self) -> String {
        format!(
            "cam {:.4} {:.4} {:.4} {:.4} {:.4}",
            self.pos[0], self.pos[1], self.pos[2], self.yaw_deg, self.pitch_deg
        )
    }
}

/// Number at JSON object key `k`, or array element `i` when `v` is an array —
/// component field dumps may use either shape.
fn pose_number(v: &Value, k: &str, i: usize) -> Option<f64> {
    if let Some(arr) = v.as_array() {
        return arr.get(i)?.as_f64().filter(|f| f.is_finite());
    }
    v.get(k)?.as_f64().filter(|f| f.is_finite())
}

/// Decode a TransformComponent field dump (`position` [x,y,z], `rotation`
/// quat [x,y,z,w] — array or `{x,y,z,w}` object) into a [`CamPose`]. The
/// engine view basis is `Rz(-yaw)·Rx(pitch)·+Y` (Z-up, forward +Y), so the
/// rotated forward is `(2(xy−wz), 1−2(x²+z²), 2(yz+wx))` and the angles come
/// back as `yaw = atan2(fx, fy)`, `pitch = atan2(fz, |f_xy|)` — the exact
/// inverse of the gamelib's `cam_rotation`.
fn pose_from_transform(data: &Value) -> Option<CamPose> {
    let position = data.get("position")?;
    let rotation = data.get("rotation")?;
    let (qx, qy, qz, qw) = (
        pose_number(rotation, "x", 0)?,
        pose_number(rotation, "y", 1)?,
        pose_number(rotation, "z", 2)?,
        pose_number(rotation, "w", 3)?,
    );
    let fx = 2.0 * (qx * qy - qz * qw);
    let fy = 1.0 - 2.0 * (qx * qx + qz * qz);
    let fz = 2.0 * (qy * qz + qx * qw);
    let to_deg = 180.0 / std::f64::consts::PI;
    Some(CamPose {
        pos: [
            pose_number(position, "x", 0)?,
            pose_number(position, "y", 1)?,
            pose_number(position, "z", 2)?,
        ],
        yaw_deg: fx.atan2(fy) * to_deg,
        pitch_deg: fz.atan2((fx * fx + fy * fy).sqrt()) * to_deg,
    })
}

/// Component slug of a `cliententities.get` component snapshot.
fn component_slug(component: &Value) -> Option<&str> {
    component.get("slug").and_then(Value::as_str)
}

/// Read the pose of the client-world camera entity: the root camera entity is
/// the flycam (`root: true`), the pawn's child view camera holds the
/// possessed look angles (`root: false`). Walks `cliententities` ascending
/// and takes the first candidate that carries a Camera component with a
/// decodable Transform; the parent filter comes from the list rows (the
/// `get` reply does not repeat it). Camera entities sit late in the id range
/// (BSP visuals take the low ids), so the filtered candidate list is scanned
/// whole — the cap only bounds a pathological world.
fn read_camera_pose(inspector: &Inspector, root: bool) -> Result<Option<CamPose>, String> {
    let list = inspector.call("cliententities.list", json!({}))?;
    let mut rows: Vec<(u64, bool)> = list
        .get("entities")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let index = r.get("index").and_then(Value::as_u64)?;
                    let is_root = r.get("parent").map(Value::is_null).unwrap_or(true);
                    Some((index, is_root))
                })
                .collect()
        })
        .unwrap_or_default();
    rows.sort_unstable_by_key(|(index, _)| *index);
    let mut gets = 0;
    for (index, is_root) in rows {
        if is_root != root || gets >= 256 {
            continue;
        }
        gets += 1;
        let row = inspector.call("cliententities.get", json!({"index": index}))?;
        let Some(components) = row.get("components").and_then(Value::as_array) else {
            continue;
        };
        let has_camera = components
            .iter()
            .any(|c| component_slug(c).is_some_and(|s| s.contains("Camera")));
        let pose = components
            .iter()
            .find(|c| {
                component_slug(c).is_some_and(|s| s.contains("Transform"))
                    && c.get("data").and_then(Value::as_object).is_some()
            })
            .and_then(|c| c.get("data"))
            .and_then(pose_from_transform);
        if has_camera {
            return Ok(pose);
        }
    }
    Ok(None)
}

/// One console command line on the engine main thread.
fn cmd(inspector: &Inspector, line: &str) -> Result<Value, String> {
    inspector.call_with_timeout("cmd.execute", json!({"line": line}), CONTROL_TIMEOUT)
}

/// `screenshot_at`: move the camera, capture, restore everything the call
/// touched. Freecam is toggled at most once (a second toggle would flip the
/// view back to the pawn); when the view was possessed, the pawn view-camera
/// angles are saved and re-fed via `cam` before the freecam-off toggle so the
/// handover restores the player's look. The loop is resumed only when this
/// server had not left it paused before the call.
fn run_screenshot_at(inspector: &Inspector, args: &Value) -> Result<Value, String> {
    let shot = screenshot_at_params(args)?;
    let log = inspector.call("log.tail", json!({"max_lines": 512}))?;
    let lines: Vec<&str> = log
        .get("lines")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let freecam_was_on = freecam_on_from_log(&lines);
    let loop_was_running = !inspector.tool_loop_paused();

    // Save the view this call will disturb: the flycam pose when freecam is
    // on, the pawn's view-camera pose otherwise (freecam off hands the flycam
    // angles to the pawn view, so they must be re-fed before the toggle back).
    let saved = if freecam_was_on {
        read_camera_pose(inspector, true)?
    } else {
        read_camera_pose(inspector, false)?
    };

    if !freecam_was_on {
        cmd(inspector, "freecam")?;
    }
    cmd(inspector, &shot.cam_line)?;

    let stepped = inspector.call_with_timeout("frame.step", shot.step_params, CONTROL_TIMEOUT);
    if stepped.is_ok() {
        inspector.set_tool_loop_paused(true);
    }

    // Restore best-effort: a failed capture must not leave the user flying.
    let mut camera_restored = false;
    if let Some(saved) = &saved {
        camera_restored = cmd(inspector, &saved.cam_line()).is_ok();
    }
    if !freecam_was_on {
        // Position of the restore `cam` is irrelevant (freecam off re-seeds
        // the view from the pawn); the angles ride the freecam handover.
        cmd(inspector, "freecam")?;
    }
    let mut loop_resumed = false;
    if loop_was_running {
        loop_resumed = inspector
            .call_with_timeout("frame.resume", json!({}), CONTROL_TIMEOUT)
            .is_ok();
        if loop_resumed {
            inspector.set_tool_loop_paused(false);
        }
    }

    stepped.map(|mut result| {
        result["screenshot_at"] = json!({
            "freecam_was_on": freecam_was_on,
            "camera_restored": camera_restored,
            "loop_resumed": loop_resumed,
        });
        result
    })
}

/// MCP `content` blocks for a successful tool result. Image-bearing tools
/// split a base64 `capture.png` out into an image content block next to a text
/// block holding the rest of the result (with `png` removed); every other
/// result stays a single JSON text block.
pub fn result_blocks(name: &str, value: &Value) -> Vec<Value> {
    let png = if IMAGE_TOOLS.contains(&name) {
        value
            .get("capture")
            .and_then(|c| c.get("png"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let Some(png) = png else {
        return vec![json!({
            "type": "text",
            "text": serde_json::to_string_pretty(value).unwrap_or_default(),
        })];
    };
    // Metadata (width/height/path) stays in the text block; only the payload moves.
    let mut rest = value.clone();
    if let Some(obj) = rest.get_mut("capture").and_then(Value::as_object_mut) {
        obj.remove("png");
    }
    vec![
        json!({
            "type": "text",
            "text": serde_json::to_string_pretty(&rest).unwrap_or_default(),
        }),
        json!({"type": "image", "data": png, "mimeType": "image/png"}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROL_TOOLS: &[&str] = &[
        "console_cmd",
        "frame_step",
        "frame_resume",
        "screenshot",
        "screenshot_at",
        "log_tail",
    ];

    fn find_tool(name: &str) -> Option<ToolDef> {
        tool_defs().into_iter().find(|t| t.name == name)
    }

    /// Schema sanity shared by every tool def: object schema, object
    /// properties, `required` ⊆ properties.
    fn assert_valid_schema(def: &ToolDef) {
        assert!(
            !def.description.is_empty(),
            "{}: empty description",
            def.name
        );
        let schema = &def.input_schema;
        assert_eq!(
            schema["type"], "object",
            "{}: not an object schema",
            def.name
        );
        let props = schema["properties"].as_object().expect("properties object");
        if let Some(req) = schema["required"].as_array() {
            for key in req {
                let key = key.as_str().expect("required entry is a string");
                assert!(
                    props.contains_key(key),
                    "{}: required `{key}` missing from properties",
                    def.name
                );
            }
        }
    }

    #[test]
    fn control_tools_listed_with_valid_schemas() {
        let defs = tool_defs();
        assert_eq!(defs.len(), 10);
        for def in &defs {
            assert_valid_schema(def);
        }
        for name in CONTROL_TOOLS {
            assert!(find_tool(name).is_some(), "{name} missing from tool_defs");
        }
    }

    #[test]
    fn capture_reply_becomes_text_plus_image() {
        let value = json!({
            "frames": 3,
            "paused": true,
            "capture": {
                "width": 1280,
                "height": 720,
                "path": "shots/step.png",
                "png": "cG5nLXBheWxvYWQ=",
            },
        });
        let blocks = result_blocks("frame_step", &value);
        assert_eq!(blocks.len(), 2);

        let text = blocks[0]["text"].as_str().unwrap();
        assert!(
            !text.contains("cG5nLXBheWxvYWQ="),
            "png payload leaked into text"
        );
        let rest: Value = serde_json::from_str(text).unwrap();
        assert_eq!(rest["frames"], 3);
        assert_eq!(rest["paused"], true);
        assert_eq!(rest["capture"]["width"], 1280);
        assert_eq!(rest["capture"]["path"], "shots/step.png");
        assert!(rest["capture"].get("png").is_none(), "png key kept in text");

        assert_eq!(
            blocks[1],
            json!({"type": "image", "data": "cG5nLXBheWxvYWQ=", "mimeType": "image/png"})
        );
    }

    #[test]
    fn capture_without_png_stays_plain_text() {
        // Saved-only capture (inline=false): no png payload.
        let value = json!({
            "frames": 1,
            "paused": true,
            "capture": {"width": 2560, "height": 1440, "path": "shots/x.png"},
        });
        let blocks = result_blocks("screenshot", &value);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        let rest: Value = serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(rest, value);

        // A png-looking payload under a non-image tool stays a plain text block.
        let tricky = json!({"capture": {"png": "cG5nLXBheWxvYWQ="}});
        let blocks = result_blocks("collection_items", &tricky);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");

        // capture: null (capture requested but not taken) — plain text.
        let none = json!({"frames": 1, "paused": true, "capture": null});
        let blocks = result_blocks("frame_step", &none);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
    }

    #[test]
    fn capture_defaults_apply_when_unset() {
        let params = frame_step_params(&json!({"capture": true}));
        assert_eq!(params["capture"], true);
        assert_eq!(params["inline"], true);
        assert_eq!(params["max_width"], 1280);
        assert_eq!(
            params.get("frames"),
            None,
            "engine default must pass through (absent)"
        );

        // Explicit values pass through untouched.
        let params = frame_step_params(&json!({"capture": true, "inline": false, "max_width": 0}));
        assert_eq!(params["inline"], false);
        assert_eq!(params["max_width"], 0);

        // No capture: no defaults injected beyond the engine's own.
        let params = frame_step_params(&json!({"frames": 10}));
        assert!(params.get("inline").is_none());
        assert!(params.get("max_width").is_none());
        assert_eq!(params["frames"], 10);
    }

    #[test]
    fn screenshot_params_are_one_inline_captured_frame() {
        let params = screenshot_params(&json!({}));
        assert_eq!(
            params,
            json!({"frames": 1, "capture": true, "inline": true, "max_width": 1280})
        );

        let params = screenshot_params(&json!({"ui": false, "max_width": 0, "name": "shot"}));
        assert_eq!(
            params,
            json!({"frames": 1, "capture": true, "inline": true, "max_width": 0, "ui": false, "name": "shot"})
        );
    }

    #[test]
    fn screenshot_at_params_and_cam_line() {
        // Defaults: hud=false → scene-only capture, 2 settle frames, 1280px.
        let shot = screenshot_at_params(&json!({
            "pos": [10.0, 20, -30.5],
            "angles": [45.25, -10],
        }))
        .unwrap();
        assert_eq!(
            shot.step_params,
            json!({"frames": 2, "capture": true, "inline": true, "ui": false, "max_width": 1280})
        );
        assert_eq!(shot.cam_line, "cam 10.0000 20.0000 -30.5000 45.2500 -10.0000");

        // hud=true keeps the UI pass; explicit frames/max_width/name pass through.
        let shot = screenshot_at_params(&json!({
            "pos": [0, 0, 0],
            "angles": [0, 0],
            "hud": true,
            "frames": 5,
            "max_width": 0,
            "name": "at",
        }))
        .unwrap();
        assert_eq!(shot.step_params["ui"], true);
        assert_eq!(shot.step_params["frames"], 5);
        assert_eq!(shot.step_params["max_width"], 0);
        assert_eq!(shot.step_params["name"], "at");

        // Bad args: missing or wrong-shaped pos/angles name the field.
        let err = screenshot_at_params(&json!({"angles": [0, 0]})).unwrap_err();
        assert!(err.contains("pos"), "{err}");
        let err = screenshot_at_params(&json!({"pos": [1, 2, 3], "angles": [1]})).unwrap_err();
        assert!(err.contains("angles"), "{err}");
        let err =
            screenshot_at_params(&json!({"pos": [1, 2, "x"], "angles": [1, 2]})).unwrap_err();
        assert!(err.contains("finite"), "{err}");
    }

    #[test]
    fn freecam_state_comes_from_newest_toggle_line() {
        assert!(!freecam_on_from_log(&[]));
        assert!(!freecam_on_from_log(&["[darkdemo-cl] possess pawn 0x2a"]));
        // ON then OFF (oldest → newest): freecam ends OFF.
        assert!(!freecam_on_from_log(&[
            "[darkdemo-cl] freecam ON (dev fly, no usercmd)",
            "[darkdemo-cl] freecam OFF (possessed)",
        ]));
        // Newest freecam line wins even with unrelated lines after it.
        assert!(freecam_on_from_log(&[
            "[darkdemo-cl] freecam OFF (possessed)",
            "[darkdemo-cl] freecam ON (dev fly, no usercmd)",
            "unrelated",
        ]));
    }

    #[test]
    fn transform_snapshot_decodes_back_to_cam_angles() {
        // Quats from the gamelib convention Rz(-yaw)·Rx(pitch), forward +Y.
        let cases: Vec<(f64, f64, [f64; 4])> = vec![
            (0.0, 0.0, [0.0, 0.0, 0.0, 1.0]),
            (
                90.0,
                0.0,
                [0.0, 0.0, -(0.5f64.sqrt()), 0.5f64.sqrt()],
            ),
            // pitch −45°: Rx(−45°) quat = (−sin22.5°, 0, 0, cos22.5°)
            (
                0.0,
                -45.0,
                {
                    let s = 0.5f64.sqrt();
                    [
                        -((1.0 - s) / 2.0).sqrt(),
                        0.0,
                        0.0,
                        ((1.0 + s) / 2.0).sqrt(),
                    ]
                },
            ),
        ];
        for (yaw, pitch, quat) in cases {
            let data = json!({
                "position": [1.0, 2.0, 3.0],
                "rotation": quat,
            });
            let pose = pose_from_transform(&data).expect("pose");
            assert!(
                (pose.yaw_deg - yaw).abs() < 1e-6 && (pose.pitch_deg - pitch).abs() < 1e-6,
                "yaw {yaw} pitch {pitch}: recovered ({}, {})",
                pose.yaw_deg,
                pose.pitch_deg
            );
            assert_eq!(pose.pos, [1.0, 2.0, 3.0]);
        }

        // A full round trip through the decode for a combined rotation: build
        // the quat by the same formula the gamelib uses (numeric check of the
        // inverse, no glam dependency).
        for yaw_deg in [-135.0f64, 30.0, 200.0] {
            for pitch_deg in [-60.0f64, 45.0] {
                let (yr, pr) = (yaw_deg.to_radians(), pitch_deg.to_radians());
                let qx = [(pr * 0.5).sin(), 0.0, 0.0, (pr * 0.5).cos()];
                let qz = [0.0, 0.0, (-yr * 0.5).sin(), (-yr * 0.5).cos()];
                // q = qz ⊗ qx (Hamilton product), matching Rz(-yaw)·Rx(pitch).
                let (ax, ay, az, aw) = (qz[0], qz[1], qz[2], qz[3]);
                let (bx, by, bz, bw) = (qx[0], qx[1], qx[2], qx[3]);
                let quat = [
                    aw * bx + ax * bw + ay * bz - az * by,
                    aw * by - ax * bz + ay * bw + az * bx,
                    aw * bz + ax * by - ay * bx + az * bw,
                    aw * bw - ax * bx - ay * by - az * bz,
                ];
                let data = json!({"position": [0.0, 0.0, 0.0], "rotation": quat});
                let pose = pose_from_transform(&data).expect("pose");
                let dy = (pose.yaw_deg - yaw_deg + 540.0) % 360.0 - 180.0;
                assert!(
                    dy.abs() < 1e-6 && (pose.pitch_deg - pitch_deg).abs() < 1e-6,
                    "yaw {yaw_deg} pitch {pitch_deg}: recovered ({}, {})",
                    pose.yaw_deg,
                    pose.pitch_deg
                );
            }
        }

        // Object-shaped field dump ({x, y, z, w}) decodes the same.
        let data = json!({
            "position": {"x": 4.0, "y": 5.0, "z": 6.0},
            "rotation": {"x": 0.0, "y": 0.0, "z": 0.0, "w": 1.0},
        });
        let pose = pose_from_transform(&data).expect("pose");
        assert_eq!(pose.pos, [4.0, 5.0, 6.0]);
        assert_eq!((pose.yaw_deg, pose.pitch_deg), (0.0, 0.0));

        // Missing/garbage fields read as None, never as zeros.
        assert!(pose_from_transform(&json!({"position": [1, 2, 3]})).is_none());
        assert!(pose_from_transform(&json!({
            "position": [1, 2, 3],
            "rotation": ["a", "b", "c", "d"],
        }))
        .is_none());
    }
}
