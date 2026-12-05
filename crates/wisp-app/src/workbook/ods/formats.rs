//! ODF number styles, separated from sparse row expansion. Only format strings
//! and saved scalar values reach SSF; the original ODS never enters QuickJS.
use super::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

const NUMBER: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";
const STYLE: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const FO: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
const ERROR: &str = "Workbook number formats exceed the preview limits.";
const MAX_STYLES: usize = 65_536;

#[derive(Default)]
struct NumberStyle {
    code: String,
    maps: Vec<Rule>,
    unsupported: bool,
}
#[derive(Default)]
struct Binding {
    data: Option<String>,
    parent: Option<String>,
}
#[derive(Default)]
struct Styles {
    numbers: BTreeMap<String, NumberStyle>,
    bindings: BTreeMap<String, Binding>,
    default: Binding,
    date1904: bool,
    text: usize,
    definitions: usize,
    events: usize,
}
struct Literal {
    depth: usize,
    kind: String,
    text: String,
    position: usize,
}
struct Draft {
    name: String,
    kind: String,
    style: NumberStyle,
    elapsed: bool,
    elapsed_written: bool,
    literal: Option<Literal>,
    number_depth: Option<usize>,
}

fn bounded_attr(
    xml: &Xml<'_>,
    tag: &BytesStart<'_>,
    ns: &[u8],
    key: &[u8],
) -> Result<Option<String>> {
    let value = attribute(xml, tag, ns, key)?;
    ensure!(
        value
            .as_ref()
            .is_none_or(|value| value.len() <= MAX_CELL_TEXT),
        "{ERROR}"
    );
    Ok(value)
}
fn digits(xml: &Xml<'_>, tag: &BytesStart<'_>, key: &[u8], default: usize) -> Result<usize> {
    let count =
        bounded_attr(xml, tag, NUMBER, key)?.map_or(Ok(default), |value| value.parse::<usize>())?;
    ensure!(count <= MAX_CELL_TEXT, "{ERROR}");
    Ok(count)
}
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}
fn grouped(integer: String) -> String {
    let padded = format!(
        "{}{integer}",
        "#".repeat(4usize.saturating_sub(integer.len()))
    );
    let mut output = String::new();
    for (at, ch) in padded.chars().enumerate() {
        if at > 0 && (padded.len() - at) % 3 == 0 {
            output.push(',');
        }
        output.push(ch);
    }
    output
}

impl Draft {
    fn token(&mut self, xml: &Xml<'_>, tag: &BytesStart<'_>, depth: usize) -> Result<()> {
        let (namespace, local) = xml.resolver().resolve_element(tag.name());
        let ResolveResult::Bound(namespace) = namespace else {
            return Ok(());
        };
        if namespace.as_ref() == STYLE && local.as_ref() == b"map" {
            if let (Some(condition), Some(target)) = (
                bounded_attr(xml, tag, STYLE, b"condition")?,
                bounded_attr(xml, tag, STYLE, b"apply-style-name")?,
            ) {
                ensure!(self.style.maps.len() < 64, "{ERROR}");
                self.style.maps.push(Rule {
                    predicate: Predicate::parse(&condition),
                    source_len: condition.len(),
                    target,
                });
            }
            return Ok(());
        }
        if namespace.as_ref() == STYLE && local.as_ref() == b"text-properties" {
            if bounded_attr(xml, tag, FO, b"color")?.is_some_and(|color| {
                matches!(color.to_ascii_lowercase().as_str(), "#ff0000" | "red")
            }) {
                self.style.code.insert_str(0, "[Red]");
                ensure!(self.style.code.len() <= MAX_CELL_TEXT, "{ERROR}");
            }
            return Ok(());
        }
        if namespace.as_ref() != NUMBER {
            return Ok(());
        }
        let mut token = String::new();
        match local.as_ref() {
            b"number" => {
                self.number_depth = Some(depth);
                token = "0".repeat(digits(xml, tag, b"min-integer-digits", 1)?.max(1));
                if bounded_attr(xml, tag, NUMBER, b"grouping")?.as_deref() == Some("true") {
                    token = grouped(token);
                }
                let decimals = digits(xml, tag, b"decimal-places", 0)?.max(digits(
                    xml,
                    tag,
                    b"min-decimal-places",
                    0,
                )?);
                if decimals > 0 {
                    token.push('.');
                    token.push_str(&"0".repeat(decimals));
                }
            }
            b"scientific-number" => {
                let decimals = digits(xml, tag, b"decimal-places", 2)?;
                let minimum = digits(xml, tag, b"min-decimal-places", decimals)?;
                ensure!(minimum <= decimals, "{ERROR}");
                token.push('0');
                if decimals > 0 {
                    token.push('.');
                    token.push_str(&"0".repeat(minimum));
                    token.push_str(&"?".repeat(decimals - minimum));
                }
                token.push('E');
                if bounded_attr(xml, tag, NUMBER, b"forced-exponent-sign")?.as_deref()
                    == Some("true")
                {
                    token.push('+');
                }
                token.push_str(&"0".repeat(digits(xml, tag, b"min-exponent-digits", 2)?.max(1)));
            }
            b"fraction" => {
                let integer = digits(xml, tag, b"min-integer-digits", 0)?;
                token = if integer == 0 {
                    "#".into()
                } else {
                    "0".repeat(integer)
                };
                token.push(' ');
                token.push_str(&"?".repeat(digits(xml, tag, b"min-numerator-digits", 1)?.max(1)));
                token.push('/');
                if let Some(denominator) = bounded_attr(xml, tag, NUMBER, b"denominator-value")? {
                    ensure!(denominator.parse::<u64>()? > 0, "{ERROR}");
                    token.push_str(&denominator);
                } else {
                    token.push_str(
                        &"?".repeat(digits(xml, tag, b"min-denominator-digits", 1)?.max(1)),
                    );
                }
            }
            b"text" | b"currency-symbol" | b"fill-character" | b"embedded-text" => {
                self.literal = Some(Literal {
                    depth,
                    kind: String::from_utf8_lossy(local.as_ref()).into_owned(),
                    text: String::new(),
                    position: digits(xml, tag, b"position", 0)?,
                });
            }
            b"text-content" => token.push('@'),
            b"boolean" => token.push_str("General"),
            b"am-pm" => token.push_str("AM/PM"),
            b"year" | b"month" | b"day" | b"day-of-week" | b"era" | b"hours" | b"minutes"
            | b"seconds" => {
                let style = bounded_attr(xml, tag, NUMBER, b"style")?;
                let long = style.as_deref() == Some("long");
                let short = style.as_deref() == Some("short");
                token = match local.as_ref() {
                    b"year" => {
                        if long {
                            "yyyy"
                        } else {
                            "yy"
                        }
                    }
                    b"month" => {
                        let textual =
                            bounded_attr(xml, tag, NUMBER, b"textual")?.as_deref() == Some("true");
                        match (textual, long) {
                            (true, true) => "mmmm",
                            (true, false) => "mmm",
                            (false, true) => "mm",
                            _ => "m",
                        }
                    }
                    b"day" => {
                        if short {
                            "d"
                        } else {
                            "dd"
                        }
                    }
                    b"day-of-week" => {
                        if long {
                            "dddd"
                        } else {
                            "ddd"
                        }
                    }
                    b"era" => {
                        if short {
                            "ee"
                        } else {
                            "eeee"
                        }
                    }
                    b"hours" => {
                        if short {
                            "h"
                        } else {
                            "hh"
                        }
                    }
                    b"minutes" => {
                        if short {
                            "m"
                        } else {
                            "mm"
                        }
                    }
                    _ => {
                        if short {
                            "s"
                        } else {
                            "ss"
                        }
                    }
                }
                .into();
                if self.elapsed
                    && !self.elapsed_written
                    && matches!(local.as_ref(), b"hours" | b"minutes" | b"seconds")
                {
                    token = format!("[{token}]");
                    self.elapsed_written = true;
                }
                if local.as_ref() == b"seconds" {
                    let decimals = digits(xml, tag, b"decimal-places", 0)?;
                    if decimals > 0 {
                        token.push('.');
                        token.push_str(&"0".repeat(decimals));
                    }
                }
            }
            // These have no SSF equivalent; retain the raw saved scalar.
            b"week-of-year" | b"quarter" => self.style.unsupported = true,
            _ => (),
        }
        self.style.code.push_str(&token);
        ensure!(self.style.code.len() <= MAX_CELL_TEXT, "{ERROR}");
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        if let Some(literal) = &mut self.literal {
            ensure!(literal.text.len() + text.len() <= MAX_CELL_TEXT, "{ERROR}");
            literal.text.push_str(text);
        }
        Ok(())
    }

    fn close_literal(&mut self, depth: usize) -> Result<()> {
        if self
            .literal
            .as_ref()
            .is_none_or(|literal| literal.depth != depth)
        {
            return Ok(());
        }
        let literal = self.literal.take().unwrap();
        let text = if literal.kind == "currency-symbol" && literal.text.is_empty() {
            "$"
        } else {
            &literal.text
        };
        let token = if text == "%" && self.kind == "percentage-style" {
            "%".into()
        } else {
            quoted(text)
        };
        if literal.kind == "embedded-text" {
            let at = self
                .style
                .code
                .chars()
                .count()
                .saturating_sub(literal.position);
            let byte = self
                .style
                .code
                .char_indices()
                .nth(at)
                .map_or(self.style.code.len(), |(at, _)| at);
            self.style.code.insert_str(byte, &token);
        } else {
            self.style.code.push_str(&token);
            if literal.kind == "fill-character" {
                self.style.code.push('*');
            }
        }
        ensure!(self.style.code.len() <= MAX_CELL_TEXT, "{ERROR}");
        Ok(())
    }
}

impl Styles {
    fn charge(&mut self, text: usize) -> Result<()> {
        self.text += text;
        self.definitions += 1;
        ensure!(
            self.text <= MAX_TEXT && self.definitions <= MAX_STYLES,
            "{ERROR}"
        );
        Ok(())
    }
    fn parse(&mut self, source: &[u8]) -> Result<()> {
        if source.is_empty() {
            return Ok(());
        }
        let mut xml = NsReader::from_reader(source);
        xml.config_mut().expand_empty_elements = true;
        let (mut depth, mut container, mut draft) = (0usize, None, None::<Draft>);
        let (mut spreadsheet, mut calculation) = (None, None);
        loop {
            let event = xml.read_event()?;
            self.events += 1;
            ensure!(self.events <= MAX_EVENTS, "{ERROR}");
            match event {
                Event::Start(tag) => {
                    depth += 1;
                    ensure!(depth <= 128, "{ERROR}");
                    if let Some(active) = &mut draft {
                        if depth == 4
                            || (active.number_depth == Some(depth - 1)
                                && element(&xml, tag.name(), NUMBER, b"embedded-text"))
                        {
                            active.token(&xml, &tag, depth)?;
                        }
                        continue;
                    }
                    if depth == 2
                        && (element(&xml, tag.name(), OFFICE, b"styles")
                            || element(&xml, tag.name(), OFFICE, b"automatic-styles"))
                    {
                        container = Some(depth);
                    }
                    if depth == 3 && element(&xml, tag.name(), OFFICE, b"spreadsheet") {
                        spreadsheet = Some(depth);
                    }
                    if spreadsheet == Some(depth - 1)
                        && element(&xml, tag.name(), TABLE, b"calculation-settings")
                    {
                        calculation = Some(depth);
                    }
                    if calculation == Some(depth - 1)
                        && element(&xml, tag.name(), TABLE, b"null-date")
                    {
                        self.date1904 = bounded_attr(&xml, &tag, TABLE, b"date-value")?.as_deref()
                            == Some("1904-01-01");
                    }
                    if container != Some(depth.saturating_sub(1)) {
                        continue;
                    }
                    if element(&xml, tag.name(), STYLE, b"style")
                        || element(&xml, tag.name(), STYLE, b"default-style")
                    {
                        if bounded_attr(&xml, &tag, STYLE, b"family")?.as_deref()
                            != Some("table-cell")
                        {
                            continue;
                        }
                        let binding = Binding {
                            data: bounded_attr(&xml, &tag, STYLE, b"data-style-name")?,
                            parent: bounded_attr(&xml, &tag, STYLE, b"parent-style-name")?,
                        };
                        let name = bounded_attr(&xml, &tag, STYLE, b"name")?.unwrap_or_default();
                        self.charge(
                            name.len()
                                + binding.data.as_ref().map_or(0, String::len)
                                + binding.parent.as_ref().map_or(0, String::len),
                        )?;
                        if element(&xml, tag.name(), STYLE, b"default-style") {
                            self.default = binding;
                        } else {
                            self.bindings.insert(name, binding);
                        }
                    } else {
                        let (namespace, local) = xml.resolver().resolve_element(tag.name());
                        if matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == NUMBER)
                            && matches!(
                                local.as_ref(),
                                b"number-style"
                                    | b"currency-style"
                                    | b"percentage-style"
                                    | b"date-style"
                                    | b"time-style"
                                    | b"text-style"
                                    | b"boolean-style"
                            )
                        {
                            draft = Some(Draft {
                                name: bounded_attr(&xml, &tag, STYLE, b"name")?.unwrap_or_default(),
                                kind: String::from_utf8_lossy(local.as_ref()).into_owned(),
                                style: NumberStyle::default(),
                                elapsed: bounded_attr(&xml, &tag, NUMBER, b"truncate-on-overflow")?
                                    .as_deref()
                                    == Some("false"),
                                elapsed_written: false,
                                literal: None,
                                number_depth: None,
                            });
                        }
                    }
                }
                Event::End(_) => {
                    if let Some(active) = &mut draft {
                        active.close_literal(depth)?;
                        if active.number_depth == Some(depth) {
                            active.number_depth = None;
                        }
                    }
                    if depth == 3 {
                        if let Some(active) = draft.take() {
                            self.charge(
                                active.name.len()
                                    + active.style.code.len()
                                    + active
                                        .style
                                        .maps
                                        .iter()
                                        .map(|rule| rule.source_len + rule.target.len())
                                        .sum::<usize>(),
                            )?;
                            self.numbers.insert(active.name, active.style);
                        }
                    }
                    if container == Some(depth) {
                        container = None;
                    }
                    if calculation == Some(depth) {
                        calculation = None;
                    }
                    if spreadsheet == Some(depth) {
                        spreadsheet = None;
                    }
                    depth = depth.checked_sub(1).context(ERROR)?;
                }
                Event::Text(text) => {
                    if let Some(active) = &mut draft {
                        active.text(&text.xml10_content()?)?;
                    }
                }
                Event::CData(text) => {
                    if let Some(active) = &mut draft {
                        active.text(&text.decode()?)?;
                    }
                }
                Event::GeneralRef(reference) => {
                    if let Some(active) = &mut draft {
                        if let Some(ch) = reference.resolve_char_ref()? {
                            active.text(&ch.to_string())?;
                        } else {
                            active.text(&quick_xml::escape::unescape(&format!(
                                "&{};",
                                reference.decode()?
                            ))?)?;
                        }
                    }
                }
                Event::DocType(_) => anyhow::bail!("{ERROR}"),
                Event::Eof => {
                    ensure!(depth == 0, "{ERROR}");
                    break;
                }
                _ => (),
            }
        }
        Ok(())
    }
    fn code(&self, name: Option<&str>, number: Option<f64>) -> Option<(&str, bool)> {
        let mut binding = name
            .and_then(|name| self.bindings.get(name))
            .unwrap_or(&self.default);
        let mut visited = BTreeSet::new();
        let mut data = None;
        for _ in 0..64 {
            if let Some(name) = &binding.data {
                data = Some(name);
                break;
            }
            let Some(parent) = binding.parent.as_deref() else {
                data = self.default.data.as_ref();
                break;
            };
            if !visited.insert(parent) {
                return None;
            }
            binding = self.bindings.get(parent)?;
        }
        let mut style = self.numbers.get(data?)?;
        visited.clear();
        for _ in 0..64 {
            if let Some(rule) = style.maps.iter().find(|rule| {
                number.is_some_and(|number| {
                    rule.predicate
                        .is_some_and(|predicate| predicate.matches(number))
                })
            }) {
                let target = &rule.target;
                if !visited.insert(target) {
                    return None;
                }
                style = self.numbers.get(target)?;
            } else {
                // The legacy >=0 map forms positive;negative SSF sections.
                // Its negative section formats the magnitude, keeping any
                // explicit minus/parentheses supplied by the ODF style.
                let magnitude = number.is_some_and(|number| number < 0.)
                    && style.maps.iter().any(|rule| {
                        rule.predicate
                            == Some(Predicate {
                                operation: Comparison::Ge,
                                right: 0.,
                            })
                    });
                return (!style.unsupported && !style.code.is_empty())
                    .then_some((style.code.as_str(), magnitude));
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Comparison {
    Ge,
    Le,
    Ne,
    Eq,
    Gt,
    Lt,
}
#[derive(Clone, Copy, PartialEq)]
struct Predicate {
    operation: Comparison,
    right: f64,
}
struct Rule {
    predicate: Option<Predicate>,
    source_len: usize,
    target: String,
}
impl Predicate {
    fn parse(condition: &str) -> Option<Self> {
        let rest = condition.trim().strip_prefix("value()")?.trim();
        for (operator, operation) in [
            (">=", Comparison::Ge),
            ("<=", Comparison::Le),
            ("!=", Comparison::Ne),
            ("=", Comparison::Eq),
            (">", Comparison::Gt),
            ("<", Comparison::Lt),
        ] {
            if let Some(right) = rest
                .strip_prefix(operator)
                .and_then(|right| right.trim().parse::<f64>().ok())
                .filter(|right| right.is_finite())
            {
                return Some(Self { operation, right });
            }
        }
        None
    }
    fn matches(self, value: f64) -> bool {
        match self.operation {
            Comparison::Ge => value >= self.right,
            Comparison::Le => value <= self.right,
            Comparison::Ne => value != self.right,
            Comparison::Eq => value == self.right,
            Comparison::Gt => value > self.right,
            Comparison::Lt => value < self.right,
        }
    }
}

fn duration_days(source: &str) -> Option<f64> {
    let (sign, source) = source
        .strip_prefix('-')
        .map_or((1., source), |source| (-1., source));
    let mut source = source.strip_prefix('P')?;
    let (mut time, mut last, mut seconds, mut count) = (false, 0, 0., 0);
    while !source.is_empty() {
        if let Some(rest) = source.strip_prefix('T') {
            if time {
                return None;
            }
            time = true;
            source = rest;
            if source.is_empty() {
                return None;
            }
            continue;
        }
        let at = source.find(|ch: char| !ch.is_ascii_digit() && ch != '.')?;
        let value = source[..at]
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())?;
        let unit = source.as_bytes()[at];
        let (rank, multiplier) = match (time, unit) {
            (false, b'D') => (1, 86400.),
            (true, b'H') => (2, 3600.),
            (true, b'M') => (3, 60.),
            (true, b'S') => (4, 1.),
            _ => return None,
        };
        if rank <= last {
            return None;
        }
        last = rank;
        seconds += value * multiplier;
        count += 1;
        source = &source[at + 1..];
    }
    (count > 0 && seconds.is_finite()).then_some(sign * seconds / 86400.)
}

struct Recipe {
    value: Value,
    kind: &'static str,
    format: Arc<str>,
}
pub(super) struct Formatter {
    styles: Styles,
    pending: Vec<Option<Recipe>>,
    codes: BTreeMap<String, Arc<str>>,
}
impl Formatter {
    pub(super) fn new(content: &[u8], styles: &[u8]) -> Result<Self> {
        let mut parsed = Styles::default();
        parsed.parse(styles)?;
        parsed.date1904 = false; // Calculation settings belong to content.xml.
        parsed.parse(content)?;
        Ok(Self {
            styles: parsed,
            pending: Vec::new(),
            codes: BTreeMap::new(),
        })
    }
    pub(super) fn push(&mut self, cell: &DraftCell) {
        let recipe = (|| {
            if cell.explicit_string || !cell.text.is_empty() {
                return None;
            }
            let raw = cell.cached.as_deref()?;
            let (mut value, kind, default) = match cell.value_type.as_str() {
                "float" | "percentage" | "currency" => (
                    json!(raw
                        .parse::<f64>()
                        .ok()
                        .filter(|number| number.is_finite())?),
                    "n",
                    "General",
                ),
                "date" => (json!(raw), "d", "m/d/yy"),
                "time" => {
                    let days = duration_days(raw)?;
                    // SSF renders negative time serials as empty strings.
                    // Keep those saved durations readable instead.
                    if days < 0. {
                        return None;
                    }
                    (json!(days), "n", "hh:mm:ss")
                }
                "boolean" => (
                    json!(match raw {
                        "TRUE" => true,
                        "FALSE" => false,
                        _ => return None,
                    }),
                    "b",
                    "General",
                ),
                _ => return None,
            };
            let (format, magnitude) = self
                .styles
                .code(cell.style.as_deref(), value.as_f64())
                .unwrap_or((default, false));
            if magnitude {
                value = json!(value.as_f64().unwrap().abs());
            }
            let format = self
                .codes
                .entry(format.to_owned())
                .or_insert_with(|| Arc::from(format))
                .clone();
            Some(Recipe {
                value,
                kind,
                format,
            })
        })();
        self.pending.push(recipe);
    }
    pub(super) fn apply(self, book: &mut Workbook) -> Result<()> {
        if self.pending.iter().all(Option::is_none) {
            return Ok(());
        }
        let mut formats = Vec::new();
        let mut indexes = BTreeMap::new();
        let (mut format_bytes, mut reserved) = (0usize, 0usize);
        let mut cells = Vec::new();
        let mut pending = self.pending.into_iter();
        for sheet in &book.sheets {
            reserved += sheet.name.len()
                + sheet
                    .links
                    .iter()
                    .map(|link| link.target.len())
                    .sum::<usize>();
            for cell in &sheet.cells {
                reserved += cell.formula.as_ref().map_or(0, String::len);
                let recipe = pending.next().context(ERROR)?;
                let (value, kind, style) = if let Some(recipe) = recipe {
                    let index = if let Some(index) = indexes.get(&recipe.format) {
                        *index
                    } else {
                        format_bytes += recipe.format.len();
                        ensure!(format_bytes <= MAX_TEXT, "{ERROR}");
                        let index = formats.len();
                        formats.push(recipe.format.to_string());
                        indexes.insert(recipe.format, index);
                        index
                    };
                    (recipe.value, recipe.kind, index)
                } else {
                    (Value::Null, "skip", 0)
                };
                cells.push(
                    json!({ "value": value, "kind": kind, "style": style, "fallback": cell.text }),
                );
            }
        }
        ensure!(
            pending.next().is_none() && cells.len() <= MAX_CELLS && reserved <= MAX_TEXT,
            "{ERROR}"
        );
        let request = json!({ "cells": cells, "formats": formats, "date1904": self.styles.date1904, "string": MAX_CELL_TEXT, "budget": MAX_TEXT - reserved }).to_string();
        let output = super::super::binary::format_values(&request).context(ERROR)?;
        #[derive(serde::Deserialize)]
        struct Shown {
            text: String,
            truncated: bool,
        }
        let shown: Vec<Shown> = serde_json::from_str(&output)?;
        ensure!(shown.len() == cells.len(), "{ERROR}");
        let mut shown = shown.into_iter();
        for sheet in &mut book.sheets {
            for cell in &mut sheet.cells {
                let shown = shown.next().context(ERROR)?;
                reserved += shown.text.len();
                ensure!(
                    shown.text.len() <= MAX_CELL_TEXT && reserved <= MAX_TEXT,
                    "{ERROR}"
                );
                cell.text = shown.text;
                sheet.truncated |= shown.truncated;
            }
            book.truncated |= sheet.truncated;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture;
    use super::*;
    fn read(styles: &str, sheets: &str) -> Workbook {
        super::super::super::read(&fixture::ods(&fixture::styled_document(styles, sheets))).unwrap()
    }
    fn table(cell: &str) -> String {
        format!(
            "<table:table table:name='A'><table:table-row>{cell}</table:table-row></table:table>"
        )
    }

    #[test]
    fn workbook_ods_styles_format_saved_scalars_without_display_paragraphs() {
        let bytes = fixture::formatted();
        let book = super::super::super::read(&bytes).unwrap();
        assert!(!book.truncated);
        let sheet = &book.sheets[0];
        let shown = (0..10)
            .map(|column| sheet.cell(0, column).unwrap().text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                "12.50%",
                "$1,234.50",
                "1.23E+04",
                "1 1/2",
                "36:30:00",
                "2026-12-05 08:30",
                "1.3 µg",
                "(2.50)",
                "0.00",
                "12中34"
            ]
        );
        assert_eq!(sheet.cell(1, 0).unwrap().text, "25.00%");
        assert_eq!(
            sheet.cell(1, 0).unwrap().formula.as_deref(),
            Some("of:=[.A1]*2")
        );
        assert_eq!(sheet.cell(1, 1).unwrap().text, "1,25 µg (saved)");
        // Compare the legacy-supported patterns with the pinned old decoder.
        let legacy = super::super::super::binary::read(&bytes).unwrap();
        for column in 0..9 {
            assert_eq!(
                sheet.cell(0, column).unwrap().text,
                legacy.sheets[0].cell(0, column).unwrap().text,
                "column {column}"
            );
        }
    }

    #[test]
    fn workbook_ods_styles_inherit_named_default_and_automatic_overrides() {
        let common = r#"<number:number-style style:name="N"><number:number number:decimal-places="1"/></number:number-style><style:default-style style:family="table-cell" style:data-style-name="N"/><style:style style:name="parent" style:family="table-cell" style:data-style-name="N"/>"#;
        let automatic = r#"<number:number-style style:name="N"><number:number number:decimal-places="3"/></number:number-style><style:style style:name="child" style:family="table-cell" style:parent-style-name="parent"/>"#;
        let sheet = table(
            r#"<table:table-cell table:style-name="child" office:value="2"/><table:table-cell office:value="3"/>"#,
        );
        let book = super::super::super::read(&fixture::with_styles_file(common, automatic, &sheet))
            .unwrap();
        assert_eq!(
            book.sheets[0]
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            ["2.000", "3.000"]
        );
    }

    #[test]
    fn workbook_ods_styles_namespace_aliases_foreign_rebinding_and_body_styles_are_scoped() {
        let styles = r#"<number:percentage-style style:name="N"><number:number number:decimal-places="1"/><number:text>%</number:text></number:percentage-style><style:style style:name="p" style:family="table-cell" style:data-style-name="N"/>"#;
        let sheet = table(r#"<table:table-cell table:style-name="p" office:value="0.125"/>"#);
        let mut source = fixture::styled_document(styles, &sheet);
        for (from, to) in [("number", "n"), ("style", "st")] {
            for before in ["<", "</", " "] {
                source = source.replace(&format!("{before}{from}:"), &format!("{before}{to}:"));
            }
            source = source.replace(&format!("xmlns:{from}="), &format!("xmlns:{to}="));
        }
        let book = super::super::super::read(&fixture::ods(&source)).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "12.5%");
        let foreign = source.replace(
            "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0",
            "urn:foreign",
        );
        let book = super::super::super::read(&fixture::ods(&foreign)).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "0.125");
        let book = read("", &format!("{styles}{sheet}"));
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "0.125");
    }

    #[test]
    fn workbook_ods_styles_cycles_and_unrepresentable_formats_keep_values() {
        let styles = r#"<style:style style:name="a" style:family="table-cell" style:parent-style-name="b"/><style:style style:name="b" style:family="table-cell" style:parent-style-name="a"/><number:number-style style:name="M"><number:number/><style:map style:condition="value()&gt;=0" style:apply-style-name="M"/></number:number-style><style:style style:name="m" style:family="table-cell" style:data-style-name="M"/><number:date-style style:name="W"><number:week-of-year/></number:date-style><style:style style:name="w" style:family="table-cell" style:data-style-name="W"/>"#;
        let book = read(
            styles,
            &table(
                r#"<table:table-cell table:style-name="a" office:value="1"/><table:table-cell table:style-name="m" office:value="2"/><table:table-cell table:style-name="w" office:value="3"/>"#,
            ),
        );
        assert_eq!(
            book.sheets[0]
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        for (condition, number, matched) in [
            ("value() >= 1", 2., true),
            ("value() < -1", -2., true),
            ("value()!=0", 0., false),
            ("value()=NaN", 1., false),
            ("system('x')", 1., false),
        ] {
            assert_eq!(
                Predicate::parse(condition).is_some_and(|predicate| predicate.matches(number)),
                matched
            );
        }
    }

    #[test]
    fn workbook_ods_styles_bound_format_expansion_definitions_and_xml() {
        for styles in [
            "<number:number-style style:name='N'><number:number number:decimal-places='18446744073709551615'/></number:number-style>".to_string(),
            format!("<number:number-style style:name='N'><number:text>{}</number:text></number:number-style>", "x".repeat(MAX_CELL_TEXT + 1)),
            format!("<number:number-style style:name='N'><number:text>{}</number:text><style:text-properties fo:color='red'/></number:number-style>", "x".repeat(MAX_CELL_TEXT - 2)),
            format!("<number:number-style style:name='N'>{}</number:number-style>", "<style:map style:condition='value()=0' style:apply-style-name='N'/>".repeat(65)),
        ] {
            assert!(Formatter::new(fixture::styled_document(&styles, "").as_bytes(), &[]).is_err());
        }
        let source = fixture::styled_document(
            "<number:number-style style:name='N'><number:number/></number:number-style>",
            "",
        );
        let mut styles = Styles {
            definitions: MAX_STYLES,
            ..Default::default()
        };
        assert!(styles.parse(source.as_bytes()).is_err());
        let mut styles = Styles {
            text: MAX_TEXT,
            ..Default::default()
        };
        assert!(styles.parse(source.as_bytes()).is_err());
        let mut styles = Styles {
            events: MAX_EVENTS,
            ..Default::default()
        };
        assert!(styles.parse(b"<x/>").is_err());
        let deep = format!("{}{}", "<x>".repeat(129), "</x>".repeat(129));
        assert!(Styles::default().parse(deep.as_bytes()).is_err());
        assert!(Styles::default()
            .parse(b"<!DOCTYPE x [<!ENTITY e 'x'>]><x/>")
            .is_err());
    }

    #[test]
    fn workbook_ods_styles_duration_and_1904_dates_are_explicit() {
        assert_eq!(duration_days("PT36H30M"), Some(36.5 / 24.));
        assert_eq!(
            duration_days("-P1DT2H3M4.5S"),
            Some(-(86400. + 7200. + 180. + 4.5) / 86400.)
        );
        for invalid in [
            "P", "PT", "P1Y", "P1M", "PT1S1H", "PT1M1M", "PT-1S", "P1DT", "PTNaNS",
        ] {
            assert!(duration_days(invalid).is_none(), "{invalid}");
        }
        let style = r#"<number:date-style style:name="N"><number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/></number:date-style><style:style style:name="d" style:family="table-cell" style:data-style-name="N"/>"#;
        let sheet = format!("<table:calculation-settings><table:null-date table:date-value='1904-01-01'/></table:calculation-settings>{}", table(r#"<table:table-cell table:style-name="d" office:value="0"/><table:table-cell table:style-name="d" office:value-type="date" office:date-value="2026-12-05"/><table:table-cell office:value-type="time" office:time-value="PT1H30M"/>"#));
        let book = read(style, &sheet);
        assert_eq!(
            book.sheets[0]
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            ["1904-01-01", "2026-12-05", "01:30:00"]
        );
        let book = read(
            "",
            &table(
                r#"<table:table-cell office:value-type="time" office:time-value="-P1DT2H"/><table:table-cell office:value-type="time" office:time-value="P1Y"/><table:table-cell office:value-type="time" office:time-value="PT0.5S"/>"#,
            ),
        );
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "-P1DT2H");
        assert_eq!(book.sheets[0].cell(0, 1).unwrap().text, "P1Y");
        assert!(!book.sheets[0].cell(0, 2).unwrap().text.is_empty());
    }

    #[test]
    fn workbook_ods_styles_repeated_cells_share_codes_and_bound_formatted_output() {
        let literal = "中".repeat(1000);
        let styles = format!("<number:number-style style:name='N'><number:text>{literal}</number:text><number:number/></number:number-style><style:style style:name='s' style:family='table-cell' style:data-style-name='N'/>");
        let source = fixture::styled_document(&styles, "");
        let mut formatter = Formatter::new(source.as_bytes(), &[]).unwrap();
        let raw = format!(
            r#"<c xmlns:office="{}" xmlns:table="{}" table:style-name="s" office:value="1"/>"#,
            std::str::from_utf8(OFFICE).unwrap(),
            std::str::from_utf8(TABLE).unwrap()
        );
        let mut xml = NsReader::from_reader(raw.as_bytes());
        let Event::Empty(tag) = xml.read_event().unwrap() else {
            panic!("cell")
        };
        let cell = DraftCell::new(&xml, &tag, 1, 0).unwrap();
        for _ in 0..10_000 {
            formatter.push(&cell);
        }
        assert_eq!(formatter.codes.len(), 1);
        assert!(Arc::ptr_eq(
            &formatter.pending[0].as_ref().unwrap().format,
            &formatter.pending[9_999].as_ref().unwrap().format
        ));

        let sheets = "<table:table table:name='A'><table:table-row table:number-rows-repeated='2000'><table:table-cell table:style-name='s' office:value='1'/></table:table-row></table:table><table:table table:name='Later'/>";
        let book = read(&styles, sheets);
        assert!(book.truncated);
        assert_eq!(book.sheets[1].name, "Later");
        assert_eq!(book.sheets[0].cells.len(), 2000);
        assert!(book.sheets[0].cells[0].text.starts_with(&literal));
        assert!(book.sheets[0].cells.last().unwrap().text.is_empty());
        let text_bytes = book
            .sheets
            .iter()
            .map(|sheet| {
                sheet.name.len()
                    + sheet
                        .cells
                        .iter()
                        .map(|cell| cell.text.len())
                        .sum::<usize>()
            })
            .sum::<usize>();
        assert!(text_bytes <= MAX_TEXT);
    }
}
