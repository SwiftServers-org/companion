//! Syntax highlighting. `.sk` files use our Skript tokenizer, everything else syntect with VS
//! Code's dark colours, and brackets are coloured by depth on top.
//!
//! Lines are highlighted lazily from the top down, since each needs the state the previous line
//! left. An edit throws away the cached lines from the edited one onward.

use std::sync::LazyLock;

use std::str::FromStr;

use syntect::highlighting::{
    Color, FontStyle, Highlighter, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use crate::skript::{self, LineState};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEME: LazyLock<Theme> = LazyLock::new(vs_dark);
static STRING: LazyLock<Scope> = LazyLock::new(|| Scope::new("string").unwrap());
static COMMENT: LazyLock<Scope> = LazyLock::new(|| Scope::new("comment").unwrap());

pub const FOREGROUND: u32 = 0xd4d4d4;
/// Bracket colours by nesting depth (VS Code's defaults).
const BRACKETS: [u32; 3] = [0xffd700, 0xda70d6, 0x179fff];

#[derive(Clone, Debug)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub colour: u32,
    pub bold: bool,
    pub italic: bool,
    /// Inside a string or comment. Autocomplete stays quiet there.
    pub quiet: bool,
}

#[derive(Clone)]
enum Lang {
    Plain,
    Skript,
    Syntect(&'static SyntaxReference),
}

#[derive(Clone)]
enum State {
    Plain,
    Skript(LineState),
    Syntect(Box<ParseState>, ScopeStack),
}

pub struct Highlights {
    lang: Lang,
    pub name: &'static str,
    /// Parser state at the start of each highlighted line, plus one for the next line.
    states: Vec<(State, i32)>,
    lines: Vec<Vec<Span>>,
}

impl Highlights {
    pub fn for_path(path: &str) -> Highlights {
        let file = path.rsplit('/').next().unwrap_or(path);
        let ext = file
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_lowercase())
            .unwrap_or_default();
        let lang = match ext.as_str() {
            "sk" => Lang::Skript,
            "txt" | "log" | "" => Lang::Plain,
            "yml" => syntax("yaml"),
            "mcmeta" | "mcfunction" => syntax("json"),
            "conf" | "cfg" | "hocon" => syntax("ini"),
            "kts" => syntax("kt"),
            other => syntax(other),
        };
        let name = match &lang {
            Lang::Plain => "Plain Text",
            Lang::Skript => "Skript",
            Lang::Syntect(syntax) => syntax.name.as_str(),
        };
        let start = match &lang {
            Lang::Plain => State::Plain,
            Lang::Skript => State::Skript(LineState::default()),
            Lang::Syntect(syntax) => {
                State::Syntect(Box::new(ParseState::new(syntax)), ScopeStack::new())
            }
        };
        Highlights {
            lang,
            name,
            states: vec![(start, 0)],
            lines: Vec::new(),
        }
    }

    /// Forget everything from `line` down.
    pub fn invalidate_from(&mut self, line: usize) {
        self.lines.truncate(line);
        self.states.truncate(line + 1);
    }

    /// Spans for line `index`, highlighting the lines above it first if needed.
    pub fn line(&mut self, index: usize, text: impl Fn(usize) -> String) -> &[Span] {
        while self.lines.len() <= index {
            let at = self.lines.len();
            let (state, depth) = self.states[at].clone();
            let (spans, next) = self.compute(&text(at), state, depth);
            self.lines.push(spans);
            self.states.push(next);
        }
        &self.lines[index]
    }

    fn compute(&self, line: &str, state: State, depth: i32) -> (Vec<Span>, (State, i32)) {
        // (start, colour, bold, italic, is code, is string/comment) runs. Brackets get split out
        // of the code runs afterwards.
        let mut runs: Vec<(usize, u32, bool, bool, bool, bool)> = Vec::new();
        let next_state = match (&self.lang, state) {
            (Lang::Skript, State::Skript(state)) => {
                let (tokens, next) = skript::tokenize(line, state);
                for (start, kind) in tokens {
                    let (colour, bold) = kind.style();
                    runs.push((start, colour, bold, false, kind.is_code(), kind.is_quiet()));
                }
                State::Skript(next)
            }
            (Lang::Syntect(_), State::Syntect(mut parse, mut stack)) => {
                let with_newline = format!("{line}\n");
                let ops = parse
                    .parse_line(&with_newline, &SYNTAXES)
                    .unwrap_or_default();
                let highlighter = Highlighter::new(&THEME);
                let mut at = 0;
                let mut push_run = |start: usize, stack: &ScopeStack| {
                    if start >= line.len() {
                        return;
                    }
                    let style = highlighter.style_for_stack(stack.as_slice());
                    let colour = (u32::from(style.foreground.r) << 16)
                        | (u32::from(style.foreground.g) << 8)
                        | u32::from(style.foreground.b);
                    let code = !stack
                        .as_slice()
                        .iter()
                        .any(|scope| STRING.is_prefix_of(*scope) || COMMENT.is_prefix_of(*scope));
                    runs.push((
                        start,
                        colour,
                        style.font_style.contains(FontStyle::BOLD),
                        style.font_style.contains(FontStyle::ITALIC),
                        code,
                        !code,
                    ));
                };
                for (position, op) in ops {
                    if position > at {
                        push_run(at, &stack);
                        at = position;
                    }
                    let _ = stack.apply(&op);
                }
                push_run(at, &stack);
                State::Syntect(parse, stack)
            }
            (_, state) => {
                runs.push((0, FOREGROUND, false, false, true, false));
                state
            }
        };

        let mut spans = Vec::new();
        let mut depth = depth;
        for (i, run) in runs.iter().enumerate() {
            let end = runs
                .get(i + 1)
                .map_or(line.len(), |next| next.0)
                .min(line.len());
            let (start, colour, bold, italic, code, quiet) = *run;
            if start >= end {
                continue;
            }
            if !code {
                spans.push(Span {
                    start,
                    end,
                    colour,
                    bold,
                    italic,
                    quiet,
                });
                continue;
            }
            let mut from = start;
            for (offset, ch) in line[start..end].char_indices() {
                let at = start + offset;
                let bracket = match ch {
                    '(' | '[' | '{' => {
                        depth += 1;
                        Some(BRACKETS[((depth - 1).rem_euclid(3)) as usize])
                    }
                    ')' | ']' | '}' => {
                        depth -= 1;
                        Some(BRACKETS[depth.rem_euclid(3) as usize])
                    }
                    _ => None,
                };
                if let Some(bracket) = bracket {
                    if at > from {
                        spans.push(Span {
                            start: from,
                            end: at,
                            colour,
                            bold,
                            italic,
                            quiet,
                        });
                    }
                    spans.push(Span {
                        start: at,
                        end: at + 1,
                        colour: bracket,
                        bold,
                        italic,
                        quiet,
                    });
                    from = at + 1;
                }
            }
            if end > from {
                spans.push(Span {
                    start: from,
                    end,
                    colour,
                    bold,
                    italic,
                    quiet,
                });
            }
        }
        (spans, (next_state, depth.max(0)))
    }

    /// Extra words for autocomplete.
    pub fn keywords(&self) -> Vec<&'static str> {
        match &self.lang {
            Lang::Skript => skript::keywords(),
            _ => Vec::new(),
        }
    }

    /// Line comment prefix used by Toggle Comment.
    pub fn comment_marker(&self) -> Option<&'static str> {
        match &self.lang {
            Lang::Plain => None,
            Lang::Skript => Some("#"),
            Lang::Syntect(syntax) => match syntax.name.as_str() {
                "YAML"
                | "Python"
                | "Bourne Again Shell (bash)"
                | "TOML"
                | "Java Properties"
                | "Makefile"
                | "Dockerfile"
                | "Ruby"
                | "Perl"
                | "R" => Some("#"),
                "INI" => Some(";"),
                "SQL" | "Lua" | "Haskell" => Some("--"),
                "HTML" | "XML" | "Markdown" | "CSS" | "JSON" => None,
                _ => Some("//"),
            },
        }
    }
}

fn syntax(ext: &str) -> Lang {
    SYNTAXES
        .find_syntax_by_extension(ext)
        .or_else(|| SYNTAXES.find_syntax_by_name(ext))
        .map_or(Lang::Plain, Lang::Syntect)
}

/// VS Code's Dark+ colours as a syntect theme (two-face doesn't ship one). YAML and TOML keys get
/// the teal Monaco uses for them.
fn vs_dark() -> Theme {
    let colour = |hex: u32| Color {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
        a: 0xff,
    };
    let rules: &[(&str, u32, Option<FontStyle>)] = &[
        ("comment, punctuation.definition.comment", 0x6a9955, None),
        (
            "string, meta.embedded.assembly, string.unquoted",
            0xce9178,
            None,
        ),
        (
            "constant.character.escape, string.regexp, constant.other.placeholder",
            0xd7ba7d,
            None,
        ),
        ("constant.numeric, keyword.other.unit", 0xb5cea8, None),
        (
            "constant.language, constant.character, variable.language",
            0x569cd6,
            None,
        ),
        (
            "storage, storage.type, storage.modifier, keyword, keyword.operator.new, keyword.other",
            0x569cd6,
            None,
        ),
        (
            "keyword.control, keyword.operator.expression, keyword.import, keyword.control.import",
            0xc586c0,
            None,
        ),
        (
            "keyword.operator, punctuation, meta.brace, punctuation.separator",
            0xd4d4d4,
            None,
        ),
        (
            "entity.name.tag, punctuation.definition.tag",
            0x569cd6,
            None,
        ),
        (
            "entity.name.tag.yaml, entity.name.tag.toml, support.type.property-name.toml",
            0x3dc9b0,
            None,
        ),
        ("entity.other.attribute-name", 0x9cdcfe, None),
        (
            "entity.name.function, support.function, meta.function-call",
            0xdcdcaa,
            None,
        ),
        (
            "entity.name.type, entity.name.class, entity.other.inherited-class, support.class, support.type, \
             storage.type.java, storage.type.primitive",
            0x4ec9b0,
            None,
        ),
        (
            "variable, meta.definition.variable.name, support.variable, entity.name.variable, variable.other",
            0x9cdcfe,
            None,
        ),
        (
            "support.type.property-name, meta.object-literal.key, meta.mapping.key string",
            0x9cdcfe,
            None,
        ),
        (
            "support.type.property-name.json, meta.structure.dictionary.key.json string",
            0x9cdcfe,
            None,
        ),
        (
            "entity.name.section, markup.heading",
            0x569cd6,
            Some(FontStyle::BOLD),
        ),
        ("markup.bold", 0x569cd6, Some(FontStyle::BOLD)),
        ("markup.italic", 0xd4d4d4, Some(FontStyle::ITALIC)),
        ("markup.inline.raw, markup.raw", 0xce9178, None),
        ("markup.underline.link, string.other.link", 0x569cd6, None),
        ("invalid", 0xf44747, None),
    ];
    let scopes = rules
        .iter()
        .filter_map(|(selector, hex, style)| {
            Some(ThemeItem {
                scope: ScopeSelectors::from_str(selector).ok()?,
                style: StyleModifier {
                    foreground: Some(colour(*hex)),
                    background: None,
                    font_style: *style,
                },
            })
        })
        .collect();
    Theme {
        name: Some("vs-dark".into()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(colour(FOREGROUND)),
            background: Some(colour(0x1e1e1e)),
            ..ThemeSettings::default()
        },
        scopes,
    }
}
