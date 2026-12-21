//! The `.base` file: YAML with `filters`, `formulas`, `properties`,
//! `summaries` and `views` (Obsidian Help, "Bases syntax"). Read only;
//! keys RustNotes does not use are ignored, so nothing is lost (the file is
//! never rewritten from this model).

use serde_yaml::Value as Y;

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    /// An expression that must be truthy.
    Expr(String),
    /// All of these.
    And(Vec<Filter>),
    /// Any of these.
    Or(Vec<Filter>),
    /// None of these.
    Not(Vec<Filter>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sort {
    pub property: String,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    /// `table`, `cards`, `list`, … (any name is kept; unknown ones are
    /// shown as a table).
    pub kind: String,
    pub name: String,
    pub limit: Option<usize>,
    pub filters: Option<Filter>,
    /// Property ids shown, in order (the table's columns).
    pub order: Vec<String>,
    pub sort: Vec<Sort>,
    pub group_by: Option<Sort>,
    /// Groups shown, in this order (`None`: all, sorted). Values as text;
    /// `None` items stand for "no value".
    pub group_order: Option<Vec<Option<String>>>,
    /// Property id to summary name.
    pub summaries: Vec<(String, String)>,
    /// Column widths in pixels by property id.
    pub column_size: Vec<(String, f32)>,
    /// Cards: the property holding each card's picture.
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Base {
    pub filters: Option<Filter>,
    /// Formula name to expression, in file order.
    pub formulas: Vec<(String, String)>,
    /// Property id to display name.
    pub display_names: Vec<(String, String)>,
    /// Custom summary name to expression (over `values`).
    pub summaries: Vec<(String, String)>,
    pub views: Vec<View>,
}

impl Base {
    pub fn display_name(&self, id: &str) -> Option<&str> {
        self.display_names
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, v)| v.as_str())
    }

    /// The view called `name` (for `![[File.base#View]]`), else the first.
    pub fn view_index(&self, name: Option<&str>) -> usize {
        name.and_then(|n| self.views.iter().position(|v| v.name == n))
            .unwrap_or(0)
    }
}

/// A YAML scalar as text (numbers and booleans too: formulas may be
/// written unquoted).
fn text(v: &Y) -> Option<String> {
    match v {
        Y::String(s) => Some(s.clone()),
        Y::Number(n) => Some(n.to_string()),
        Y::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn map_entries(v: Option<&Y>) -> Vec<(String, &Y)> {
    match v {
        Some(Y::Mapping(m)) => m.iter().filter_map(|(k, v)| Some((text(k)?, v))).collect(),
        _ => Vec::new(),
    }
}

fn filter(v: &Y) -> Option<Filter> {
    match v {
        Y::Mapping(m) => {
            let (k, v) = m.iter().next()?;
            let items: Vec<Filter> = match v {
                Y::Sequence(s) => s.iter().filter_map(filter).collect(),
                other => filter(other).into_iter().collect(),
            };
            match text(k)?.as_str() {
                "and" => Some(Filter::And(items)),
                "or" => Some(Filter::Or(items)),
                "not" => Some(Filter::Not(items)),
                _ => None,
            }
        }
        Y::Sequence(s) => Some(Filter::And(s.iter().filter_map(filter).collect())),
        other => text(other).map(Filter::Expr),
    }
}

fn sort(v: &Y) -> Option<Sort> {
    match v {
        Y::Mapping(m) => {
            let get = |k: &str| m.get(Y::String(k.into()));
            let property = get("property").and_then(text)?;
            let descending = get("direction")
                .and_then(text)
                .is_some_and(|d| d.eq_ignore_ascii_case("desc"));
            Some(Sort {
                property,
                descending,
            })
        }
        other => text(other).map(|property| Sort {
            property,
            descending: false,
        }),
    }
}

/// Parses a `.base` file (or the body of a ```` ```base ```` block). An
/// empty file is a base with no views; callers show a default table.
pub fn parse(yaml: &str) -> Result<Base, String> {
    if yaml.trim().is_empty() {
        return Ok(Base::default());
    }
    let root: Y = serde_yaml::from_str(yaml).map_err(|e| format!("Invalid base: {e}"))?;
    let root = match root {
        Y::Mapping(m) => m,
        Y::Null => return Ok(Base::default()),
        _ => return Err("Invalid base: expected keys such as views and filters".into()),
    };
    let get = |k: &str| root.get(Y::String(k.into()));
    let mut base = Base {
        filters: get("filters").and_then(filter),
        formulas: map_entries(get("formulas"))
            .into_iter()
            .filter_map(|(k, v)| Some((k, text(v)?)))
            .collect(),
        summaries: map_entries(get("summaries"))
            .into_iter()
            .filter_map(|(k, v)| Some((k, text(v)?)))
            .collect(),
        ..Base::default()
    };
    for (id, config) in map_entries(get("properties")) {
        if let Some(name) = config
            .get("displayName")
            .and_then(text)
            .filter(|n| !n.is_empty())
        {
            base.display_names.push((id, name));
        }
    }
    if let Some(Y::Sequence(views)) = get("views") {
        for (i, v) in views.iter().enumerate() {
            let Y::Mapping(m) = v else { continue };
            let get = |k: &str| m.get(Y::String(k.into()));
            let kind = get("type").and_then(text).unwrap_or_else(|| "table".into());
            let name = get("name").and_then(text).unwrap_or_else(|| {
                let mut c = kind.chars();
                let title = c
                    .next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default();
                if i == 0 {
                    title
                } else {
                    format!("{title} {}", i + 1)
                }
            });
            let list = |k: &str| -> Vec<String> {
                match get(k) {
                    Some(Y::Sequence(s)) => s.iter().filter_map(text).collect(),
                    _ => Vec::new(),
                }
            };
            base.views.push(View {
                kind,
                name,
                limit: get("limit")
                    .and_then(|l| l.as_u64())
                    .map(|l| l as usize)
                    .filter(|l| *l > 0),
                filters: get("filters").and_then(filter),
                order: list("order"),
                sort: match get("sort") {
                    Some(Y::Sequence(s)) => s.iter().filter_map(sort).collect(),
                    Some(other) => sort(other).into_iter().collect(),
                    None => Vec::new(),
                },
                group_by: get("groupBy").and_then(sort),
                group_order: match get("groupOrder") {
                    Some(Y::Sequence(s)) => Some(
                        s.iter()
                            .map(|v| if v.is_null() { None } else { text(v) })
                            .collect(),
                    ),
                    _ => None,
                },
                summaries: map_entries(get("summaries"))
                    .into_iter()
                    .filter_map(|(k, v)| Some((k, text(v)?)))
                    .collect(),
                column_size: map_entries(get("columnSize"))
                    .into_iter()
                    .filter_map(|(k, v)| Some((k, v.as_f64()? as f32)))
                    .collect(),
                image: get("image").and_then(text),
            });
        }
    }
    Ok(base)
}

/// What Obsidian writes for "Bases: Create new base".
pub const NEW_BASE: &str = "views:\n  - type: table\n    name: Table\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_documented_shape() {
        let text = r#"
filters:
  or:
    - file.hasTag("tag")
    - and:
        - file.hasTag("book")
        - file.hasLink("Textbook")
    - not:
        - file.hasTag("book")
        - file.inFolder("Required Reading")
formulas:
  formatted_price: 'if(price, price.toFixed(2) + " dollars")'
  ppu: "(price / age).toFixed(2)"
properties:
  status:
    displayName: Status
  formula.formatted_price:
    displayName: "Price"
summaries:
  customAverage: 'values.mean().round(3)'
views:
  - type: table
    name: "My table"
    limit: 10
    groupBy:
      property: note.age
      direction: DESC
    filters:
      and:
        - 'status != "done"'
        - or:
            - "formula.ppu > 5"
            - "price > 2.1"
    order:
      - file.name
      - file.ext
      - note.age
      - formula.ppu
    sort:
      - property: file.mtime
        direction: DESC
    summaries:
      formula.ppu: Average
    columnSize:
      file.name: 240
  - type: cards
"#;
        let b = parse(text).unwrap();
        assert!(matches!(&b.filters, Some(Filter::Or(items)) if items.len() == 3));
        assert_eq!(b.formulas.len(), 2);
        assert_eq!(b.display_name("formula.formatted_price"), Some("Price"));
        assert_eq!(b.summaries[0].0, "customAverage");
        let v = &b.views[0];
        assert_eq!(
            (v.kind.as_str(), v.name.as_str(), v.limit),
            ("table", "My table", Some(10))
        );
        assert_eq!(
            v.group_by,
            Some(Sort {
                property: "note.age".into(),
                descending: true
            })
        );
        assert_eq!(v.order.len(), 4);
        assert!(v.sort[0].descending);
        assert_eq!(v.summaries, vec![("formula.ppu".into(), "Average".into())]);
        assert_eq!(v.column_size, vec![("file.name".into(), 240.0)]);
        assert_eq!(b.views[1].name, "Cards 2");
        assert!(parse("views: [").is_err());
        assert_eq!(parse("").unwrap(), Base::default());
        assert_eq!(parse(NEW_BASE).unwrap().views[0].name, "Table");
    }
}
