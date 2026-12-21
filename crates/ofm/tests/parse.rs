use ofm::{LinkKind, parse};

fn targets(src: &str) -> Vec<(String, Option<String>, Option<String>, bool)> {
    parse(src)
        .links
        .into_iter()
        .map(|l| (l.target, l.subpath, l.alias, l.embed))
        .collect()
}

fn tags(src: &str) -> Vec<String> {
    parse(src).tags.into_iter().map(|t| t.name).collect()
}

#[test]
fn wikilinks_with_alias_subpath_and_embed() {
    let src = "See [[Note]], [[Folder/Other#Heading|shown]] and ![[img.png]] and [[#Local]] and [[Doc#^abc123]].";
    assert_eq!(
        targets(src),
        vec![
            ("Note".into(), None, None, false),
            (
                "Folder/Other".into(),
                Some("Heading".into()),
                Some("shown".into()),
                false
            ),
            ("img.png".into(), None, None, true),
            ("".into(), Some("Local".into()), None, false),
            ("Doc".into(), Some("^abc123".into()), None, false),
        ]
    );
}

#[test]
fn link_ranges_point_at_source() {
    let src = "x [[A|b]] y";
    let link = &parse(src).links[0];
    assert_eq!(&src[link.range.clone()], "[[A|b]]");
    assert_eq!(link.kind, LinkKind::Wiki);
}

#[test]
fn escaped_pipe_in_tables() {
    let src = "| a | [[Note\\|alias]] |";
    assert_eq!(
        targets(src),
        vec![("Note".into(), None, Some("alias".into()), false)]
    );
}

#[test]
fn markdown_links_internal_only() {
    let src = "[a](My%20Note.md#Part) [b](https://x.com/#y) ![c](<img one.png>) [d](mailto:a@b.c)";
    assert_eq!(
        targets(src),
        vec![
            (
                "My Note.md".into(),
                Some("Part".into()),
                Some("a".into()),
                false
            ),
            ("img one.png".into(), None, Some("c".into()), true),
        ]
    );
}

#[test]
fn tags_rules() {
    let src = "#start mid #nested/tag-x #123 #a1 url.com/#no a#no #ünïcode, #end.";
    assert_eq!(
        tags(src),
        vec!["start", "nested/tag-x", "a1", "ünïcode", "end"]
    );
}

#[test]
fn tags_with_emoji_and_marks() {
    let src = "#🚀launch #हिंदी #日本語、 #a’b";
    assert_eq!(tags(src), vec!["🚀launch", "हिंदी", "日本語", "a"]);
}

#[test]
fn headings_are_not_tags() {
    let doc = parse("# Title #withtag\n###### Six\n####### seven\n#notheading\n");
    let heads: Vec<_> = doc
        .headings
        .iter()
        .map(|h| (h.level, h.text.as_str()))
        .collect();
    assert_eq!(heads, vec![(1, "Title #withtag"), (6, "Six")]);
    let names: Vec<_> = doc.tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["withtag", "notheading"]);
}

#[test]
fn code_comments_and_math_are_skipped() {
    let src = "\
`[[inline]] #code`
```md
[[fenced]] #fenced
```
~~~~
[[tilde]]
~~~~
%% [[hidden]] #hidden %% [[visible]]
%%
[[multi]]
%% #after
$$
[[math]]
$$
``a ` [[double]]`` [[real]]
";
    assert_eq!(
        targets(src).into_iter().map(|t| t.0).collect::<Vec<_>>(),
        vec!["visible", "real"]
    );
    assert_eq!(tags(src), vec!["after"]);
}

#[test]
fn block_ids() {
    let doc = parse("A paragraph ^para-1\n^solo\nnot^this\n```\ncode ^nope\n```\n");
    let ids: Vec<_> = doc.block_ids.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, vec!["para-1", "solo"]);
}

#[test]
fn frontmatter_tags_and_aliases_in_all_forms() {
    let block = "---\r\ntags:\r\n  - one\r\n  - \"#two\"\r\naliases: [Alt, 'Other name']\r\ntitle: x\r\n---\r\nBody #three\r\n";
    let doc = parse(block);
    let fm = doc.frontmatter.as_ref().unwrap();
    assert_eq!(fm.tags, vec!["one", "two"]);
    assert_eq!(fm.aliases, vec!["Alt", "Other name"]);
    assert_eq!(
        &block[fm.range.clone()],
        "---\r\ntags:\r\n  - one\r\n  - \"#two\"\r\naliases: [Alt, 'Other name']\r\ntitle: x\r\n---\r\n"
    );
    assert_eq!(doc.all_tags(), vec!["one", "two", "three"]);

    let scalar = parse("---\ntags: a, b\n---\n");
    assert_eq!(scalar.frontmatter.unwrap().tags, vec!["a", "b"]);
}

#[test]
fn not_frontmatter_unless_first_line() {
    let doc = parse("text\n---\ntags: [x]\n---\n");
    assert!(doc.frontmatter.is_none());
    let unclosed = parse("---\ntags: [x]\n");
    assert!(unclosed.frontmatter.is_none());
}

#[test]
fn frontmatter_properties() {
    let raw = "title: \"Hello, world\"\ntags: [a, b]\naliases:\n  - One\n  - 'Two'\nstatus: Draft\nempty:\nblank: \"\"\nnone: []\nnotes: |\n  line 1\n  line 2\n\"quoted key\": 5\nnested:\n  a: 1\n";
    let props = ofm::properties(raw);
    let get = |k: &str| props.iter().find(|p| p.key == k).unwrap();
    assert_eq!(get("title").values, ["Hello, world"]);
    assert_eq!(get("tags").values, ["a", "b"]);
    assert_eq!(get("aliases").values, ["One", "Two"]);
    assert_eq!(get("status").values, ["Draft"]);
    assert!(get("empty").null && get("empty").values.is_empty());
    assert!(!get("blank").null && get("blank").values == [""]);
    assert!(!get("none").null && get("none").values.is_empty());
    assert_eq!(get("notes").values, ["line 1\nline 2"]);
    assert_eq!(get("quoted key").values, ["5"]);
    assert_eq!(get("nested").values, ["a: 1"]);
    assert_eq!(props.len(), 10);
}

#[test]
fn comment_and_highlight_ranges() {
    let src = "a %%one%% b ==hi [[L]]== c\n%%\nblock [[Hidden]]\n%%\n`==code==` ==x==\n%%open";
    let doc = parse(src);
    let text = |r: &std::ops::Range<usize>| &src[r.clone()];
    let comments: Vec<&str> = doc.comments.iter().map(text).collect();
    assert_eq!(comments, ["%%one%%", "%%\nblock [[Hidden]]\n%%", "%%open"]);
    let highlights: Vec<&str> = doc.highlights.iter().map(text).collect();
    assert_eq!(highlights, ["==hi [[L]]==", "==x=="]);
    // Links inside highlights still count; links in comments do not.
    assert_eq!(targets(src).len(), 1);
    // `====` is not a highlight.
    assert!(parse("a ==== b").highlights.is_empty());
}

#[test]
fn property_scalars_drop_comments_and_quotes() {
    let props =
        ofm::properties("a: \"x # y\"  # note\nb: plain # note\nc: 'it''s'\nd: \"q\\\"e\"\n");
    let values: Vec<&str> = props.iter().map(|p| p.values[0].as_str()).collect();
    assert_eq!(values, ["x # y", "plain", "it's", "q\"e"]);
}
