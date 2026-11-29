// SPDX-License-Identifier: MPL-2.0

//! Opinionated, deterministic Lua 5.4 formatter tailored for `rackkit` DSP scripts.
//!
//! Enforces consistent 2-space indentation, Prettier/StyLua-style spacing around operators,
//! commas, and inline tables, collapses redundant blank lines, strips trailing spaces, and
//! guarantees a single trailing newline while preserving strings and comments verbatim.

const INDENT: &str = "  ";

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident,
    Number,
    Str,
    Op,
    Comma,
    Semi,
    Dot,
    Colon,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Varargs,
    Comment,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    text: String,
}

/// Formats Lua source code using `rackkit-studio`'s opinionated style.
///
/// Safe on incomplete or invalid code: strings, comments, and tokens are never dropped.
pub fn format_lua(source: &str) -> String {
    if source.trim().is_empty() {
        return String::new();
    }

    let mut out_lines: Vec<String> = Vec::new();
    // Each entry tracks how many net open delimiters/blocks were opened on one line,
    // so `group("Pitch", {` adds a single visual indent level and `})` dedents one level.
    let mut indent_stack: Vec<usize> = Vec::new();
    let mut in_long_bracket: Option<usize> = None; // Some(eq_count) inside `[[...]]` or `[=[...]=]`
    let mut prev_blank = true; // suppress leading blank lines

    for raw_line in source.lines() {
        let line = raw_line.trim_end_matches([' ', '\t', '\r']);

        // Inside a multi-line long string or block comment: preserve lines verbatim.
        if let Some(eqs) = in_long_bracket {
            out_lines.push(raw_line.trim_end_matches('\r').to_string());
            if contains_closing_long_bracket(line, eqs) {
                in_long_bracket = None;
            }
            prev_blank = false;
            continue;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !prev_blank {
                out_lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        // Check if this line opens an unclosed multi-line comment or long string (`--[[`, `[[`).
        if let Some(eqs) = opens_unclosed_long_bracket(trimmed) {
            let mut formatted = String::new();
            for _ in 0..indent_stack.len() {
                formatted.push_str(INDENT);
            }
            formatted.push_str(trimmed);
            out_lines.push(formatted);
            in_long_bracket = Some(eqs);
            continue;
        }

        let tokens = tokenize_line(trimmed);
        let (leading_closers, net_delta, is_mid_branch) = compute_indent_deltas(&tokens);

        // Pop stack entries closed at the start of this line. If a line starts with a closer
        // (like `}, { enabledBy = on }),`) and its net balance closes the entire grouped opener,
        // pop the full group so the closing line aligns cleanly with its opener.
        let effective_leading = if leading_closers > 0 && net_delta < 0 {
            leading_closers.max(net_delta.unsigned_abs() as usize)
        } else {
            leading_closers
        };
        let mut to_close = effective_leading;
        while to_close > 0 {
            let Some(top) = indent_stack.last_mut() else {
                break;
            };
            if *top <= to_close {
                to_close -= *top;
                indent_stack.pop();
            } else {
                *top -= to_close;
                to_close = 0;
            }
        }

        // Mid-branch keywords (`else`, `elseif ... then`) render one level out without popping
        // the enclosing `if` block from the stack.
        let line_indent = if is_mid_branch {
            indent_stack.len().saturating_sub(1)
        } else {
            indent_stack.len()
        };

        let mut formatted = String::new();
        for _ in 0..line_indent {
            formatted.push_str(INDENT);
        }
        formatted.push_str(&render_tokens(&tokens));
        out_lines.push(formatted);

        // Apply remaining opens/closes after this line.
        let post_delta = net_delta + effective_leading as i32;
        if post_delta > 0 {
            indent_stack.push(post_delta as usize);
        } else if post_delta < 0 {
            let mut rem = post_delta.unsigned_abs() as usize;
            while rem > 0 {
                let Some(top) = indent_stack.last_mut() else {
                    break;
                };
                if *top <= rem {
                    rem -= *top;
                    indent_stack.pop();
                } else {
                    *top -= rem;
                    rem = 0;
                }
            }
        }
    }

    // Remove trailing blank lines and ensure exactly one final newline.
    while out_lines.last().is_some_and(String::is_empty) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    if !result.is_empty() {
        result.push('\n');
    }
    result
}

fn tokenize_line(line: &str) -> Vec<Token> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment `-- ...`
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            tokens.push(Token {
                kind: TokKind::Comment,
                text: line[i..].trim_end().to_string(),
            });
            break;
        }
        // Quoted string
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Str,
                text: line[start..i].to_string(),
            });
            continue;
        }
        // Single-line long string `[[...]]`
        if b == b'[' {
            if let Some((eqs, open_end)) = match_long_bracket_open(bytes, i) {
                if let Some(close_end) = find_long_bracket_close(bytes, open_end, eqs) {
                    tokens.push(Token {
                        kind: TokKind::Str,
                        text: line[i..close_end].to_string(),
                    });
                    i = close_end;
                    continue;
                }
            }
        }
        // Numbers (including decimals, hex, and scientific notation `1e-3`, `2.5E+4`)
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            i = scan_number(bytes, i);
            tokens.push(Token {
                kind: TokKind::Number,
                text: line[start..i].to_string(),
            });
            continue;
        }
        // Identifiers & keywords
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Ident,
                text: line[start..i].to_string(),
            });
            continue;
        }
        // Multi-char operators & punctuation
        if line[i..].starts_with("...") {
            tokens.push(Token {
                kind: TokKind::Varargs,
                text: "...".to_string(),
            });
            i += 3;
            continue;
        }
        if let Some(op2) = ["==", "~=", "<=", ">=", "..", "//", "<<", ">>", "::"]
            .into_iter()
            .find(|op| line[i..].starts_with(op))
        {
            tokens.push(Token {
                kind: if op2 == "::" {
                    TokKind::Colon
                } else {
                    TokKind::Op
                },
                text: op2.to_string(),
            });
            i += 2;
            continue;
        }

        let ch = line[i..].chars().next().unwrap_or(' ');
        let next = i + ch.len_utf8();
        let kind = match ch {
            ',' => TokKind::Comma,
            ';' => TokKind::Semi,
            '.' => TokKind::Dot,
            ':' => TokKind::Colon,
            '(' => TokKind::LParen,
            ')' => TokKind::RParen,
            '{' => TokKind::LBrace,
            '}' => TokKind::RBrace,
            '[' => TokKind::LBracket,
            ']' => TokKind::RBracket,
            _ => TokKind::Op,
        };
        tokens.push(Token {
            kind,
            text: line[i..next].to_string(),
        });
        i = next;
    }

    tokens
}

fn scan_number(bytes: &[u8], mut i: usize) -> usize {
    if bytes[i] == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X') {
        i += 2;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'.') {
            i += 1;
        }
        return i;
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        // Don't swallow `..` concat operator.
        if bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1] == b'.' {
            break;
        }
        i += 1;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    i
}

/// Computes `(leading_closers, net_delta, is_mid_branch)` from non-comment tokens on a line.
fn compute_indent_deltas(tokens: &[Token]) -> (usize, i32, bool) {
    let code: Vec<&Token> = tokens
        .iter()
        .filter(|t| t.kind != TokKind::Comment)
        .collect();
    if code.is_empty() {
        return (0, 0, false);
    }

    let is_mid_branch =
        code[0].kind == TokKind::Ident && matches!(code[0].text.as_str(), "else" | "elseif");

    // Count closing delimiters/block-closers at the very start of the line (`}`, `)`, `]`, `end`, `until`).
    let mut leading_closers = 0usize;
    if !is_mid_branch {
        for tok in &code {
            let is_closer = matches!(
                tok.kind,
                TokKind::RBrace | TokKind::RParen | TokKind::RBracket
            ) || (tok.kind == TokKind::Ident
                && matches!(tok.text.as_str(), "end" | "until"));
            if is_closer {
                leading_closers += 1;
                if tok.kind == TokKind::Ident {
                    break;
                }
            } else {
                break;
            }
        }
    }

    // Compute net block + bracket balance across the line.
    let mut net: i32 = 0;
    let mut saw_elseif = false;
    for tok in &code {
        match tok.kind {
            TokKind::LBrace | TokKind::LParen | TokKind::LBracket => net += 1,
            TokKind::RBrace | TokKind::RParen | TokKind::RBracket => net -= 1,
            TokKind::Ident => match tok.text.as_str() {
                "function" | "do" | "repeat" => net += 1,
                "elseif" => saw_elseif = true,
                "then" => {
                    if saw_elseif {
                        saw_elseif = false;
                    } else {
                        net += 1;
                    }
                }
                "end" | "until" => net -= 1,
                _ => {}
            },
            _ => {}
        }
    }

    (leading_closers, net, is_mid_branch)
}

fn render_tokens(tokens: &[Token]) -> String {
    let mut out = String::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if idx > 0
            && needs_space(
                &tokens[idx - 1],
                tok,
                idx.checked_sub(2).and_then(|j| tokens.get(j)),
            )
        {
            out.push(' ');
        }
        out.push_str(&tok.text);
    }
    out
}

fn needs_space(prev: &Token, curr: &Token, before_prev: Option<&Token>) -> bool {
    if curr.kind == TokKind::Comment {
        return true;
    }
    if matches!(
        curr.kind,
        TokKind::Comma | TokKind::Semi | TokKind::Dot | TokKind::Colon
    ) {
        return false;
    }
    if matches!(prev.kind, TokKind::Dot | TokKind::Colon) {
        return false;
    }
    if matches!(prev.kind, TokKind::Comma | TokKind::Semi) {
        return !matches!(
            curr.kind,
            TokKind::RParen | TokKind::RBracket | TokKind::RBrace
        );
    }
    if matches!(prev.kind, TokKind::LParen | TokKind::LBracket) {
        return false;
    }
    if matches!(curr.kind, TokKind::RParen | TokKind::RBracket) {
        return false;
    }
    // Inline tables get single-space padding `{ a = 1 }`, while empty `{}` stays tight.
    if prev.kind == TokKind::LBrace {
        return curr.kind != TokKind::RBrace;
    }
    if curr.kind == TokKind::RBrace {
        return prev.kind != TokKind::LBrace;
    }
    // Space before `{` when following an identifier (`plugin {`, `g.biquad {`).
    if curr.kind == TokKind::LBrace {
        return !matches!(prev.kind, TokKind::LParen | TokKind::LBracket);
    }
    // No space before `(` or `[` in calls/indexing, except after control keywords or operators.
    if curr.kind == TokKind::LParen {
        return prev.kind == TokKind::Op
            || (prev.kind == TokKind::Ident && is_space_before_paren_keyword(&prev.text));
    }
    if curr.kind == TokKind::LBracket {
        return prev.kind == TokKind::Op
            || (prev.kind == TokKind::Ident && is_space_before_paren_keyword(&prev.text));
    }
    // Unary `#`, `~`, and unary `-` stay attached to their operand.
    if prev.kind == TokKind::Op && is_unary_op(prev, before_prev) {
        return false;
    }
    // Everything else (binary operators, keywords, adjacent identifiers/numbers) gets a space.
    true
}

fn is_space_before_paren_keyword(word: &str) -> bool {
    matches!(
        word,
        "if" | "elseif" | "while" | "until" | "return" | "and" | "or" | "not" | "in" | "local"
    )
}

fn is_unary_op(op: &Token, before: Option<&Token>) -> bool {
    if op.text == "#" {
        return true;
    }
    if op.text == "-" || op.text == "~" {
        let Some(prev) = before else {
            return true;
        };
        return match prev.kind {
            TokKind::LParen
            | TokKind::LBracket
            | TokKind::LBrace
            | TokKind::Comma
            | TokKind::Semi
            | TokKind::Op => true,
            TokKind::Ident => matches!(
                prev.text.as_str(),
                "return"
                    | "and"
                    | "or"
                    | "not"
                    | "in"
                    | "then"
                    | "do"
                    | "else"
                    | "elseif"
                    | "while"
                    | "until"
            ),
            _ => false,
        };
    }
    false
}

fn opens_unclosed_long_bracket(trimmed: &str) -> Option<usize> {
    let bytes = trimmed.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            if let Some((eqs, open_end)) = match_long_bracket_open(bytes, i + 2) {
                if find_long_bracket_close(bytes, open_end, eqs).is_none() {
                    return Some(eqs);
                }
            }
            return None;
        }
        if b == b'[' {
            if let Some((eqs, open_end)) = match_long_bracket_open(bytes, i) {
                if let Some(close_end) = find_long_bracket_close(bytes, open_end, eqs) {
                    i = close_end;
                    continue;
                }
                return Some(eqs);
            }
        }
        i += 1;
    }
    None
}

fn match_long_bracket_open(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if start >= bytes.len() || bytes[start] != b'[' {
        return None;
    }
    let mut j = start + 1;
    let mut eqs = 0;
    while j < bytes.len() && bytes[j] == b'=' {
        eqs += 1;
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'[' {
        Some((eqs, j + 1))
    } else {
        None
    }
}

fn find_long_bracket_close(bytes: &[u8], from: usize, eqs: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let mut j = i + 1;
            let mut count = 0;
            while j < bytes.len() && bytes[j] == b'=' {
                count += 1;
                j += 1;
            }
            if count == eqs && j < bytes.len() && bytes[j] == b']' {
                return Some(j + 1);
            }
        }
        i += 1;
    }
    None
}

fn contains_closing_long_bracket(line: &str, eqs: usize) -> bool {
    find_long_bracket_close(line.as_bytes(), 0, eqs).is_some()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rackkit::lua::Plugin;

    use super::format_lua;

    #[test]
    fn formats_messy_lua_cleanly_and_idempotently() {
        let messy = r#"


plugin{
id="example.fmt",
name   =  "Test" ,
version="1.0",
}

local db=param.number{id="db",name="Gain",min=-12,max=12,default=0,unit="db"}

function build(g,ctx)
local out={}
for ch=0,ctx.channels-1 do
local x=g.input( ch )
if ch==0 then
out[ch]=g.gain{input=x,db=db}
else
out[ch]=g.gain{input=x,db=g.mul(db,-1)}
end
end
return out
end


"#;
        let expected = r#"plugin {
  id = "example.fmt",
  name = "Test",
  version = "1.0",
}

local db = param.number { id = "db", name = "Gain", min = -12, max = 12, default = 0, unit = "db" }

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local x = g.input(ch)
    if ch == 0 then
      out[ch] = g.gain { input = x, db = db }
    else
      out[ch] = g.gain { input = x, db = g.mul(db, -1) }
    end
  end
  return out
end
"#;
        let once = format_lua(messy);
        assert_eq!(once, expected);
        assert_eq!(format_lua(&once), once, "formatter must be idempotent");
        Plugin::load(&once).expect("formatted plugin should load cleanly");
    }

    #[test]
    fn all_bundled_effects_and_fixtures_remain_valid_and_idempotent_when_formatted() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let mut checked = 0;
        for dir in ["effects", "tests/fixtures"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "lua") {
                    let src = std::fs::read_to_string(&path).unwrap();
                    let formatted = format_lua(&src);
                    assert_eq!(
                        src,
                        formatted,
                        "{} is not formatted cleanly (run `cargo run -p rackkit-studio -- --format effects tests/fixtures`)",
                        path.display()
                    );
                    let twice = format_lua(&formatted);
                    assert_eq!(
                        formatted,
                        twice,
                        "formatter not idempotent on {}",
                        path.display()
                    );
                    Plugin::load(&formatted).unwrap_or_else(|e| {
                        panic!("formatted {} failed to load: {e}", path.display())
                    });
                    checked += 1;
                }
            }
        }
        assert!(checked >= 17, "expected >= 17 scripts, got {checked}");
    }
}
