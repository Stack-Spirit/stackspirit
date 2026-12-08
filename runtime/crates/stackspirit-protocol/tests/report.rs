//! Report and brief front-matter tests. Spec: `docs/design/types.md` §8.1–8.2 and
//! `docs/design/crates/stackspirit-protocol.md` §6.

use pretty_assertions::assert_eq;

use stackspirit_protocol::gate::{CmdGate, Gate, ReportGate, ReviewGate};
use stackspirit_protocol::job::{Job, JobLoop};
use stackspirit_protocol::report::{Brief, Report, ReportStatus, TestsField};
use stackspirit_protocol::{JobId, JobKind, JobState, ProjectName, ProtocolError, Role, Timestamp};

#[test]
fn report_parse_good() {
    let markdown = include_str!("fixtures/report_ok.md");
    let report = Report::parse(markdown).expect("fixture parses");

    assert_eq!(report.front_matter.job.as_str(), "sample-job");
    assert_eq!(report.front_matter.status, ReportStatus::Done);
    assert_eq!(report.front_matter.branch, "job/sample-job");
    assert_eq!(report.front_matter.commits, vec!["abc1234", "def5678"]);
    assert_eq!(
        report.front_matter.files_changed,
        vec!["crates/stackspirit-graph/src/lib.rs"]
    );
    match &report.front_matter.tests {
        Some(TestsField::Structured {
            command,
            passed,
            failed,
        }) => {
            assert_eq!(command, "cargo test -p stackspirit-graph");
            assert_eq!(*passed, Some(31));
            assert_eq!(*failed, Some(0));
        }
        other => panic!("expected structured tests, got {other:?}"),
    }
    assert_eq!(
        report.body,
        "\n# sample-job — report\n\n`stackspirit-graph` is implemented and green.\n\n## What was built\n\nThe DAG and the state machine.\n"
    );
    assert_eq!(report.raw_front_matter["job"], "sample-job");

    let rendered = report.render();
    let reparsed = Report::parse(&rendered).expect("rendered report parses");
    assert_eq!(reparsed.front_matter, report.front_matter);
    assert_eq!(reparsed.body, report.body);

    let text = Report::parse(include_str!("fixtures/report_ok_text.md")).expect("free-string tests parse");
    assert_eq!(text.front_matter.status, ReportStatus::Partial);
    match &text.front_matter.tests {
        Some(TestsField::Text(value)) => {
            assert_eq!(value, "cargo test -p stackspirit-graph — 31 passed");
        }
        other => panic!("expected free-string tests, got {other:?}"),
    }
    assert!(text.body.contains("Body of the free-string report."));
}

#[test]
fn report_commits_accept_unquoted_numeric_sha() {
    let report = Report::parse(
        "---\njob: sample-job\nstatus: done\nbranch: job/sample-job\ncommits: [96979257, abc1234]\n---\nbody\n",
    )
    .expect("unquoted numeric commit parses");
    assert_eq!(report.front_matter.commits, vec!["96979257", "abc1234"]);

    let quoted = Report::parse(
        "---\njob: sample-job\nstatus: done\nbranch: job/sample-job\ncommits: [\"96979257\"]\n---\nbody\n",
    )
    .expect("quoted commit parses");
    assert_eq!(quoted.front_matter.commits, vec!["96979257"]);

    let empty = Report::parse("---\njob: sample-job\nstatus: done\nbranch: job/sample-job\n---\nbody\n")
        .expect("absent commits default to empty");
    assert!(empty.front_matter.commits.is_empty());

    for bad in ["[[1, 2]]", "[{a: b}]", "[1.5]", "[true]"] {
        let markdown =
            format!("---\njob: sample-job\nstatus: done\nbranch: job/sample-job\ncommits: {bad}\n---\nbody\n");
        match Report::parse(&markdown) {
            Err(ProtocolError::FrontMatter(message)) => {
                assert!(message.contains("commit SHA"), "{bad}: unclear error: {message}")
            }
            other => panic!("{bad}: expected FrontMatter error, got {other:?}"),
        }
    }
}

fn report_with_tests(tests: &str) -> String {
    format!("---\njob: sample-job\nstatus: done\nbranch: job/sample-job\n{tests}\n---\nbody\n")
}

#[test]
fn report_tests_accepts_list_of_strings() {
    let three = Report::parse(&report_with_tests(
        "tests:\n  - cargo fmt ok\n  - \"clippy: 0 warnings\"\n  - 31 passed",
    ))
    .expect("three-line list parses");
    assert_eq!(
        three.front_matter.tests,
        Some(TestsField::Text(
            "cargo fmt ok; clippy: 0 warnings; 31 passed".to_owned()
        ))
    );

    let one = Report::parse(&report_with_tests("tests: [\"cargo test: 3 passed\"]")).expect("one-line list parses");
    assert_eq!(
        one.front_matter.tests,
        Some(TestsField::Text("cargo test: 3 passed".to_owned()))
    );

    let rendered = three.render();
    let reparsed = Report::parse(&rendered).expect("rendered list report parses");
    assert_eq!(reparsed.front_matter, three.front_matter);
    assert_eq!(reparsed.body, three.body);
}

#[test]
fn report_tests_existing_shapes_and_invalid_lists() {
    let text = Report::parse(&report_with_tests("tests: \"all green\"")).expect("string parses");
    assert_eq!(text.front_matter.tests, Some(TestsField::Text("all green".to_owned())));

    let structured =
        Report::parse(&report_with_tests("tests: {command: cargo test, passed: 2}")).expect("structured parses");
    assert_eq!(
        structured.front_matter.tests,
        Some(TestsField::Structured {
            command: "cargo test".to_owned(),
            passed: Some(2),
            failed: None,
        })
    );

    assert_eq!(
        Report::parse(&report_with_tests("tests: null"))
            .expect("null")
            .front_matter
            .tests,
        None
    );
    assert_eq!(
        Report::parse(&report_with_tests(""))
            .expect("absent")
            .front_matter
            .tests,
        None
    );

    for bad in ["[1, 2]", "[a, {b: c}]", "[[a]]", "42"] {
        match Report::parse(&report_with_tests(&format!("tests: {bad}"))) {
            Err(ProtocolError::FrontMatter(_)) => {}
            other => panic!("tests: {bad}: expected FrontMatter error, got {other:?}"),
        }
    }
}

#[test]
fn report_parse_bad_cases() {
    let cases = [
        ("no fence", "# report\n\nNo front matter here.\n"),
        (
            "unterminated fence",
            "---\njob: sample-job\nstatus: done\nbranch: job/sample-job\n",
        ),
        ("invalid YAML", "---\njob: [\nstatus: done\n---\nbody\n"),
        ("missing branch", "---\njob: sample-job\nstatus: done\n---\nbody\n"),
        (
            "invalid status",
            "---\njob: sample-job\nstatus: finished\nbranch: job/sample-job\n---\nbody\n",
        ),
        ("empty document", ""),
    ];
    for (label, markdown) in cases {
        match Report::parse(markdown) {
            Err(ProtocolError::FrontMatter(_)) => {}
            other => panic!("{label}: expected FrontMatter error, got {other:?}"),
        }
    }
}

#[test]
fn report_missing_fields() {
    let report = Report::parse(include_str!("fixtures/report_missing_tests.md")).expect("fixture parses");
    let required = ["status", "branch", "commits", "tests"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(report.missing_fields(&required), vec!["tests".to_owned()]);

    // An empty list counts as present; only an absent/null/empty-string field is missing.
    let with_tests = include_str!("fixtures/report_missing_tests.md").replace(
        "questions_for_owner: []",
        "questions_for_owner: []\ntests: \"cargo test — ok\"",
    );
    let report = Report::parse(&with_tests).expect("fixture with tests parses");
    assert_eq!(report.missing_fields(&required), Vec::<String>::new());

    let empty_branch =
        Report::parse("---\njob: sample-job\nstatus: done\nbranch: \"\"\ncommits: []\ntests: ok\n---\nbody\n")
            .expect("empty branch still decodes");
    assert_eq!(empty_branch.missing_fields(&required), vec!["branch".to_owned()]);

    let null_tests = Report::parse(
        "---\njob: sample-job\nstatus: done\nbranch: job/sample-job\ncommits: []\ntests: null\n---\nbody\n",
    )
    .expect("null optional tests still decode");
    assert_eq!(null_tests.missing_fields(&required), vec!["tests".to_owned()]);
}

#[test]
fn brief_roundtrip_and_from_job() {
    let markdown = include_str!("fixtures/brief_example.md");
    let brief = Brief::parse(markdown).expect("fixture parses");
    assert_eq!(brief.front_matter.job.as_str(), "sample-job");
    assert_eq!(brief.front_matter.owns, vec!["crates/stackspirit-graph/**"]);
    assert_eq!(brief.front_matter.must_not_touch, vec!["everything else"]);
    assert_eq!(
        brief.front_matter.needs_done,
        vec![JobId::parse("sample-dependency").unwrap()]
    );
    assert_eq!(
        brief.front_matter.gates,
        vec!["report", "cargo test -p stackspirit-graph", "owns_respected", "review"]
    );
    assert_eq!(
        brief.front_matter.done_when,
        "report has status: done and every gate passes"
    );
    assert_eq!(brief.body, "# sample-job\n\nImplement the DAG and the state machine.\n");

    let rendered = brief.render();
    let reparsed = Brief::parse(&rendered).expect("rendered brief parses");
    assert_eq!(reparsed, brief);

    let job = sample_job();
    let generated = Brief::from_job(&job, &brief.body);
    assert_eq!(generated, brief);
    assert_eq!(generated.front_matter.gates, brief.front_matter.gates);
    assert_eq!(generated.front_matter.must_not_touch, vec!["everything else"]);
}

fn sample_job() -> Job {
    let ts = Timestamp::parse("2026-03-10T19:50:00.000Z").unwrap();
    Job {
        id: JobId::parse("sample-job").unwrap(),
        project: ProjectName::parse("stackspirit").unwrap(),
        title: "stackspirit-graph".to_owned(),
        kind: JobKind::Build,
        role: Role::Worker,
        profile: "worker".to_owned(),
        state: JobState::Running,
        priority: 50,
        needs: vec![JobId::parse("sample-dependency").unwrap()],
        owns: vec!["crates/stackspirit-graph/**".to_owned()],
        reads: vec!["docs/design/**".to_owned()],
        brief: ".stackspirit/jobs/sample-job/brief.md".to_owned(),
        report: ".stackspirit/jobs/sample-job/report.md".to_owned(),
        gates: vec![
            Gate::Report(ReportGate::default()),
            Gate::Cmd(CmdGate {
                run: "cargo test -p stackspirit-graph".to_owned(),
                ..CmdGate::default()
            }),
            Gate::OwnsRespected(true),
            Gate::Review(ReviewGate::default()),
        ],
        loop_: JobLoop::default(),
        branch: Some("job/sample-job".to_owned()),
        worktree: Some("/home/user/project".to_owned()),
        attempts: 0,
        continues: 0,
        hang_restarts: 0,
        parked_reason: None,
        note: String::new(),
        created_by: "planner".to_owned(),
        last_progress_at: None,
        state_changed_at: ts,
        created_at: ts,
        updated_at: ts,
    }
}
