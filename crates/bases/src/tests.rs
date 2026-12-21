//! End-to-end tests: a small vault, bases over it, expected rows.

use crate::eval::{Eval, Formulas};
use crate::{Data, FileInput, Value, expr, parse, run};

fn vault() -> Data {
    let files: Vec<(&str, &str)> = vec![
        (
            "Books/Dune.md",
            "---\ntags: [book, scifi]\nauthor: \"[[Frank Herbert]]\"\nprice: 12.5\npages: 412\nread: true\nstarted: 2024-03-01\n---\nA classic. #favourite\nSee [[Foundation]].\n",
        ),
        (
            "Books/Foundation.md",
            "---\ntags:\n  - book\n  - scifi/classic\nauthor: Isaac Asimov\nprice: 8\npages: 255\nread: false\nstarted: 2024-01-15 10:30\n---\n![[cover.png]]\n",
        ),
        (
            "Books/Emma.md",
            "---\ntags: book\nauthor: Jane Austen\nprice: 5\n---\nLinks to [[Dune]].\n",
        ),
        (
            "Frank Herbert.md",
            "---\naliases: [Herbert]\n---\nAuthor.\n",
        ),
        ("Inbox/Idea 10.md", "No properties. #idea\n"),
        ("Inbox/Idea 2.md", "---\nbroken: [unclosed\n---\n#idea\n"),
        ("cover.png", ""),
    ];
    let inputs: Vec<FileInput> = files
        .iter()
        .map(|(path, text)| FileInput {
            path,
            size: text.len() as u64,
            text: path.ends_with(".md").then_some(*text),
            doc: None,
            created: None,
            modified: None,
        })
        .collect();
    Data::build(&inputs)
}

fn now() -> jiff::civil::DateTime {
    jiff::civil::date(2025, 1, 15).at(12, 0, 0, 0)
}

fn eval_on(data: &Data, path: &str, src: &str) -> Value {
    let formulas = Formulas::new();
    let row = data.index_of(path).unwrap();
    let ev = Eval::new(data, &formulas, row, None, now());
    ev.eval(&expr::parse(src).unwrap()).unwrap()
}

fn text(data: &Data, path: &str, src: &str) -> String {
    let formulas = Formulas::new();
    let row = data.index_of(path).unwrap();
    let ev = Eval::new(data, &formulas, row, None, now());
    match ev.eval(&expr::parse(src).unwrap()) {
        Ok(v) => ev.text(&v),
        Err(e) => format!("ERR {e}"),
    }
}

#[test]
fn file_and_note_properties() {
    let d = vault();
    let dune = "Books/Dune.md";
    assert_eq!(text(&d, dune, "file.name"), "Dune.md");
    assert_eq!(text(&d, dune, "file.basename"), "Dune");
    assert_eq!(text(&d, dune, "file.folder"), "Books");
    assert_eq!(text(&d, dune, "file.ext"), "md");
    assert_eq!(text(&d, dune, "file.tags"), "book, scifi, favourite");
    assert_eq!(text(&d, dune, "price * 2"), "25");
    assert_eq!(text(&d, dune, "note.price + note[\"pages\"]"), "424.5");
    assert_eq!(text(&d, dune, "author"), "Frank Herbert");
    assert_eq!(text(&d, dune, "author.asFile().path"), "Frank Herbert.md");
    assert_eq!(text(&d, dune, "missing"), "");
    assert_eq!(text(&d, dune, "missing.isEmpty()"), "true");
    // Links from the body and from properties.
    assert_eq!(text(&d, dune, "file.hasLink(\"Foundation\")"), "true");
    assert_eq!(text(&d, dune, "file.hasLink(\"Frank Herbert\")"), "true");
    assert_eq!(text(&d, "Books/Foundation.md", "file.embeds"), "cover");
    assert_eq!(text(&d, dune, "file.backlinks"), "Emma");
    assert_eq!(text(&d, dune, "file.hasTag(\"Book\", \"x\")"), "true");
    assert_eq!(
        text(&d, "Books/Foundation.md", "file.hasTag(\"scifi\")"),
        "true"
    );
    assert_eq!(text(&d, "Books/Emma.md", "file.hasTag(\"sci\")"), "false");
    assert_eq!(text(&d, dune, "file.inFolder(\"books\")"), "true");
    assert_eq!(text(&d, dune, "file.hasProperty(\"read\")"), "true");
    // Lenient fallback for frontmatter YAML cannot read.
    assert_eq!(text(&d, "Inbox/Idea 2.md", "broken"), "[unclosed");
}

#[test]
fn operators_functions_and_dates() {
    let d = vault();
    let p = "Books/Dune.md";
    assert_eq!(text(&d, p, "if(read, \"yes\", \"no\")"), "yes");
    assert_eq!(text(&d, p, "if(missing, 1)"), "");
    assert_eq!(text(&d, p, "price > 10 && pages < 500"), "true");
    assert_eq!(text(&d, p, "missing || \"fallback\""), "fallback");
    assert_eq!(text(&d, p, "\"a\" + 1"), "a1");
    assert_eq!(text(&d, p, "(10 % 4) - -1"), "3");
    assert_eq!(
        text(&d, p, "price.toFixed(2) + \" dollars\""),
        "12.50 dollars"
    );
    assert_eq!(text(&d, p, "(2.345).round(2)"), "2.35");
    assert_eq!(
        text(&d, p, "\"Hello World\".lower().replace(\"o\", \"0\")"),
        "hell0 w0rld"
    );
    assert_eq!(
        text(&d, p, "\"a-b-c\".replace(/-(\\w)/, \"[$1]\")"),
        "a[b]-c"
    );
    assert_eq!(text(&d, p, "\"a-b-c\".replace(/-/g, \"+\")"), "a+b+c");
    assert_eq!(text(&d, p, "\"a,b,c\".split(\",\", 2)"), "a, b");
    assert_eq!(text(&d, p, "\"hello world\".title()"), "Hello World");
    assert_eq!(text(&d, p, "\"abcdef\".slice(1, -1)"), "bcde");
    assert_eq!(text(&d, p, "/ab+c/.matches(\"xabbbc\")"), "true");
    assert_eq!(text(&d, p, "[1,2,3,4].filter(value > 2)"), "3, 4");
    assert_eq!(text(&d, p, "[1,2,3,4].map(value + index)"), "1, 3, 5, 7");
    assert_eq!(text(&d, p, "[1,2,3].reduce(acc + value, 0)"), "6");
    assert_eq!(text(&d, p, "[3,1,2,1].unique().sort()"), "1, 2, 3");
    assert_eq!(text(&d, p, "[[1,2],[3]].flat().length"), "3");
    assert_eq!(text(&d, p, "file.tags.contains(\"book\")"), "true");
    assert_eq!(
        text(&d, p, "file.tags.containsAny(\"x\", \"scifi\")"),
        "true"
    );
    assert_eq!(text(&d, p, "max(1, 7, 3) + min(4, 2)"), "9");
    assert_eq!(text(&d, p, "number(\"4.5\") + number(true)"), "5.5");
    assert_eq!(text(&d, p, "list(5).length"), "1");
    assert_eq!(text(&d, p, "\"x\".isType(\"string\")"), "true");
    assert_eq!(text(&d, p, "file.properties.keys().length"), "6");
    // Dates and durations.
    assert_eq!(
        text(&d, p, "date(\"2024-12-01\") + \"1M\" + \"4h\" + \"3m\""),
        "2025-01-01 04:03"
    );
    assert_eq!(text(&d, p, "started + \"1 day\""), "2024-03-02");
    assert_eq!(
        text(&d, p, "started.format(\"MMM D, YYYY\")"),
        "Mar 1, 2024"
    );
    assert_eq!(text(&d, p, "started.year * 100 + started.month"), "202403");
    assert_eq!(text(&d, p, "today()"), "2025-01-15");
    assert_eq!(text(&d, p, "today() - started"), "320 days");
    assert_eq!(
        text(&d, p, "(today() - started) > duration(\"300d\")"),
        "true"
    );
    assert_eq!(
        text(&d, p, "now() + (duration(\"1d\") * 2)"),
        "2025-01-17 12:00"
    );
    assert_eq!(text(&d, p, "started < \"2024-06-01\""), "true");
    assert_eq!(text(&d, p, "started.relative()"), "a year ago");
    assert_eq!(
        text(&d, "Books/Foundation.md", "started.time()"),
        "10:30:00"
    );
    // Links compare with files and with each other.
    assert!(eval_on(&d, p, "author == link(\"Frank Herbert\")").truthy());
    assert!(eval_on(&d, p, "author == file(\"Frank Herbert.md\")").truthy());
    assert!(!eval_on(&d, p, "author == link(\"Isaac Asimov\")").truthy());
    // Errors stay errors.
    assert!(text(&d, p, "nosuch(1)").starts_with("ERR"));
    assert!(text(&d, p, "price.nosuch()").starts_with("ERR"));
}

#[test]
fn views_filter_sort_group_limit_and_summarise() {
    let d = vault();
    let base = parse(
        r#"
filters:
  and:
    - file.ext == "md"
    - not:
        - file.inFolder("Inbox")
formulas:
  per_page: "if(pages, (price / pages * 100).round(2))"
  label: 'file.basename + " (" + formula.per_page + ")"'
  loop: "formula.loop + 1"
properties:
  formula.per_page:
    displayName: Cents per page
summaries:
  total: "values.reduce(acc + value, 0)"
views:
  - type: table
    name: Books
    filters: 'file.hasTag("book")'
    order: [file.name, author, price, formula.per_page, formula.loop]
    sort:
      - property: price
        direction: DESC
    summaries:
      price: Average
      formula.per_page: total
      author: Unique
  - type: list
    name: By read
    groupBy:
      property: read
      direction: DESC
    order: [file.basename]
    limit: 3
  - type: table
    name: Grouped manually
    groupBy: { property: read }
    groupOrder: [false, null]
"#,
    )
    .unwrap();
    let names = |o: &crate::Output| -> Vec<String> {
        o.rows()
            .map(|r| d.files[r.file as usize].basename.clone())
            .collect()
    };

    let books = run(&base, 0, &d, None, now());
    assert_eq!(names(&books), ["Dune", "Foundation", "Emma"]);
    assert_eq!(books.columns[3].title, "Cents per page");
    assert_eq!(books.columns[1].title, "author");
    let dune = &books.groups[0].rows[0];
    assert_eq!(dune.cells[3].as_ref().unwrap().as_number(), Some(3.03));
    // A formula that refers to itself errors in its cell only.
    assert!(dune.cells[4].is_err());
    assert_eq!(books.summaries[2].as_ref().unwrap().1, "8.5");
    assert_eq!(books.summaries[3].as_ref().unwrap().1, "6.17");
    assert_eq!(books.summaries[1].as_ref().unwrap().1, "3");
    assert!(books.summaries[0].is_none());
    assert!(books.errors.is_empty());

    // Groups by `read`, descending (true first, files without it last),
    // and the limit applies to the whole result.
    let by_read = run(&base, 1, &d, None, now());
    let labels: Vec<&str> = by_read.groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(labels, ["true", "false", "No value"]);
    assert_eq!(by_read.matched, 4);
    assert_eq!(by_read.rows().count(), 3);

    let manual = run(&base, 2, &d, None, now());
    let labels: Vec<&str> = manual.groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(labels, ["false", "No value"]);
    // No `order`: the file name column.
    assert_eq!(manual.columns[0].id, "file.name");

    // `this` and a base without views.
    let this = d.index_of("Books/Dune.md");
    let backlinks = parse("filters: file.hasLink(this.file)").unwrap();
    let out = run(&backlinks, 0, &d, this, now());
    assert_eq!(names(&out), ["Emma"]);

    // Natural file order when nothing sorts.
    let inbox = parse("filters: 'file.inFolder(\"Inbox\")'").unwrap();
    assert_eq!(
        names(&run(&inbox, 0, &d, None, now())),
        ["Idea 2", "Idea 10"]
    );

    // A filter that does not parse is reported once.
    let bad = parse("filters: 'price >'").unwrap();
    let out = run(&bad, 0, &d, None, now());
    assert_eq!(out.rows().count(), 0);
    assert_eq!(out.errors.len(), 1);
}

#[test]
fn markdown_for_the_reading_view() {
    let d = vault();
    let base = parse(
        "filters: 'file.hasTag(\"book\")'\nviews:\n  - type: table\n    order: [file.name, author, read]\n    sort: [{property: file.name}]\n    summaries: {read: Checked}\n",
    )
    .unwrap();
    let out = run(&base, 0, &d, None, now());
    let md = crate::query::markdown(&base, 0, &out, &d);
    assert!(
        md.starts_with("| file name | author | read |\n| --- | --- | --- |\n"),
        "{md}"
    );
    assert!(md.contains("| [Dune](<rn:file/Books/Dune.md>) | [Frank Herbert](<rn:file/Frank%20Herbert.md>) | ☑ |"), "{md}");
    assert!(
        md.contains("| [Emma](<rn:file/Books/Emma.md>) | Jane Austen |  |"),
        "{md}"
    );
    assert!(md.contains("| ☐ |\n|  |  | *Checked* 1 |\n"), "{md}");
}
