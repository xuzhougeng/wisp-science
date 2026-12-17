//! Static R file references. Only quoted strings, finite vectors and simple
//! path expressions have values here. Never load a package or execute R.
use super::Trace;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::{Node, Parser, Tree};

struct Module {
    path: String,
    text: String,
    tree: Tree,
}

impl Module {
    fn text(&self, n: Node<'_>) -> &str {
        &self.text[n.byte_range()]
    }
}

#[derive(Clone)]
enum Value<'a> {
    Text(Rc<str>),
    Vector(Rc<Vec<(&'a str, Rc<str>)>>),
    Function(usize, Node<'a>),
    Reader,
}

type Scope<'a> = HashMap<&'a str, Value<'a>>;
type Args<'a> = Vec<(&'a str, Option<Value<'a>>)>;

fn scalar<'a>(value: &'a Option<Value<'_>>) -> Option<&'a str> {
    match value {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}

fn argument<'a>(args: &'a Args<'_>, names: &[&str], position: usize) -> Option<&'a str> {
    let (_, value) = args
        .iter()
        .find(|(name, _)| names.contains(name))
        .or_else(|| args.get(position).filter(|(name, _)| name.is_empty()))?;
    scalar(value)
}

struct Analysis<'a> {
    modules: &'a [Module],
    trace: Trace,
    imports: HashSet<usize>,
    remaining: usize,
    call_line: Option<usize>,
    importing: bool,
}

// State from one sample must not flow into a sibling iteration. After a
// loop, an aggregate (e.g. write.csv(rbind(...))) may use all iterations.
impl<'a> Analysis<'a> {
    fn each(&mut self, sequence: Value<'a>, mut body: impl FnMut(&mut Self, Value<'a>)) {
        let before = self.trace.active;
        let mut all = before;
        match sequence {
            Value::Vector(items) => {
                for (_, item) in items.iter() {
                    if self.remaining == 0 {
                        break;
                    }
                    self.trace.active = before;
                    body(self, Value::Text(item.clone()));
                    all |= self.trace.active;
                }
                self.trace.active = all;
            }
            Value::Text(_) => body(self, sequence),
            _ => {}
        }
    }

    fn invoke(
        &mut self,
        owner: usize,
        function: Node<'a>,
        args: &Args<'a>,
        scope: &Scope<'a>,
        depth: usize,
    ) -> Option<Value<'a>> {
        let m = &self.modules[owner];
        let params = function.child_by_field_name("parameters")?;
        let mut cursor = params.walk();
        let mut inner = scope.clone();
        let mut positional = args.iter().filter(|(name, _)| name.is_empty());
        for param in params.children_by_field_name("parameter", &mut cursor) {
            let name = m.text(param.child_by_field_name("name")?);
            let arg = args
                .iter()
                .find(|(key, _)| *key == name)
                .or_else(|| positional.next());
            inner.remove(name);
            if let Some((_, Some(value))) = arg {
                inner.insert(name, value.clone());
            }
        }
        self.walk(
            owner,
            function.child_by_field_name("body")?,
            &mut inner,
            depth + 1,
        )
    }

    fn walk(
        &mut self,
        at: usize,
        node: Node<'a>,
        scope: &mut Scope<'a>,
        depth: usize,
    ) -> Option<Value<'a>> {
        if self.remaining == 0 || depth > 48 || scope.len() > 512 {
            self.remaining = 0;
            return None;
        }
        self.remaining -= 1;
        let m = &self.modules[at];
        let field = |name| node.child_by_field_name(name);
        let raw = m.text(node);
        match node.kind() {
            "string" => {
                let quote = raw.chars().next()?;
                let text = raw.strip_prefix(quote)?.strip_suffix(quote)?;
                (matches!(quote, '\'' | '"')
                    && text.len() <= 1024
                    && !text.contains(['\\', '\r', '\n', quote]))
                .then(|| Value::Text(text.into()))
            }
            "identifier" => scope.get(raw).cloned().or_else(|| {
                matches!(raw, "readRDS" | "read.csv" | "fread" | "read_csv")
                    .then_some(Value::Reader)
            }),
            "function_definition" => Some(Value::Function(at, node)),
            "binary_operator" if matches!(m.text(field("operator")?), "<-" | "=") => {
                let lhs = field("lhs")?;
                let value = self.walk(at, field("rhs")?, scope, depth + 1);
                if lhs.kind() == "identifier" {
                    scope.remove(m.text(lhs));
                    if let Some(v) = &value {
                        scope.insert(m.text(lhs), v.clone());
                    }
                } else if matches!(lhs.kind(), "subset" | "subset2") {
                    scope.remove(m.text(lhs.child_by_field_name("function")?));
                }
                value
            }
            "for_statement" if !self.importing => {
                let variable = m.text(field("variable")?);
                let seq = self.walk(at, field("sequence")?, scope, depth + 1);
                let body = field("body")?;
                if let Some(seq) = seq {
                    self.each(seq, |this, item| {
                        let mut inner = scope.clone();
                        inner.insert(variable, item);
                        this.walk(at, body, &mut inner, depth + 1);
                    });
                }
                scope.remove(variable);
                None
            }
            "call" | "subset2" | "subset" => {
                let f = field("function")?;
                let name = match f.kind() {
                    "identifier" => m.text(f),
                    "namespace_operator" => m.text(f.child_by_field_name("rhs")?),
                    _ => return None,
                };
                let list = field("arguments")?;
                let mut args = Args::new();
                let mut cursor = list.walk();
                for a in list.children_by_field_name("argument", &mut cursor) {
                    if args.len() >= 128 || self.remaining == 0 {
                        self.remaining = 0;
                        return None;
                    }
                    let key = a
                        .child_by_field_name("name")
                        .map(|n| m.text(n))
                        .unwrap_or("");
                    let value = a
                        .child_by_field_name("value")
                        .and_then(|v| self.walk(at, v, scope, depth + 1));
                    args.push((key, value));
                }
                if node.kind() != "call" {
                    let Some(Value::Vector(items)) = scope.get(name) else {
                        return None;
                    };
                    let key = scalar(&args.first()?.1)?;
                    if args.len() != 1 || key.is_empty() {
                        return None;
                    }
                    return items
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, v)| Value::Text(v.clone()));
                }
                let line = node.start_position().row + 1;
                let saved = self.call_line;
                self.call_line.get_or_insert(line);
                let result = match scope.get(name) {
                    Some(Value::Function(owner, fun)) if f.kind() == "identifier" => {
                        self.invoke(*owner, *fun, &args, scope, depth)
                    }
                    _ => self.builtin(name, &args, scope, depth, (&m.path, line, saved)),
                };
                self.call_line = saved;
                result
            }
            "program" | "braced_expression" | "parenthesized_expression" => {
                let mut cursor = node.walk();
                let mut last = None;
                for child in node.named_children(&mut cursor) {
                    if child.kind() != "comment" {
                        last = self.walk(at, child, scope, depth + 1);
                    }
                }
                last
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.walk(at, child, scope, depth + 1);
                }
                None
            }
        }
    }

    fn builtin(
        &mut self,
        name: &str,
        args: &Args<'a>,
        scope: &mut Scope<'a>,
        depth: usize,
        site: (&str, usize, Option<usize>),
    ) -> Option<Value<'a>> {
        let (file, line, call_line) = site;
        let arg = |names: &[&str], position| argument(args, names, position);
        let (path, write) = match name {
            "source" => {
                let path = arg(&["file"], 0)?.trim_start_matches("./");
                let at = self.modules.iter().position(|m| m.path == path)?;
                if self.imports.insert(at) {
                    let saved = self.importing;
                    self.importing = true;
                    self.walk(at, self.modules[at].tree.root_node(), scope, depth + 1);
                    self.importing = saved;
                }
                return None;
            }
            "setwd" => {
                self.remaining = 0;
                return None;
            }
            "c" => {
                let mut items = Vec::new();
                for (key, v) in args {
                    let Some(Value::Text(text)) = v else {
                        return None;
                    };
                    items.push((*key, text.clone()));
                }
                return Some(Value::Vector(Rc::new(items)));
            }
            "names" => {
                let Some(Value::Vector(items)) = &args.first()?.1 else {
                    return None;
                };
                let keys = items
                    .iter()
                    .filter(|(key, _)| !key.is_empty())
                    .map(|(key, _)| ("", Rc::from(*key)))
                    .collect();
                return Some(Value::Vector(Rc::new(keys)));
            }
            "file.path" | "paste0" | "paste" => {
                let sep = match name {
                    "file.path" => "/",
                    "paste" => arg(&["sep"], usize::MAX).unwrap_or(" "),
                    _ => "",
                };
                let mut joined = String::new();
                for (i, (key, item)) in args.iter().enumerate() {
                    if name == "paste" && *key == "sep" {
                        scalar(item)?;
                        continue;
                    }
                    if !key.is_empty() {
                        return None;
                    }
                    if i != 0 {
                        joined.push_str(sep);
                    }
                    joined.push_str(scalar(item)?);
                    if joined.len() > 1024 {
                        return None;
                    }
                }
                return Some(Value::Text(joined.into()));
            }
            "return" | "invisible" => return args.first()?.1.clone(),
            "lapply" | "sapply" if !self.importing => {
                let seq = args.first()?.1.clone()?;
                let function = args.get(1)?.1.clone()?;
                self.each(seq, |this, item| match function {
                    Value::Function(owner, fun) => {
                        let mut params = vec![("", Some(item))];
                        params.extend_from_slice(&args[2..]);
                        this.invoke(owner, fun, &params, scope, depth);
                    }
                    Value::Reader if args.len() == 2 => {
                        if let Value::Text(path) = item {
                            this.trace.record(&path, false, file, line, call_line);
                        }
                    }
                    _ => {}
                });
                return None;
            }
            _ if self.importing => return None,
            "readRDS" | "read.csv" | "read.csv2" | "read.delim" | "read.table" | "read_csv"
            | "read_tsv" | "read_rds" | "load" => (arg(&["file"], 0), false),
            "fromJSON" | "read_json" => (arg(&["txt", "path"], 0), false),
            "readLines" | "readBin" => (arg(&["con"], 0), false),
            "fread" => (arg(&["file", "input"], 0), false),
            "saveRDS" | "write.csv" | "write.csv2" | "write.table" | "fwrite" | "write_csv"
            | "write_tsv" | "write_rds" => (arg(&["file", "path"], 1), true),
            "save" => (arg(&["file"], usize::MAX), true),
            "writeLines" | "writeBin" => (arg(&["con"], 1), true),
            "ggsave" => {
                let filename = arg(&["filename"], 0)?;
                if let Some((_, folder)) = args.iter().find(|(key, _)| *key == "path") {
                    let folder = scalar(folder)?;
                    self.trace
                        .record(&format!("{folder}/{filename}"), true, file, line, call_line);
                    return None;
                }
                (Some(filename), true)
            }
            "png" | "jpeg" | "tiff" | "svg" => (arg(&["filename"], 0), true),
            "pdf" => (arg(&["file"], 0), true),
            _ => return None,
        };
        self.trace.record(path?, write, file, line, call_line);
        None
    }
}

pub(super) fn analyze(sources: BTreeMap<String, String>) -> Vec<Trace> {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_r::LANGUAGE.into())
        .is_err()
    {
        return Vec::new();
    }
    let modules: Vec<_> = sources
        .into_iter()
        .filter_map(|(path, text)| {
            let tree = parser.parse(&text, None)?;
            (!tree.root_node().has_error()).then_some(Module { path, text, tree })
        })
        .collect();
    modules
        .iter()
        .enumerate()
        .filter_map(|(at, m)| {
            let mut analysis = Analysis {
                modules: &modules,
                trace: Trace {
                    script: m.path.clone(),
                    ..Default::default()
                },
                imports: HashSet::from([at]),
                remaining: 32_000,
                call_line: None,
                importing: false,
            };
            analysis.walk(at, m.tree.root_node(), &mut Scope::new(), 0);
            (analysis.remaining > 0 && !analysis.trace.writes.is_empty()).then_some(analysis.trace)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_one(text: &str) -> Trace {
        analyze(BTreeMap::from([(
            "scripts/test.R".to_owned(),
            text.to_owned(),
        )]))
        .pop()
        .unwrap()
    }

    #[test]
    fn named_vectors_are_isolated_in_loops_and_combined_for_summaries() {
        let trace = analyze_one(
            r#"
paths <- c(a="raw/a.rds", b="raw/b.rds")
for (s in names(paths)) {
    x <- readRDS(file=paths[[s]])
    saveRDS(file=file.path("models",paste0(s,".rds")), object=x)
}
utils::write.csv(all, file="summary.csv")
"#,
        );
        let a = trace.reads["raw/a.rds"].inputs;
        let b = trace.reads["raw/b.rds"].inputs;
        assert_ne!(a, b);
        assert_eq!(trace.writes["models/a.rds"].inputs, a);
        assert_eq!(trace.writes["models/b.rds"].inputs, b);
        assert_eq!(trace.writes["summary.csv"].inputs, a | b);
    }

    #[test]
    fn recognizes_direct_readers_callbacks_and_plots_without_guessing_paths() {
        let trace = analyze_one(
            r#"
# readRDS("comment.rds")
hint <- 'readRDS("string.rds")'
unused <- function() saveRDS(x, "never.rds")
readRDS("../escape.rds")
readRDS("/absolute.rds")
readRDS("C:/outside.rds")
readRDS(".wisp/private.rds")
file <- "old.rds"
file <- Sys.getenv("INPUT")
readRDS(file)
x <- lapply(c("a.rds","b.rds"), readRDS)
ggplot2::ggsave(filename="panel.png", path="figures")
lapply(c("c","d"),function(s) data.table::fread(paste0(s,".csv")))
pdf("plots.pdf")
"#,
        );
        assert_eq!(
            trace.reads.keys().map(String::as_str).collect::<Vec<_>>(),
            ["a.rds", "b.rds", "c.csv", "d.csv"]
        );
        assert_eq!(trace.writes.len(), 2);
        assert_eq!(trace.writes["figures/panel.png"].inputs.count_ones(), 2);
        assert_eq!(trace.writes["plots.pdf"].inputs.count_ones(), 4);
    }

    #[test]
    fn drops_unparseable_and_recursive_sources_and_unknown_working_directories() {
        for text in [
            "write.csv(x,'out.csv'); x <- (",
            "f <- function() f(); f(); saveRDS(x,'x.rds')",
            "setwd(d);png('plot.png')",
        ] {
            assert!(analyze(BTreeMap::from([(
                "scripts/test.R".to_string(),
                text.to_string()
            )]))
            .is_empty());
        }
    }
}
