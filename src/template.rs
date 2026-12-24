//! The small language in which the owner writes a webhook's message: text with values, loops and conditions.
//!
//! ```text
//! {{ mag }}  {{ place | upper }}  {{ felt | json }}
//! {% for f in felt %}{{ f.level }} {{ f.place }}{% if not loop.last %}, {% endif %}{% endfor %}
//! {% if mag >= 5 and event == "quake" %}...{% elif tsunami %}...{% else %}...{% endif %}
//! ```
//!
//! It can only read the data it is given. There is no way to call, request, store or join anything, so a template
//! cannot run code, and nothing it holds can grow faster than what it writes out. Size, depth, steps and output all
//! have a limit, as this runs in the object that serves everyone.

use serde_json::{Value, json};

/// In characters, as in the website's field. Of the finished message too.
pub const MAX_TEMPLATE: usize = 8_000;
const MAX_OUTPUT: usize = 16_000;
const MAX_DEPTH: usize = 8;
const MAX_STEPS: usize = 5_000;

#[derive(Debug, PartialEq)]
pub struct Error {
    /// In the template, from 1. None when it is about the finished message.
    pub line: Option<usize>,
    pub why: String,
}

type Res<T> = Result<T, Error>;

fn fail<T>(line: usize, why: impl Into<String>) -> Res<T> {
    Err(Error {
        line: Some(line),
        why: why.into(),
    })
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A dotted path such as `f.level`, or a word such as `in`.
    Name(String),
    Literal(Value),
    Sign(&'static str),
}

enum Node<'t> {
    Text(&'t str),
    Print(usize, Operand, Vec<Filter>),
    For {
        line: usize,
        name: String,
        list: String,
        body: Vec<Node<'t>>,
    },
    /// The first arm whose condition holds; `else` is an arm without one.
    If(usize, Vec<(Option<Condition>, Vec<Node<'t>>)>),
}

#[derive(Clone, Copy)]
enum Filter {
    Json,
    Upper,
    Lower,
    Round,
}

enum Operand {
    Path(String),
    Literal(Value),
}

/// Groups joined by `or`, each of tests joined by `and`.
struct Condition(Vec<Vec<Test>>);

struct Test {
    not: bool,
    left: Operand,
    right: Option<(&'static str, Operand)>,
}

/// The finished message. It must be JSON, which is checked here.
pub fn message(template: &str, data: &Value) -> Res<String> {
    let text = render(template, data)?;
    match serde_json::from_str::<serde::de::IgnoredAny>(&text) {
        Ok(_) => Ok(text),
        Err(why) => Err(Error {
            line: None,
            why: format!("The finished message is not valid JSON: {why}."),
        }),
    }
}

fn render(template: &str, data: &Value) -> Res<String> {
    if template.chars().count() > MAX_TEMPLATE {
        return fail(
            1,
            format!("The message is longer than {MAX_TEMPLATE} characters."),
        );
    }
    let mut parser = Parser {
        pieces: split(template)?,
        at: 0,
    };
    let (nodes, end) = parser.block(0)?;
    if let Some((line, word, _)) = end {
        return fail(line, format!("`{word}` has nothing to belong to."));
    }
    let mut writer = Writer {
        data,
        locals: Vec::new(),
        out: String::new(),
        length: 0,
        steps: 0,
    };
    writer.write(&nodes)?;
    Ok(writer.out)
}

// ---- reading ----

enum Piece<'t> {
    Text(&'t str),
    Print(usize, Vec<Token>),
    Tag(usize, Vec<Token>),
}

fn split(template: &str) -> Res<Vec<Piece<'_>>> {
    let mut pieces = Vec::new();
    let mut rest = template;
    let mut line = 1;
    loop {
        let start = match (rest.find("{{"), rest.find("{%")) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => {
                pieces.push(Piece::Text(rest));
                return Ok(pieces);
            }
        };
        let (text, tag) = rest.split_at(start);
        pieces.push(Piece::Text(text));
        line += text.matches('\n').count();
        let print = tag.starts_with("{{");
        let close = if print { "}}" } else { "%}" };
        let inner = tag.get(2..).unwrap_or_default();
        let Some((inside, after)) = inner.split_once(close) else {
            return fail(line, format!("This is never closed with `{close}`."));
        };
        let tokens = tokens(inside, line)?;
        pieces.push(if print {
            Piece::Print(line, tokens)
        } else {
            Piece::Tag(line, tokens)
        });
        line += inside.matches('\n').count();
        rest = after;
    }
}

fn tokens(text: &str, line: usize) -> Res<Vec<Token>> {
    const SIGNS: [&str; 7] = ["==", "!=", ">=", "<=", ">", "<", "|"];
    let mut all = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let taken = if let Some(sign) = SIGNS.into_iter().find(|s| rest.starts_with(s)) {
            all.push(Token::Sign(sign));
            sign.len()
        } else if first == '"' || first == '\'' {
            let inner = rest.get(1..).unwrap_or_default();
            let Some(end) = inner.find(first) else {
                return fail(line, "A quote is never closed.");
            };
            let word = inner.get(..end).unwrap_or_default();
            all.push(Token::Literal(word.into()));
            end + 2
        } else if first.is_ascii_digit() || first == '-' {
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(rest.len());
            let word = rest.get(..end).unwrap_or_default();
            match word.parse::<f64>() {
                Ok(number) => all.push(Token::Literal(number.into())),
                Err(_) => return fail(line, format!("`{word}` is not a number.")),
            }
            end
        } else if first.is_ascii_alphabetic() || first == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(rest.len());
            all.push(Token::Name(rest.get(..end).unwrap_or_default().to_string()));
            end
        } else {
            return fail(line, format!("`{first}` means nothing here."));
        };
        rest = rest.get(taken..).unwrap_or_default().trim_start();
    }
    Ok(all)
}

/// The tag that ended a block: its line, its word and what follows.
type End = Option<(usize, String, Vec<Token>)>;

struct Parser<'t> {
    pieces: Vec<Piece<'t>>,
    at: usize,
}

impl<'t> Parser<'t> {
    /// Everything up to the tag that closes this block, or to the end.
    fn block(&mut self, depth: usize) -> Res<(Vec<Node<'t>>, End)> {
        let mut nodes = Vec::new();
        while let Some(piece) = self.pieces.get(self.at) {
            self.at += 1;
            match piece {
                Piece::Text(text) => nodes.push(Node::Text(text)),
                Piece::Print(line, tokens) => {
                    let (line, tokens) = (*line, tokens.clone());
                    nodes.push(print(line, &tokens)?);
                }
                Piece::Tag(line, tokens) => {
                    let line = *line;
                    let Some((Token::Name(word), after)) = tokens.split_first() else {
                        return fail(line, "Expected for, if, elif, else, endif or endfor.");
                    };
                    let (word, after) = (word.clone(), after.to_vec());
                    if depth >= MAX_DEPTH && (word == "for" || word == "if") {
                        return fail(line, format!("More than {MAX_DEPTH} blocks inside each other."));
                    }
                    match word.as_str() {
                        "for" => nodes.push(self.repeat(line, &after, depth)?),
                        "if" => nodes.push(self.choose(line, &after, depth)?),
                        "endfor" | "endif" | "else" | "elif" => {
                            return Ok((nodes, Some((line, word, after))));
                        }
                        _ => {
                            return fail(
                                line,
                                format!(
                                    "`{word}` is unknown. There are for, if, elif, else, endif and endfor."
                                ),
                            );
                        }
                    }
                }
            }
        }
        Ok((nodes, None))
    }

    fn repeat(&mut self, line: usize, tokens: &[Token], depth: usize) -> Res<Node<'t>> {
        let [Token::Name(name), Token::Name(word), Token::Name(list)] = tokens else {
            return fail(line, "A loop looks like `for f in felt`.");
        };
        if word != "in" || name.contains('.') {
            return fail(line, "A loop looks like `for f in felt`.");
        }
        let (name, list) = (name.clone(), list.clone());
        match self.block(depth + 1)? {
            (body, Some((_, word, _))) if word == "endfor" => Ok(Node::For {
                line,
                name,
                list,
                body,
            }),
            _ => fail(line, "This `for` has no `endfor`."),
        }
    }

    fn choose(&mut self, line: usize, tokens: &[Token], depth: usize) -> Res<Node<'t>> {
        let mut arms = Vec::new();
        let mut when = Some(condition(line, tokens)?);
        loop {
            let last = when.is_none();
            let (body, end) = self.block(depth + 1)?;
            arms.push((when, body));
            when = match end {
                Some((_, word, _)) if word == "endif" => return Ok(Node::If(line, arms)),
                Some((_, word, _)) if word == "else" && !last => None,
                Some((at, word, after)) if word == "elif" && !last => Some(condition(at, &after)?),
                _ => return fail(line, "This `if` has no `endif`."),
            };
        }
    }
}

fn operand(token: Option<&Token>, line: usize) -> Res<Operand> {
    match token {
        Some(Token::Name(word)) if word == "true" || word == "false" => {
            Ok(Operand::Literal((word == "true").into()))
        }
        Some(Token::Name(path)) => Ok(Operand::Path(path.clone())),
        Some(Token::Literal(value)) => Ok(Operand::Literal(value.clone())),
        _ => fail(line, "A value is missing here."),
    }
}

fn print<'t>(line: usize, tokens: &[Token]) -> Res<Node<'t>> {
    let mut parts = tokens.split(|t| *t == Token::Sign("|"));
    let value = match parts.next() {
        Some([one]) => operand(Some(one), line)?,
        Some([]) | None => return fail(line, "A value is missing here."),
        Some(_) => return fail(line, "Only one value fits between `{{` and `}}`."),
    };
    let filters = parts
        .map(|part| match part {
            [Token::Name(name)] => match name.as_str() {
                "json" => Ok(Filter::Json),
                "upper" => Ok(Filter::Upper),
                "lower" => Ok(Filter::Lower),
                "round" => Ok(Filter::Round),
                _ => fail(
                    line,
                    format!("`{name}` is unknown. There are json, upper, lower and round."),
                ),
            },
            _ => fail(line, "After `|` comes json, upper, lower or round."),
        })
        .collect::<Res<_>>()?;
    Ok(Node::Print(line, value, filters))
}

fn condition(line: usize, tokens: &[Token]) -> Res<Condition> {
    let word = |wanted: &'static str| move |t: &Token| matches!(t, Token::Name(name) if name == wanted);
    let groups = tokens
        .split(word("or"))
        .map(|group| {
            group
                .split(word("and"))
                .map(|test| {
                    let (not, test) = match test.split_first() {
                        Some((first, rest)) if word("not")(first) => (true, rest),
                        _ => (false, test),
                    };
                    let left = operand(test.first(), line)?;
                    let right = match test.get(1..).unwrap_or_default() {
                        [] => None,
                        [Token::Sign(sign), value] if *sign != "|" => {
                            Some((*sign, operand(Some(value), line)?))
                        }
                        _ => return fail(line, "A condition looks like `mag >= 5` or `tsunami`."),
                    };
                    Ok(Test { not, left, right })
                })
                .collect()
        })
        .collect::<Res<_>>()?;
    Ok(Condition(groups))
}

// ---- writing ----

struct Writer<'d> {
    data: &'d Value,
    /// The variables of the loops around this place, the innermost last.
    locals: Vec<(String, Value)>,
    out: String,
    /// Of `out`, in characters.
    length: usize,
    steps: usize,
}

impl Writer<'_> {
    fn write(&mut self, nodes: &[Node]) -> Res<()> {
        for node in nodes {
            let line = match node {
                Node::Text(_) => 1,
                Node::Print(line, ..) | Node::For { line, .. } | Node::If(line, _) => *line,
            };
            self.step(line)?;
            match node {
                Node::Text(text) => self.push(line, text)?,
                Node::Print(line, value, filters) => {
                    let text = self.printed(*line, value, filters)?;
                    self.push(*line, &text)?;
                }
                Node::For {
                    line,
                    name,
                    list,
                    body,
                } => {
                    let items = match self.find(*line, list)? {
                        Value::Array(items) => items.clone(),
                        Value::Null => Vec::new(),
                        _ => return fail(*line, format!("`{list}` is not a list.")),
                    };
                    let count = items.len();
                    for (i, item) in items.into_iter().enumerate() {
                        self.step(*line)?;
                        let place = json!({ "index": i + 1, "first": i == 0, "last": i + 1 == count });
                        self.locals.push(("loop".into(), place));
                        self.locals.push((name.clone(), item));
                        self.write(body)?;
                        self.locals.truncate(self.locals.len().saturating_sub(2));
                    }
                }
                Node::If(line, arms) => {
                    for (when, body) in arms {
                        let holds = match when {
                            Some(condition) => self.holds(*line, condition)?,
                            None => true,
                        };
                        if holds {
                            self.write(body)?;
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, line: usize) -> Res<()> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return fail(line, "This takes too many steps.");
        }
        Ok(())
    }

    fn push(&mut self, line: usize, text: &str) -> Res<()> {
        self.length += text.chars().count();
        if self.length > MAX_OUTPUT {
            return fail(
                line,
                format!("The finished message is longer than {MAX_OUTPUT} characters."),
            );
        }
        self.out.push_str(text);
        Ok(())
    }

    /// The data always has all its names, null when there is nothing, so an unknown one is a typing mistake.
    fn find(&self, line: usize, path: &str) -> Res<&Value> {
        let mut parts = path.split('.');
        let first = parts.next().unwrap_or_default();
        let local = self.locals.iter().rev().find(|(name, _)| name == first);
        let Some(mut value) = local.map(|(_, value)| value).or_else(|| self.data.get(first)) else {
            return fail(line, format!("There is no `{first}`."));
        };
        for part in parts {
            value = match value {
                Value::Null => value,
                _ => match value.get(part) {
                    Some(inner) => inner,
                    None => return fail(line, format!("There is no `{part}` in `{path}`.")),
                },
            };
        }
        Ok(value)
    }

    fn value<'a>(&'a self, line: usize, operand: &'a Operand) -> Res<&'a Value> {
        match operand {
            Operand::Path(path) => self.find(line, path),
            Operand::Literal(value) => Ok(value),
        }
    }

    /// Text is escaped for the inside of a JSON string, so no place name can break the message.
    fn printed(&self, line: usize, operand: &Operand, filters: &[Filter]) -> Res<String> {
        let mut value = self.value(line, operand)?.clone();
        for filter in filters {
            value = match (filter, value) {
                (Filter::Json, value) => return Ok(value.to_string()),
                (Filter::Upper, Value::String(text)) => text.to_uppercase().into(),
                (Filter::Lower, Value::String(text)) => text.to_lowercase().into(),
                (Filter::Round, Value::Number(n)) => (n.as_f64().unwrap_or_default().round() as i64).into(),
                (_, other) => other,
            };
        }
        Ok(match value {
            Value::Null => String::new(),
            Value::String(text) => {
                let quoted = Value::String(text).to_string();
                quoted.get(1..quoted.len() - 1).unwrap_or_default().to_string()
            }
            Value::Array(_) | Value::Object(_) => {
                return fail(
                    line,
                    "This holds several values. Use `for`, a name after a dot, or `| json`.",
                );
            }
            simple => simple.to_string(),
        })
    }

    fn holds(&self, line: usize, condition: &Condition) -> Res<bool> {
        // everything is looked up, so a wrong name shows even where it does not matter this time
        let mut any = false;
        for group in &condition.0 {
            let mut all = true;
            for test in group {
                let left = self.value(line, &test.left)?;
                let result = match &test.right {
                    None => truthy(left),
                    Some((sign, right)) => compare(left, sign, self.value(line, right)?),
                };
                all &= result != test.not;
            }
            any |= all;
        }
        Ok(any)
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

/// Numbers with numbers and text with text. Nothing is larger or smaller than a missing value.
fn compare(a: &Value, sign: &str, b: &Value) -> bool {
    let order = match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64().partial_cmp(&b.as_f64()),
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        _ if a == b => return matches!(sign, "=="),
        _ => None,
    };
    match sign {
        "==" => order.is_some_and(|o| o.is_eq()),
        "!=" => order.is_none_or(|o| o.is_ne()),
        ">=" => order.is_some_and(|o| o.is_ge()),
        "<=" => order.is_some_and(|o| o.is_le()),
        ">" => order.is_some_and(|o| o.is_gt()),
        "<" => order.is_some_and(|o| o.is_lt()),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
