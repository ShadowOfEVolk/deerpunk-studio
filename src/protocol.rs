//! Mirror of `deerpunk-inspector-protocol` (JSON-RPC 2.0 over WebSocket):
//! handshake, collection descriptors and snapshots. Server is the source of
//! truth for the collection set; unknown result shapes stay generic JSON.

use serde::Deserialize;
use serde_json::Value;

pub const PROTO_VERSION: i64 = 1;
pub const RPC_INITIALIZE: &str = "inspector.initialize";
pub const RPC_INITIALIZED: &str = "inspector.initialized";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollectionMode {
    List,
    Get,
    Stream,
    Catalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollectionGroup {
    Runtime,
    Definitions,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionDescriptor {
    pub id: String,
    pub label: String,
    pub group: CollectionGroup,
    pub modes: Vec<CollectionMode>,
    pub id_field: String,
    #[serde(default)]
    pub nested_in: Option<String>,
}

/// Feature flags advertised in the `inspector.initialize` handshake. Absent
/// keys (older hosts) mean the feature is off.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub component_fields: bool,
    #[serde(default)]
    pub events_stream: bool,
    #[serde(default)]
    pub deltas: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub proto: i64,
    pub server: String,
    #[serde(default)]
    pub server_version: Option<String>,
    #[serde(default)]
    pub collections: Vec<CollectionDescriptor>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

/// Optional component icon, registered by the server host per component
/// (the `components.schema` fields of the darkdemo-lib protocol): `icon` is
/// a Font Awesome solid name (`"cube"`, `"fa-skull"`), `icon_color` a CSS
/// hex tint.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ComponentSnapshot {
    Tag {
        slug: String,
        kind: String,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default, rename = "icon_color")]
        icon_color: Option<String>,
    },
    Data {
        slug: String,
        #[serde(default)]
        schema: Option<Value>,
        data: Value,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default, rename = "icon_color")]
        icon_color: Option<String>,
    },
    /// Unregistered component: the server sends `{"slug": …,
    /// "_unregistered": true}` (no properties). Rendered as a muted card.
    /// Placed last: untagged matching must not swallow Data payloads.
    Unregistered {
        #[serde(default)]
        slug: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default, rename = "icon_color")]
        icon_color: Option<String>,
    },
}

/// `(icon name, icon color)` the server registered for the component.
pub fn component_icon(comp: &ComponentSnapshot) -> (Option<&str>, Option<&str>) {
    let (icon, color) = match comp {
        ComponentSnapshot::Tag { icon, icon_color, .. }
        | ComponentSnapshot::Data { icon, icon_color, .. }
        | ComponentSnapshot::Unregistered { icon, icon_color, .. } => (icon, icon_color),
    };
    (icon.as_deref(), color.as_deref())
}

impl ComponentSnapshot {
    /// Component name for card titles (slug may be absent on odd payloads).
    pub fn slug(&self) -> &str {
        match self {
            ComponentSnapshot::Tag { slug, .. } => slug,
            ComponentSnapshot::Data { slug, .. } => slug,
            ComponentSnapshot::Unregistered { slug, .. } => slug.as_deref().unwrap_or("(unregistered)"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct EntityGetResult {
    pub index: u64,
    pub name: String,
    /// Prefab classname from the network-entity component (optional, legacy
    /// contract; newer hosts send `prefabId` + a `prefabs` collection).
    #[serde(default)]
    pub prefab: Option<String>,
    #[serde(rename = "prefabId", default)]
    pub prefab_id: Option<u32>,
    #[serde(default)]
    pub components: Vec<ComponentSnapshot>,
    /// Entity revision: bumps on any component change of this entity. The
    /// studio caches detail snapshots keyed by `(id, rev)`; a mismatch
    /// triggers a lazy re-fetch. Older hosts omit it (rev 0 — never cached).
    #[serde(default)]
    pub rev: u64,
}

/// Row of the `prefabs` collection (the prefabMap): `{"id": u32,
/// "classname": "…"}`.
pub fn prefab_row(row: &Value) -> Option<(u32, String)> {
    let id = row.get("id").and_then(Value::as_u64)? as u32;
    let classname = row.get("classname").and_then(Value::as_str)?;
    Some((id, classname.to_string()))
}

/// Display name for an entity: prefabMap classname for `prefabId`, else the
/// legacy string `prefab`, else the raw entity `name`.
pub fn resolve_entity_name(
    prefab_id: Option<u32>,
    prefab: Option<&str>,
    name: &str,
    map: &std::collections::HashMap<u32, String>,
) -> String {
    prefab_id
        .and_then(|id| map.get(&id))
        .cloned()
        .or_else(|| prefab.map(str::to_string))
        .unwrap_or_else(|| name.to_string())
}

/// Optional `prefabId` key on a list row (new contract; older hosts send the
/// string `prefab` instead — support both on receive).
pub fn row_prefab_id(row: &Value) -> Option<u32> {
    row.get("prefabId")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
}

/// Optional `prefab` string key on a list row (legacy contract).
pub fn row_prefab(row: &Value) -> Option<String> {
    row.get("prefab")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Optional `position` key on a list row: `[x, y, z]` numbers.
pub fn row_position(row: &Value) -> Option<[f32; 3]> {
    let arr = row.get("position").and_then(Value::as_array)?;
    if arr.len() != 3 {
        return None;
    }
    let mut out = [0.0f32; 3];
    for (i, v) in arr.iter().enumerate() {
        out[i] = v.as_f64()? as f32;
    }
    Some(out)
}

/// Entity id of a list row: the new contract sends `id`; legacy hosts send
/// `index`. Support both on receive.
pub fn row_id(row: &Value) -> Option<u64> {
    row.get("id")
        .and_then(Value::as_u64)
        .or_else(|| row.get("index").and_then(Value::as_u64))
}

/// Optional `parent` key on a list row: the native ChildOf target id, or
/// null for a root (absent key also means root).
pub fn row_parent(row: &Value) -> Option<u64> {
    row.get("parent").and_then(Value::as_u64)
}

/// Per-entity revision of a list row (`rev`); legacy hosts omit it (0).
pub fn row_rev(row: &Value) -> u64 {
    row.get("rev").and_then(Value::as_u64).unwrap_or(0)
}

/// Display name of a list row (`name`). The server already resolves
/// EntityName → native flecs name → `0x{id:x}`; a missing key falls back to
/// the same `0x{id:x}` rendering here.
pub fn row_name(row: &Value) -> Option<String> {
    match row.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => Some(name.to_string()),
        _ => row_id(row).map(|id| format!("0x{id:x}")),
    }
}

/// Parsed `{col}.list` reply under the delta contract.
///
/// Full: `{"revision": R, "full": true, "entities": [row…]}`. Delta (since >
/// 0 accepted): `{"revision": R, "full": false, "added": [row…],
/// "updated": [row…], "removed": [id…]}`. Legacy replies (no `full` key)
/// degrade to a revision-0 full snapshot of whatever rows they carry, so an
/// old engine keeps working unchanged.
#[derive(Debug, Clone)]
pub enum ListReply {
    Full {
        revision: u64,
        rows: Vec<Value>,
    },
    Delta {
        revision: u64,
        added: Vec<Value>,
        updated: Vec<Value>,
        removed: Vec<u64>,
    },
}

pub fn parse_list_reply(result: &Value) -> Option<ListReply> {
    let revision = result.get("revision").and_then(Value::as_u64).unwrap_or(0);
    match result.get("full").and_then(Value::as_bool) {
        Some(true) => Some(ListReply::Full {
            revision,
            rows: list_rows(result),
        }),
        Some(false) => {
            let arr = |key: &str| -> Vec<Value> {
                result
                    .get(key)
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            };
            let removed = result
                .get("removed")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            Some(ListReply::Delta {
                revision,
                added: arr("added"),
                updated: arr("updated"),
                removed,
            })
        }
        // Legacy shape: `{time, count, <key>: [rows]}` without a `full` key.
        None => Some(ListReply::Full {
            revision: 0,
            rows: list_rows(result),
        }),
    }
}

/// Compact "x y z" rendering, rounding near-integers (`4.5 → 4`, `4.25 → 4.25`).
pub fn format_position(p: &[f32; 3]) -> String {
    p.iter()
        .map(|v| {
            let r = v.round();
            if (*v - r).abs() < 0.001 {
                format!("{r}")
            } else {
                format!("{v}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Outgoing JSON-RPC 2.0 request/notification.
pub fn request(id: u64, method: &str, params: Value) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string()
}

pub fn notification(method: &str, params: Value) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
    .to_string()
}

/// Parsed incoming message: a reply, an error reply, or noise.
pub enum Incoming {
    Reply {
        id: u64,
        result: Value,
    },
    RpcError {
        id: Option<u64>,
        code: i64,
        message: String,
    },
}

pub fn parse_incoming(text: &str) -> Option<Incoming> {
    let msg: Value = serde_json::from_str(text).ok()?;
    let id = msg.get("id").and_then(Value::as_u64);
    if let Some(err) = msg.get("error") {
        return Some(Incoming::RpcError {
            id,
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string(),
        });
    }
    if msg.get("result").is_some() {
        return Some(Incoming::Reply {
            id: id?,
            result: msg["result"].clone(),
        });
    }
    None
}

/// Row extraction from list results: every collection replies with
/// `{time, count, <key>: [rows]}`; systems replies with a bare snapshot
/// object. Returns the rows of the first non-meta array field.
pub fn list_rows(result: &Value) -> Vec<Value> {
    result
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, v)| k.as_str() != "time" && v.is_array())
                .max_by_key(|(k, _)| o.keys().count() - o.keys().position(|x| x == *k).unwrap_or(0))
                .and_then(|(_, v)| v.as_array().cloned())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

pub fn list_has_rows(result: &Value) -> bool {
    list_rows(result).is_empty() && !result.is_null()
}

/// Stringified scalar for a table cell; arrays joined.
pub fn cell(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        Value::Array(a) if a.len() <= 6 => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| x.to_string())
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

/// Column keys for a row set: stable order with `index`, `name` first.
pub fn row_keys(rows: &[Value]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for row in rows.iter().take(64) {
        if let Some(o) = row.as_object() {
            for k in o.keys() {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
        }
    }
    keys.sort_by_key(|k| match k.as_str() {
        "index" => 0,
        "name" => 1,
        _ => 2,
    });
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_initialize_and_snapshots() {
        let text = r#"{"jsonrpc":"2.0","id":1,"result":{"proto":1,"server":"deerpunk","collections":[{"id":"entities","label":"Entities","group":"runtime","modes":["list","get"],"idField":"index"}]}}"#;
        let incoming = parse_incoming(text).unwrap();
        let Incoming::Reply { id, result } = incoming else {
            panic!("expected reply");
        };
        assert_eq!(id, 1);
        let init: InitializeResult = serde_json::from_value(result).unwrap();
        assert_eq!(init.server, "deerpunk");
        assert_eq!(init.collections.len(), 1);
        assert_eq!(
            init.collections[0].modes,
            vec![CollectionMode::List, CollectionMode::Get]
        );
    }

    #[test]
    fn entity_row_optional_keys() {
        let new_row =
            json!({"index": 1, "name": "player", "prefab": "player", "position": [1.0, 2.5, -3.0]});
        assert_eq!(row_prefab(&new_row).as_deref(), Some("player"));
        assert_eq!(row_position(&new_row), Some([1.0, 2.5, -3.0]));
        assert_eq!(format_position(&[1.0, 2.5, -3.0]), "1 2.5 -3");

        let old_row = json!({"index": 2, "name": "mob"});
        assert_eq!(row_prefab(&old_row), None);
        assert_eq!(row_position(&old_row), None);

        let bad = json!({"index": 3, "name": "x", "position": [1.0, 2.0]});
        assert_eq!(row_position(&bad), None);
        let empty_prefab = json!({"index": 4, "name": "x", "prefab": ""});
        assert_eq!(row_prefab(&empty_prefab), None);
    }

    #[test]
    fn entity_row_prefab_id_key() {
        let row = json!({"index": 1, "name": "mob", "prefabId": 7});
        assert_eq!(row_prefab_id(&row), Some(7));
        assert_eq!(row_prefab(&row), None);
        assert_eq!(row_prefab_id(&json!({"index": 2, "name": "x"})), None);
    }

    #[test]
    fn delta_list_reply_parses() {
        let delta = json!({
            "revision": 7, "full": false,
            "added": [{"id": 3, "name": "0x3", "parent": null, "rev": 1}],
            "updated": [{"id": 1, "name": "player", "parent": 2, "rev": 4}],
            "removed": [5, 9]
        });
        match parse_list_reply(&delta) {
            Some(ListReply::Delta {
                revision,
                added,
                updated,
                removed,
            }) => {
                assert_eq!(revision, 7);
                assert_eq!(added.len(), 1);
                assert_eq!(updated.len(), 1);
                assert_eq!(removed, vec![5, 9]);
            }
            other => panic!("expected delta, got {other:?}"),
        }

        let full = json!({
            "revision": 8, "full": true,
            "entities": [{"id": 1, "name": "a", "rev": 2}]
        });
        match parse_list_reply(&full) {
            Some(ListReply::Full { revision, rows }) => {
                assert_eq!(revision, 8);
                assert_eq!(rows.len(), 1);
            }
            other => panic!("expected full, got {other:?}"),
        }
    }

    /// Legacy replies (no `full` key) degrade to a revision-0 full snapshot.
    #[test]
    fn legacy_list_reply_degrades_to_full() {
        let legacy = json!({"time": 1.5, "count": 1, "entities": [{"index": 1, "name": "a"}]});
        match parse_list_reply(&legacy) {
            Some(ListReply::Full { revision, rows }) => {
                assert_eq!(revision, 0);
                assert_eq!(rows.len(), 1);
            }
            other => panic!("expected full, got {other:?}"),
        }
    }

    #[test]
    fn entity_row_id_parent_rev_name() {
        let row = json!({"id": 9, "name": "mob", "parent": 4, "rev": 12});
        assert_eq!(row_id(&row), Some(9));
        assert_eq!(row_parent(&row), Some(4));
        assert_eq!(row_rev(&row), 12);
        assert_eq!(row_name(&row).as_deref(), Some("mob"));

        let root = json!({"id": 1, "parent": null});
        assert_eq!(row_parent(&root), None);
        assert_eq!(row_rev(&root), 0);
        // Missing name falls back to the 0x rendering of the id.
        assert_eq!(row_name(&root).as_deref(), Some("0x1"));

        // Legacy `index` key still resolves.
        let legacy = json!({"index": 42, "name": "old"});
        assert_eq!(row_id(&legacy), Some(42));
        assert_eq!(row_name(&legacy).as_deref(), Some("old"));
    }

    #[test]
    fn initialize_capabilities_default_false() {
        let init: InitializeResult = serde_json::from_value(json!({
            "proto": 1, "server": "deerpunk", "collections": []
        }))
        .unwrap();
        assert!(!init.capabilities.deltas);
        assert!(!init.capabilities.component_fields);

        let init: InitializeResult = serde_json::from_value(json!({
            "proto": 1, "server": "deerpunk", "collections": [],
            "capabilities": {"componentFields": true, "eventsStream": false, "deltas": true}
        }))
        .unwrap();
        assert!(init.capabilities.deltas);
        assert!(init.capabilities.component_fields);
        assert!(!init.capabilities.events_stream);
    }

    #[test]
    fn entity_get_result_rev_optional() {
        let get: EntityGetResult =
            serde_json::from_value(json!({"index": 1, "name": "p", "rev": 5, "components": []}))
                .unwrap();
        assert_eq!(get.rev, 5);
        let get: EntityGetResult =
            serde_json::from_value(json!({"index": 2, "name": "q", "components": []})).unwrap();
        assert_eq!(get.rev, 0);
    }

    #[test]
    fn prefab_map_rows_parse() {
        let rows = list_rows(&json!({"time": 0.0, "count": 2, "prefabs": [
            {"id": 1, "classname": "player"},
            {"id": 2, "classname": "item_drop"}
        ]}));
        let map: std::collections::HashMap<u32, String> =
            rows.iter().filter_map(prefab_row).collect();
        assert_eq!(map.get(&1).map(String::as_str), Some("player"));
        assert_eq!(map.get(&2).map(String::as_str), Some("item_drop"));
        assert!(prefab_row(&json!({"id": 3})).is_none());
        assert!(prefab_row(&json!({"classname": "x"})).is_none());
    }

    #[test]
    fn resolve_entity_name_fallbacks() {
        let mut map = std::collections::HashMap::new();
        map.insert(1u32, "player".to_string());
        assert_eq!(
            resolve_entity_name(Some(1), Some("legacy"), "raw", &map),
            "player"
        );
        // Id not in the map: falls back to the legacy string, then raw name.
        assert_eq!(
            resolve_entity_name(Some(9), Some("legacy"), "raw", &map),
            "legacy"
        );
        assert_eq!(resolve_entity_name(Some(9), None, "raw", &map), "raw");
        assert_eq!(resolve_entity_name(None, None, "raw", &map), "raw");
        // Legacy-only row ignores the map.
        assert_eq!(
            resolve_entity_name(None, Some("legacy"), "raw", &map),
            "legacy"
        );
    }

    #[test]
    fn unregistered_component_parses_and_keeps_data() {
        let unreg: ComponentSnapshot =
            serde_json::from_value(json!({"slug": "SecretComp", "_unregistered": true})).unwrap();
        assert!(matches!(unreg, ComponentSnapshot::Unregistered { .. }));
        assert_eq!(unreg.slug(), "SecretComp");
        // Data payloads must still match the Data variant, not fall through.
        let data: ComponentSnapshot = serde_json::from_value(json!({
            "slug": "TransformComponent", "data": {"position": [0, 0, 0]}
        }))
        .unwrap();
        assert!(matches!(data, ComponentSnapshot::Data { .. }));
    }

    /// The darkdemo-lib shape: the component schema message's `icon` (FA
    /// name) and `icon_color` ride on the snapshot.
    #[test]
    fn component_icon_reads_darkdemo_fields() {
        let comp: ComponentSnapshot = serde_json::from_value(json!({
            "slug": "Health", "schema": null, "data": {"hp": 10},
            "icon": "fa-heart", "icon_color": "#886644"
        }))
        .unwrap();
        assert_eq!(component_icon(&comp), (Some("fa-heart"), Some("#886644")));

        let tag: ComponentSnapshot =
            serde_json::from_value(json!({"slug": "fx", "kind": "tag", "icon": "cube"})).unwrap();
        assert_eq!(component_icon(&tag), (Some("cube"), None));

        let bare: ComponentSnapshot =
            serde_json::from_value(json!({"slug": "fx", "kind": "tag"})).unwrap();
        assert_eq!(component_icon(&bare), (None, None));
    }

    #[test]
    fn entity_get_result_prefab_optional() {
        let with: EntityGetResult = serde_json::from_value(json!({
            "index": 1, "name": "p", "prefab": "player",
            "components": [{"slug": "T", "data": {}}]
        }))
        .unwrap();
        assert_eq!(with.prefab.as_deref(), Some("player"));
        let without: EntityGetResult =
            serde_json::from_value(json!({"index": 2, "name": "q", "components": []})).unwrap();
        assert_eq!(without.prefab, None);
    }

    #[test]
    fn untagged_snapshot_tag_and_data() {
        let tag: ComponentSnapshot =
            serde_json::from_value(json!({"slug":"Player","kind":"tag"})).unwrap();
        assert!(matches!(tag, ComponentSnapshot::Tag { .. }));
        let data: ComponentSnapshot = serde_json::from_value(
            json!({"slug":"TransformComponent","data":{"position":[0,0,0]}}),
        )
        .unwrap();
        match data {
            ComponentSnapshot::Data { slug, data, .. } => {
                assert_eq!(slug, "TransformComponent");
                assert_eq!(data["position"][0], 0);
            }
            _ => panic!("expected data"),
        }
    }

    #[test]
    fn list_rows_extracts_first_array() {
        let r = json!({"time":1.5,"count":2,"entities":[{"index":1,"name":"a"},{"index":2,"name":"b"}]});
        let rows = list_rows(&r);
        assert_eq!(rows.len(), 2);
        assert_eq!(cell(&rows[0]["name"]), "a");
        let keys = row_keys(&rows);
        assert_eq!(keys, vec!["index", "name"]);
    }

    #[test]
    fn snapshot_object_has_no_rows() {
        let r = json!({"time":1.0,"fps":60.0,"stats":{"x":1}});
        assert!(list_rows(&r).is_empty());
    }

    #[test]
    fn request_is_jsonrpc() {
        let s = request(7, "entities.list", json!({}));
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 7);
        assert_eq!(v["method"], "entities.list");
    }
}
