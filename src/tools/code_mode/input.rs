use oxc::allocator::Allocator;
use oxc::ast::ast::{CallExpression, Expression, ObjectPropertyKind, Statement};
use oxc::ast::{AstKind, Comment};
use oxc::parser::{ParseOptions, Parser};
use oxc::semantic::{AstNode, AstNodes, Semantic, SemanticBuilder};
use oxc::span::SourceType;
use oxc::syntax::operator::UnaryOperator;
use serde_json::{Map, Number, Value};

#[derive(Debug)]
pub(crate) struct ProgramInput {
    pub(crate) options: ProgramOptions,
    pub(crate) references: Vec<LiteralReference>,
}

use rustx_code_mode_protocol::ScriptOptions as ProgramOptions;

#[derive(Debug, PartialEq)]
pub(crate) struct LiteralReference {
    pub(crate) chain: Vec<String>,
    pub(crate) arguments: Option<Value>,
}

const PREFIX: &str = "async function program() {\"use strict\";\n";
const SUFFIX: &str = "\n}";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub(crate) fn parse(code: &str) -> Result<ProgramInput, String> {
    if code.trim().is_empty() {
        return Err("Expected nonempty JavaScript source".into());
    }
    let source = format!("{PREFIX}{code}{SUFFIX}");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source, SourceType::script())
        .with_options(ParseOptions {
            parse_regular_expression: true,
            preserve_parens: false,
            ..ParseOptions::default()
        })
        .parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        let offset = error
            .labels
            .first()
            .map_or(PREFIX.len(), |label| label.offset() as usize);
        return Err(format!(
            "JavaScript syntax error: {error}\n{}\nNo tool calls were made.",
            location(code, offset)
        ));
    }
    if parsed.program.body.len() != 1 {
        return Err("Expected the body of one async JavaScript function".into());
    }
    let options = options(&source, &parsed.program.comments)?;
    let checked = SemanticBuilder::new_compiler()
        .with_build_nodes(true)
        .build(&parsed.program);
    if let Some(error) = checked.diagnostics.errors().next() {
        let offset = error
            .labels
            .first()
            .map_or(PREFIX.len(), |label| label.offset() as usize);
        return Err(format!(
            "JavaScript syntax error: {error}\n{}\nNo tool calls were made.",
            location(code, offset)
        ));
    }
    let nodes = checked.semantic.nodes();
    check_helpers(code, &checked.semantic)?;
    let references = nodes
        .iter()
        .filter_map(|node| reference(nodes, node))
        .collect();
    Ok(ProgramInput {
        options,
        references,
    })
}

fn check_helpers(code: &str, semantic: &Semantic<'_>) -> Result<(), String> {
    // Only reject direct calls in the straight-line part of the outer body.
    // The worker diagnoses conditional calls and nested functions if they run.
    let Some(AstKind::FunctionBody(body)) = semantic
        .nodes()
        .iter()
        .map(AstNode::kind)
        .find(|kind| matches!(kind, AstKind::FunctionBody(_)))
    else {
        return Ok(());
    };
    let dynamic_emit = semantic
        .scoping()
        .root_unresolved_references()
        .contains_key("globalThis");
    let mut problems = Vec::new();
    let mut returned = false;
    for statement in &body.statements {
        if returned {
            break;
        }
        let expr = match statement {
            Statement::ExpressionStatement(stmt) => &stmt.expression,
            Statement::VariableDeclaration(decl) => {
                let [binding] = decl.declarations.as_slice() else {
                    continue;
                };
                let Some(expr) = &binding.init else { continue };
                expr
            }
            Statement::ReturnStatement(stmt) => {
                returned = true;
                let Some(expr) = &stmt.argument else { break };
                expr
            }
            Statement::EmptyStatement(_) | Statement::FunctionDeclaration(_) => continue,
            _ => break,
        };
        let expr = match expr {
            Expression::AwaitExpression(awaited) => &awaited.argument,
            other => other,
        };
        let Expression::CallExpression(call) = expr else {
            continue;
        };
        if matches!(&call.callee, Expression::Identifier(id) if id.name == "exit") {
            break;
        }
        let Some(hint) = helper_hint(call, semantic, dynamic_emit) else {
            continue;
        };
        problems.push(format!(
            "{}\n{hint}",
            location(code, call.span.start as usize)
        ));
        if problems.len() == 4 {
            break;
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "Script failed before execution. No tool calls were made.\n{}",
            problems.join("\n")
        ));
    }
    Ok(())
}

fn helper_hint(
    call: &CallExpression<'_>,
    semantic: &Semantic<'_>,
    dynamic_emit: bool,
) -> Option<&'static str> {
    if call.optional {
        return None;
    }
    Some(match &call.callee {
        Expression::Identifier(id) if semantic.is_unresolved_reference(id.node_id()) => {
            match id.name.as_str() {
                "emit" if !dynamic_emit => "emit() is undefined. Use text(value) or return value.",
                "ALL_TOOLS" => "ALL_TOOLS is an array. Use return ALL_TOOLS without parentheses.",
                _ => return None,
            }
        }
        callee => {
            let member = callee.get_member_expr()?;
            let object = match member.object() {
                Expression::AwaitExpression(expr) => &expr.argument,
                other => other,
            };
            let Expression::CallExpression(base) = object else {
                return None;
            };
            let Expression::Identifier(id) = &base.callee else {
                return None;
            };
            if id.name != "api" || !semantic.is_unresolved_reference(id.node_id()) {
                return None;
            }
            let property = member.static_property_name()?;
            match property.as_str().unwrap_or_default() {
                "searchTools" => {
                    "api() resolves to documentation text. Use const hits = await searchTools(query); return hits; Avoid naming the result tools because it hides the global tools object."
                }
                "ALL_TOOLS" => {
                    "ALL_TOOLS is a global array. Use return ALL_TOOLS or return await api() for the overview."
                }
                "describeTool" => "Use return await describeTool(name) directly.",
                "describeNamespace" => "Use return await describeNamespace(name) directly.",
                _ => return None,
            }
        }
    })
}

fn location(code: &str, offset: usize) -> String {
    let offset = code.floor_char_boundary(offset.saturating_sub(PREFIX.len()).min(code.len()));
    let before = &code[..offset];
    let breaks = ['\n', '\r', '\u{2028}', '\u{2029}'];
    let line = before.matches(breaks).count() - before.matches("\r\n").count() + 1;
    let start = before
        .rsplit_once(breaks)
        .map_or(0, |(_, tail)| offset - tail.len());
    let column = before[start..].chars().count() + 1;
    let snippet = code[start..].split(breaks).next().unwrap_or_default();
    let snippet = &snippet[..snippet.floor_char_boundary(160.min(snippet.len()))];
    format!("codemode.js:{line}:{column}  {snippet}")
}

fn options(source: &str, comments: &[Comment]) -> Result<ProgramOptions, String> {
    for comment in comments.iter().filter(|comment| comment.is_line()) {
        let line = comment.span.source_text(source);
        if !line
            .strip_prefix("//")
            .is_some_and(|text| text.trim_start().starts_with("@options"))
        {
            continue;
        }
        let before = &source[PREFIX.len()..comment.span.start as usize];
        if !before.trim_matches([' ', '\t']).is_empty() {
            return Err("// @options: must be the first line of the input".into());
        }
        if !line.starts_with("// @options:") {
            return Err("Expected // @options: followed by a JSON object".into());
        }
    }
    rustx_code_mode_protocol::parse_options(&source[PREFIX.len()..source.len() - SUFFIX.len()])
        .map_err(|reason| format!("@options: {reason}"))
}

fn reference(nodes: &AstNodes<'_>, node: &AstNode<'_>) -> Option<LiteralReference> {
    if !matches!(node.kind(), AstKind::IdentifierReference(id) if id.name == "tools") {
        return None;
    }
    let mut id = node.id();
    let mut chain = Vec::new();
    let mut arguments = None;
    for parent in nodes.ancestors(id) {
        match parent.kind() {
            AstKind::StaticMemberExpression(member) if member.object.node_id() == id => {
                chain.push(member.property.name.to_string());
            }
            AstKind::ComputedMemberExpression(member) if member.object.node_id() == id => {
                chain.push(string_literal(&member.expression)?.to_owned());
            }
            AstKind::ChainExpression(_) => {}
            AstKind::CallExpression(call) if call.callee.node_id() == id => {
                if let [argument] = call.arguments.as_slice() {
                    arguments = argument.as_expression().and_then(|expr| literal(expr, 0));
                }
                break;
            }
            _ => break,
        }
        id = parent.id();
    }
    (!chain.is_empty()).then_some(LiteralReference { chain, arguments })
}

fn string_literal<'a>(expr: &Expression<'a>) -> Option<&'a str> {
    match expr {
        Expression::StringLiteral(string) => string.value.as_str(),
        Expression::TemplateLiteral(template) => template.single_quasi()?.as_str(),
        _ => None,
    }
}

fn literal(expr: &Expression<'_>, depth: usize) -> Option<Value> {
    if depth > 64 {
        return None;
    }
    match expr {
        Expression::NullLiteral(_) => Some(Value::Null),
        Expression::BooleanLiteral(boolean) => Some(Value::Bool(boolean.value)),
        Expression::NumericLiteral(number) => number_literal(number.value),
        Expression::UnaryExpression(unary) if unary.operator == UnaryOperator::UnaryNegation => {
            let Expression::NumericLiteral(number) = &unary.argument else {
                return None;
            };
            number_literal(-number.value)
        }
        Expression::ArrayExpression(array) => array
            .elements
            .iter()
            .map(|element| literal(element.as_expression()?, depth + 1))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        Expression::ObjectExpression(object) => {
            let mut fields = Map::new();
            for property in &object.properties {
                let ObjectPropertyKind::ObjectProperty(property) = property else {
                    return None;
                };
                let name = property.key.literal_name()?;
                let key = name.as_str()?;
                if key == "__proto__" {
                    return None;
                }
                fields.insert(key.to_owned(), literal(&property.value, depth + 1)?);
            }
            Some(Value::Object(fields))
        }
        _ => Some(Value::String(string_literal(expr)?.to_owned())),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn number_literal(number: f64) -> Option<Value> {
    if number.fract() == 0.0 && !(number == 0.0 && number.is_sign_negative()) {
        return (number.abs() <= MAX_SAFE_INTEGER).then_some(Value::from(number as i64));
    }
    Number::from_f64(number).map(Value::Number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catches_discovery_and_output_errors_before_dispatch() {
        let error = parse("// @options: {}\nconst tools = await api().searchTools('web');\nconst all = await api().ALL_TOOLS();\nemit(all);").unwrap_err();
        for hint in [
            "codemode.js:2:21",
            "await searchTools(query)",
            "return ALL_TOOLS",
            "text(value)",
            "No tool calls were made",
        ] {
            assert!(error.contains(hint), "{error}");
        }
        parse("const out = await tools.read({}); out.forEach(x => emit(x));").unwrap();
        parse("const emit = text; emit(1); const api = () => ({searchTools(){}}); api().searchTools();").unwrap();
        parse("text('emit(1)'); // api().ALL_TOOLS()").unwrap();
        assert!(
            parse("text(1);\nconst n = ;")
                .unwrap_err()
                .contains("codemode.js:2:")
        );
    }

    #[test]
    fn helper_checks_preserve_runtime_guards_and_cover_literal_members() {
        for code in [
            "if (false) emit(1); return 42;",
            "function unused() { emit(1); } return 42;",
            "return 42; emit(1);",
            "return 42; api().searchTools('web');",
            "exit(); emit(1);",
            "globalThis.emit = text; emit(23)",
            "if (typeof emit === 'function') emit(42); else text(42)",
            "return api().searchTools?.('web') ?? 'fallback'",
        ] {
            parse(code).unwrap();
        }
        for code in [
            "await tools.write({}); api()['searchTools']('web')",
            "await tools.write({}); (await api()).searchTools('web')",
        ] {
            assert!(
                parse(code)
                    .unwrap_err()
                    .contains("await searchTools(query)")
            );
        }
        for newline in ["\r", "\r\n", "\u{2028}", "\u{2029}"] {
            assert!(
                parse(&format!("text(1);{newline}const a=;"))
                    .unwrap_err()
                    .contains("codemode.js:2:9")
            );
        }
    }

    #[test]
    fn reads_whole_chains_and_one_literal_argument_even_in_dead_code() {
        let input = parse(
            r#"
            if (false) await tools.write({path: 'PLAN.md', content: "ok"});
            const result = await (tools["\u0072ead"])({path: `a\nb`});
            return await tools?.['server-name'].ns[`run`]?.({
                "data": [false, null, -5, 0.25, {nested: true}],
            });
        "#,
        )
        .unwrap();
        assert_eq!(
            input.references,
            [
                LiteralReference {
                    chain: vec!["write".into()],
                    arguments: Some(json!({"path":"PLAN.md", "content":"ok"})),
                },
                LiteralReference {
                    chain: vec!["read".into()],
                    arguments: Some(json!({"path":"a\nb"})),
                },
                LiteralReference {
                    chain: vec!["server-name".into(), "ns".into(), "run".into()],
                    arguments: Some(json!({"data":[false, null, -5, 0.25, {"nested":true}]})),
                },
            ]
        );
    }

    #[test]
    fn ignores_text_and_dynamic_targets_but_visits_real_nested_references() {
        let input = parse(
            r#"
            // tools.write({})
            /* tools["edit"]({}) */
            const name = 'tools.write()', alias = tools;
            /tools.write\(\)/.test(name);
            other.tools.write({}); alias.write({}); tools[name]({});
            tools.ns[name].write({}); tools['w' + 'rite']({});
            const f = tools.bash; f({command: 'pwd'});
            return `tools.edit() ${await tools.read({path: await tools.lookup({})})}`;
        "#,
        )
        .unwrap();
        assert_eq!(
            input.references,
            [
                LiteralReference {
                    chain: vec!["bash".into()],
                    arguments: None
                },
                LiteralReference {
                    chain: vec!["read".into()],
                    arguments: None
                },
                LiteralReference {
                    chain: vec!["lookup".into()],
                    arguments: Some(json!({}))
                },
            ]
        );
    }

    #[test]
    fn never_uses_partial_or_computed_arguments_for_an_exception() {
        for args in [
            "",
            "arg",
            "...args",
            "{}, {}",
            "{path}",
            "{path: load('key')}",
            "{path: 'PLAN.md', ...more}",
            "{['path']: 'PLAN.md'}",
            "{path: `PLAN.${ext}`}",
            "{path: 'PLAN' + '.md'}",
            "{get path() {return 'PLAN.md'}}",
            "{__proto__: null}",
            "{path: 'PLAN.md', data: [1,,3]}",
            "{data: [1, ...rest]}",
            "{data: 9007199254740993}",
        ] {
            let input = parse(&format!("tools['write']({args})")).unwrap();
            assert_eq!(
                input.references,
                [LiteralReference {
                    chain: vec!["write".into()],
                    arguments: None,
                }],
                "{args}"
            );
        }
    }

    #[test]
    fn rejects_invalid_strict_async_function_bodies() {
        for code in [
            "  ",
            "return await tools.read(",
            "let x; let x;",
            "with ({}) {}",
            "return 1; }; text('outside'); async function injected() {",
        ] {
            assert!(parse(code).is_err(), "{code}");
        }
    }

    #[test]
    fn validates_first_line_options_without_scanning_string_contents() {
        let defaults = parse("return `\n// @options: bad\n`;").unwrap().options;
        assert_eq!(defaults.timeout, None);
        assert_eq!(defaults.max_output_tokens, 10_000);
        let options = parse(concat!(
            " \t// @options: {\"max_output_tokens\": 0, \"timeout_seconds\": 1.001}\r\n",
            "return await tools.read({});",
        ))
        .unwrap()
        .options;
        assert_eq!(
            options.timeout,
            Some(std::time::Duration::from_millis(1001))
        );
        assert_eq!(options.max_output_tokens, 0);
    }

    #[test]
    fn rejects_malformed_misplaced_and_unsupported_options() {
        for code in [
            "// @options: {}",
            "// @options {}\nreturn 1",
            "\n// @options: {}\nreturn 1",
            "// @options: {}\n// @options: {}\nreturn 1",
            "tools.read({}); // @options: {}",
            "await tools.write({});\n// @options: {}",
        ] {
            assert!(parse(code).unwrap_err().contains("@options"), "{code}");
        }
        for raw in [
            "",
            "{",
            "null",
            "[]",
            r#"{"options": {}}"#,
            r#"{"timeout_seconds": null}"#,
            r#"{"timeout_seconds": 0}"#,
            r#"{"timeout_seconds": 2147483.648}"#,
            r#"{"timeout_seconds": 1.0001}"#,
            r#"{"timeout_ms": 1000}"#,
            r#"{"max_output_tokens": -1}"#,
            r#"{"max_output_tokens": 9007199254740992}"#,
            r#"{"max_output_tokens": "2"}"#,
        ] {
            let code = format!("// @options: {raw}\nawait tools.read({{}})");
            assert!(parse(&code).unwrap_err().contains("@options"), "{raw}");
        }
    }
}
