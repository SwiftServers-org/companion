//! Skript tokenizer, a port of the one in the panel so scripts get the same colours in both.
//!
//! Words are matched whole, so "display" doesn't light up as "play". `##` is a literal `#`,
//! `%...%` inside a string switches back to code, and a line of just `###` opens or closes a block
//! comment. Offsets are in bytes.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Comment,
    CommentImportant,
    String,
    StringEscape,
    StringFormat,
    Expression,
    VariableLocal,
    VariableGlobal,
    VariableOption,
    VariablePredefined,
    OptionKey,
    KeywordStructure,
    KeywordControl,
    KeywordEffect,
    KeywordCondition,
    Type,
    Constant,
    Number,
    Operator,
    Delimiter,
}

impl Kind {
    /// (colour, bold) in the panel's editor theme: VS Code's dark colours plus a few Skript rules.
    pub fn style(self) -> (u32, bool) {
        match self {
            Kind::Text | Kind::Operator | Kind::Delimiter => (0xd4d4d4, false),
            Kind::Comment => (0x6a9955, false),
            Kind::CommentImportant => (0x6a9955, true),
            Kind::String => (0xce9178, false),
            Kind::StringEscape | Kind::StringFormat => (0xd7ba7d, false),
            Kind::Expression => (0xdcdcaa, false),
            Kind::VariableLocal | Kind::OptionKey => (0x9cdcfe, false),
            Kind::VariableGlobal => (0xb9a6ff, false),
            Kind::VariableOption | Kind::VariablePredefined => (0x4fc1ff, false),
            Kind::KeywordStructure | Kind::KeywordControl => (0xc586c0, false),
            Kind::KeywordEffect | Kind::KeywordCondition | Kind::Constant => (0x569cd6, false),
            Kind::Type => (0x4ec9b0, false),
            Kind::Number => (0xb5cea8, false),
        }
    }

    pub fn is_quiet(self) -> bool {
        matches!(
            self,
            Kind::Comment
                | Kind::CommentImportant
                | Kind::String
                | Kind::StringEscape
                | Kind::StringFormat
        )
    }

    pub fn is_code(self) -> bool {
        !matches!(
            self,
            Kind::Comment
                | Kind::CommentImportant
                | Kind::String
                | Kind::StringEscape
                | Kind::StringFormat
                | Kind::VariableLocal
                | Kind::VariableGlobal
                | Kind::VariableOption
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineState {
    pub block: bool,
    pub options: bool,
}

fn words(list: &str) -> HashSet<&str> {
    list.split(' ').collect()
}

static STRUCTURE: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words("on command function local every at options variables aliases import using")
});
static CONTROL: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words("if else while loop return continue for then do stop exit halt cancel break shutdown")
});
static EFFECTS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words(
        "set add remove delete clear reset give send message broadcast kill ban unban kick op deop teleport spawn make \
         create drop play open close show hide reveal heal damage repair feed wait execute run increase decrease \
         subtract reduce push ignite extinguish enchant disenchant equip shoot load unload rotate force apply poison \
         cure log write register unregister connect fire draw",
    )
});
static CONDITIONS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words(
        "isn't is aren't are doesn't does contains contain has have exists exist between and or not in can't cannot",
    )
});
static CONSTANTS: LazyLock<HashSet<&str>> = LazyLock::new(|| words("true false yes no now"));
static TYPES: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words(
        "player players world worlds location block blocks entity entities item items itemstack itemtype number \
         integer text string boolean vector chunk biome color colour time timespan date inventory slot \
         offlineplayer entitytype gamemode difficulty enchantment potion",
    )
});
/// MiniMessage tags plus the aliases Skript accepts. Anything else in angle brackets, like
/// `<player>` in a usage line, is left as plain text.
static TAG_NAMES: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    words(
        "black dark_blue dark_green dark_aqua dark_red dark_purple gold gray dark_gray blue green aqua red \
         light_purple yellow white grey dark_grey dark_cyan dark_turquoise cyan purple dark_yellow orange \
         light_grey light_gray silver dark_silver light_cyan light_aqua pink magenta light_red \
         bold b italic em i italics underlined u underline strikethrough st strike obfuscated obf magic \
         run_command command cmd suggest_command sgt open_url link url copy_to_clipboard copy clipboard \
         change_page show_text tooltip ttp \
         brown reset r newline br gradient transition rainbow pride shadow color colour c hover click insertion \
         insert ins font f key keybind lang tr translate lang_or tr_or translate_or selector sel score nbt data \
         head sprite",
    )
});

static COMMAND_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(permission message|executable by|cooldown (?:message|bypass|storage)|trigger|permission|description|usage|aliases|cooldown|prefix)\s*:",
    )
    .unwrap()
});
static COMMAND_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(permission message|executable by|cooldown (?:message|bypass|storage)|trigger|permission|description|usage|aliases|cooldown|prefix)",
    )
    .unwrap()
});
static PREDEFINED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:loop|event|past|future)-[\w-]+|(?:\w+-)?arg(?:ument)?s?(?:-\d+)?)$")
        .unwrap()
});
static OPTIONS_HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^options\s*:\s*(#.*)?$").unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^<(/?!?)(##?[0-9a-f]{6}|[a-z_]+)((?::[^<>":']*)*)(>|:')"#).unwrap()
});
static LEGACY_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[&§][0-9a-fk-orx]").unwrap());
static AMP_HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^&#[0-9a-f]{6}").unwrap());
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z_][a-z0-9_]*(?:-[a-z0-9_]+)*(?:'t)?").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+)?").unwrap());
static OPERATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:->|::|[+\-*/^=<>!%&|,.:])").unwrap());

fn at<'a>(pattern: &Regex, line: &'a str, i: usize) -> Option<&'a str> {
    pattern.find(&line[i..]).map(|found| found.as_str())
}

/// Length of the formatting code (`<tag>`, `&c`, `&#rrggbb`) at byte `i`, if there is one.
fn format_code_at(line: &str, i: usize) -> Option<usize> {
    let rest = &line[i..];
    if rest.starts_with('&') || rest.starts_with('§') {
        return at(&AMP_HEX, line, i)
            .or_else(|| at(&LEGACY_CODE, line, i))
            .map(str::len);
    }
    if !rest.starts_with('<') {
        return None;
    }
    let caps = TAG.captures(rest)?;
    let name = caps[2].to_lowercase();
    (name.starts_with('#') || TAG_NAMES.contains(name.as_str())).then(|| caps[0].len())
}

fn word_kind(word: &str, first: bool, indent: usize) -> Kind {
    let lower = word.to_lowercase();
    let lower = lower.as_str();
    if PREDEFINED.is_match(lower) {
        Kind::VariablePredefined
    } else if first && indent == 0 && STRUCTURE.contains(lower) {
        Kind::KeywordStructure
    } else if CONTROL.contains(lower) {
        Kind::KeywordControl
    } else if EFFECTS.contains(lower) {
        Kind::KeywordEffect
    } else if CONDITIONS.contains(lower) {
        Kind::KeywordCondition
    } else if CONSTANTS.contains(lower) {
        Kind::Constant
    } else if TYPES.contains(lower) {
        Kind::Type
    } else {
        Kind::Text
    }
}

struct Line<'a> {
    line: &'a str,
    bytes: &'a [u8],
    tokens: Vec<(usize, Kind)>,
    first_word: bool,
    indent: usize,
}

impl Line<'_> {
    fn push(&mut self, start: usize, kind: Kind) {
        if let Some(last) = self.tokens.last_mut() {
            if last.0 == start {
                last.1 = kind;
                return;
            }
            if last.1 == kind && kind != Kind::StringFormat {
                return;
            }
        }
        self.tokens.push((start, kind));
    }

    fn byte(&self, i: usize) -> Option<u8> {
        self.bytes.get(i).copied()
    }

    fn next_char(&self, i: usize) -> usize {
        i + self.line[i..].chars().next().map_or(1, char::len_utf8)
    }

    fn comment(&mut self, i: usize) -> usize {
        let kind = if self.byte(i + 1) == Some(b'!') {
            Kind::CommentImportant
        } else {
            Kind::Comment
        };
        self.push(i, kind);
        self.line.len()
    }

    fn expression(&mut self, mut i: usize) -> usize {
        self.push(i, Kind::Expression);
        i = self.code(i + 1, true);
        if self.byte(i) == Some(b'%') {
            self.push(i, Kind::Expression);
            i += 1;
        }
        i
    }

    fn option_ref(&mut self, i: usize) -> usize {
        self.push(i, Kind::VariableOption);
        self.line[i..]
            .find('}')
            .map_or(self.line.len(), |end| i + end + 1)
    }

    fn text(&mut self, mut i: usize, quoted: bool) -> usize {
        while i < self.line.len() {
            let c = self.bytes[i];
            if quoted && c == b'"' {
                if self.byte(i + 1) == Some(b'"') {
                    self.push(i, Kind::StringEscape);
                    i += 2;
                    continue;
                }
                self.push(i, Kind::String);
                return i + 1;
            }
            if !quoted && c == b'#' {
                if self.byte(i + 1) != Some(b'#') {
                    return self.comment(i);
                }
                self.push(i, Kind::String);
                i += 2;
                continue;
            }
            if c == b'%' {
                if self.byte(i + 1) == Some(b'%') {
                    self.push(i, Kind::StringEscape);
                    i += 2;
                    continue;
                }
                i = self.expression(i);
                continue;
            }
            if c == b'{' && self.byte(i + 1) == Some(b'@') {
                i = self.option_ref(i);
                continue;
            }
            if let Some(len) = format_code_at(self.line, i) {
                self.push(i, Kind::StringFormat);
                i += len;
                continue;
            }
            self.push(i, Kind::String);
            i = self.next_char(i);
        }
        i
    }

    fn variable(&mut self, mut i: usize) -> usize {
        if self.byte(i + 1) == Some(b'@') {
            return self.option_ref(i);
        }
        let kind = if self.byte(i + 1) == Some(b'_') {
            Kind::VariableLocal
        } else {
            Kind::VariableGlobal
        };
        let mut depth = 0;
        while i < self.line.len() {
            let c = self.bytes[i];
            if c == b'%' {
                i = self.expression(i);
                continue;
            }
            self.push(i, kind);
            if c == b'{' {
                depth += 1;
            }
            if c == b'}' {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            i = self.next_char(i);
        }
        i
    }

    fn code(&mut self, mut i: usize, in_expression: bool) -> usize {
        while i < self.line.len() {
            let c = self.bytes[i];
            if in_expression && c == b'%' {
                return i;
            }
            if c == b'#' {
                if self.byte(i + 1) != Some(b'#') {
                    return self.comment(i);
                }
                self.push(i, Kind::Text);
                i += 2;
                continue;
            }
            if c == b'"' {
                self.push(i, Kind::String);
                i = self.text(i + 1, true);
                self.first_word = false;
                continue;
            }
            if c == b'{' {
                i = self.variable(i);
                self.first_word = false;
                continue;
            }
            if c == b' ' || c == b'\t' {
                self.push(i, Kind::Text);
                i += 1;
                continue;
            }
            if let Some(word) = at(&WORD, self.line, i) {
                let kind = word_kind(word, self.first_word, self.indent);
                self.push(i, kind);
                self.first_word = self.first_word && word.eq_ignore_ascii_case("local");
                i += word.len();
                continue;
            }
            self.first_word = false;
            if let Some(number) = at(&NUMBER, self.line, i) {
                self.push(i, Kind::Number);
                i += number.len();
                continue;
            }
            if let Some(operator) = at(&OPERATOR, self.line, i) {
                self.push(i, Kind::Operator);
                i += operator.len();
                continue;
            }
            let kind = if matches!(c, b'(' | b')' | b'[' | b']') {
                Kind::Delimiter
            } else {
                Kind::Text
            };
            self.push(i, kind);
            i = self.next_char(i);
        }
        i
    }
}

/// Splits a line (without the newline) into `(start byte, kind)` runs. `state` carries block
/// comments and `options:` sections over from the previous line.
pub fn tokenize(line: &str, state: LineState) -> (Vec<(usize, Kind)>, LineState) {
    let trimmed = line.trim();
    let indent = line.len() - line.trim_start().len();
    let mut out = Line {
        line,
        bytes: line.as_bytes(),
        tokens: Vec::new(),
        first_word: true,
        indent,
    };

    if trimmed == "###" {
        out.push(0, Kind::Comment);
        return (
            out.tokens,
            LineState {
                block: !state.block,
                ..state
            },
        );
    }
    if state.block {
        out.push(0, Kind::Comment);
        return (out.tokens, state);
    }
    let options = if indent == 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
        OPTIONS_HEAD.is_match(trimmed)
    } else {
        state.options
    };
    let next = LineState {
        block: false,
        options,
    };

    if indent > 0 && state.options && !trimmed.starts_with('#') {
        let colon = line.find(':');
        let hash = line.find('#');
        if let Some(colon) =
            colon.filter(|&colon| colon > 0 && hash.is_none_or(|hash| colon < hash))
        {
            out.push(0, Kind::Text);
            out.push(indent, Kind::OptionKey);
            out.push(colon, Kind::Operator);
            out.text(colon + 1, false);
            return (out.tokens, next);
        }
    }
    let mut i = 0;
    if COMMAND_ENTRY.is_match(line)
        && let Some(entry) = COMMAND_WORD.find(line)
    {
        out.push(0, Kind::Text);
        out.push(indent, Kind::KeywordStructure);
        i = entry.end();
        out.first_word = false;
    }
    out.code(i, false);
    if out.tokens.is_empty() {
        out.push(0, Kind::Text);
    }
    (out.tokens, next)
}

/// Keywords offered in the autocomplete list.
pub fn keywords() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = [
        &*STRUCTURE,
        &*CONTROL,
        &*EFFECTS,
        &*CONDITIONS,
        &*CONSTANTS,
        &*TYPES,
    ]
    .iter()
    .flat_map(|set| set.iter().copied())
    .filter(|word| !word.contains('\''))
    .collect();
    all.sort_unstable();
    all.dedup();
    all
}
