//! Small, dependency-free syntax highlighter for code blocks.
//!
//! A table-driven lexer per language: comments, strings, numbers, keywords,
//! types, function calls, operators and punctuation. It never fails and
//! never drops input: concatenating the token texts gives back `code`
//! exactly. Unsupported languages yield a single [`TokenKind::Plain`] token.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TokenKind {
    Keyword,
    String,
    Number,
    Comment,
    Function,
    Type,
    Operator,
    Punctuation,
    Plain,
}

impl TokenKind {
    /// Stable lowercase name (used for CSS classes).
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Keyword => "keyword",
            TokenKind::String => "string",
            TokenKind::Number => "number",
            TokenKind::Comment => "comment",
            TokenKind::Function => "function",
            TokenKind::Type => "type",
            TokenKind::Operator => "operator",
            TokenKind::Punctuation => "punctuation",
            TokenKind::Plain => "plain",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Generic,
    Html,
    Diff,
}

struct Lang {
    mode: Mode,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comments: &'static [(&'static str, &'static str)],
    quotes: &'static str,
    /// `'''`/`"""` strings (python, toml).
    triple_quotes: bool,
    /// Multi-line strings for this quote char (js template literals).
    multiline_quote: Option<char>,
    case_insensitive: bool,
    /// Capitalised identifiers are types.
    caps_are_types: bool,
    /// Extra identifier chars besides alphanumerics and `_`.
    ident_extra: &'static str,
    /// `key:` / `key =` at the start of a key position → Type.
    key_sep: Option<char>,
    /// `#include`-style directives.
    preproc: bool,
    /// `name!` macros (rust) are functions.
    macros: bool,
    /// `$var` (shell, php-ish) → Type.
    dollar_vars: bool,
    /// `@decorator` → Function.
    decorators: bool,
    /// `'a` lifetimes aren't strings (rust).
    lifetimes: bool,
    /// Keys only count inside `{…}` (css properties vs selectors).
    keys_in_braces: bool,
}

const BASE: Lang = Lang {
    mode: Mode::Generic,
    keywords: &[],
    types: &[],
    line_comments: &[],
    block_comments: &[],
    quotes: "\"'",
    triple_quotes: false,
    multiline_quote: None,
    case_insensitive: false,
    caps_are_types: false,
    ident_extra: "",
    key_sep: None,
    preproc: false,
    macros: false,
    dollar_vars: false,
    decorators: false,
    lifetimes: false,
    keys_in_braces: false,
};

const C_COMMENTS: &[(&str, &str)] = &[("/*", "*/")];

static RUST: Lang = Lang {
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
        "true", "type", "unsafe", "use", "where", "while", "yield",
    ],
    types: &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        "f32", "f64", "bool", "char", "str",
    ],
    line_comments: &["//"],
    block_comments: C_COMMENTS,
    caps_are_types: true,
    macros: true,
    lifetimes: true,
    ..BASE
};

static JS: Lang = Lang {
    keywords: &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "let",
        "new",
        "null",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "interface",
        "type",
        "enum",
        "implements",
        "private",
        "protected",
        "public",
        "readonly",
        "as",
        "declare",
        "namespace",
        "abstract",
        "keyof",
    ],
    types: &[
        "string", "number", "boolean", "any", "unknown", "never", "object", "symbol", "bigint",
    ],
    line_comments: &["//"],
    block_comments: C_COMMENTS,
    quotes: "\"'`",
    multiline_quote: Some('`'),
    caps_are_types: true,
    ident_extra: "$",
    decorators: true,
    ..BASE
};

static PYTHON: Lang = Lang {
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield", "match", "case", "self",
    ],
    types: &[
        "int", "float", "str", "bool", "list", "dict", "set", "tuple", "bytes", "object",
    ],
    line_comments: &["#"],
    triple_quotes: true,
    caps_are_types: true,
    decorators: true,
    ..BASE
};

static JSON: Lang = Lang {
    keywords: &["true", "false", "null"],
    quotes: "\"",
    key_sep: Some(':'),
    ..BASE
};

static TOML: Lang = Lang {
    keywords: &["true", "false"],
    line_comments: &["#"],
    triple_quotes: true,
    ident_extra: "-",
    key_sep: Some('='),
    ..BASE
};

static YAML: Lang = Lang {
    keywords: &["true", "false", "null", "yes", "no", "on", "off", "~"],
    line_comments: &["#"],
    ident_extra: "-",
    key_sep: Some(':'),
    ..BASE
};

static SH: Lang = Lang {
    keywords: &[
        "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
        "in", "function", "return", "local", "export", "readonly", "set", "unset", "shift", "exit",
        "break", "continue", "source", "alias", "echo", "cd", "sudo",
    ],
    line_comments: &["#"],
    ident_extra: "-",
    dollar_vars: true,
    ..BASE
};

static C: Lang = Lang {
    keywords: &[
        "auto",
        "break",
        "case",
        "const",
        "continue",
        "default",
        "do",
        "else",
        "enum",
        "extern",
        "for",
        "goto",
        "if",
        "inline",
        "register",
        "restrict",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "typedef",
        "union",
        "volatile",
        "while",
        "NULL",
        "true",
        "false",
        "class",
        "namespace",
        "template",
        "typename",
        "public",
        "private",
        "protected",
        "virtual",
        "override",
        "new",
        "delete",
        "this",
        "using",
        "nullptr",
        "constexpr",
        "noexcept",
        "try",
        "catch",
        "throw",
        "operator",
        "friend",
        "explicit",
    ],
    types: &[
        "void", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "bool",
        "size_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t",
        "uint64_t", "auto", "std", "string",
    ],
    line_comments: &["//"],
    block_comments: C_COMMENTS,
    caps_are_types: true,
    preproc: true,
    ..BASE
};

static GO: Lang = Lang {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
        "true",
        "false",
        "nil",
        "iota",
    ],
    types: &[
        "bool",
        "byte",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
        "any",
    ],
    line_comments: &["//"],
    block_comments: C_COMMENTS,
    quotes: "\"'`",
    multiline_quote: Some('`'),
    caps_are_types: true,
    ..BASE
};

static JAVA: Lang = Lang {
    keywords: &[
        "abstract",
        "assert",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "do",
        "else",
        "enum",
        "extends",
        "final",
        "finally",
        "for",
        "goto",
        "if",
        "implements",
        "import",
        "instanceof",
        "interface",
        "native",
        "new",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "strictfp",
        "super",
        "switch",
        "synchronized",
        "this",
        "throw",
        "throws",
        "transient",
        "try",
        "volatile",
        "while",
        "true",
        "false",
        "null",
        "var",
        "record",
        "yield",
    ],
    types: &[
        "boolean", "byte", "char", "short", "int", "long", "float", "double", "void",
    ],
    line_comments: &["//"],
    block_comments: C_COMMENTS,
    caps_are_types: true,
    decorators: true,
    ..BASE
};

static CSS: Lang = Lang {
    keywords: &["important", "inherit", "initial", "unset", "none", "auto"],
    block_comments: C_COMMENTS,
    ident_extra: "-",
    key_sep: Some(':'),
    decorators: true,
    keys_in_braces: true,
    ..BASE
};

static SQL: Lang = Lang {
    keywords: &[
        "select",
        "from",
        "where",
        "and",
        "or",
        "not",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "drop",
        "alter",
        "add",
        "index",
        "on",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "full",
        "cross",
        "group",
        "by",
        "order",
        "having",
        "limit",
        "offset",
        "as",
        "distinct",
        "union",
        "all",
        "is",
        "null",
        "like",
        "in",
        "between",
        "exists",
        "case",
        "when",
        "then",
        "else",
        "end",
        "primary",
        "key",
        "foreign",
        "references",
        "default",
        "unique",
        "constraint",
        "returning",
        "with",
        "begin",
        "commit",
        "rollback",
        "transaction",
        "if",
        "asc",
        "desc",
        "true",
        "false",
        "cascade",
        "view",
        "trigger",
        "function",
        "returns",
        "language",
        "conflict",
        "do",
        "nothing",
    ],
    types: &[
        "int",
        "integer",
        "bigint",
        "smallint",
        "text",
        "varchar",
        "char",
        "boolean",
        "bool",
        "uuid",
        "timestamp",
        "timestamptz",
        "date",
        "time",
        "numeric",
        "decimal",
        "real",
        "serial",
        "bigserial",
        "jsonb",
        "json",
        "bytea",
        "float",
    ],
    line_comments: &["--"],
    block_comments: C_COMMENTS,
    case_insensitive: true,
    ..BASE
};

static HTML: Lang = Lang {
    mode: Mode::Html,
    ..BASE
};

static DIFF: Lang = Lang {
    mode: Mode::Diff,
    ..BASE
};

fn lang(name: &str) -> Option<&'static Lang> {
    Some(match name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => &RUST,
        "js" | "javascript" | "jsx" | "mjs" | "cjs" | "ts" | "typescript" | "tsx" => &JS,
        "python" | "py" | "python3" => &PYTHON,
        "json" | "jsonc" | "json5" => &JSON,
        "toml" | "ini" => &TOML,
        "yaml" | "yml" => &YAML,
        "sh" | "bash" | "shell" | "zsh" | "fish" | "console" => &SH,
        "c" | "h" | "cpp" | "c++" | "cxx" | "cc" | "hpp" | "hh" => &C,
        "go" | "golang" => &GO,
        "java" | "kotlin" | "kt" => &JAVA,
        "html" | "htm" | "xml" | "svg" | "xhtml" | "vue" => &HTML,
        "css" | "scss" | "less" => &CSS,
        "sql" | "postgres" | "postgresql" | "psql" | "sqlite" | "mysql" => &SQL,
        "diff" | "patch" => &DIFF,
        _ => return None,
    })
}

/// Whether `lang` (case-insensitive, common aliases accepted) is highlighted.
pub fn supported(lang_name: &str) -> bool {
    lang(lang_name).is_some()
}

/// Tokenise `code`. Concatenating the returned texts yields `code`.
pub fn highlight(lang_name: &str, code: &str) -> Vec<(TokenKind, String)> {
    let mut out = Out(vec![]);
    match lang(lang_name) {
        None => out.push(TokenKind::Plain, code),
        Some(l) => match l.mode {
            Mode::Generic => generic(l, code, &mut out),
            Mode::Html => html(code, &mut out),
            Mode::Diff => diff(code, &mut out),
        },
    }
    out.0
}

struct Out(Vec<(TokenKind, String)>);

impl Out {
    fn push(&mut self, kind: TokenKind, s: &str) {
        if s.is_empty() {
            return;
        }
        match self.0.last_mut() {
            Some((k, t)) if *k == kind => t.push_str(s),
            _ => self.0.push((kind, s.to_string())),
        }
    }
}

fn is_ident_start(c: char, l: &Lang) -> bool {
    c.is_alphabetic() || c == '_' || (l.ident_extra.contains(c) && c != '-')
}

fn is_ident(c: char, l: &Lang) -> bool {
    c.is_alphanumeric() || c == '_' || l.ident_extra.contains(c)
}

/// Byte index just past a string starting with quote `q` at `i`.
fn string_end(code: &str, i: usize, q: &str, multiline: bool) -> usize {
    let mut j = i + q.len();
    let b = code.as_bytes();
    while j < code.len() {
        if code[j..].starts_with(q) {
            return j + q.len();
        }
        match b[j] {
            b'\\' => {
                j += 1;
                // Skip the escaped char (whole UTF-8 sequence).
                if let Some(c) = code[j..].chars().next() {
                    j += c.len_utf8();
                }
                continue;
            }
            b'\n' if !multiline => return j,
            _ => {}
        }
        j += code[j..].chars().next().map_or(1, char::len_utf8);
    }
    code.len()
}

fn generic(l: &Lang, code: &str, out: &mut Out) {
    let mut i = 0;
    let mut line_start = true;
    // Whether we're inside `{…}` (css: keys only inside blocks).
    let mut brace_depth = 0usize;
    while i < code.len() {
        let rest = &code[i..];
        let Some(c) = rest.chars().next() else {
            break;
        };
        let was_line_start = line_start;
        if c == '\n' {
            line_start = true;
        } else if !c.is_whitespace() {
            line_start = false;
        }
        // Comments.
        if let Some(_p) = l.line_comments.iter().find(|p| rest.starts_with(**p)) {
            let end = rest.find('\n').map_or(code.len(), |k| i + k);
            out.push(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if let Some((open, close)) = l.block_comments.iter().find(|(o, _)| rest.starts_with(*o)) {
            let end = rest[open.len()..]
                .find(close)
                .map_or(code.len(), |k| i + open.len() + k + close.len());
            out.push(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if l.preproc && c == '#' && was_line_start {
            let end = rest[1..]
                .find(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .map_or(code.len(), |k| i + 1 + k);
            out.push(TokenKind::Keyword, &code[i..end]);
            i = end;
            continue;
        }
        // Strings.
        if l.quotes.contains(c) {
            if l.lifetimes && c == '\'' {
                // A char literal closes within a few chars; otherwise a lifetime.
                let r1 = &rest[1..];
                let is_char = if let Some(esc) = r1.strip_prefix('\\') {
                    esc.chars().take(10).any(|ch| ch == '\'')
                } else {
                    let mut cs = r1.chars();
                    cs.next().is_some() && cs.next() == Some('\'')
                };
                if !is_char {
                    out.push(TokenKind::Operator, "'");
                    i += 1;
                    continue;
                }
            }
            let (q, multi) = {
                let triple: String = std::iter::repeat_n(c, 3).collect();
                if l.triple_quotes && rest.starts_with(&triple) {
                    (triple, true)
                } else {
                    (c.to_string(), l.multiline_quote == Some(c))
                }
            };
            let end = string_end(code, i, &q, multi);
            let kind = if l.key_sep.is_some() && is_key(code, end, l) {
                TokenKind::Type
            } else {
                TokenKind::String
            };
            out.push(kind, &code[i..end]);
            i = end;
            continue;
        }
        // Numbers.
        if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|d: char| d.is_ascii_digit())) {
            let end = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'))
                .map_or(code.len(), |k| i + k);
            // Don't swallow a trailing `..` range operator.
            let mut end = end;
            if let Some(k) = code[i..end].find("..") {
                end = i + k.max(1);
            }
            out.push(TokenKind::Number, &code[i..end]);
            i = end;
            continue;
        }
        if l.dollar_vars && c == '$' {
            let end = rest[1..]
                .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .map_or(code.len(), |k| i + 1 + k);
            let end = if end == i + 1 {
                // `${`, `$?`, `$1` …
                i + 1 + rest[1..].chars().next().map_or(0, char::len_utf8)
            } else {
                end
            };
            out.push(TokenKind::Type, &code[i..end]);
            i = end;
            continue;
        }
        if l.decorators && c == '@' && rest[1..].starts_with(|ch: char| ch.is_alphabetic()) {
            let end = rest[1..]
                .find(|ch: char| !(is_ident(ch, l) || ch == '.'))
                .map_or(code.len(), |k| i + 1 + k);
            out.push(TokenKind::Function, &code[i..end]);
            i = end;
            continue;
        }
        // Identifiers.
        if is_ident_start(c, l) {
            let end = rest
                .find(|ch: char| !is_ident(ch, l))
                .map_or(code.len(), |k| i + k);
            let word = &code[i..end];
            let kw = if l.case_insensitive {
                let lw = word.to_ascii_lowercase();
                (
                    l.keywords.contains(&lw.as_str()),
                    l.types.contains(&lw.as_str()),
                )
            } else {
                (l.keywords.contains(&word), l.types.contains(&word))
            };
            let after = code[end..].trim_start_matches([' ', '\t']);
            let kind = if l.key_sep.is_some()
                && is_key(code, end, l)
                && (!l.keys_in_braces || brace_depth > 0)
            {
                TokenKind::Type
            } else if kw.0 {
                TokenKind::Keyword
            } else if kw.1 {
                TokenKind::Type
            } else if (l.macros && after.starts_with('!') && !after.starts_with("!="))
                || after.starts_with('(')
            {
                TokenKind::Function
            } else if l.caps_are_types && word.starts_with(|ch: char| ch.is_uppercase()) {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            out.push(kind, word);
            i = end;
            continue;
        }
        let len = c.len_utf8();
        let kind = match c {
            '{' => {
                brace_depth += 1;
                TokenKind::Punctuation
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                TokenKind::Punctuation
            }
            '(' | ')' | '[' | ']' | ',' | ';' | '.' => TokenKind::Punctuation,
            '+' | '-' | '*' | '/' | '%' | '=' | '<' | '>' | '!' | '&' | '|' | '^' | '~' | '?'
            | ':' => TokenKind::Operator,
            _ => TokenKind::Plain,
        };
        out.push(kind, &code[i..i + len]);
        i += len;
    }
}

/// Is the token ending at `end` followed by the language's key separator?
fn is_key(code: &str, end: usize, l: &Lang) -> bool {
    let Some(sep) = l.key_sep else {
        return false;
    };
    let after = code[end..].trim_start_matches([' ', '\t']);
    if !after.starts_with(sep) {
        return false;
    }
    // `a::b` paths and `:=` aren't keys; yaml/css want `key: value`.
    let next = after[1..].chars().next();
    sep != ':' || matches!(next, None | Some(' ' | '\t' | '\n' | '\r')) || l.quotes == "\""
}

fn html(code: &str, out: &mut Out) {
    let mut i = 0;
    while i < code.len() {
        let rest = &code[i..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(code.len(), |k| i + k + 3);
            out.push(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if rest.starts_with('<')
            && rest[1..]
                .starts_with(|c: char| c.is_alphabetic() || c == '/' || c == '!' || c == '?')
        {
            // A tag: `<`, optional `/`, name, attributes, `>`.
            out.push(TokenKind::Punctuation, "<");
            let mut j = i + 1;
            if code[j..].starts_with(['/', '!', '?']) {
                out.push(TokenKind::Punctuation, &code[j..j + 1]);
                j += 1;
            }
            let name_end = code[j..]
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | ':' | '_' | '.')))
                .map_or(code.len(), |k| j + k);
            out.push(TokenKind::Keyword, &code[j..name_end]);
            j = name_end;
            while j < code.len() {
                let r = &code[j..];
                let Some(c) = r.chars().next() else {
                    break;
                };
                if c == '>' {
                    out.push(TokenKind::Punctuation, ">");
                    j += 1;
                    break;
                }
                if c == '/' || c == '?' {
                    out.push(TokenKind::Punctuation, &code[j..j + 1]);
                    j += 1;
                } else if c == '"' || c == '\'' {
                    let end = r[1..].find(c).map_or(code.len(), |k| j + 1 + k + 1);
                    out.push(TokenKind::String, &code[j..end]);
                    j = end;
                } else if c == '=' {
                    out.push(TokenKind::Operator, "=");
                    j += 1;
                } else if c.is_whitespace() {
                    out.push(TokenKind::Plain, &code[j..j + c.len_utf8()]);
                    j += c.len_utf8();
                } else {
                    let end = r
                        .find(|ch: char| {
                            ch.is_whitespace() || matches!(ch, '=' | '>' | '/' | '"' | '\'')
                        })
                        .map_or(code.len(), |k| j + k);
                    let end = end.max(j + c.len_utf8());
                    out.push(TokenKind::Type, &code[j..end]);
                    j = end;
                }
            }
            i = j;
            continue;
        }
        if rest.starts_with('&')
            && let Some(k) = rest.find(';')
            && k < 10
            && rest[1..k].chars().all(|c| c.is_alphanumeric() || c == '#')
        {
            out.push(TokenKind::Number, &code[i..i + k + 1]);
            i += k + 1;
            continue;
        }
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first..]
            .find(['<', '&'])
            .map_or(code.len(), |k| i + first + k);
        out.push(TokenKind::Plain, &code[i..end]);
        i = end;
    }
}

fn diff(code: &str, out: &mut Out) {
    for line in code.split_inclusive('\n') {
        let kind = if line.starts_with("+++") || line.starts_with("---") {
            TokenKind::Comment
        } else if line.starts_with('+') {
            TokenKind::String
        } else if line.starts_with('-') {
            TokenKind::Keyword
        } else if line.starts_with("@@") {
            TokenKind::Function
        } else if line.starts_with("diff ") || line.starts_with("index ") {
            TokenKind::Comment
        } else {
            TokenKind::Plain
        };
        // Keep line boundaries distinct so adjacent lines of the same kind
        // still merge, but a kind change starts a new token.
        out.push(kind, line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: &str, code: &str) -> Vec<(TokenKind, String)> {
        let t = highlight(lang, code);
        assert_eq!(t.iter().map(|(_, s)| s.as_str()).collect::<String>(), code);
        t
    }

    fn has(t: &[(TokenKind, String)], k: TokenKind, s: &str) -> bool {
        t.iter().any(|(kk, ss)| *kk == k && ss == s)
    }

    #[test]
    fn rust() {
        let t = kinds(
            "rust",
            "fn main() { let x: u32 = 42; // hi\n println!(\"a\\\"b\"); Foo::new('c', &'a x) }",
        );
        assert!(has(&t, TokenKind::Keyword, "fn"));
        assert!(has(&t, TokenKind::Function, "main"));
        assert!(has(&t, TokenKind::Type, "u32"));
        assert!(has(&t, TokenKind::Number, "42"));
        assert!(has(&t, TokenKind::Comment, "// hi"));
        assert!(has(&t, TokenKind::Function, "println"));
        assert!(has(&t, TokenKind::String, "\"a\\\"b\""));
        assert!(has(&t, TokenKind::Type, "Foo"));
        assert!(has(&t, TokenKind::String, "'c'"));
        assert!(
            !t.iter()
                .any(|(k, s)| *k == TokenKind::String && s.starts_with("'a"))
        );
        let t = kinds("rs", "for i in 0..10 {}");
        assert!(has(&t, TokenKind::Number, "0"));
    }

    #[test]
    fn languages() {
        let t = kinds(
            "python",
            "@dec\ndef f(x):\n    \"\"\"doc\nstring\"\"\"\n    return None # c",
        );
        assert!(has(&t, TokenKind::Function, "@dec"));
        assert!(has(&t, TokenKind::String, "\"\"\"doc\nstring\"\"\""));
        assert!(has(&t, TokenKind::Comment, "# c"));
        let t = kinds("json", r#"{"a": [1, true, "x"]}"#);
        assert!(has(&t, TokenKind::Type, "\"a\""));
        assert!(has(&t, TokenKind::String, "\"x\""));
        assert!(has(&t, TokenKind::Keyword, "true"));
        let t = kinds("toml", "[pkg]\nname = \"x\" # c\n");
        assert!(has(&t, TokenKind::Type, "name"));
        let t = kinds("yaml", "key: value\nlist:\n  - a # c");
        assert!(has(&t, TokenKind::Type, "key"));
        let t = kinds("sh", "echo \"$HOME\" $USER # c");
        assert!(has(&t, TokenKind::Type, "$USER"));
        let t = kinds("cpp", "#include <stdio.h>\nint main() { return 0; }");
        assert!(has(&t, TokenKind::Keyword, "#include"));
        assert!(has(&t, TokenKind::Type, "int"));
        let t = kinds("go", "func main() { fmt.Println(`raw\nstr`) }");
        assert!(has(&t, TokenKind::String, "`raw\nstr`"));
        let t = kinds("java", "public class A { void f() {} }");
        assert!(has(&t, TokenKind::Keyword, "public"));
        let t = kinds("ts", "const x: string = `t`; // c");
        assert!(has(&t, TokenKind::Type, "string"));
        let t = kinds("html", "<a href=\"/x\">hi &amp; bye</a><!-- c -->");
        assert!(has(&t, TokenKind::Keyword, "a"));
        assert!(has(&t, TokenKind::Type, "href"));
        assert!(has(&t, TokenKind::String, "\"/x\""));
        assert!(has(&t, TokenKind::Comment, "<!-- c -->"));
        let t = kinds("css", ".a { color: red; margin: 0 4px; } /* c */");
        assert!(has(&t, TokenKind::Type, "color"));
        assert!(has(&t, TokenKind::Comment, "/* c */"));
        let t = kinds("sql", "SELECT id FROM users WHERE x = 'y' -- c");
        assert!(has(&t, TokenKind::Keyword, "SELECT"));
        assert!(has(&t, TokenKind::String, "'y'"));
        let t = kinds("diff", "--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n ctx");
        assert!(has(&t, TokenKind::Keyword, "-old\n"));
        assert!(has(&t, TokenKind::String, "+new\n"));
        assert_eq!(
            kinds("brainfuck", "+-"),
            vec![(TokenKind::Plain, "+-".into())]
        );
        assert!(supported("Rust") && supported("c++") && !supported("cobol"));
        assert!(highlight("rust", "").is_empty());
    }

    #[test]
    fn unterminated_constructs() {
        for (l, c) in [
            ("rust", "\"open"),
            ("rust", "/* open"),
            ("rust", "'"),
            ("python", "'''x"),
            ("html", "<a href=\"x"),
            ("html", "<"),
            ("sh", "$"),
            ("css", "@"),
            ("js", "`a\\"),
        ] {
            kinds(l, c);
        }
    }
}
