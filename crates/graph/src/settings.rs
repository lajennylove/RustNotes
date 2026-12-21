//! `.obsidian/graph.json`: the graph view's filters, colour groups, display
//! and forces, as Obsidian writes them. Changes are written back by editing
//! only the changed keys, so unknown keys and the key order survive.

use serde_json::{Map, Value};

/// A colour group: notes matching `query` (Obsidian search syntax) get
/// `rgb` (0xRRGGBB).
#[derive(Debug, Clone, PartialEq)]
pub struct ColorGroup {
    pub query: String,
    pub rgb: u32,
    pub alpha: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Only files matching this search query are shown (empty: all).
    pub search: String,
    pub show_tags: bool,
    pub show_attachments: bool,
    /// "Existing files only".
    pub hide_unresolved: bool,
    pub show_orphans: bool,
    pub color_groups: Vec<ColorGroup>,
    pub show_arrow: bool,
    /// Moves the zoom at which labels appear (-3 to 3; higher shows them sooner).
    pub text_fade: f32,
    pub node_size: f32,
    pub line_size: f32,
    pub center_strength: f32,
    pub repel_strength: f32,
    pub link_strength: f32,
    pub link_distance: f32,
}

impl Default for Settings {
    /// Obsidian's defaults.
    fn default() -> Self {
        Settings {
            search: String::new(),
            show_tags: false,
            show_attachments: false,
            hide_unresolved: false,
            show_orphans: true,
            color_groups: Vec::new(),
            show_arrow: false,
            text_fade: 0.0,
            node_size: 1.0,
            line_size: 1.0,
            center_strength: 0.518_713_25,
            repel_strength: 10.0,
            link_strength: 1.0,
            link_distance: 250.0,
        }
    }
}

pub const FILE: &str = "graph.json";

impl Settings {
    /// Reads `graph.json` text; missing or wrong-typed keys keep defaults.
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(text) else {
            return s;
        };
        let b = |k: &str, d: bool| m.get(k).and_then(Value::as_bool).unwrap_or(d);
        let f = |k: &str, d: f32| m.get(k).and_then(Value::as_f64).map_or(d, |v| v as f32);
        s.search = m.get("search").and_then(Value::as_str).unwrap_or("").into();
        s.show_tags = b("showTags", s.show_tags);
        s.show_attachments = b("showAttachments", s.show_attachments);
        s.hide_unresolved = b("hideUnresolved", s.hide_unresolved);
        s.show_orphans = b("showOrphans", s.show_orphans);
        s.show_arrow = b("showArrow", s.show_arrow);
        s.text_fade = f("textFadeMultiplier", s.text_fade);
        s.node_size = f("nodeSizeMultiplier", s.node_size);
        s.line_size = f("lineSizeMultiplier", s.line_size);
        s.center_strength = f("centerStrength", s.center_strength);
        s.repel_strength = f("repelStrength", s.repel_strength);
        s.link_strength = f("linkStrength", s.link_strength);
        s.link_distance = f("linkDistance", s.link_distance);
        s.color_groups = m
            .get("colorGroups")
            .and_then(Value::as_array)
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(|g| {
                        let color = g.get("color")?;
                        Some(ColorGroup {
                            query: g.get("query")?.as_str()?.to_string(),
                            rgb: color.get("rgb")?.as_u64()? as u32 & 0xFF_FFFF,
                            alpha: color.get("a").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        s
    }
}

/// Sets one boolean key in `graph.json` text, keeping everything else and
/// the key order; written as Obsidian does (`JSON.stringify(data, null, 2)`).
/// A missing or invalid file starts from an empty object.
pub fn set_bool(text: Option<&str>, key: &str, value: bool) -> String {
    let mut map = match text.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Object(m))) => m,
        _ => Map::new(),
    };
    map.insert(key.to_string(), Value::Bool(value));
    serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
  "collapse-filter": true,
  "search": "path:Projects",
  "showTags": true,
  "showAttachments": false,
  "hideUnresolved": false,
  "showOrphans": true,
  "collapse-color-groups": false,
  "colorGroups": [
    {
      "query": "tag:#idea",
      "color": {
        "a": 1,
        "rgb": 14701138
      }
    }
  ],
  "collapse-display": true,
  "showArrow": false,
  "textFadeMultiplier": 0,
  "nodeSizeMultiplier": 1,
  "lineSizeMultiplier": 1,
  "collapse-forces": true,
  "centerStrength": 0.518713248970312,
  "repelStrength": 10,
  "linkStrength": 1,
  "linkDistance": 250,
  "scale": 1,
  "close": true
}"#;

    #[test]
    fn reads_obsidian_file() {
        let s = Settings::parse(SAMPLE);
        assert_eq!(s.search, "path:Projects");
        assert!(s.show_tags && s.show_orphans && !s.show_attachments);
        assert_eq!(
            s.color_groups,
            [ColorGroup {
                query: "tag:#idea".into(),
                rgb: 14701138,
                alpha: 1.0
            }]
        );
        assert_eq!(s.link_distance, 250.0);
        assert_eq!(Settings::parse("not json"), Settings::default());
    }

    #[test]
    fn set_bool_keeps_the_rest_in_order() {
        let out = set_bool(Some(SAMPLE), "showTags", false);
        assert_eq!(
            out,
            SAMPLE.replace("\"showTags\": true", "\"showTags\": false")
        );
        assert_eq!(
            set_bool(None, "showOrphans", false),
            "{\n  \"showOrphans\": false\n}"
        );
    }
}
