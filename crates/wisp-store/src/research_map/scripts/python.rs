//! Conservative Python file-use hints. Parse syntax only, without importing
//! packages, opening data, or evaluating expressions in a Python runtime.
use super::Trace;
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::{Node, Parser, Tree};

struct Module {
    path: String,
    text: String,
    tree: Tree,
}

#[derive(Default, Clone)]
struct Scope<'a> {
    values: HashMap<String, String>,
    functions: HashMap<String, (usize, Node<'a>)>,
}

fn text<'a>(module: &'a Module, node: Node<'_>) -> &'a str {
    module.text.get(node.byte_range()).unwrap_or_default()
}

// A tiny expression subset: ordinary quoted strings, bound constants,
// pathlib joins and concatenation. Do not guess values of dynamic names.
fn value(module: &Module, n: Node<'_>, scope: &Scope<'_>, depth: usize) -> Option<String> {
    if depth >= 20 {
        return None;
    }
    let eval = |node| value(module, node, scope, depth + 1);
    let raw = text(module, n);
    let result = match n.kind() {
        "identifier" => scope.values.get(raw)?.clone(),
        "string" => {
            let q = raw.chars().next()?;
            if !matches!(q, '\'' | '"') {
                return None;
            }
            let inner = raw.strip_prefix(q)?.strip_suffix(q)?;
            if inner.contains(['\\', '\n', '\r', q]) {
                return None;
            }
            inner.to_owned()
        }
        "parenthesized_expression" => eval(n.named_child(0)?)?,
        "call"
            if matches!(
                text(module, n.child_by_field_name("function")?),
                "Path" | "pathlib.Path" | "str"
            ) =>
        {
            let args = n.child_by_field_name("arguments")?;
            if args.named_child_count() != 1 {
                return None;
            }
            eval(args.named_child(0)?)?
        }
        "binary_operator" => {
            let left = eval(n.child_by_field_name("left")?)?;
            let right = eval(n.child_by_field_name("right")?)?;
            match text(module, n.child_by_field_name("operator")?) {
                "/" if !right.starts_with('/') => format!("{left}/{right}"),
                "+" => left + &right,
                _ => return None,
            }
        }
        _ => return None,
    };
    (result.len() <= 1024).then_some(result)
}

struct Analysis<'a> {
    modules: &'a [Module],
    trace: Trace,
    remaining: usize,
    imports: HashSet<usize>,
    // Keep the entry script's call site as well as the helper's file I/O.
    call_line: Option<usize>,
}

impl<'a> Analysis<'a> {
    fn import(&mut self, at: usize, n: Node<'a>, scope: &mut Scope<'a>, depth: usize) {
        let module = &self.modules[at];
        let Some(name) = n.child_by_field_name("module_name") else {
            return;
        };
        let name = text(module, name);
        if name.contains('.') || !text(module, n).trim_end().ends_with('*') {
            return;
        }
        let file = format!("{name}.py");
        let dir = module.path.rsplit_once('/').map_or("", |p| p.0);
        let mut candidates = self
            .modules
            .iter()
            .enumerate()
            .filter(|(_, m)| m.path.rsplit('/').next() == Some(&file));
        let Some((first, _)) = candidates.next() else {
            return;
        };
        let target = if candidates.next().is_none() {
            first
        } else {
            let local = format!("{dir}/{file}");
            let Some(index) = self.modules.iter().position(|m| m.path == local) else {
                return;
            };
            index
        };
        if !self.imports.insert(target) {
            return;
        }
        let mut imported = Scope::default();
        self.walk(
            target,
            self.modules[target].tree.root_node(),
            &mut imported,
            depth + 1,
            true,
        );
        scope.values.extend(imported.values);
        scope.functions.extend(imported.functions);
    }

    fn walk(
        &mut self,
        at: usize,
        n: Node<'a>,
        scope: &mut Scope<'a>,
        depth: usize,
        definitions: bool,
    ) {
        if depth > 48 || self.remaining == 0 {
            return;
        }
        self.remaining -= 1;
        let m = &self.modules[at];
        match n.kind() {
            "import_from_statement" => return self.import(at, n, scope, depth),
            "function_definition" => {
                if let Some(name) = n.child_by_field_name("name") {
                    scope.functions.insert(text(m, name).to_owned(), (at, n));
                }
                return;
            }
            "class_definition" | "lambda" | "decorated_definition" | "comment" | "string" => return,
            "assignment" => {
                if let (Some(lhs), Some(rhs)) = (
                    n.child_by_field_name("left"),
                    n.child_by_field_name("right"),
                ) {
                    if !definitions {
                        self.walk(at, rhs, scope, depth + 1, false);
                    }
                    if lhs.kind() == "identifier" {
                        let name = text(m, lhs);
                        let computed = value(m, rhs, scope, 0);
                        scope.values.remove(name);
                        scope.functions.remove(name);
                        if let Some(val) = computed {
                            scope.values.insert(name.into(), val);
                        }
                    }
                }
                return;
            }
            "module" | "expression_statement" => {}
            _ if definitions => return,
            _ => {}
        }
        let mut cursor = n.walk();
        for child in n.named_children(&mut cursor) {
            self.walk(at, child, scope, depth + 1, definitions);
        }
        if n.kind() == "call" {
            self.call(at, n, scope, depth);
        }
    }

    fn call(&mut self, at: usize, n: Node<'a>, scope: &Scope<'a>, depth: usize) {
        let m = &self.modules[at];
        let (Some(func), Some(args)) = (
            n.child_by_field_name("function"),
            n.child_by_field_name("arguments"),
        ) else {
            return;
        };
        let full = text(m, func);
        let arg = |i| args.named_child(i).and_then(|a| value(m, a, scope, 0));
        // Follow an actual helper call, binding only statically known arguments.
        if let Some(&(owner, def)) = scope.functions.get(full) {
            let (Some(params), Some(body)) = (
                def.child_by_field_name("parameters"),
                def.child_by_field_name("body"),
            ) else {
                return;
            };
            if scope.values.len() + scope.functions.len() > 512 {
                return;
            }
            let mut inner = scope.clone();
            let mut cursor = params.walk();
            for (idx, param) in params.named_children(&mut cursor).enumerate() {
                let name = text(
                    &self.modules[owner],
                    param.child_by_field_name("name").unwrap_or(param),
                );
                inner.values.remove(name);
                if let Some(val) = arg(idx) {
                    inner.values.insert(name.into(), val);
                }
            }
            let previous = self.call_line;
            self.call_line.get_or_insert(n.start_position().row + 1);
            self.walk(owner, body, &mut inner, depth + 1, false);
            self.call_line = previous;
            return;
        }
        let method = full.rsplit('.').next().unwrap_or(full);
        let receiver = || {
            func.child_by_field_name("object")
                .and_then(|o| value(m, o, scope, 0))
        };
        let (path, write) = match method {
            "savefig" | "savez" | "savez_compressed" | "savetxt" | "save" | "to_csv"
            | "to_parquet" => (arg(0), true),
            "load" | "load_npz" | "loadtxt" | "read_csv" | "read_table" | "read_parquet"
            | "read" | "imread" => (arg(0), false),
            "write_text" | "write_bytes" => (receiver(), true),
            "read_text" | "read_bytes" => (receiver(), false),
            "open" => {
                let object = receiver();
                let index = usize::from(object.is_none());
                let mode = if let Some(a) = args.named_child(index) {
                    if a.kind() == "keyword_argument"
                        && a.child_by_field_name("name")
                            .is_some_and(|k| text(m, k) != "mode")
                    {
                        Some("r".into())
                    } else {
                        value(m, a.child_by_field_name("value").unwrap_or(a), scope, 0)
                    }
                } else {
                    Some("r".into())
                };
                let Some(mode) = mode else { return };
                (object.or_else(|| arg(0)), mode.starts_with(['w', 'x', 'a']))
            }
            _ => return,
        };
        let Some(path) = path else { return };
        self.trace.record(
            &path,
            write,
            &m.path,
            n.start_position().row + 1,
            self.call_line,
        );
    }
}

pub(super) fn analyze(sources: BTreeMap<String, String>) -> Vec<Trace> {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_err()
    {
        return Vec::new();
    }
    let modules: Vec<_> = sources
        .into_iter()
        .filter_map(|(path, text)| {
            let tree = parser.parse(&text, None)?;
            if tree.root_node().has_error() {
                return None;
            }
            Some(Module { path, text, tree })
        })
        .collect();
    modules
        .iter()
        .enumerate()
        .filter_map(|(at, m)| {
            let trace = Trace {
                script: m.path.clone(),
                ..Default::default()
            };
            let mut analysis = Analysis {
                modules: &modules,
                trace,
                remaining: 32_000,
                call_line: None,
                imports: HashSet::from([at]),
            };
            analysis.walk(at, m.tree.root_node(), &mut Scope::default(), 0, false);
            (analysis.remaining > 0 && !analysis.trace.writes.is_empty()).then_some(analysis.trace)
        })
        .collect()
}
