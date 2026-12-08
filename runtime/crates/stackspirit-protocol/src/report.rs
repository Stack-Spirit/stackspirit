//! Report and brief front-matter parsing, rendering and the `report` gate's field check.
//! Spec: `docs/design/types.md` §8.1–8.2 and `docs/design/crates/stackspirit-protocol.md` §4 rule 9.
//!
//! Both files are Markdown with a YAML front-matter block delimited by lines that are exactly
//! `---`. Parsing keeps the raw YAML as JSON so [`Report::missing_fields`] can distinguish an
//! absent key from an empty list, then decodes the typed front matter.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::gate::Gate;
use crate::ids::JobId;
use crate::job::Job;

/// Status a worker reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    /// All work is complete.
    Done,
    /// Some work is complete; open items remain.
    Partial,
    /// Work could not continue.
    Blocked,
}

/// Verifier verdict for a reviewed job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The work may proceed.
    Pass,
    /// The work needs a fix round.
    Fail,
}

/// Structured test result for a report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TestsField {
    /// The plan's structured form.
    Structured {
        /// Command that ran.
        command: String,
        /// Number of tests that passed.
        #[serde(default)]
        passed: Option<u32>,
        /// Number of tests that failed.
        #[serde(default)]
        failed: Option<u32>,
    },
    /// The free-string form used by early briefs.
    Text(String),
}

/// YAML front matter of a job report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReportFrontMatter {
    /// Job the report belongs to.
    pub job: JobId,
    /// Report status.
    pub status: ReportStatus,
    /// Branch the work was committed on.
    pub branch: String,
    /// Commits produced by the job.
    ///
    /// Each element may be a string or an integer: an all-digit SHA written unquoted in YAML is
    /// read as an integer and is stringified.
    #[serde(default, deserialize_with = "deserialize_commits")]
    pub commits: Vec<String>,
    /// Test command and result, structured or free text.
    ///
    /// A YAML sequence of strings is accepted and normalized to [`TestsField::Text`], joined by `"; "`.
    #[serde(default, deserialize_with = "deserialize_tests")]
    pub tests: Option<TestsField>,
    /// Files changed by the job.
    #[serde(default)]
    pub files_changed: Vec<String>,
    /// Known remaining work.
    #[serde(default)]
    pub open_items: Vec<String>,
    /// Questions queued for the owner.
    #[serde(default)]
    pub questions_for_owner: Vec<String>,
    /// Verifier verdict, when this is a verify report.
    #[serde(default)]
    pub verdict: Option<Verdict>,
    /// Verifier findings, when this is a verify report.
    #[serde(default)]
    pub findings: Vec<String>,
}

/// One commit entry: a string, or an integer that is stringified.
struct CommitEntry(String);

impl<'de> Deserialize<'de> for CommitEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntryVisitor;

        impl serde::de::Visitor<'_> for EntryVisitor {
            type Value = CommitEntry;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a commit SHA as a string or an integer")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(CommitEntry(v.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(CommitEntry(v))
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(CommitEntry(v.to_string()))
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(CommitEntry(v.to_string()))
            }
        }

        deserializer.deserialize_any(EntryVisitor)
    }
}

/// Deserializes `commits` from a list of strings and/or integers into strings. A bare scalar is
/// accepted too: `0` (no commits) becomes an empty list, any other value a one-element list.
fn deserialize_commits<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    struct ListVisitor;

    impl<'de> serde::de::Visitor<'de> for ListVisitor {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of commit SHAs (strings or integers), or a bare commit SHA")
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(entry) = seq.next_element::<CommitEntry>()? {
                out.push(entry.0);
            }
            Ok(out)
        }

        // A bare `commits: 0` is a count of zero commits, not a SHA.
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(if v == 0 { Vec::new() } else { vec![v.to_string()] })
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(if v == 0 { Vec::new() } else { vec![v.to_string()] })
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(vec![v.to_owned()])
        }
    }

    deserializer.deserialize_any(ListVisitor)
}

/// Deserializes `tests` from a string, the structured form, a sequence of strings (joined by
/// `"; "` into [`TestsField::Text`]), or null/absent.
fn deserialize_tests<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<TestsField>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Structured {
            command: String,
            #[serde(default)]
            passed: Option<u32>,
            #[serde(default)]
            failed: Option<u32>,
        },
        Text(String),
        Lines(Vec<String>),
    }

    Ok(Option::<Raw>::deserialize(deserializer)?.map(|raw| match raw {
        Raw::Structured {
            command,
            passed,
            failed,
        } => TestsField::Structured {
            command,
            passed,
            failed,
        },
        Raw::Text(text) => TestsField::Text(text),
        Raw::Lines(lines) => TestsField::Text(lines.join("; ")),
    }))
}

/// A parsed report: typed front matter, raw front matter and the Markdown body.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Decoded front matter.
    pub front_matter: ReportFrontMatter,
    /// Markdown after the closing fence, with its leading newline stripped.
    pub body: String,
    /// Raw YAML front matter converted to JSON.
    pub raw_front_matter: serde_json::Value,
}

impl Report {
    /// Parses `---\n<yaml>\n---\n<body>`.
    ///
    /// Errors are [`ProtocolError::FrontMatter`]: missing opening or closing fence, invalid
    /// YAML, an invalid enum value, or a missing required field (`job`, `status`, `branch`).
    pub fn parse(markdown: &str) -> Result<Self, ProtocolError> {
        let (yaml, body) = split_front_matter(markdown)?;
        let raw_front_matter: serde_json::Value =
            serde_yaml_ng::from_str(yaml).map_err(|err| ProtocolError::FrontMatter(format!("invalid YAML: {err}")))?;
        let front_matter: ReportFrontMatter = serde_json::from_value(raw_front_matter.clone())
            .map_err(|err| ProtocolError::FrontMatter(err.to_string()))?;
        Ok(Self {
            front_matter,
            body: body.to_owned(),
            raw_front_matter,
        })
    }

    /// Renders the report as Markdown with a YAML front-matter block.
    pub fn render(&self) -> String {
        // invariant: ReportFrontMatter contains only YAML-serialisable values.
        let yaml = serde_yaml_ng::to_string(&self.front_matter).expect("front matter is serialisable");
        format!("---\n{}\n---\n{}", yaml.trim_end_matches('\n'), self.body)
    }

    /// Returns the required field names that are absent or empty in the raw front matter.
    ///
    /// An absent key, `null` and `""` are missing. An empty list counts as present for list
    /// fields such as `commits`, `open_items`, `questions_for_owner` and `files_changed`.
    pub fn missing_fields(&self, required: &[String]) -> Vec<String> {
        required
            .iter()
            .filter(|name| match self.raw_front_matter.get(name.as_str()) {
                None | Some(serde_json::Value::Null) => true,
                Some(serde_json::Value::String(value)) => value.is_empty(),
                Some(_) => false,
            })
            .cloned()
            .collect()
    }
}

/// YAML front matter of a job brief.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BriefFrontMatter {
    /// Job the brief belongs to.
    pub job: JobId,
    /// Paths the job may change.
    pub owns: Vec<String>,
    /// Paths the job must not change.
    #[serde(default)]
    pub must_not_touch: Vec<String>,
    /// Jobs that must be done first.
    #[serde(default)]
    pub needs_done: Vec<JobId>,
    /// Gate short forms.
    #[serde(default)]
    pub gates: Vec<String>,
    /// The condition under which the job is done.
    #[serde(default)]
    pub done_when: String,
}

/// A parsed brief: typed front matter and the Markdown body.
#[derive(Debug, Clone, PartialEq)]
pub struct Brief {
    /// Decoded front matter.
    pub front_matter: BriefFrontMatter,
    /// Markdown after the closing fence, with its leading newline stripped.
    pub body: String,
}

impl Brief {
    /// Parses `---\n<yaml>\n---\n<body>` with the same rules as [`Report::parse`].
    pub fn parse(markdown: &str) -> Result<Self, ProtocolError> {
        let (yaml, body) = split_front_matter(markdown)?;
        let front_matter: BriefFrontMatter =
            serde_yaml_ng::from_str(yaml).map_err(|err| ProtocolError::FrontMatter(format!("invalid YAML: {err}")))?;
        Ok(Self {
            front_matter,
            body: body.to_owned(),
        })
    }

    /// Renders the brief as Markdown with a YAML front-matter block.
    pub fn render(&self) -> String {
        // invariant: BriefFrontMatter contains only YAML-serialisable values.
        let yaml = serde_yaml_ng::to_string(&self.front_matter).expect("front matter is serialisable");
        format!("---\n{}\n---\n{}", yaml.trim_end_matches('\n'), self.body)
    }

    /// Builds a brief from a graph node and the planner's body text.
    ///
    /// Ownership, needs and gates come from the job; the remaining fields use the standard
    /// brief wording.
    pub fn from_job(job: &Job, body: &str) -> Brief {
        Brief {
            front_matter: BriefFrontMatter {
                job: job.id.clone(),
                owns: job.owns.clone(),
                must_not_touch: vec!["everything else".to_owned()],
                needs_done: job.needs.clone(),
                gates: job.gates.iter().map(Gate::short).collect(),
                done_when: "report has status: done and every gate passes".to_owned(),
            },
            body: body.to_owned(),
        }
    }
}

/// Splits a Markdown front-matter block into its YAML and body.
///
/// The opening line must be exactly `---`; the block ends at the next line that is exactly
/// `---`. The body starts after that line's newline, so its leading newline is stripped.
fn split_front_matter(markdown: &str) -> Result<(&str, &str), ProtocolError> {
    let rest = markdown
        .strip_prefix("---\n")
        .or_else(|| markdown.strip_prefix("---\r\n"))
        .ok_or_else(|| ProtocolError::FrontMatter("missing opening '---' fence".to_owned()))?;

    let mut pos = 0;
    while pos <= rest.len() {
        let line_end = rest[pos..]
            .find('\n')
            .map(|offset| pos + offset + 1)
            .unwrap_or(rest.len());
        let line = &rest[pos..line_end];
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line == "---" {
            return Ok((&rest[..pos], &rest[line_end..]));
        }
        if line_end == rest.len() {
            break;
        }
        pos = line_end;
    }
    Err(ProtocolError::FrontMatter("missing closing '---' fence".to_owned()))
}

#[cfg(test)]
mod commits_scalar_tests {
    use super::Report;

    fn parse(commits: &str) -> Vec<String> {
        let text =
            format!("---\njob: demo\nstatus: done\nbranch: job/demo\ncommits: {commits}\ntests: ok\n---\nbody\n");
        Report::parse(&text).expect("parses").front_matter.commits
    }

    #[test]
    fn commits_zero_is_an_empty_list() {
        assert!(parse("0").is_empty());
        assert!(parse("[]").is_empty());
    }

    #[test]
    fn commits_list_still_parses() {
        assert_eq!(parse("[abc123, 42]"), vec!["abc123", "42"]);
    }
}
