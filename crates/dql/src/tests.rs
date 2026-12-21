use crate::eval::Ctx;
use crate::pages::Pages;
use crate::parse;
use crate::value::Value;
use bases::{Data, FileInput};

const FILES: &[(&str, &str)] = &[
    (
        "Games/Elden Ring.md",
        "---\ntags: [game, game/rpg]\nrating: 9\nstarted: 2022-02-25\nfinished: 2023-08-01\ngenre: rpg\n---\nTime played:: 120 hours\nReview by [[Alice]] [mood:: happy]\n",
    ),
    (
        "Games/Celeste.md",
        "---\ntags: [game]\nrating: 10\nstarted: 2021-01-10\ngenre: platformer\n---\n# Notes\n- [ ] finish chapter 9 📅 2024-05-01\n\t- [x] get the strawberries\n- [x] beat the game ✅ 2021-02-01\n",
    ),
    (
        "Games/Tetris.md",
        "---\ntags: [game]\nrating: 7\ngenre: puzzle\n---\nGrocery:: flour\nGrocery:: soap\n",
    ),
    (
        "People/Alice.md",
        "Alice likes [[Elden Ring]].\n- [ ] call Alice [due:: 2024-06-01]\n- plain item\n",
    ),
    ("2024-05-01.md", "Daily note.\nBasic Field:: Some Value\n"),
    ("Pictures/cat.png", ""),
];

fn vault() -> (Data, Pages) {
    let inputs: Vec<FileInput> = FILES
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
    let data = Data::build(&inputs);
    let pages = Pages::build(&data, &inputs);
    (data, pages)
}

fn now() -> jiff::civil::DateTime {
    jiff::civil::date(2024, 5, 15).at(10, 30, 0, 0)
}

fn eval_in(src: &str, this: &str) -> Value {
    let (data, pages) = vault();
    let cx = Ctx {
        data: &data,
        pages: &pages,
        this: data.index_of(this),
        now: now(),
    };
    let e = parse::expr(src).unwrap();
    let row = cx.this.map_or(Value::Null, Value::Page);
    cx.eval(&e, &row).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn text(src: &str) -> String {
    let (data, pages) = vault();
    let cx = Ctx {
        data: &data,
        pages: &pages,
        this: data.index_of("Games/Elden Ring.md"),
        now: now(),
    };
    let e = parse::expr(src).unwrap();
    let row = cx.this.map_or(Value::Null, Value::Page);
    let v = cx.eval(&e, &row).unwrap_or_else(|e| panic!("{src}: {e}"));
    cx.text(&v)
}

fn md(src: &str, this: &str) -> String {
    let (data, pages) = vault();
    let cx = Ctx {
        data: &data,
        pages: &pages,
        this: data.index_of(this),
        now: now(),
    };
    crate::query_markdown(src, &cx)
}

#[test]
fn functions_follow_the_docs() {
    let cases: &[(&str, &str)] = &[
        ("round(16.555555)", "17"),
        ("round(16.555555, 2)", "16.56"),
        ("trunc(-93.33333)", "-93"),
        ("floor(-0.837764)", "-1"),
        ("ceil(12.937)", "13"),
        ("min(1, 2, 3)", "1"),
        ("max(\"a\", \"ab\", \"abc\")", "abc"),
        ("sum([1, 2, 3])", "6"),
        ("sum(nonnull([null, 1, 8]))", "9"),
        ("product([1, 2, 3])", "6"),
        ("average([1, 2, 3])", "2"),
        ("reduce([100, 20, 3], \"-\")", "77"),
        ("reduce([200, 10, 2], \"/\")", "10"),
        ("minby([1, 2, 3], (k) => 0 - k)", "3"),
        ("contains(\"Hello\", \"lo\")", "true"),
        ("contains(\"Hello\", \"Lo\")", "false"),
        ("icontains(\"Hello\", \"Lo\")", "true"),
        (
            "econtains([\"These\", \"are\", \"words\"], \"word\")",
            "false",
        ),
        (
            "contains([\"These\", \"are\", \"words\"], \"word\")",
            "true",
        ),
        ("containsword(\"Hello there chaps!\", \"chap\")", "false"),
        (
            "containsword([\"word\", \"Words\"], \"Word\")",
            "true, false",
        ),
        ("sort(list(\"a\", \"b\", \"aa\"))", "a, aa, b"),
        ("length(object(\"hello\", 1, \"goodbye\", 2))", "2"),
        ("firstvalue([null, 1, 2])", "1"),
        ("all([1, 2, 3], (x) => x > 1)", "false"),
        ("none([1, 2, 3], (x) => x = 0)", "true"),
        ("join(list(1, 2, 3))", "1, 2, 3"),
        ("join(list(1, 2, 3), \" \")", "1 2 3"),
        ("filter([1, 2, 3], (x) => x >= 2)", "2, 3"),
        ("unique([1, 3, 7, 3, 1])", "1, 3, 7"),
        ("map([\"yes\", \"no\"], (x) => x + \"?\")", "yes?, no?"),
        (
            "flat(list(1, list(21, 22), list(list(311, 312, 313))), 4)",
            "1, 21, 22, 311, 312, 313",
        ),
        ("slice([1, 2, 3, 4, 5], -2)", "4, 5"),
        ("regextest(\"\\w+\", \"hello\")", "true"),
        ("regexmatch(\"what\", \"what's up dog?\")", "false"),
        ("regexreplace(\"Suite 1000\", \"\\d+\", \"-\")", "Suite -"),
        ("regexreplace(\"ab\", \"(a)(b)\", \"$2$1\")", "ba"),
        ("replace(\"what\", \"wh\", \"h\")", "hat"),
        ("split(\"hello  world\", \"\\s\")", "hello, , world"),
        ("split(\"hello there world\", \" \", 2)", "hello, there"),
        (
            "split(\"hello there world\", \"(t?here)\")",
            "hello , there,  world",
        ),
        ("padleft(\"yes\", 5, \"!\")", "!!yes"),
        ("substring(\"hello\", 2, 4)", "ll"),
        ("truncate(\"Hello there!\", 8)", "Hello..."),
        ("truncate(\"Hello there!\", 10, \"!\")", "Hello the!"),
        ("default(list(1, 2, null), 3)", "1, 2, 3"),
        ("ldefault(list(1, 2, null), 3)", "1, 2, null"),
        ("display(\"**Hello** World\")", "Hello World"),
        (
            "display(\"[Hello](https://example.com) [[World]]\")",
            "Hello World",
        ),
        ("display(link(\"path/to/file.md\"))", "file"),
        ("choice(false, \"yes\", \"no\")", "no"),
        ("number(\"18 years\")", "18"),
        ("string(dur(8 hours))", "8 hours"),
        ("typeof([1, 2, 3])", "array"),
        ("typeof(dur(8 minutes))", "duration"),
        ("\"⭐\" * 3", "⭐⭐⭐"),
        (
            "dateformat(date(2022-01-05T12:18:04), \"yyyy-MM-dd\")",
            "2022-01-05",
        ),
        ("date(\"12/31/2022\", \"MM/dd/yyyy\")", "December 31, 2022"),
        ("date(today)", "May 15, 2024"),
        ("date(sow)", "May 13, 2024"),
        ("date(tomorrow) - date(yesterday)", "2 days"),
        (
            "durationformat(dur(\"14d\"), \"s 'seconds'\")",
            "1209600 seconds",
        ),
        ("currencyformat(123456.789, \"EUR\")", "€123,456.79"),
        ("meta([[My Project#Next Actions]]).subpath", "Next Actions"),
        ("meta([[My Project#^9bcbe8]]).type", "block"),
        ("meta([[2021-11-01|Shown]]).display", "Shown"),
        ("list(\"A\", \"B\", \"C\")[0]", "A"),
        ("{ a: 1, b: 2 }.b", "2"),
        ("1 + 2 * 3 - 4 / 2", "5"),
        ("!true or 1 < 2 and \"a\" = \"a\"", "true"),
        ("null <= date(today)", "true"),
    ];
    for (src, want) in cases {
        assert_eq!(text(src), *want, "{src}");
    }
}

#[test]
fn page_fields_and_files() {
    let this = "Games/Elden Ring.md";
    let t = |s: &str| {
        let (data, pages) = vault();
        let cx = Ctx {
            data: &data,
            pages: &pages,
            this: data.index_of(this),
            now: now(),
        };
        let v = eval_in(s, this);
        cx.text(&v)
    };
    assert_eq!(t("this.rating"), "9");
    assert_eq!(t("time-played"), "5 days");
    assert_eq!(t("this[\"Time played\"]"), "5 days");
    assert_eq!(t("mood"), "happy");
    assert_eq!(t("file.name"), "Elden Ring");
    assert_eq!(t("file.folder"), "Games");
    assert_eq!(t("file.tags"), "#game, #game/rpg");
    assert_eq!(t("file.outlinks"), "[[People/Alice.md]]");
    assert_eq!(t("file.inlinks"), "[[People/Alice.md]]");
    assert_eq!(t("finished - started"), "1 years, 5 months, 1 weeks");
    assert_eq!(t("started.year"), "2022");
    assert_eq!(t("[[Celeste]].rating"), "10");
    assert_eq!(t("[[Tetris]].grocery"), "flour, soap");
    assert_eq!(t("[[2024-05-01]].file.day"), "May 01, 2024");
    assert_eq!(t("[[2024-05-01]].basic-field"), "Some Value");
    assert_eq!(t("length([[Celeste]].file.tasks)"), "3");
    assert_eq!(t("[[Celeste]].file.tasks.due"), "May 01, 2024, null, null");
    assert_eq!(
        t("[[Celeste]].file.tasks.fullyCompleted"),
        "false, true, true"
    );
    assert_eq!(
        t("[[Celeste]].file.tasks[0].section"),
        "[[Games/Celeste.md#Notes]]"
    );
    assert_eq!(t("[[Alice]].file.lists.task"), "true, false");
}

#[test]
fn tables_lists_tasks_and_calendars() {
    let here = "People/Alice.md";
    let out = md(
        "TABLE rating, genre AS \"Kind\" FROM #game SORT rating DESC",
        here,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "| File (3) | rating | Kind |");
    assert!(lines[2].starts_with("| [Celeste](<rn:file/Games/Celeste.md>) | 10 | platformer |"));
    assert!(lines[4].contains("Tetris"));

    let out = md(
        "TABLE WITHOUT ID file.link AS \"Game\" FROM \"Games\" WHERE rating > 8 SORT file.name",
        here,
    );
    assert!(out.starts_with("| Game |"));
    assert_eq!(out.lines().count(), 4);

    let out = md("LIST FROM [[]]", here);
    assert_eq!(
        out.trim(),
        "- [Elden Ring](<rn:file/Games/Elden%20Ring.md>)"
    );
    let out = md("LIST FROM outgoing([[]])", here);
    assert!(out.contains("Elden Ring"));
    let out = md(
        "LIST WITHOUT ID length(rows) + \" pages of type \" + key FROM #game GROUP BY genre",
        here,
    );
    assert_eq!(out.lines().next(), Some("- 1 pages of type platformer"));
    let out = md("LIST rows.file.link FROM #game GROUP BY rating > 8", here);
    assert_eq!(out.lines().next(), Some("- false"));

    let out = md("TASK WHERE !completed", here);
    // Celeste's open task with its (done) child, then Alice's.
    assert!(out.contains("- [ ] finish chapter 9 📅 2024-05-01\n    - [x] get the strawberries"));
    assert!(out.contains("- [ ] call Alice [due:: 2024-06-01]"));
    assert!(!out.contains("beat the game"));
    let out = md("TASK WHERE due < date(2024-05-10)", here);
    assert!(out.contains("finish chapter 9") && !out.contains("call Alice"));
    let out = md(
        "TASK FROM \"Games\" WHERE completed GROUP BY file.link",
        here,
    );
    assert!(out.contains("(2)"), "{out}");

    let out = md("CALENDAR started FROM #game", here);
    assert!(out.contains("**January 2021**"));
    assert!(out.contains("**February 2022**"));

    let out = md("TABLE file.name FLATTEN grocery AS g WHERE g", here);
    assert!(out.starts_with("| File (2) |"));

    assert!(md("LIST WHERE x FROM #a", here).starts_with("*Dataview:"));
    assert!(md("TABLE nosuch(1)", here).contains("unknown function"));
    assert_eq!(
        md("LIST FROM #nothing", here),
        "*No results to show for list query.*"
    );
}

#[test]
fn inline_queries() {
    let (data, pages) = vault();
    let cx = Ctx {
        data: &data,
        pages: &pages,
        this: data.index_of("Games/Celeste.md"),
        now: now(),
    };
    assert_eq!(crate::inline_markdown("this.file.name", &cx), "Celeste");
    assert_eq!(
        crate::inline_markdown("choice(this.rating > 9, \"**Top**\", \"ok\")", &cx),
        "**Top**"
    );
    assert_eq!(
        crate::inline_markdown("[[Alice]]", &cx),
        "[Alice](<rn:file/People/Alice.md>)"
    );
    let out = crate::inline_markdown("length(filter(this.file.tasks, (t) => !t.completed))", &cx);
    assert_eq!(out, "1");
    assert!(crate::inline_markdown("1 +", &cx).starts_with("*Dataview:"));
}
