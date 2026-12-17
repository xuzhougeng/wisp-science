//! Which project files the scripts of a tool call open themselves.
//!
//! `Rscript plot.R` names the script but not the data behind the figure. The
//! R, Python and shell scripts a call ran are read here, not run: a file counts
//! when the script passes its path, written out or put together from constants,
//! to something other than a function that writes. A missed file only means one
//! notice less, while a wrong one is a notice nobody can dismiss, so a path
//! that is not certain is left out.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

/// Generated code and notebooks turned into scripts can be huge.
const MAX_SCRIPT_BYTES: u64 = 512 * 1024;
const MAX_SCRIPTS: usize = 16;
/// Longer than any path, so that constants cannot grow without end.
const MAX_VALUE: usize = 4096;
const MAX_NESTING: usize = 16;
/// How far into a call's arguments a file mode or an option name is looked for.
const CALL_WINDOW: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Python,
    R,
    Shell,
}

impl Language {
    fn of_script(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next()?;
        match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "py" => Some(Self::Python),
            "r" => Some(Self::R),
            "sh" | "bash" | "zsh" => Some(Self::Shell),
            _ => None,
        }
    }
}

/// What a mention of a path says about the file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Read,
    Write,
    /// Passed to something this module does not know.
    Unknown,
    /// Printed, or asked whether it is there.
    Ignored,
}

/// When something happens in a call: the place in its own code, then the place
/// in the script that is started there, and so on. Scripts are read one after
/// another, but run where they are started.
type Moment = Vec<usize>;

#[derive(Default)]
struct Uses {
    /// The first time.
    read: Option<Moment>,
    /// The first time.
    write: Option<Moment>,
    unknown: bool,
}

/// A file the code of a call opened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Opened {
    pub path: String,
    /// The code read it, and wrote it only later, if at all. So it read what
    /// the file held before the call.
    pub as_before: bool,
    /// The code also writes it, or passes it to something unknown.
    pub may_write: bool,
}

/// Code to look at, and how it was started.
struct Job {
    language: Language,
    text: String,
    cwd: String,
    /// The script's own absolute path; none for code in the call itself.
    file: Option<String>,
    args: Vec<String>,
    /// The moment before its first one.
    start: Moment,
}

/// The project-relative files that the code of a `tool` call, and the scripts
/// it ran, open by a path found in `files`. `script` is the project file the
/// code was read from, which then counts as opened itself.
pub(crate) fn opened<'a>(
    tool: &str,
    source: &str,
    script: Option<&str>,
    root: &Path,
    files: impl Iterator<Item = &'a String>,
) -> Vec<Opened> {
    let language = match tool {
        "shell" => Language::Shell,
        "python" => Language::Python,
        "r" => Language::R,
        _ => return Vec::new(),
    };
    let root_text = absolute("", &root.to_string_lossy());
    let mut scan = Scan {
        files: files
            .map(|file| (absolute(&root_text, file), file.as_str()))
            .collect(),
        root: root_text.clone(),
        uses: HashMap::new(),
        followed: HashSet::new(),
        jobs: VecDeque::new(),
        disk: root,
        now: vec![0],
    };
    match script {
        Some(script) => scan.follow(&root_text, script, Vec::new()),
        None => scan.jobs.push_back(Job {
            language,
            text: source.to_owned(),
            cwd: root_text,
            file: None,
            args: Vec::new(),
            start: vec![0],
        }),
    }
    while let Some(job) = scan.jobs.pop_front() {
        scan.now.clone_from(&job.start);
        match job.language {
            Language::Shell => Shell::new(&mut scan, &job).run(&job.text),
            _ => Code::new(&mut scan, &job).run(),
        }
    }
    let mut opened: Vec<Opened> = scan
        .uses
        .into_iter()
        .filter(|(path, uses)| {
            // A figure is seldom read, and often named without being drawn.
            uses.read.is_some() || (uses.unknown && uses.write.is_none() && !is_figure(path))
        })
        .map(|(path, uses)| Opened {
            path: path.to_owned(),
            as_before: uses
                .read
                .as_ref()
                .is_some_and(|read| uses.write.as_ref().is_none_or(|write| read < write)),
            may_write: uses.write.is_some() || uses.unknown,
        })
        .collect();
    opened.sort_by(|a, b| a.path.cmp(&b.path));
    opened
}

fn is_figure(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "svg" | "pdf" | "tif" | "tiff" | "eps" | "gif" | "webp"
        )
    })
}

fn is_absolute(path: &str) -> bool {
    path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':')
}

fn join(base: &str, path: &str) -> String {
    if base.is_empty() || is_absolute(path) {
        path.to_owned()
    } else {
        format!("{base}/{path}")
    }
}

fn parent(path: &str) -> String {
    match path.trim_end_matches(['/', '\\']).rfind(['/', '\\']) {
        Some(0) => "/".into(),
        Some(at) => path[..at].into(),
        None => ".".into(),
    }
}

/// `path` as one spelling: absolute, with forward slashes and without dots.
fn absolute(cwd: &str, path: &str) -> String {
    let text = crate::provenance::normalize_path_text(&join(cwd, path));
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let slash = if text.starts_with('/') { "/" } else { "" };
    format!("{slash}{}", parts.join("/"))
}

struct Scan<'a> {
    /// Absolute path → project-relative path.
    files: HashMap<String, &'a str>,
    root: String,
    uses: HashMap<&'a str, Uses>,
    followed: HashSet<&'a str>,
    jobs: VecDeque<Job>,
    disk: &'a Path,
    now: Moment,
}

impl<'a> Scan<'a> {
    fn find(&self, cwd: &str, path: &str) -> Option<&'a str> {
        if path.is_empty() || path.len() > MAX_VALUE {
            return None;
        }
        self.files.get(&absolute(cwd, path)).copied()
    }

    /// Moves to `place` in the code being looked at.
    fn at(&mut self, place: usize) {
        if let Some(last) = self.now.last_mut() {
            *last = place;
        }
    }

    /// Where code that is started now begins.
    fn start(&self) -> Moment {
        let mut start = self.now.clone();
        start.push(0);
        start
    }

    fn mention(&mut self, file: &'a str, how: Use) {
        let now = self.now.clone();
        let uses = self.uses.entry(file).or_default();
        let first = match how {
            Use::Read => &mut uses.read,
            Use::Write => &mut uses.write,
            Use::Unknown => {
                uses.unknown = true;
                return;
            }
            Use::Ignored => return,
        };
        if first.as_ref().is_none_or(|first| now < *first) {
            *first = Some(now);
        }
    }

    /// A project script that runs as part of the call.
    fn follow(&mut self, cwd: &str, path: &str, args: Vec<String>) {
        let Some(file) = self.find(cwd, path) else {
            return;
        };
        let Some(language) = Language::of_script(file) else {
            return;
        };
        self.mention(file, Use::Read);
        if self.followed.len() >= MAX_SCRIPTS || !self.followed.insert(file) {
            return;
        }
        let on_disk = self.disk.join(file);
        if !std::fs::metadata(&on_disk).is_ok_and(|meta| meta.len() <= MAX_SCRIPT_BYTES) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(&on_disk) else {
            return;
        };
        let start = self.start();
        self.jobs.push_back(Job {
            language,
            text,
            cwd: cwd.to_owned(),
            file: Some(absolute(&self.root, file)),
            args,
            start,
        });
    }
}

/// The constants of one script.
#[derive(Default)]
struct Names(HashMap<String, (Option<String>, bool)>);

impl Names {
    fn set(&mut self, name: &str, value: Option<String>) {
        // Set twice with no use in between, the value depends on a branch.
        let value = match self.0.get(name) {
            Some((_, false)) => None,
            _ => value,
        };
        self.0.insert(name.to_owned(), (value, false));
    }

    fn get(&mut self, name: &str) -> Option<String> {
        let (value, used) = self.0.get_mut(name)?;
        *used = true;
        value.clone()
    }
}

// ---- Python and R ----

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Text {
        value: String,
        /// A Python f-string.
        format: bool,
    },
    Name(String),
    /// A character of its own. `.` also stands for R's `::`, [`ASSIGN`] for
    /// its arrow, and [`OTHER`] for operators that mean nothing here.
    Sign(char),
}

const ASSIGN: char = '←';
const OTHER: char = '?';

fn tokens(text: &str, language: Language) -> Vec<(Token, usize)> {
    let python = language == Language::Python;
    let chars: Vec<char> = text.chars().collect();
    let at = |index: usize| chars.get(index).copied().unwrap_or('\0');
    let mut out: Vec<(Token, usize)> = Vec::new();
    let (mut i, mut line) = (0, 0);
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() {
            i += 1;
        } else if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if ch.is_alphanumeric() || ch == '_' || (!python && ch == '.') {
            let start = i;
            while at(i).is_alphanumeric() || at(i) == '_' || (!python && at(i) == '.') {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            let prefix = name.to_ascii_lowercase();
            let quoted = matches!(at(i), '"' | '\'');
            if quoted
                && prefix.len() <= 2
                && prefix.chars().all(|ch| {
                    if python {
                        matches!(ch, 'r' | 'b' | 'u' | 'f')
                    } else {
                        ch == 'r'
                    }
                })
            {
                let first = line;
                let mut value = quoted_text(&chars, &mut i, &mut line, python, true);
                if !python {
                    // r"(...)"
                    value = value
                        .trim_start_matches(['(', '[', '{', '-'])
                        .trim_end_matches([')', ']', '}', '-'])
                        .to_owned();
                }
                let format = prefix.contains('f');
                out.push((Token::Text { value, format }, first));
            } else {
                out.push((Token::Name(name), line));
            }
        } else if matches!(ch, '"' | '\'') {
            let first = line;
            let value = quoted_text(&chars, &mut i, &mut line, python, false);
            out.push((
                Token::Text {
                    value,
                    format: false,
                },
                first,
            ));
        } else {
            let pair = (ch, at(i + 1));
            let (sign, length) = match pair {
                ('<', '<') if !python && at(i + 2) == '-' => (ASSIGN, 3),
                ('<', '-') if !python => (ASSIGN, 2),
                (':', ':') if !python => ('.', if at(i + 2) == ':' { 3 } else { 2 }),
                ('=' | '!' | '<' | '>' | '+' | '-' | '*' | '/' | ':' | '|', '=')
                | ('/', '/')
                | ('*', '*')
                | ('-' | '|', '>') => (OTHER, 2),
                ('%', _) if !python => {
                    let mut end = i + 1;
                    while !matches!(at(end), '%' | '\n' | '\0') {
                        end += 1;
                    }
                    (OTHER, end - i + usize::from(at(end) == '%'))
                }
                _ => (ch, 1),
            };
            out.push((Token::Sign(sign), line));
            i += length;
        }
    }
    out
}

/// The string that opens at `i`, which is left behind its closing quote.
fn quoted_text(chars: &[char], i: &mut usize, line: &mut usize, python: bool, raw: bool) -> String {
    let quote = chars[*i];
    let long = python && chars[*i..].starts_with(&[quote; 3]);
    let width = if long { 3 } else { 1 };
    *i += width;
    let mut value = String::new();
    while *i < chars.len() {
        let ch = chars[*i];
        if ch == quote && (!long || chars[*i..].starts_with(&[quote; 3])) {
            *i += width;
            break;
        }
        if ch == '\n' {
            if python && !long {
                break;
            }
            *line += 1;
        }
        if ch == '\\' && *i + 1 < chars.len() {
            let next = chars[*i + 1];
            if raw && !python {
                value.push(ch);
                *i += 1;
                continue;
            }
            if raw || !(next == '\\' || next == quote) {
                value.push(ch);
            }
            if next == '\n' {
                *line += 1;
            }
            value.push(next);
            *i += 2;
            continue;
        }
        value.push(ch);
        *i += 1;
    }
    value
}

/// An open bracket around the code being looked at.
struct Open {
    sign: char,
    /// The function called with it, in lower case; empty for a plain one.
    call: String,
    /// The index of the bracket.
    start: usize,
    argument: usize,
    keyword: String,
}

struct Code<'s, 'a> {
    scan: &'s mut Scan<'a>,
    language: Language,
    tokens: Vec<(Token, usize)>,
    names: Names,
    open: Vec<Open>,
    cwd: String,
    file: Option<String>,
    args: Vec<String>,
}

impl<'s, 'a> Code<'s, 'a> {
    fn new(scan: &'s mut Scan<'a>, job: &Job) -> Self {
        Self {
            scan,
            language: job.language,
            tokens: tokens(&job.text, job.language),
            names: Names::default(),
            open: Vec::new(),
            cwd: job.cwd.clone(),
            file: job.file.clone(),
            args: job.args.clone(),
        }
    }

    fn sign(&self, index: usize) -> char {
        match self.tokens.get(index) {
            Some((Token::Sign(sign), _)) => *sign,
            _ => '\0',
        }
    }

    fn name(&self, index: usize) -> Option<&str> {
        match self.tokens.get(index) {
            Some((Token::Name(name), _)) => Some(name),
            _ => None,
        }
    }

    fn line(&self, index: usize) -> Option<usize> {
        self.tokens.get(index).map(|(_, line)| *line)
    }

    fn run(mut self) {
        let python = self.language == Language::Python;
        let mut i = 0;
        while i < self.tokens.len() {
            let before = i.checked_sub(1).map_or('\0', |before| self.sign(before));
            let (token, line) = self.tokens[i].clone();
            match token {
                Token::Sign(sign @ ('(' | '[' | '{')) => {
                    let called = i.checked_sub(1).and_then(|before| self.name(before));
                    let call = match (sign, called, before) {
                        ('(', Some(name), _) => name.to_lowercase(),
                        // A place in a table, not a list.
                        ('[', Some(_), _) | ('[', None, ')' | ']') => "[]".into(),
                        _ => String::new(),
                    };
                    self.open.push(Open {
                        sign,
                        call,
                        start: i,
                        argument: 0,
                        keyword: String::new(),
                    });
                }
                Token::Sign(')' | ']' | '}') => {
                    self.open.pop();
                }
                Token::Sign(',') => {
                    if let Some(open) = self.open.last_mut() {
                        open.argument += 1;
                        open.keyword.clear();
                    }
                }
                Token::Sign(_) => {}
                // A column or a method, whatever a constant is called.
                Token::Name(_) if matches!(before, '.' | '$' | '@') => {}
                Token::Name(name)
                    if python
                        && matches!(name.as_str(), "import" | "from")
                        && (i == 0 || self.line(i - 1) != Some(line)) =>
                {
                    i = self.import(i);
                    continue;
                }
                Token::Name(name) => {
                    let next = self.sign(i + 1);
                    let in_call = self.open.last().is_some_and(|open| open.sign != '{');
                    if next == ASSIGN || (next == '=' && !in_call) {
                        let value = self
                            .value(i + 2, 0)
                            .filter(|(_, end)| self.ends_statement(*end));
                        i = value.as_ref().map_or(i + 2, |(_, end)| *end);
                        self.names.set(&name, value.map(|(value, _)| value));
                        continue;
                    }
                    if next == '=' {
                        if let Some(open) = self.open.last_mut() {
                            open.keyword = name.to_lowercase();
                        }
                        i += 2;
                        continue;
                    }
                    if let Some(end) = self.path_at(i, before) {
                        i = end;
                        continue;
                    }
                }
                Token::Text { .. } => {
                    if let Some(end) = self.path_at(i, before) {
                        i = end;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    fn ends_statement(&self, end: usize) -> bool {
        matches!(self.sign(end), ';' | '}') || self.line(end) != self.line(end - 1)
    }

    /// Notes the path that starts at `i`, and returns where it ends.
    fn path_at(&mut self, i: usize, before: char) -> Option<usize> {
        let joins = |sign| self.language == Language::Python && matches!(sign, '/' | '+');
        // The end of a path whose start is only known when the script runs.
        if joins(before) {
            return None;
        }
        let (value, end) = self.value(i, 0)?;
        if self.language == Language::Python && matches!(self.sign(end), '/' | '+') {
            return Some(end);
        }
        let call = self.open.last().map_or("", |open| open.call.as_str());
        if matches!(call, "setwd" | "chdir") {
            self.cwd = absolute(&self.cwd, &value);
            return Some(end);
        }
        let Some(file) = self.scan.find(&self.cwd, &value) else {
            return Some(end);
        };
        self.scan.at(i);
        let first = self.open.last().is_some_and(|open| open.argument == 0);
        if (first && matches!(call, "source" | "sys.source" | "run_path"))
            || self.open.iter().any(|open| open.call == "exec")
        {
            let cwd = self.cwd.clone();
            self.scan.follow(&cwd, &value, Vec::new());
            return Some(end);
        }
        let (how, call) = self.use_of(end);
        if how == Use::Write {
            // What the call is given is read before it writes.
            let end = self.end_of(call);
            self.scan.at(end);
        }
        self.scan.mention(file, how);
        Some(end)
    }

    /// Where the call whose bracket is at `start` ends.
    fn end_of(&self, start: usize) -> usize {
        let mut depth = 0_usize;
        for at in start..self.tokens.len() {
            match self.sign(at) {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 {
                return at;
            }
        }
        self.tokens.len()
    }

    /// What happens to the path that ends before `end`, and the bracket of the
    /// call that does it.
    fn use_of(&self, mut end: usize) -> (Use, usize) {
        let method = |end: usize| {
            let name = self.name(end + 1).filter(|_| self.sign(end) == '.')?;
            let how = self.use_by(&name.to_lowercase(), 0, end + 2);
            (how != Use::Unknown).then_some((how, end + 2))
        };
        if let Some(how) = method(end) {
            return how;
        }
        for open in self.open.iter().rev() {
            if open.sign == '{' {
                return (Use::Unknown, open.start);
            }
            // (folder / "fit.csv").write_text(...)
            if open.call.is_empty() && self.sign(end) == ')' {
                end += 1;
                if let Some(how) = method(end) {
                    return how;
                }
            }
            if open.keyword.starts_with("out") {
                return (Use::Write, open.start);
            }
            if matches!(open.call.as_str(), "" | "c" | "list" | "sorted") {
                continue;
            }
            // Only reached when the rest of the path is not known.
            if builds_path(&open.call) {
                return (Use::Ignored, open.start);
            }
            // The default of an option the script was started with.
            if self.texts_in(open.start).any(|text| {
                text.starts_with('-')
                    && self.args.iter().any(|arg| {
                        arg.strip_prefix(text)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
                    })
            }) {
                return (Use::Ignored, open.start);
            }
            return (
                self.use_by(&open.call, open.argument, open.start),
                open.start,
            );
        }
        (Use::Unknown, end)
    }

    /// What `function`, called at the bracket `start`, does with the file that
    /// is its argument number `argument`.
    fn use_by(&self, function: &str, argument: usize, start: usize) -> Use {
        match function {
            "print" | "message" | "warning" | "stop" | "info" | "debug" | "error" | "exists"
            | "file.exists" | "isfile" | "is_file" | "basename" | "file.info" | "getsize"
            | "stat" => Use::Ignored,
            "copy" | "copy2" | "copyfile" | "file.copy" | "file.rename" | "rename" | "move" => {
                if argument == 0 {
                    Use::Read
                } else {
                    Use::Write
                }
            }
            "open" | "file" | "gzfile" | "bzfile" | "xzfile" => {
                let writes = self.texts_in(start).any(|text| {
                    text.len() <= 3
                        && text.starts_with(['w', 'a', 'x'])
                        && text[1..].chars().all(|ch| matches!(ch, 'b' | 't' | '+'))
                });
                if writes {
                    Use::Write
                } else {
                    Use::Read
                }
            }
            "png" | "pdf" | "svg" | "svglite" | "tiff" | "jpeg" | "bmp" | "cairo_pdf"
            | "cairo_ps" | "postscript" | "agg_png" | "agg_tiff" | "sink" | "cat" | "unlink"
            | "remove" | "file.remove" | "file.create" | "touch" | "mkdir" | "makedirs"
            | "dir.create" | "excelwriter" | "pdfpages" => Use::Write,
            _ if ["write", "save", "to_", "dump", "export"]
                .iter()
                .any(|start| function.starts_with(start))
                || function.ends_with("write")
                || function.ends_with("save") =>
            {
                Use::Write
            }
            _ if function.contains("read")
                || ["load", "import", "scan", "source", "parse"]
                    .iter()
                    .any(|start| function.starts_with(start)) =>
            {
                Use::Read
            }
            _ => Use::Unknown,
        }
    }

    /// The strings passed directly to the call whose bracket is at `start`.
    fn texts_in(&self, start: usize) -> impl Iterator<Item = &str> {
        let mut depth = 0_usize;
        self.tokens
            .iter()
            .skip(start)
            .take(CALL_WINDOW)
            .map_while(move |(token, _)| {
                match token {
                    Token::Sign('(' | '[' | '{') => depth += 1,
                    Token::Sign(')' | ']' | '}') => depth = depth.saturating_sub(1),
                    _ => {}
                }
                (depth > 0).then_some((token, depth))
            })
            .filter_map(|(token, depth)| match token {
                Token::Text { value, .. } if depth == 1 => Some(value.as_str()),
                _ => None,
            })
    }

    /// The text the expression at `i` stands for, and where it ends. None when
    /// that is only known when the script runs.
    fn value(&mut self, i: usize, nesting: usize) -> Option<(String, usize)> {
        let (mut value, mut end) = self.term(i, nesting)?;
        while self.language == Language::Python && matches!(self.sign(end), '/' | '+') {
            // Left for the caller to see that more was to come.
            let Some((more, after)) = self.term(end + 1, nesting) else {
                break;
            };
            value = if self.sign(end) == '/' {
                join(&value, &more)
            } else {
                value + &more
            };
            if value.len() > MAX_VALUE {
                return None;
            }
            end = after;
        }
        Some((value, end))
    }

    fn term(&mut self, i: usize, nesting: usize) -> Option<(String, usize)> {
        if nesting > MAX_NESTING {
            return None;
        }
        let (mut value, mut end) = match self.tokens.get(i)?.0.clone() {
            Token::Text { value, format } => {
                let value = if format {
                    self.formatted(&value)?
                } else {
                    value
                };
                (value, i + 1)
            }
            Token::Sign('(') => {
                let (value, end) = self.value(i + 1, nesting + 1)?;
                (self.sign(end) == ')').then_some((value, end + 1))?
            }
            Token::Sign(_) => return None,
            Token::Name(name) if name == "__file__" => (self.file.clone()?, i + 1),
            Token::Name(name) if self.names.0.contains_key(&name) && self.sign(i + 1) != '(' => {
                (self.names.get(&name)?, i + 1)
            }
            Token::Name(_) => {
                let mut at = i;
                while self.sign(at + 1) == '.' && self.name(at + 2).is_some() {
                    at += 2;
                }
                if self.sign(at + 1) != '(' {
                    return None;
                }
                let function = self.name(at)?.to_lowercase();
                if !builds_path(&function) {
                    return None;
                }
                let (parts, end) = self.arguments(at + 1, nesting + 1)?;
                (self.built(&function, &parts)?, end)
            }
        };
        while self.language == Language::Python && self.sign(end) == '.' {
            match self.name(end + 1) {
                Some("parent") => {
                    value = parent(&value);
                    end += 2;
                }
                Some("resolve" | "absolute" | "expanduser" | "as_posix")
                    if self.sign(end + 2) == '(' && self.sign(end + 3) == ')' =>
                {
                    end += 4;
                }
                Some("joinpath") if self.sign(end + 2) == '(' => {
                    let (parts, after) = self.arguments(end + 2, nesting + 1)?;
                    value = parts.iter().fold(value, |value, part| join(&value, part));
                    end = after;
                }
                _ => break,
            }
        }
        (value.len() <= MAX_VALUE).then_some((value, end))
    }

    /// The values between the bracket at `start` and its end, if all of them
    /// are known. Named ones are options and are passed over.
    fn arguments(&mut self, start: usize, nesting: usize) -> Option<(Vec<String>, usize)> {
        let mut parts = Vec::new();
        let mut i = start + 1;
        while self.sign(i) != ')' {
            if self.name(i).is_some() && self.sign(i + 1) == '=' {
                i += 2;
                while !matches!(self.sign(i), ',' | ')') {
                    if i >= self.tokens.len() || matches!(self.sign(i), '(' | '[' | '{') {
                        return None;
                    }
                    i += 1;
                }
            } else {
                let (value, end) = self.value(i, nesting)?;
                parts.push(value);
                i = end;
            }
            match self.sign(i) {
                ',' => i += 1,
                ')' => {}
                _ => return None,
            }
        }
        Some((parts, i + 1))
    }

    fn built(&self, function: &str, parts: &[String]) -> Option<String> {
        let joined = |base: String| parts.iter().fold(base, |base, part| join(&base, part));
        Some(match function {
            "getwd" | "getcwd" | "cwd" => self.cwd.clone(),
            "here" => joined(self.scan.root.clone()),
            "dirname" => parent(parts.first()?),
            "paste0" => parts.concat(),
            _ => joined(String::new()),
        })
    }

    /// A Python f-string whose `{names}` are all constants.
    fn formatted(&mut self, text: &str) -> Option<String> {
        let mut value = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('{') {
            let (name, after) = after.split_once('}')?;
            value.push_str(before);
            value.push_str(&self.names.get(name)?);
            rest = after;
        }
        value.push_str(rest);
        Some(value)
    }

    /// Notes the project modules of the import at `i`, whose code the figure
    /// depends on, and returns where the statement ends. What they open is not
    /// followed: most of a module only runs when something calls it.
    fn import(&mut self, i: usize) -> usize {
        let line = self.line(i);
        let mut end = i + 1;
        while self.line(end) == line && self.sign(end) != ';' {
            end += 1;
        }
        let from = self.name(i) == Some("from");
        let base = match &self.file {
            Some(file) => parent(file),
            None => self.cwd.clone(),
        };
        let (mut module, mut package, mut renamed) = (String::new(), String::new(), false);
        let mut modules = Vec::new();
        for at in i + 1..=end {
            match self
                .tokens
                .get(at)
                .filter(|_| at < end)
                .map(|token| &token.0)
            {
                Some(Token::Name(name)) if from && package.is_empty() && name == "import" => {
                    package = std::mem::take(&mut module);
                    modules.push(package.clone());
                    package.push('/');
                }
                Some(Token::Name(name)) if name == "as" => renamed = true,
                Some(Token::Name(name)) if !renamed => module.push_str(name),
                Some(Token::Sign('.')) if !module.is_empty() => module.push('/'),
                Some(Token::Sign(',')) | None => {
                    modules.push(format!("{package}{}", std::mem::take(&mut module)));
                    renamed = false;
                }
                _ => {}
            }
        }
        self.scan.at(i);
        for module in modules.iter().filter(|module| !module.is_empty()) {
            for file in [format!("{module}.py"), format!("{module}/__init__.py")] {
                if let Some(file) = self.scan.find(&base, &file) {
                    self.scan.mention(file, Use::Read);
                }
            }
        }
        end
    }
}

/// Functions whose result is a path made of their arguments.
fn builds_path(function: &str) -> bool {
    matches!(
        function,
        "join"
            | "file.path"
            | "path"
            | "purepath"
            | "here"
            | "str"
            | "abspath"
            | "realpath"
            | "normpath"
            | "normalizepath"
            | "path.expand"
            | "fspath"
            | "paste0"
            | "dirname"
            | "getwd"
            | "getcwd"
            | "cwd"
    )
}

// ---- Shell ----

struct Word {
    text: String,
    /// Behind a `>`.
    output: bool,
}

/// Enough of POSIX sh, and of PowerShell one-liners, to see which commands run
/// with which files.
struct Shell<'s, 'a> {
    scan: &'s mut Scan<'a>,
    cwd: String,
    /// What `$(dirname "$0")` stands for.
    folder: String,
    names: Names,
    words: Vec<Word>,
    word: Option<String>,
    output: bool,
    /// The marks that end the here-documents of this line.
    documents: Vec<String>,
    document_next: bool,
    /// How many commands came before.
    commands: usize,
}

impl<'s, 'a> Shell<'s, 'a> {
    fn new(scan: &'s mut Scan<'a>, job: &Job) -> Self {
        let mut names = Names::default();
        for (index, arg) in job.args.iter().enumerate() {
            names.set(&(index + 1).to_string(), Some(arg.clone()));
        }
        Self {
            scan,
            cwd: job.cwd.clone(),
            folder: match &job.file {
                Some(file) => parent(file),
                None => job.cwd.clone(),
            },
            names,
            words: Vec::new(),
            word: None,
            output: false,
            documents: Vec::new(),
            document_next: false,
            commands: 0,
        }
    }

    fn run(mut self, text: &str) {
        let mut text = text.to_owned();
        for script in ["\"$0\"", "$0", "\"${BASH_SOURCE[0]}\"", "${BASH_SOURCE[0]}"] {
            text = text.replace(&format!("$(dirname {script})"), &self.folder);
        }
        text = text.replace(&format!("$(cd \"{}\" && pwd)", self.folder), &self.folder);
        let chars: Vec<char> = text.chars().collect();
        let at = |index: usize| chars.get(index).copied().unwrap_or('\0');
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            i += 1;
            match ch {
                '\n' => {
                    self.end_command();
                    for mark in std::mem::take(&mut self.documents) {
                        while i < chars.len() {
                            let end = chars[i..]
                                .iter()
                                .position(|ch| *ch == '\n')
                                .map_or(chars.len(), |length| i + length);
                            let line: String = chars[i..end].iter().collect();
                            i = end + 1;
                            if line.trim() == mark {
                                break;
                            }
                        }
                    }
                }
                ' ' | '\t' | '\r' => self.end_word(),
                '&' if at(i) == '>' => self.end_word(),
                '`' if at(i) == '\n' => i += 1,
                ';' | '|' | '&' | '(' | ')' | '`' => self.end_command(),
                '>' => {
                    // The number of `2>`.
                    if self.word.as_deref().is_some_and(|word| word.len() == 1) {
                        self.word = None;
                    }
                    self.end_word();
                    self.output = true;
                    if matches!(at(i), '>' | '|') {
                        i += 1;
                    } else if at(i) == '&' {
                        self.output = false;
                        i += 1;
                        while at(i).is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                '<' => {
                    self.end_word();
                    if at(i) == '<' && at(i + 1) == '<' {
                        i += 2;
                    } else if at(i) == '<' {
                        i += if at(i + 1) == '-' { 2 } else { 1 };
                        self.document_next = true;
                    }
                }
                '#' if self.word.is_none() => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                }
                '\'' => {
                    let word = self.word.get_or_insert_default();
                    while i < chars.len() && chars[i] != '\'' {
                        word.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                }
                '"' => {
                    self.word.get_or_insert_default();
                    while i < chars.len() && chars[i] != '"' {
                        if chars[i] == '$' {
                            i = self.expand(&chars, i + 1);
                            continue;
                        }
                        if chars[i] == '\\' && matches!(at(i + 1), '"' | '$' | '\\' | '`') {
                            i += 1;
                        }
                        self.push(at(i));
                        i += 1;
                    }
                    i += 1;
                }
                '\\' if at(i) == '\n' => i += 1,
                '\\' if at(i) == ' ' => {
                    self.push(' ');
                    i += 1;
                }
                '$' => i = self.expand(&chars, i),
                _ => self.push(ch),
            }
        }
        self.end_command();
    }

    fn push(&mut self, ch: char) {
        self.word.get_or_insert_default().push(ch);
    }

    /// Adds the variable whose name starts at `i`, and returns where it ends.
    /// The `$` of an unknown one stays, and no file is called that.
    fn expand(&mut self, chars: &[char], mut i: usize) -> usize {
        let braces = chars.get(i) == Some(&'{');
        let start = i + usize::from(braces);
        let mut end = start;
        while chars
            .get(end)
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        {
            end += 1;
        }
        let name: String = chars[start.min(chars.len())..end.min(chars.len())]
            .iter()
            .collect();
        let whole = !braces || chars.get(end) == Some(&'}');
        match self.names.get(&name).filter(|_| whole) {
            Some(value) => {
                self.word.get_or_insert_default().push_str(&value);
                i = end + usize::from(braces);
            }
            None => self.push('$'),
        }
        i
    }

    fn end_word(&mut self) {
        let Some(text) = self.word.take() else {
            return;
        };
        if std::mem::take(&mut self.document_next) {
            self.documents.push(text);
            return;
        }
        let output = std::mem::take(&mut self.output);
        self.words.push(Word { text, output });
    }

    fn end_command(&mut self) {
        self.end_word();
        self.output = false;
        let words = std::mem::take(&mut self.words);
        let mut words = &words[..];
        while words.first().is_some_and(|word| {
            matches!(
                word.text.as_str(),
                "then" | "do" | "else" | "elif" | "if" | "while" | "!" | "{" | "}"
            )
        }) {
            words = &words[1..];
        }
        if words.first().is_some_and(|word| {
            matches!(
                word.text.as_str(),
                "export" | "local" | "readonly" | "declare"
            )
        }) {
            words = &words[1..];
        }
        let set = words
            .iter()
            .take_while(|word| assignment(&word.text).is_some())
            .count();
        if set == words.len() {
            for (name, value) in words.iter().filter_map(|word| assignment(&word.text)) {
                let value = (!value.contains('$')).then(|| value.to_owned());
                self.names.set(name, value);
            }
            return;
        }
        self.command(&words[set..]);
    }

    fn command(&mut self, words: &[Word]) {
        // What a command is given, then what it writes.
        self.commands += 2;
        self.scan.at(self.commands);
        let command = program(&words[0].text);
        if matches!(command.as_str(), "cd" | "pushd" | "set-location") {
            if let Some(folder) = words.get(1) {
                self.cwd = absolute(&self.cwd, &folder.text);
            }
            return;
        }
        if Language::of_script(&command).is_some() {
            self.start(&words[0].text, &words[1..]);
        } else if interpreter(&command).is_some() || starts_others(&command) {
            let found = words
                .iter()
                .enumerate()
                .find_map(|(at, word)| Some((at, interpreter(&program(&word.text))?)));
            // `uv run fit.py` has no interpreter of its own.
            let (at, language) = found.unwrap_or((0, Language::Python));
            let rest = &words[at + 1..];
            let script = rest
                .iter()
                .position(|word| Language::of_script(&word.text).is_some());
            let code = rest
                .iter()
                .position(|word| matches!(word.text.as_str(), "-c" | "-e" | "-lc"));
            if let Some(code) = code.filter(|code| script.is_none_or(|script| *code < script)) {
                if let Some(word) = rest.get(code + 1) {
                    let start = self.scan.start();
                    self.scan.jobs.push_back(Job {
                        language,
                        text: word.text.clone(),
                        cwd: self.cwd.clone(),
                        file: None,
                        args: Vec::new(),
                        start,
                    });
                }
            } else if let Some(script) = script {
                self.start(&rest[script].text, &rest[script + 1..]);
            }
        }
        for (at, word) in words.iter().enumerate().skip(1) {
            let (option, path) = match word.text.split_once('=') {
                Some((option, path)) => (option, path),
                None => (words[at - 1].text.as_str(), word.text.as_str()),
            };
            let Some(file) = self.scan.find(&self.cwd, path) else {
                continue;
            };
            let how = if word.output || option == "-o" || option.starts_with("--out") {
                Use::Write
            } else {
                match command.as_str() {
                    "rm" | "touch" | "tee" | "mkdir" => Use::Write,
                    "echo" | "printf" | "ls" | "test" | "[" | "[[" | "stat" | "chmod" | "git" => {
                        Use::Ignored
                    }
                    "cp" | "mv" | "ln" | "rsync" if at + 1 == words.len() => Use::Write,
                    _ => Use::Unknown,
                }
            };
            self.scan.at(self.commands + usize::from(how == Use::Write));
            self.scan.mention(file, how);
        }
    }

    fn start(&mut self, script: &str, args: &[Word]) {
        let args = args
            .iter()
            .filter(|word| !word.output)
            .map(|word| word.text.clone())
            .collect();
        self.scan.follow(&self.cwd, script, args);
    }
}

fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    (!name.is_empty()
        && !name.starts_with(|ch: char| ch.is_ascii_digit())
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_'))
    .then_some((name, value))
}

/// `C:\R\bin\Rscript.exe` → `rscript`.
fn program(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    match name.strip_suffix(".exe") {
        Some(stem) => stem.to_owned(),
        None => name,
    }
}

fn interpreter(command: &str) -> Option<Language> {
    match command {
        "rscript" | "r" => Some(Language::R),
        "bash" | "sh" | "zsh" | "source" | "." => Some(Language::Shell),
        _ => command
            .strip_prefix("python")
            .is_some_and(|version| version.chars().all(|ch| ch == '.' || ch.is_ascii_digit()))
            .then_some(Language::Python),
    }
}

/// Commands that run the command behind them.
fn starts_others(command: &str) -> bool {
    matches!(
        command,
        "uv" | "pixi"
            | "conda"
            | "mamba"
            | "micromamba"
            | "poetry"
            | "env"
            | "time"
            | "nohup"
            | "nice"
            | "timeout"
            | "exec"
            | "command"
            | "sudo"
            | "xvfb-run"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a `tool` call opens in a project of `files`, all of them there
    /// before the call.
    fn uses_in(tool: &str, source: &str, files: &[(&str, &str)]) -> Vec<Opened> {
        let root = std::env::temp_dir().join(format!("wisp_scripts_{}", uuid::Uuid::new_v4()));
        for (path, text) in files {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let names: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let opened = opened(tool, source, None, &root, names.iter());
        std::fs::remove_dir_all(&root).ok();
        opened
    }

    fn opened_in(tool: &str, source: &str, files: &[(&str, &str)]) -> Vec<String> {
        uses_in(tool, source, files)
            .into_iter()
            .map(|file| file.path)
            .collect()
    }

    const DATA: [(&str, &str); 4] = [
        ("data/counts.csv", ""),
        ("data/genes.csv", ""),
        ("results/fit.csv", ""),
        ("figures/a.png", ""),
    ];

    /// What `script`, run by its name in the project folder, opens besides
    /// itself.
    fn script_opens(name: &str, script: &str) -> Vec<String> {
        let mut files = DATA.to_vec();
        files.push((name, script));
        let command = match Language::of_script(name) {
            Some(Language::Python) => "python3",
            Some(Language::R) => "Rscript",
            _ => "bash",
        };
        let mut opened = opened_in("shell", &format!("{command} {name}"), &files);
        assert!(opened.contains(&name.to_owned()), "{opened:?}");
        opened.retain(|path| path != name);
        opened
    }

    #[test]
    fn data_a_script_reads_is_found() {
        for (name, script) in [
            ("plot.R", "x <- read.csv(\"data/counts.csv\")"),
            ("plot.R", "x <- readr::read_csv('./data/counts.csv')"),
            ("plot.R", "x <- fread(file.path(\"data\", \"counts.csv\"))"),
            ("plot.R", "x <- read.csv(here::here(\"data/counts.csv\"))"),
            ("plot.R", "dir <- \"data\"\nread.csv(paste0(dir, \"/counts.csv\"))"),
            ("plot.R", "setwd(\"data\"); x <- read.csv(\"counts.csv\")"),
            ("plot.R", "lapply(c(\"data/counts.csv\"), read.csv)"),
            ("fit.py", "df = pd.read_csv('data/counts.csv')"),
            ("fit.py", "IN = 'data/counts.csv'\n\ndf = pd.read_csv(IN)"),
            ("fit.py", "with open(os.path.join('data', 'counts.csv')) as f: pass"),
            ("fit.py", "D = Path('data')\ndf = pd.read_csv(D / 'counts.csv')"),
            ("fit.py", "D = 'data'\ndf = pd.read_csv(f'{D}/counts.csv')"),
            ("fit.py", "text = Path('data/counts.csv').read_text()"),
            ("fit.py", "p.add_argument('--counts', default='data/counts.csv')"),
            (
                "src/fit.py",
                "ROOT = Path(__file__).resolve().parent.parent\npd.read_csv(ROOT / 'data' / 'counts.csv')",
            ),
            ("run.sh", "sort data/counts.csv > \"results/fit.csv\""),
            ("run.sh", "D=data\nawk '{print $1}' \"$D/counts.csv\""),
            ("bin/run.sh", "cd \"$(dirname \"$0\")/..\"\ncut -f1 data/counts.csv"),
        ] {
            assert_eq!(script_opens(name, script), ["data/counts.csv"], "{script}");
        }
    }

    #[test]
    fn what_a_script_does_not_read_is_left_out() {
        for (name, script) in [
            ("plot.R", "# read.csv(\"data/counts.csv\")"),
            ("plot.R", "if (redo) write.csv(x, \"results/fit.csv\")"),
            ("plot.R", "out <- \"results/fit.csv\"\nif (redo) fwrite(x, out)"),
            ("plot.R", "ggsave(file.path(\"figures\", \"a.png\"), p)"),
            ("plot.R", "cat(\"data/counts.csv\", file = \"results/fit.csv\")"),
            ("plot.R", "figures <- c(a = \"figures/a.png\")"),
            ("fit.py", "print('data/counts.csv')  # data/genes.csv"),
            ("fit.py", "\"\"\"Reads data/counts.csv.\"\"\""),
            ("fit.py", "if redo:\n    fit.to_csv('results/fit.csv')"),
            ("fit.py", "if redo:\n    f = open('results/fit.csv', 'w')"),
            ("fit.py", "OUT = Path('results')\nif redo: (OUT / 'fit.csv').write_text(x)"),
            ("fit.py", "if os.path.exists('results/fit.csv'): pass"),
            // The folder is only known when the script runs.
            ("fit.py", "pd.read_csv(os.path.join(args.dir, 'data/counts.csv'))"),
            ("fit.py", "pd.read_csv(args.dir + 'data/counts.csv')"),
            ("fit.py", "pd.read_csv(Path(args.dir) / 'data/counts.csv')"),
            // Which of the two is read depends on the branch.
            (
                "fit.py",
                "if test:\n    p = 'data/genes.csv'\nelse:\n    p = 'data/counts.csv'\npd.read_csv(p)",
            ),
            ("run.sh", "# data/counts.csv\necho data/counts.csv"),
            ("run.sh", "[ -f results/fit.csv ] || curl x -o results/fit.csv"),
            ("run.sh", "if false; then ls 2>/dev/null >> results/fit.csv; fi"),
        ] {
            let opened = script_opens(name, script);
            assert!(opened.is_empty(), "{script}: {opened:?}");
        }
    }

    #[test]
    fn a_file_both_made_and_read_back_is_read() {
        let script = "if (!file.exists('results/fit.csv')) write.csv(f(), 'results/fit.csv')\n\
                      x <- read.csv('results/fit.csv')";
        assert_eq!(script_opens("plot.R", script), ["results/fit.csv"]);
    }

    #[test]
    fn what_a_file_held_before_the_call_was_read_only_when_it_was_read_first() {
        let path = "data/counts.csv";
        let script = |text| [(path, ""), ("load.R", text), ("make.py", text)];
        // The code, the script beside it, and whether it read the file as it
        // was before.
        for (tool, code, beside, as_before) in [
            (
                "python",
                "df = pd.read_csv('data/counts.csv')\ndf.to_csv('data/counts.csv')",
                "",
                true,
            ),
            (
                "python",
                "df.to_csv('data/counts.csv')\ndf = pd.read_csv('data/counts.csv')",
                "",
                false,
            ),
            // What a call is given is read before it writes, unless the file
            // was already opened for it.
            (
                "python",
                "p = Path('data/counts.csv')\np.write_text(p.read_text().upper())",
                "",
                true,
            ),
            (
                "r",
                "write.csv(file = 'data/counts.csv', x = f(read.csv('data/counts.csv')))",
                "",
                true,
            ),
            (
                "python",
                "open('data/counts.csv', 'w').write(open('data/counts.csv').read())",
                "",
                false,
            ),
            // A script runs where it is started, in the middle of the others.
            (
                "r",
                "source('load.R')\nwrite.csv(x, 'data/counts.csv')",
                "x <- read.csv('data/counts.csv')",
                true,
            ),
            (
                "r",
                "write.csv(x, 'data/counts.csv')\nsource('load.R')",
                "x <- read.csv('data/counts.csv')",
                false,
            ),
            (
                "shell",
                "python make.py && mv new.csv data/counts.csv",
                "pd.read_csv('data/counts.csv')",
                true,
            ),
            (
                "shell",
                "curl x -o data/counts.csv; python make.py",
                "pd.read_csv('data/counts.csv')",
                false,
            ),
        ] {
            let opened = uses_in(tool, code, &script(beside));
            let file = opened.iter().find(|file| file.path == path).unwrap();
            assert!(file.may_write, "{code}");
            assert_eq!(file.as_before, as_before, "{code}");
        }
        let read = uses_in("python", "pd.read_csv('data/counts.csv')", &script(""));
        assert_eq!(
            read,
            [Opened {
                path: path.into(),
                as_before: true,
                may_write: false,
            }]
        );
    }

    #[test]
    fn a_default_gives_way_to_the_option_the_script_was_started_with() {
        let script = "p.add_argument('--counts', default='data/counts.csv')";
        let mut files = DATA.to_vec();
        files.push(("fit.py", script));
        for command in [
            "python fit.py --counts data/genes.csv",
            "python fit.py --counts=data/genes.csv",
        ] {
            assert_eq!(
                opened_in("shell", command, &files),
                ["data/genes.csv", "fit.py"]
            );
        }
    }

    #[test]
    fn only_a_script_that_runs_is_looked_into() {
        let files = [
            ("data/counts.csv", ""),
            ("plot.R", "read.csv('data/counts.csv')"),
        ];
        for command in [
            "Rscript plot.R",
            "Rscript --vanilla plot.R > log.txt 2>&1",
            "mkdir -p out && time Rscript ./plot.R",
            "conda run -n r4 Rscript plot.R",
            "R CMD BATCH plot.R",
            "Rscript -e 'source(\"plot.R\")'",
            r"& 'C:\R\bin\Rscript.exe' .\plot.R",
            "for i in 1 2; do Rscript plot.R $i; done",
        ] {
            let opened = opened_in("shell", command, &files);
            assert!(opened.contains(&"data/counts.csv".into()), "{command}");
        }
        for command in [
            "cat plot.R > copy.txt",
            "grep Rscript plot.R",
            "echo Rscript plot.R",
            "cat > notes.md <<'EOF'\nRscript plot.R\nEOF",
            "# Rscript plot.R",
        ] {
            let opened = opened_in("shell", command, &files);
            assert!(!opened.contains(&"data/counts.csv".into()), "{command}");
        }
        assert_eq!(
            opened_in("r", "source('plot.R')", &files),
            ["data/counts.csv", "plot.R"]
        );
        assert_eq!(
            opened_in("python", "print('plot.R')", &files),
            Vec::<String>::new()
        );
    }

    #[test]
    fn paths_are_resolved_against_the_folder_the_script_runs_in() {
        let files = [
            ("counts.csv", ""),
            ("analysis/counts.csv", ""),
            ("analysis/plot.R", "read.csv('counts.csv')"),
        ];
        assert_eq!(
            opened_in("shell", "Rscript analysis/plot.R", &files),
            ["analysis/plot.R", "counts.csv"]
        );
        assert_eq!(
            opened_in("shell", "cd analysis && Rscript plot.R", &files),
            ["analysis/counts.csv", "analysis/plot.R"]
        );
    }

    #[test]
    fn scripts_behind_a_script_are_followed_and_modules_are_named() {
        let files = [
            ("a.csv", ""),
            ("b.csv", ""),
            ("c.csv", ""),
            ("run.sh", "Rscript plot.R \"$1\"\npython fit.py"),
            ("plot.R", "source('theme.R')\nread.csv('a.csv')"),
            ("theme.R", "source('plot.R')\nread.csv('b.csv')"),
            (
                "fit.py",
                "import numpy as np, helpers as h\nfrom lib import io",
            ),
            ("helpers.py", "def genes(): return open('c.csv')"),
            ("lib/io.py", ""),
        ];
        // `c.csv` is only read when something calls the function.
        assert_eq!(
            opened_in("shell", "sh run.sh", &files),
            [
                "a.csv",
                "b.csv",
                "fit.py",
                "helpers.py",
                "lib/io.py",
                "plot.R",
                "run.sh",
                "theme.R"
            ]
        );
    }

    #[test]
    fn odd_code_ends_the_search_and_nothing_else() {
        let deep = format!("open({}'data/counts.csv'", "os.path.join(".repeat(5000));
        let grown = format!("a = 'xx'\n{}", "a = a + a\n".repeat(200));
        for script in [
            deep.as_str(),
            grown.as_str(),
            "'''",
            "\"\\",
            "f'{'",
            "import",
            "from . import",
            "x =",
            "x.",
            ")))",
            "Path(",
            "é = 'ü'",
        ] {
            for name in ["fit.py", "plot.R", "run.sh"] {
                script_opens(name, script);
            }
        }
        for script in ["${", "$", "\"$", "<<", "cat <<EOF", "\\", "'", "a=", "="] {
            script_opens("run.sh", script);
        }
        let large = format!("read.csv('data/counts.csv')\n{}", "#".repeat(600 * 1024));
        assert!(script_opens("plot.R", &large).is_empty());
    }
}
