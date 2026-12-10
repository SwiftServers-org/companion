//! Reads what Skript prints to the console for `sk reload <script>`, a port of the panel's
//! `reloadOutput.ts`. Only a reload run from the console prints its problems there; an in-game
//! `/sk reload` sends them to the player alone.
//!
//! Skript-Minestom prints the same headings and quoted lines with its own wording around them, and
//! says "Successfully reloaded" even after errors, so there the problems decide.

use std::sync::LazyLock;

use regex::Regex;

/// The scripts folders, Paper Skript's first.
pub const SCRIPT_ROOTS: [&str; 2] = ["/plugins/Skript/scripts", "/Skript/scripts"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// The script as Skript names it, such as `sub/shop.sk`.
    pub script: String,
    pub line: usize,
    pub severity: Severity,
    pub message: String,
    /// The line Skript quoted under the message, trimmed.
    pub code: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Loaded {
        script: String,
        ms: u64,
        problems: Vec<Problem>,
    },
    Failed {
        script: String,
        ms: u64,
        errors: usize,
        problems: Vec<Problem>,
    },
    Disabled {
        script: String,
    },
    Missing {
        script: String,
    },
}

/// A Skript script: a `.sk` file inside one of the scripts folders.
pub fn is_script(path: &str) -> bool {
    path.to_lowercase().ends_with(".sk") && script_name(path).is_some()
}

/// The name `sk reload` takes: the path inside the scripts folder.
pub fn script_name(path: &str) -> Option<String> {
    SCRIPT_ROOTS.iter().find_map(|root| {
        path.strip_prefix(root)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
            .map(str::to_owned)
    })
}

#[derive(Debug, PartialEq)]
enum Event {
    Reloading(String),
    Header {
        line: usize,
        script: String,
        severity: Option<Severity>,
    },
    Quote(String),
    Detail {
        text: String,
        severity: Option<Severity>,
    },
    Blank,
    Reloaded {
        script: String,
        ms: u64,
    },
    Failed {
        script: String,
        errors: usize,
        ms: u64,
    },
    Disabled(String),
    Missing(String),
    Other,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

const SKRIPT: &str = r"(?:\[Skript(?:-Minestom)?\] )?";

static SGR: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[([0-9;]*)m"));
static ANY_ESCAPE: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b(?:\[[0-9;?]*[A-Za-z]|[=>])"));
// Skript-Minestom's console redraws its `>....` prompt in front of the line after a command.
static PROMPT: LazyLock<Regex> = LazyLock::new(|| re(r"^>\.*(\[\d\d:\d\d:\d\d [A-Z]+\] )"));
// `[22:24:07 INFO]: ` on Paper, `[22:24:07] [Server thread/INFO]: ` with log4j's default layout,
// `[22:24:07 INFO] ` on Skript-Minestom.
static LOG_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\[[^\]]*\]\s*)+:\s?|^\[\d\d:\d\d:\d\d [A-Z]+\] "));
static MINESTOM_LEVEL: LazyLock<Regex> = LazyLock::new(|| re(r"^\[\d\d:\d\d:\d\d (ERROR|WARN)\] "));
static RELOADING: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"^{SKRIPT}Reloading (.+)\.\.\.$")));
static HEADER: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"^{SKRIPT}Line (\d+): \((.+)\)$")));
static QUOTE: LazyLock<Regex> = LazyLock::new(|| re(r"^ {4}Line: (.*)$"));
static RELOADED: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}Successfully reloaded (.+)\. \((\d+)ms\)$"
    ))
});
static RELOADED_MINESTOM: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}Successfully reloaded (.+) in (\d+)ms\.$"
    ))
});
static FAILED: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}Encountered (\d+) errors? while reloading (.+)! \((\d+)ms\)$"
    ))
});
static DISABLED: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}(.+) is currently disabled\. Use /skript enable .+ to enable it\.$"
    ))
});
static MISSING: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}Can't find the script '(.+)' in the scripts folder!$"
    ))
});
static MISSING_MINESTOM: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^{SKRIPT}File '(.+)' was not found in the scripts folder\.$"
    ))
});
static DETAIL: LazyLock<Regex> = LazyLock::new(|| re(r"^ {4}(.*)$"));
// Used only when the console has no colour at all.
static WARNING_MESSAGES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"will always be (true|false)",
        r"^List is missing 'and' or 'or'",
        r"cannot be saved\. That is, the contents of the variable",
        r"is already a text, so you should not put it in one",
        r"^Starting a variable's name with an expression is discouraged",
        r"^Empty configuration section!",
        r"(?i)deprecated",
        r"^In the future,",
    ]
    .into_iter()
    .map(re)
    .collect()
});

/// Skript colours an error light red (Skript-Minestom a salmon red) and a warning gold and
/// yellow. True-colour consoles get `38;2;r;g;b`, others the nearest basic colour.
fn severity_of(raw: &str) -> Option<Severity> {
    for capture in SGR.captures_iter(raw) {
        let codes: Vec<u32> = capture[1]
            .split(';')
            .map(|code| code.parse().unwrap_or(0))
            .collect();
        if codes.len() >= 5 && codes[0] == 38 && codes[1] == 2 {
            let (r, g, b) = (codes[2], codes[3], codes[4]);
            if r < 200 || b > 120 {
                continue;
            }
            return Some(if g < 150 {
                Severity::Error
            } else {
                Severity::Warning
            });
        }
        if let Some(code) = codes.iter().find(|code| matches!(code, 31 | 33 | 91 | 93)) {
            return Some(if matches!(code, 31 | 91) {
                Severity::Error
            } else {
                Severity::Warning
            });
        }
    }
    None
}

fn read_line(raw: &str) -> Event {
    let raw = raw.replace('\r', "");
    let unprefixed = LOG_PREFIX.replace(&raw, "");
    let plain = ANY_ESCAPE.replace_all(&unprefixed, "");
    let plain = PROMPT.replace(&plain, "$1");
    let text = LOG_PREFIX.replace(&plain, "");
    let severity = match MINESTOM_LEVEL.captures(&plain) {
        Some(level) if &level[1] == "ERROR" => Some(Severity::Error),
        Some(_) => Some(Severity::Warning),
        None => severity_of(&unprefixed),
    };
    let text = text.as_ref();
    let number = |value: &str| value.parse().unwrap_or(0);
    if let Some(m) = RELOADING.captures(text) {
        Event::Reloading(m[1].to_owned())
    } else if let Some(m) = HEADER.captures(text) {
        Event::Header {
            line: number(&m[1]) as usize,
            script: m[2].to_owned(),
            severity,
        }
    } else if let Some(m) = QUOTE.captures(text) {
        Event::Quote(m[1].trim().to_owned())
    } else if let Some(m) = RELOADED
        .captures(text)
        .or_else(|| RELOADED_MINESTOM.captures(text))
    {
        Event::Reloaded {
            script: m[1].to_owned(),
            ms: number(&m[2]),
        }
    } else if let Some(m) = FAILED.captures(text) {
        Event::Failed {
            script: m[2].to_owned(),
            errors: number(&m[1]) as usize,
            ms: number(&m[3]),
        }
    } else if let Some(m) = DISABLED.captures(text) {
        Event::Disabled(m[1].to_owned())
    } else if let Some(m) = MISSING
        .captures(text)
        .or_else(|| MISSING_MINESTOM.captures(text))
    {
        Event::Missing(m[1].to_owned())
    } else if let Some(m) = DETAIL.captures(text) {
        Event::Detail {
            text: m[1].trim().to_owned(),
            severity,
        }
    } else if text.trim().is_empty() {
        Event::Blank
    } else {
        Event::Other
    }
}

/// Skript-Minestom names a script the way the command did, with or without its `.sk`.
fn same_script(a: &str, b: &str) -> bool {
    let base = |script: &str| {
        let name = script.rsplit(['/', '\\']).next().unwrap_or(script);
        let name = name.strip_prefix('-').unwrap_or(name).to_lowercase();
        name.strip_suffix(".sk").map(str::to_owned).unwrap_or(name)
    };
    base(a) == base(b)
}

struct Draft {
    script: String,
    line: usize,
    severity: Option<Severity>,
    message: Vec<String>,
    code: String,
}

/// Follows the console from the moment `sk reload <script>` is sent. Lines from anything else
/// are skipped.
pub struct Collector {
    script: String,
    collecting: bool,
    draft: Option<Draft>,
    problems: Vec<Problem>,
}

impl Collector {
    pub fn new(script: &str) -> Collector {
        Collector {
            script: script.to_owned(),
            collecting: false,
            draft: None,
            problems: Vec::new(),
        }
    }

    /// Whether Skript has started on this collector's script; until then an "Unknown command"
    /// line means `sk` isn't there.
    pub fn started(&self) -> bool {
        self.collecting
    }

    fn flush(&mut self) {
        if let Some(draft) = self.draft.take().filter(|draft| !draft.message.is_empty()) {
            let message = draft.message.join(" ");
            let severity = draft.severity.unwrap_or_else(|| {
                if WARNING_MESSAGES.iter().any(|re| re.is_match(&message)) {
                    Severity::Warning
                } else {
                    Severity::Error
                }
            });
            self.problems.push(Problem {
                script: draft.script,
                line: draft.line,
                severity,
                message,
                code: draft.code,
            });
        }
    }

    /// Feeds one console line. Returns the outcome once Skript is done with the script.
    pub fn push(&mut self, raw: &str) -> Option<Outcome> {
        let event = read_line(raw);
        match event {
            Event::Disabled(script) if same_script(&script, &self.script) => {
                return Some(Outcome::Disabled { script });
            }
            Event::Missing(script) if same_script(&script, &self.script) => {
                return Some(Outcome::Missing { script });
            }
            Event::Reloading(script) => {
                if same_script(&script, &self.script) {
                    self.collecting = true;
                }
                return None;
            }
            _ if !self.collecting => return None,
            Event::Header {
                line,
                script,
                severity,
            } => {
                self.flush();
                self.draft = Some(Draft {
                    script,
                    line,
                    severity,
                    message: Vec::new(),
                    code: String::new(),
                });
            }
            Event::Detail { text, severity } => {
                if let Some(draft) = self.draft.as_mut() {
                    draft.severity = draft.severity.or(severity);
                    draft.message.push(text);
                }
            }
            Event::Quote(code) => {
                if let Some(draft) = self.draft.as_mut() {
                    draft.code = code;
                }
            }
            Event::Blank => self.flush(),
            Event::Reloaded { script, ms } if same_script(&script, &self.script) => {
                return Some(self.finish(script, ms, None));
            }
            Event::Failed { script, errors, ms } if same_script(&script, &self.script) => {
                return Some(self.finish(script, ms, Some(errors)));
            }
            _ => {}
        }
        None
    }

    fn finish(&mut self, script: String, ms: u64, errors: Option<usize>) -> Outcome {
        self.collecting = false;
        self.flush();
        let problems = std::mem::take(&mut self.problems);
        let errors = errors.unwrap_or_else(|| {
            problems
                .iter()
                .filter(|p| p.severity == Severity::Error)
                .count()
        });
        if errors > 0 {
            Outcome::Failed {
                script,
                ms,
                errors,
                problems,
            }
        } else {
            Outcome::Loaded {
                script,
                ms,
                problems,
            }
        }
    }
}

/// A condition on an option is constant on purpose (`if {@debug} is true:`), so it isn't listed.
pub fn is_quiet_note(problem: &Problem) -> bool {
    static CONSTANT: LazyLock<Regex> =
        LazyLock::new(|| re(r"^The condition '.*' will always be (true|false)\.$"));
    static OPTION: LazyLock<Regex> = LazyLock::new(|| re(r"\{@.+?\}"));
    CONSTANT.is_match(&problem.message) && OPTION.is_match(&problem.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUECOLOR: &str = include_str!("../tests/fixtures/reload-truecolor.log");
    const BASIC: &str = include_str!("../tests/fixtures/reload-16color.log");
    const MINESTOM: &str = include_str!("../tests/fixtures/minestom-console.log");

    fn follow(log: &str, script: &str) -> Option<Outcome> {
        let mut collector = Collector::new(script);
        log.lines()
            .find_map(|line| collector.push(&format!("{line}\r")))
    }

    fn problem(line: usize, severity: Severity, message: &str, code: &str) -> Problem {
        Problem {
            script: "broken.sk".into(),
            line,
            severity,
            message: message.into(),
            code: code.into(),
        }
    }

    #[test]
    fn reads_every_problem_of_a_failed_reload() {
        use Severity::*;
        let expected = vec![
            problem(
                20,
                Warning,
                "Empty configuration section! You might want to indent one or more of the subsequent lines to make them belong to this section or remove the colon at the end of the line if you don't want this line to start a section.",
                "if player is op:",
            ),
            problem(
                23,
                Error,
                "indentation error: expected 4 spaces, but found 8 spaces",
                "send \"b\" to player",
            ),
            problem(
                18,
                Error,
                "'else' has to be placed just after another 'if' or 'else if' section",
                "else:",
            ),
            problem(
                7,
                Warning,
                "an inventory cannot be saved. That is, the contents of the variable {gui} will be lost when the server stops.",
                "set {gui} to chest inventory with 3 rows named \"Shop\"",
            ),
            problem(
                9,
                Error,
                "Can't understand this condition/effect: sned \"hi\" to player",
                "sned \"hi\" to player",
            ),
            problem(
                10,
                Warning,
                "List is missing 'and' or 'or', defaulting to 'and': \"a\", \"b\", \"c\"",
                "set {_list::*} to \"a\", \"b\", \"c\"",
            ),
            problem(
                11,
                Error,
                "Can't understand this expression: <aqua>Shop",
                "send \"%{@prefix}%\" to player",
            ),
            problem(
                12,
                Warning,
                "The condition 'true is equal to true' will always be true.",
                "if {@messages} is true:",
            ),
            problem(
                14,
                Error,
                "The function sgg_err(player, text) does not exist.",
                "sgg_err(player, \"oops\")",
            ),
        ];
        for log in [TRUECOLOR, BASIC] {
            match follow(log, "broken.sk") {
                Some(Outcome::Failed {
                    script,
                    errors,
                    problems,
                    ..
                }) => {
                    assert_eq!(script, "broken.sk");
                    assert_eq!(errors, 5);
                    assert_eq!(problems, expected);
                }
                other => panic!("expected a failed reload, got {other:?}"),
            }
        }
    }

    #[test]
    fn clean_missing_and_disabled() {
        assert_eq!(
            follow(TRUECOLOR, "sub/utils.sk"),
            Some(Outcome::Loaded {
                script: "utils.sk".into(),
                ms: 3,
                problems: vec![]
            })
        );
        assert_eq!(
            follow(TRUECOLOR, "nope.sk"),
            Some(Outcome::Missing {
                script: "nope.sk".into()
            })
        );
        assert_eq!(
            follow(BASIC, "-old.sk"),
            Some(Outcome::Disabled {
                script: "old.sk".into()
            })
        );
    }

    #[test]
    fn ignores_other_scripts() {
        let mut collector = Collector::new("shop.sk");
        for line in [
            "[10:00:00 INFO]: [Skript] Reloading kits.sk...",
            "[10:00:00 INFO]: Line 3: (kits.sk)",
            "[10:00:00 INFO]:     Can't understand this condition/effect: x",
            "[10:00:00 INFO]: [Skript] Encountered 1 error while reloading kits.sk! (4ms)",
            "[10:00:01 INFO]: [Skript] Reloading shop.sk...",
            "[10:00:01 INFO]: <Steve> hello",
        ] {
            assert_eq!(collector.push(line), None);
        }
        assert_eq!(
            collector.push("[10:00:01 INFO]: [Skript] Successfully reloaded shop.sk. (2ms)"),
            Some(Outcome::Loaded {
                script: "shop.sk".into(),
                ms: 2,
                problems: vec![]
            })
        );
    }

    #[test]
    fn minestom_errors_fail_a_successful_reload() {
        match follow(MINESTOM, "broken.sk") {
            Some(Outcome::Failed {
                script,
                ms,
                errors,
                problems,
            }) => {
                assert_eq!((script.as_str(), ms, errors), ("broken", 5, 3));
                let lines: Vec<usize> = problems.iter().map(|p| p.line).collect();
                assert_eq!(lines, [4, 3, 8]);
            }
            other => panic!("expected a failed reload, got {other:?}"),
        }
        match follow(MINESTOM, "warn.sk") {
            Some(Outcome::Loaded { problems, .. }) => {
                let seen: Vec<(usize, Severity)> =
                    problems.iter().map(|p| (p.line, p.severity)).collect();
                assert_eq!(seen, [(2, Severity::Warning), (5, Severity::Warning)]);
            }
            other => panic!("expected a loaded reload, got {other:?}"),
        }
        assert_eq!(
            follow(MINESTOM, "nope.sk"),
            Some(Outcome::Missing {
                script: "nope".into()
            })
        );
    }

    #[test]
    fn script_names() {
        assert_eq!(
            script_name("/plugins/Skript/scripts/sub/shop.sk").as_deref(),
            Some("sub/shop.sk")
        );
        assert_eq!(script_name("/Skript/scripts/a.sk").as_deref(), Some("a.sk"));
        assert!(!is_script("/plugins/Skript/config.sk"));
        assert!(!is_script("/plugins/Skript/scripts/notes.txt"));
    }
}
