//! Kiln syntax extensions for .luaux. Shared with the project-local LuauX editor.
use full_moon::{
    ast::{
        self,
        luau::{ConstAssignment, IfExpression},
    },
    node::Node as AstNode,
    tokenizer::Symbol,
    visitors::Visitor,
};
use luaux::{
    CompileError, Token, TokenKind,
    lexer::Lexer,
    markup::{self, Attribute, AttributeValue, Child, Node},
    markup_scan::Scanner,
};
use std::{borrow::Cow, collections::HashMap};

#[derive(Clone, Copy)]
struct Edit<'e> {
    start: usize,
    end: usize,
    text: &'e str,
    origin: Option<usize>,
}

impl<'e> Edit<'e> {
    fn new(start: usize, end: usize, text: &'e str) -> Self {
        Self {
            start,
            end,
            text,
            origin: None,
        }
    }
    fn insert(at: usize, text: &'e str) -> Self {
        Self::new(at, at, text)
    }
}

pub struct Lowered<'a> {
    pub text: Cow<'a, str>,
    // (input offset, output offset, byte length) of unchanged spans.
    pub runs: Vec<(usize, usize, usize)>,
}

impl<'a> Lowered<'a> {
    fn apply(src: &'a str, mut edits: Vec<Edit<'_>>) -> Self {
        if edits.is_empty() {
            return Self {
                text: Cow::Borrowed(src),
                runs: vec![],
            };
        }
        edits.sort_by_key(|e| (e.start, e.end));
        let mut out = String::with_capacity(src.len());
        let mut runs = Vec::new();
        let mut cursor = 0;
        for e in edits {
            runs.push((cursor, out.len(), e.start - cursor));
            out.push_str(&src[cursor..e.start]);
            if let Some(input) = e.origin {
                runs.push((input, out.len(), e.text.len()));
            }
            out.push_str(e.text);
            cursor = e.end;
        }
        runs.push((cursor, out.len(), src.len() - cursor));
        out.push_str(&src[cursor..]);
        Self {
            text: Cow::Owned(out),
            runs,
        }
    }

    pub fn original(&self, pos: usize) -> usize {
        let i = self.runs.partition_point(|&(_, out, _)| out <= pos);
        if i == 0 {
            return pos;
        }
        let (input, out, len) = self.runs[i - 1];
        input + (pos - out).min(len)
    }

    pub fn remap(&self, mut e: CompileError) -> CompileError {
        let start = self.original(e.offset);
        e.length = self.original(e.offset + e.length).saturating_sub(start);
        e.offset = start;
        e
    }
}

fn error(offset: usize, message: impl Into<String>) -> CompileError {
    CompileError {
        offset,
        length: 1,
        message: message.into(),
        help: None,
    }
}

pub fn lower(src: &str) -> Result<Lowered<'_>, CompileError> {
    let mut edits = Vec::new();
    let mut markup = Vec::new();
    let mut objects = Vec::new();
    region(src, 0, false, &mut edits, &mut markup, &mut objects)?;
    if src.contains("const") {
        markup.extend_from_slice(&edits);
        let probe = Lowered::apply(src, markup);
        for start in crate::declarations::check(&probe.text).map_err(|e| probe.remap(e))? {
            let start = probe.original(start);
            edits.push(Edit::new(start, start + 5, "local"));
        }
    }
    if objects.is_empty() {
        return Ok(Lowered::apply(src, edits));
    }
    Ok(emit_objects(src, edits, objects))
}

// Object patterns look like ordinary multiple declarations to both AST
// passes. Only after checking scope and const writes do we move the bindings
// after their initializer, evaluating that expression exactly once.
struct Object {
    start: usize,
    end: usize,
    fields: Vec<(Token, Token)>, // property, binding
    commas: Vec<Token>,
}

fn emit_objects<'a>(src: &'a str, edits: Vec<Edit<'static>>, objects: Vec<Object>) -> Lowered<'a> {
    let mut prefix = "__kiln".to_owned();
    while src.contains(&prefix) {
        prefix.push('_');
    }
    let temps: Vec<_> = (0..objects.len()).map(|i| format!("{prefix}{i}")).collect();
    let mut edits: Vec<Edit<'_>> = edits;
    for (obj, temp) in objects.iter().zip(&temps) {
        for token in &obj.commas {
            edits.push(Edit::new(token.start, token.end, ""));
        }
        for (i, (_, binding)) in obj.fields.iter().enumerate() {
            edits.push(Edit::new(
                binding.start,
                binding.end,
                if i == 0 { temp } else { "" },
            ));
        }
        // These follow any generated arrow ends at the same offset.
        let at = obj.end;
        edits.push(Edit::insert(at, "; local "));
        for (i, (_, binding)) in obj.fields.iter().enumerate() {
            if i > 0 {
                edits.push(Edit::insert(at, ", "));
            }
            edits.push(Edit {
                origin: Some(binding.start),
                ..Edit::insert(at, binding.text(src))
            });
        }
        edits.push(Edit::insert(at, " = "));
        for (i, (key, _)) in obj.fields.iter().enumerate() {
            if i > 0 {
                edits.push(Edit::insert(at, ", "));
            }
            edits.push(Edit::insert(at, temp));
            edits.push(Edit::insert(at, "."));
            edits.push(Edit::insert(at, key.text(src)));
        }
    }
    Lowered::apply(src, edits)
}

// An if-expression's final branch consumes exactly one Luau expression. Use
// the existing Luau parser to find its end, including nested calls, operators,
// conditionals and trailing comments. The probe is never emitted.
struct Bodies<'a> {
    probe: &'a Lowered<'a>,
    ends: HashMap<usize, usize>,
    assignments: HashMap<usize, (usize, usize)>,
}

impl Visitor for Bodies<'_> {
    fn visit_local_assignment(&mut self, node: &ast::LocalAssignment) {
        self.assignment(node, node.expressions().len());
    }
    fn visit_const_assignment(&mut self, node: &ConstAssignment) {
        self.assignment(node, node.expressions().len());
    }
    fn visit_if_expression(&mut self, node: &IfExpression) {
        if let Some((start, end)) = node.range() {
            self.ends.insert(
                self.probe.original(start.bytes()),
                self.probe.original(end.bytes()),
            );
        }
    }
}

impl Bodies<'_> {
    fn assignment(&mut self, node: &impl AstNode, count: usize) {
        if let Some((start, end)) = node.range() {
            self.assignments.insert(
                self.probe.original(start.bytes()),
                (self.probe.original(end.bytes()), count),
            );
        }
    }
}

fn object_pattern(
    src: &str,
    base: usize,
    keyword: Token,
    pattern: &[Token],
    rewrite: &mut impl FnMut(Edit<'static>),
) -> Result<Object, CompileError> {
    let open = pattern[0];
    let last = pattern.len() - 1;
    let mut fields = Vec::new();
    let mut commas = Vec::new();
    let mut names = std::collections::HashSet::new();
    let name = |token: Token| {
        if token.kind == TokenKind::Name
            && Symbol::from_str(token.text(src), full_moon::LuaVersion::luau()).is_none()
        {
            Ok(Token {
                start: base + token.start,
                end: base + token.end,
                ..token
            })
        } else {
            Err(error(
                base + token.start,
                "expected a name in object binding",
            ))
        }
    };
    let mut remove = |token: Token| rewrite(Edit::new(token.start, token.end, ""));
    let mut i = 1;
    while i < last {
        let key = name(pattern[i])?;
        i += 1;
        let binding = if pattern[i].text(src) == ":" {
            remove(pattern[i - 1]);
            remove(pattern[i]);
            i += 1;
            let alias = name(pattern[i])?;
            i += 1;
            alias
        } else {
            key
        };
        let text = pattern[i - 1].text(src);
        if !names.insert(text) {
            return Err(error(binding.start, format!("duplicate binding '{text}'")));
        }
        fields.push((key, binding));
        if i == last {
            break;
        }
        let comma = pattern[i];
        if comma.text(src) != "," {
            return Err(error(base + comma.start, "expected ',' between fields"));
        }
        i += 1;
        if i == last {
            remove(comma);
        } else {
            commas.push(Token {
                start: base + comma.start,
                end: base + comma.end,
                ..comma
            });
        }
    }
    if fields.is_empty() {
        return Err(error(
            base + open.start,
            "expected at least one field in object binding",
        ));
    }
    remove(pattern[last]);
    rewrite(Edit::new(
        open.start,
        open.end,
        if keyword.end == open.start { " " } else { "" },
    ));
    Ok(Object {
        start: keyword.start,
        end: 0,
        fields,
        commas,
    })
}

// Hooks return Luau multiple values. Only the binding list changes, so the
// initializer executes once and keeps all of its results and inferred types.
fn destructure(
    src: &str,
    base: usize,
    pattern: &[Token],
    keyword_end: usize,
    rewrite: &mut impl FnMut(Edit<'static>),
) -> Result<(), CompileError> {
    let open = pattern[0];
    let close = pattern[pattern.len() - 1];
    let mut want_name = true;
    let mut names = std::collections::HashSet::new();
    for token in &pattern[1..pattern.len() - 1] {
        let text = token.text(src);
        if text == "," {
            if want_name {
                rewrite(Edit::insert(token.start, "_"));
            }
            if token.start == pattern[pattern.len() - 2].start {
                rewrite(Edit::new(token.start, token.end, ""));
            }
            want_name = true;
        } else if want_name
            && token.kind == TokenKind::Name
            && Symbol::from_str(text, full_moon::LuaVersion::luau()).is_none()
        {
            if !names.insert(text) && text != "_" {
                return Err(error(
                    base + token.start,
                    format!("duplicate binding '{text}'"),
                ));
            }
            want_name = false;
        } else {
            return Err(error(
                base + token.start,
                if want_name {
                    "expected a binding name"
                } else {
                    "expected ',' between bindings"
                },
            ));
        }
    }
    if names.is_empty() {
        return Err(error(
            base + open.start,
            "expected at least one name in binding pattern",
        ));
    }
    rewrite(Edit::new(
        open.start,
        open.end,
        if keyword_end == open.start { " " } else { "" },
    ));
    rewrite(Edit::new(close.start, close.end, ""));
    Ok(())
}

fn region(
    src: &str,
    base: usize,
    hole: bool,
    edits: &mut Vec<Edit<'static>>,
    markup: &mut Vec<Edit<'static>>,
    objects: &mut Vec<Object>,
) -> Result<(), CompileError> {
    if !src.contains("=>") && !src.contains("let") && !src.contains("const") && !hole {
        return Ok(());
    }
    let mut lexer = Lexer::new(src);
    let mut scanner = Scanner::new(src);
    let mut tokens: Vec<Token> = Vec::new();
    let mut probe = Vec::new();
    let mut pairs = HashMap::new();
    let mut stack = Vec::new();
    let mut arrows = Vec::new();
    while let Some(token) = lexer.next_token() {
        let mut token = token.map_err(|e| error(base + e.offset, e.message))?;
        if token.is_trivia() {
            continue;
        }
        if scanner.feed(token, &lexer) {
            let (node, end) = markup::parse_node(src, token.start)
                .map_err(|e| error(base + e.offset, e.message))?;
            // A disposable table keeps every expression in its original lexical
            // scope while hiding JSX text and tags from the Luau binding pass.
            let mut cursor = token.start;
            holes(&node, &mut |span, expr| {
                let open = span.start + src[span.start..span.end].find('{').unwrap() + 1;
                let start = src.len() - src[open..].trim_start().len();
                markup.push(Edit::new(
                    base + cursor,
                    base + start,
                    if cursor == token.start { "{ (" } else { "), (" },
                ));
                region(expr, base + start, true, edits, markup, objects)?;
                cursor = start + expr.len();
                Ok(())
            })?;
            markup.push(Edit::new(
                base + cursor,
                base + end,
                if cursor == token.start { "{}" } else { ") }" },
            ));
            probe.push(Edit::new(token.start, end, "nil"));
            lexer.seek(end);
            scanner.note_luaux_region();
            token.end = end;
        }
        match token.text(src) {
            "(" | "{" | "[" => stack.push(tokens.len()),
            ")" | "}" | "]" => {
                if let Some(open) = stack.pop() {
                    pairs.insert(open, tokens.len());
                    pairs.insert(tokens.len(), open);
                }
            }
            "=" if src[token.end..].starts_with('>') => {
                token.end += 1;
                lexer.seek(token.end);
                arrows.push(tokens.len());
            }
            _ => {}
        }
        tokens.push(token);
    }
    // The arrow parser and final emission must see the same declarations.
    let mut rewrite = |edit: Edit<'static>| {
        probe.push(edit);
        edits.push(Edit {
            start: base + edit.start,
            end: base + edit.end,
            ..edit
        });
    };
    let mut patterns = Vec::new();
    let mut padding = Vec::new();
    for (i, pair) in tokens.windows(2).enumerate() {
        let keyword = pair[0].text(src);
        if !matches!(keyword, "let" | "const")
            || src[pair[0].end..pair[1].start].contains('\n')
            || (i > 0
                && matches!(
                    tokens[i - 1].text(src),
                    "." | ":" | "local" | "function" | "const" | "for" | ","
                ))
        {
            continue;
        }
        if pair[1].text(src) == "{" {
            let Some(&close) = pairs.get(&(i + 1)) else {
                return Err(error(base + pair[1].start, "unclosed object binding"));
            };
            // Preserve ordinary Luau calls such as let { value = true }.
            if tokens[close].text(src) != "}"
                || !tokens.get(close + 1).is_some_and(|t| t.text(src) == "=")
            {
                continue;
            }
            let obj = object_pattern(src, base, pair[0], &tokens[i + 1..=close], &mut rewrite)?;
            // Luau checks the arity of const declarations during parsing.
            // Pad only the probes, leaving the real initializer unchanged.
            for _ in 1..obj.fields.len() {
                let at = tokens[close + 1].end;
                padding.push(Edit::insert(at, " nil, "));
                markup.push(Edit::insert(base + at, " nil, "));
            }
            patterns.push(obj);
        } else if pair[1].text(src) == "[" {
            let Some(&close) = pairs.get(&(i + 1)) else {
                return Err(error(base + pair[1].start, "unclosed binding pattern"));
            };
            let pattern = &tokens[i + 1..=close];
            // With no space after the keyword, require a comma in the first
            // binding slot. Expressions such as let[f(a, b)] are subscripts.
            let attached = pair[0].end == pair[1].start;
            let starts_list =
                pattern[1].text(src) == "," || pattern.get(2).is_some_and(|t| t.text(src) == ",");
            if tokens[close].text(src) != "]"
                || (attached && !starts_list)
                || !tokens.get(close + 1).is_some_and(|t| t.text(src) == "=")
            {
                continue;
            }
            destructure(src, base, pattern, pair[0].end, &mut rewrite)?;
        } else if pair[1].kind != TokenKind::Name
            || !matches!(
                Symbol::from_str(pair[1].text(src), full_moon::LuaVersion::luau()),
                None | Some(Symbol::Function)
            )
        {
            continue;
        }
        if keyword == "let" {
            rewrite(Edit::new(pair[0].start, pair[0].end, "local"));
        }
    }
    if arrows.is_empty() && patterns.is_empty() {
        return Ok(());
    }
    probe.extend(padding);
    if hole {
        probe.insert(0, Edit::insert(0, "return "));
    }
    let mut expressions = Vec::new();
    let mut output = Vec::new();
    for i in arrows {
        let arrow = tokens[i];
        let invalid = || error(base + arrow.start, "expected parameters before '=>'");
        let prev = i.checked_sub(1).ok_or_else(invalid)?;
        let single = tokens[prev].kind == TokenKind::Name;
        let start = if single {
            tokens[prev].start
        } else {
            let open = *pairs.get(&prev).ok_or_else(invalid)?;
            if tokens[prev].text(src) != ")" || tokens[open].text(src) != "(" {
                return Err(invalid());
            }
            tokens[open].start
        };
        let body = tokens
            .get(i + 1)
            .filter(|t| !matches!(t.text(src), "," | ";" | ")" | "}" | "]" | "end"))
            .ok_or_else(|| {
                error(
                    base + arrow.start,
                    "expected an expression or block after '=>'",
                )
            })?;
        let block = body.text(src) == "{";
        if !block {
            probe.push(Edit::insert(start, " if true then "));
            expressions.push(start);
        }
        let head = Edit::insert(start, if single { " function(" } else { " function" });
        output.push(head);
        probe.push(head);
        if single {
            let close = Edit::insert(tokens[prev].end, ")");
            probe.push(close);
            output.push(close);
        }
        let operator = Edit::new(arrow.start, arrow.end, if block { " " } else { " return " });
        output.push(operator);
        if block {
            let close = *pairs
                .get(&(i + 1))
                .ok_or_else(|| error(base + body.start, "unclosed arrow block"))?;
            if tokens[close].text(src) != "}" {
                return Err(error(base + body.start, "expected '}' after arrow block"));
            }
            let braces = [
                Edit::new(body.start, body.end, " "),
                Edit::new(tokens[close].start, tokens[close].end, " end "),
            ];
            output.extend(braces);
            probe.push(operator);
            probe.extend(braces);
        } else {
            probe.push(Edit {
                text: " end else ",
                ..operator
            });
        }
    }
    let probe = Lowered::apply(src, probe);
    let ast = full_moon::parse_fallible(&probe.text, full_moon::LuaVersion::luau());
    if let Some(e) = ast.errors().first() {
        return Err(error(
            base + probe.original(e.range().0.bytes()),
            e.error_message(),
        ));
    }
    if !expressions.is_empty() || !patterns.is_empty() {
        let mut bodies = Bodies {
            probe: &probe,
            ends: HashMap::new(),
            assignments: HashMap::new(),
        };
        bodies.visit_ast(ast.ast());
        for mut obj in patterns {
            let Some(&(end, _)) = bodies
                .assignments
                .get(&obj.start)
                .filter(|(_, count)| *count == obj.fields.len())
            else {
                return Err(error(
                    base + obj.start,
                    "object binding requires one initializer",
                ));
            };
            obj.end = base + end;
            objects.push(obj);
        }
        for start in expressions {
            let end = bodies
                .ends
                .get(&start)
                .ok_or_else(|| error(base + start, "invalid arrow expression"))?;
            output.push(Edit::insert(*end, " end"));
        }
    }
    edits.extend(output.into_iter().map(|e| Edit {
        start: base + e.start,
        end: base + e.end,
        ..e
    }));
    Ok(())
}

// Only expression holes are code. Leave raw JSX text, quoted attributes,
// comments and literal strings alone, even if they contain arrow examples.
fn holes(
    node: &Node,
    visit: &mut impl FnMut(markup::Span, &str) -> Result<(), CompileError>,
) -> Result<(), CompileError> {
    let children = match node {
        Node::Element(el) => {
            for attr in &el.attributes {
                match attr {
                    Attribute::Named {
                        value: AttributeValue::Expression(expression),
                        span,
                        ..
                    }
                    | Attribute::Spread { expression, span }
                    | Attribute::Inferred { expression, span } => visit(*span, expression)?,
                    _ => {}
                }
            }
            &el.children
        }
        Node::Fragment(f) => &f.children,
    };
    for child in children {
        match child {
            Child::Node(node) => holes(node, visit)?,
            Child::Expression { span, expression } => visit(*span, expression)?,
            _ => {}
        }
    }
    Ok(())
}
