//! Examples from the Obsidian Help "Search" page, plus edge cases.

use search::{Note, Query, Sort};

struct Vault(Vec<(&'static str, Option<&'static str>)>);

impl Vault {
    fn find(&self, q: &str) -> Vec<&'static str> {
        self.find_case(q, false)
    }

    fn find_case(&self, q: &str, match_case: bool) -> Vec<&'static str> {
        let query = Query::parse(q, match_case).unwrap();
        let notes: Vec<Note> = self.0.iter().map(|(p, t)| Note::new(p, *t)).collect();
        let hits = query.search(&notes, Sort::NameAsc);
        hits.into_iter()
            .map(|h| self.0.iter().find(|(p, _)| *p == h.path).unwrap().0)
            .collect()
    }
}

fn vault() -> Vault {
    Vault(vec![
        (
            "Work meeting.md",
            Some("Weekly meeting about work.\nNext steps: hire."),
        ),
        (
            "Personal/Meetup.md",
            Some("A personal meetup with friends."),
        ),
        (
            "Personal/Diary.md",
            Some("Had a meeting, nothing about the job.\n#mood/happy"),
        ),
        (
            "Recipes/Bread.md",
            Some(
                "---\ntags: [food]\nstatus: Draft\nservings: 4\nempty:\n---\n# Bread\nmix flour and water.\n\nThen add salt\n## Baking\nbake at 220.\n- [ ] call the baker\n- [x] email mum\n",
            ),
        ),
        (
            "Daily notes/2022-07-14.md",
            Some("Star Wars marathon. They said \"hello\" to each other. #work\n#myjob/work"),
        ),
        ("Attachments/photo.jpg", None),
    ])
}

#[test]
fn words_and_or_not_groups() {
    let v = vault();
    assert_eq!(v.find("meeting work"), ["Work meeting.md"]);
    assert_eq!(
        v.find("meeting OR meetup"),
        ["Personal/Diary.md", "Personal/Meetup.md", "Work meeting.md"]
    );
    // AND binds tighter than OR.
    assert_eq!(
        v.find("meeting work OR meetup personal"),
        ["Personal/Meetup.md", "Work meeting.md"]
    );
    assert_eq!(v.find("meeting -work"), ["Personal/Diary.md"]);
    assert_eq!(v.find("meeting -(work hire)"), ["Personal/Diary.md"]);
    assert_eq!(
        v.find("meeting (work OR job)"),
        ["Personal/Diary.md", "Work meeting.md"]
    );
    // Lower-case "or" is an ordinary word.
    assert!(v.find("meetup or").is_empty());
    assert!(v.find("").is_empty());
    assert!(v.find("   ").is_empty());
}

#[test]
fn phrases_case_and_regex() {
    let v = vault();
    assert_eq!(
        v.find("\"star wars\""),
        ["2022-07-14.md"].map(|_| "Daily notes/2022-07-14.md")
    );
    assert!(v.find("\"wars star\"").is_empty());
    assert_eq!(
        v.find(r#""they said \"hello\" to""#),
        ["Daily notes/2022-07-14.md"]
    );
    assert_eq!(v.find("match-case:Star"), ["Daily notes/2022-07-14.md"]);
    assert!(v.find("match-case:STAR").is_empty());
    assert!(v.find_case("star", true).is_empty());
    assert_eq!(
        v.find_case("ignore-case:star", true),
        ["Daily notes/2022-07-14.md"]
    );
    assert_eq!(
        v.find(r"path:/\d{4}-\d{2}-\d{2}/"),
        ["Daily notes/2022-07-14.md"]
    );
    assert_eq!(v.find("/bake at \\d+/"), ["Recipes/Bread.md"]);
    assert!(Query::parse("/(?<=x)y/", false).is_err());
}

#[test]
fn file_path_content_operators() {
    let v = vault();
    assert_eq!(v.find("file:.jpg"), ["Attachments/photo.jpg"]);
    assert_eq!(
        v.find("path:\"Daily notes/2022-07\""),
        ["Daily notes/2022-07-14.md"]
    );
    assert_eq!(v.find("file:meetup"), ["Personal/Meetup.md"]);
    // Plain terms match note paths too, but not attachments.
    assert_eq!(v.find("recipes"), ["Recipes/Bread.md"]);
    assert!(v.find("photo").is_empty());
    assert!(v.find("content:recipes").is_empty());
    assert_eq!(v.find("content:\"happy\""), ["Personal/Diary.md"]);
    assert_eq!(
        v.find("file:(bread OR meetup)"),
        ["Recipes/Bread.md", "Personal/Meetup.md"]
    );
}

#[test]
fn tags() {
    let v = vault();
    assert_eq!(v.find("tag:#work"), ["Daily notes/2022-07-14.md"]);
    assert_eq!(v.find("tag:mood"), ["Personal/Diary.md"]);
    assert!(v.find("tag:#happy").is_empty()); // only whole tags and their children
    assert_eq!(v.find("tag:food"), ["Recipes/Bread.md"]); // frontmatter tags
    assert_eq!(v.find("tag:#WORK -tag:food"), ["Daily notes/2022-07-14.md"]);
}

#[test]
fn line_block_section_task() {
    let v = vault();
    assert_eq!(v.find("line:(mix flour)"), ["Recipes/Bread.md"]);
    assert!(v.find("line:(mix salt)").is_empty());
    assert_eq!(v.find("meeting -line:(job)"), ["Work meeting.md"]);
    assert!(v.find("block:(flour salt)").is_empty());
    assert_eq!(v.find("block:(flour water)"), ["Recipes/Bread.md"]);
    assert_eq!(v.find("section:(flour salt)"), ["Recipes/Bread.md"]);
    assert!(v.find("section:(flour bake)").is_empty());
    assert_eq!(v.find("task:call"), ["Recipes/Bread.md"]);
    assert_eq!(v.find("task-todo:call"), ["Recipes/Bread.md"]);
    assert!(v.find("task-done:call").is_empty());
    assert_eq!(v.find("task-done:(email OR call)"), ["Recipes/Bread.md"]);
}

#[test]
fn properties() {
    let v = vault();
    assert_eq!(v.find("[status]"), ["Recipes/Bread.md"]);
    assert_eq!(v.find("[status:draft]"), ["Recipes/Bread.md"]);
    assert_eq!(v.find("[status:Draft OR Published]"), ["Recipes/Bread.md"]);
    assert!(v.find("[status:Published]").is_empty());
    assert_eq!(v.find("[empty:null]"), ["Recipes/Bread.md"]);
    assert!(v.find("[status:null]").is_empty());
    assert_eq!(v.find("[servings:>2]"), ["Recipes/Bread.md"]);
    assert!(v.find("[servings:<2]").is_empty());
    assert_eq!(v.find("bread [tags:food]"), ["Recipes/Bread.md"]);
    assert!(v.find("[missing]").is_empty());
}

#[test]
fn highlights_and_sorting() {
    let text = "Meeting notes: meeting, MEETING; not work.";
    let q = Query::parse("meeting -work", false).unwrap();
    let note = Note::new("a.md", Some(text));
    assert!(!q.matches(&note));
    let q = Query::parse("meeting -nothing", false).unwrap();
    let ranges = q.highlights(&note);
    assert_eq!(ranges, [0..7, 15..22, 24..31]);

    let notes = [
        Note::new("z/b.md", Some("x")),
        Note::new("a/C.md", Some("x")),
        Note::new("A.md", Some("x")),
    ];
    let q = Query::parse("x", false).unwrap();
    let names = |s| {
        q.search(&notes, s)
            .into_iter()
            .map(|h| h.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(Sort::NameAsc), ["A.md", "z/b.md", "a/C.md"]);
    assert_eq!(names(Sort::NameDesc), ["a/C.md", "z/b.md", "A.md"]);
}

#[test]
fn odd_input_never_panics() {
    for q in [
        "(",
        ")",
        "((a",
        "a)",
        "\"unterminated",
        "[",
        "[a:",
        "-",
        "- a",
        "/",
        "//",
        "/a",
        "OR",
        "a OR",
        "OR a",
        "file:",
        "tag:",
        "line:(",
        "[:]",
        "a -",
        "ä",
        "😀 OR",
    ] {
        let _ = Query::parse(q, false).map(|q| q.matches(&Note::new("x.md", Some("text"))));
    }
}

#[test]
fn line_scope_checks_every_candidate_line() {
    let v = Vault(vec![
        ("a.md", Some("flour flour\r\nsugar\r\nflour and water\r\n")),
        ("b.md", Some("flour\nwater")),
        ("c.md", Some("water flour")),
    ]);
    assert_eq!(v.find("line:(flour water)"), ["a.md", "c.md"]);
    assert_eq!(v.find("line:(flour -water)"), ["a.md", "b.md"]);
    assert_eq!(v.find("line:(water$)"), Vec::<&str>::new()); // literal, not regex
    assert_eq!(v.find(r"line:(/water$/)"), ["a.md", "b.md"]);
    assert_eq!(v.find("section:(flour water)"), ["a.md", "b.md", "c.md"]);
}
