use super::SexpNode;
use crate::error::{Error, Result};
use copperpour_sexp::parser::MAX_NESTING_DEPTH;

/// Parse one node. Lists nested deeper than `copperpour_sexp`'s
/// [`MAX_NESTING_DEPTH`] are an [`Error::Parse`] at their `(`: the parser
/// recurses once per level, and a stack overflow would abort the process
/// (#1291).
pub fn parse(input: &str) -> Result<SexpNode> {
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    skip_ws(bytes, &mut pos);
    parse_node(bytes, &mut pos, 0)
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\n' | b'\r') {
        *pos += 1;
    }
}

/// One node, inside `depth` enclosing lists.
fn parse_node(b: &[u8], pos: &mut usize, depth: usize) -> Result<SexpNode> {
    skip_ws(b, pos);
    if *pos >= b.len() {
        return Err(Error::Parse {
            pos: *pos,
            msg: "Unexpected end of input".into(),
        });
    }
    match b[*pos] {
        b'(' if depth >= MAX_NESTING_DEPTH => Err(Error::Parse {
            pos: *pos,
            msg: format!("lists nested deeper than {MAX_NESTING_DEPTH} levels"),
        }),
        b'(' => parse_list(b, pos, depth),
        b'"' => parse_string(b, pos),
        _ => parse_atom(b, pos),
    }
}

fn parse_list(b: &[u8], pos: &mut usize, depth: usize) -> Result<SexpNode> {
    *pos += 1; // consume '('
    let mut children = Vec::new();
    loop {
        skip_ws(b, pos);
        if *pos >= b.len() {
            return Err(Error::Parse {
                pos: *pos,
                msg: "Unclosed parenthesis".into(),
            });
        }
        if b[*pos] == b')' {
            *pos += 1;
            break;
        }
        children.push(parse_node(b, pos, depth + 1)?);
    }
    Ok(SexpNode::List(children))
}

fn parse_string(b: &[u8], pos: &mut usize) -> Result<SexpNode> {
    *pos += 1; // consume '"'
    let mut s: Vec<u8> = Vec::new();
    loop {
        if *pos >= b.len() {
            return Err(Error::Parse {
                pos: *pos,
                msg: "Unterminated string".into(),
            });
        }
        match b[*pos] {
            b'"' => {
                *pos += 1;
                break;
            }
            b'\\' => {
                *pos += 1;
                if *pos >= b.len() {
                    return Err(Error::Parse {
                        pos: *pos,
                        msg: "Unterminated escape".into(),
                    });
                }
                match b[*pos] {
                    b'"' => s.push(b'"'),
                    b'\\' => s.push(b'\\'),
                    b'n' => s.push(b'\n'),
                    b't' => s.push(b'\t'),
                    b'r' => s.push(b'\r'),
                    c => {
                        s.push(b'\\');
                        s.push(c);
                    }
                }
                *pos += 1;
            }
            c => {
                s.push(c);
                *pos += 1;
            }
        }
    }
    Ok(SexpNode::Str(String::from_utf8_lossy(&s).into_owned()))
}

fn parse_atom(b: &[u8], pos: &mut usize) -> Result<SexpNode> {
    let start = *pos;
    while *pos < b.len() && !matches!(b[*pos], b' ' | b'\t' | b'\n' | b'\r' | b'(' | b')' | b'"') {
        *pos += 1;
    }
    if *pos == start {
        return Err(Error::Parse {
            pos: *pos,
            msg: format!("Unexpected character: '{}'", b[*pos] as char),
        });
    }
    Ok(SexpNode::Atom(
        String::from_utf8_lossy(&b[start..*pos]).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `depth` lists, each with a head atom, around `end`.
    fn nested(depth: usize) -> String {
        format!("{}end{}", "(x ".repeat(depth), ")".repeat(depth))
    }

    #[test]
    fn lists_nested_to_the_limit_parse() {
        assert!(parse(&nested(MAX_NESTING_DEPTH)).is_ok());
    }

    #[test]
    fn a_list_past_the_limit_is_an_error_at_its_parenthesis() {
        match parse(&nested(MAX_NESTING_DEPTH + 1)) {
            Err(Error::Parse { pos, msg }) => {
                // Each level is `(x `, three bytes.
                assert_eq!(pos, MAX_NESTING_DEPTH * 3);
                assert_eq!(msg, "lists nested deeper than 256 levels");
            }
            other => panic!("expected the nesting error, got {other:?}"),
        }
    }

    /// Far past what a 1 MiB stack (a Windows main thread's) holds without
    /// the limit: without it the process aborts instead of passing.
    #[test]
    fn a_deeply_nested_schematic_is_an_error_not_a_stack_overflow() {
        let input = format!("(kicad_sch {})", nested(100_000));
        let result = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || matches!(parse(&input), Err(Error::Parse { .. })))
            .unwrap()
            .join()
            .unwrap();
        assert!(result);
    }
}
