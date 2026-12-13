//! KiCad 10 design-variant data in a schematic source.
//!
//! One parser, shared by every variant tool: for each placed symbol and each
//! `(instances (project P (path I …)))` row it returns the base attributes,
//! the variant clauses with their tokens and byte ranges, and where a new
//! clause goes. Reading only; edits are byte-range splices built by callers
//! from the ranges reported here (see `writer::apply_edits`).
//!
//! Grammar (eeschema 10.0.8): a clause is `(variant (name N) …)` inside a
//! `(path …)` row, with the children `dnp`, `exclude_from_sim`, `in_bom`,
//! `on_board`, `in_pos_files` (yes/no) and `(field (name F) (value V))`.
//! Anything else is an unknown token; KiCad refuses to load such a file.

use crate::writer::{find_block_with_leading_whitespace, find_direct_child_blocks_at};
use crate::{parse_sexp, quoted, SexpError, SexpNode};

/// Byte range `(start, end)` into the scanned source.
pub type Span = (usize, usize);

/// Every placed symbol of one schematic source.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantScan {
    pub symbols: Vec<PlacedSymbol>,
}

/// A top-level `(symbol …)` placement (library definitions are skipped).
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedSymbol {
    pub uuid: Option<String>,
    pub lib_id: String,
    pub unit: Option<u32>,
    pub base: SymbolAttributes,
    /// `(property "Name" "Value")` pairs in file order.
    pub fields: Vec<(String, String)>,
    pub span: Span,
    pub rows: Vec<InstanceRow>,
}

impl PlacedSymbol {
    /// The base value of a field (property), if the symbol has it.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Base attributes of a placement; absent tokens take KiCad's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolAttributes {
    pub dnp: bool,
    pub in_bom: bool,
    pub on_board: bool,
    pub in_pos_files: bool,
    pub exclude_from_sim: bool,
}

impl Default for SymbolAttributes {
    fn default() -> Self {
        Self {
            dnp: false,
            in_bom: true,
            on_board: true,
            in_pos_files: true,
            exclude_from_sim: false,
        }
    }
}

impl SymbolAttributes {
    pub fn get(&self, flag: ClauseFlag) -> bool {
        match flag {
            ClauseFlag::Dnp => self.dnp,
            ClauseFlag::ExcludeFromSim => self.exclude_from_sim,
            ClauseFlag::InBom => self.in_bom,
            ClauseFlag::OnBoard => self.on_board,
            ClauseFlag::InPosFiles => self.in_pos_files,
        }
    }

    pub fn set(&mut self, flag: ClauseFlag, value: bool) {
        match flag {
            ClauseFlag::Dnp => self.dnp = value,
            ClauseFlag::ExcludeFromSim => self.exclude_from_sim = value,
            ClauseFlag::InBom => self.in_bom = value,
            ClauseFlag::OnBoard => self.on_board = value,
            ClauseFlag::InPosFiles => self.in_pos_files = value,
        }
    }
}

/// One `(path …)` row of a placement's `(instances …)`.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceRow {
    pub project: String,
    pub path: String,
    pub reference: String,
    pub unit: Option<u32>,
    pub span: Span,
    /// Where a new clause is inserted: after the last clause, else after
    /// `(unit N)`, else after `(reference …)`.
    pub insert_at: usize,
    /// Whitespace before `(path` on its line.
    pub path_indent: String,
    /// Line ending of the row's line (`"\r\n"` or `"\n"`).
    pub newline: String,
    pub clauses: Vec<VariantClause>,
}

impl InstanceRow {
    /// One indentation step as used by this file (tab or two spaces).
    pub fn indent_unit(&self) -> &'static str {
        indent_unit(&self.path_indent)
    }
}

/// The yes/no children of a clause, in KiCad's write order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ClauseFlag {
    Dnp,
    ExcludeFromSim,
    InBom,
    OnBoard,
    InPosFiles,
}

impl ClauseFlag {
    pub const ALL: [ClauseFlag; 5] = [
        ClauseFlag::Dnp,
        ClauseFlag::ExcludeFromSim,
        ClauseFlag::InBom,
        ClauseFlag::OnBoard,
        ClauseFlag::InPosFiles,
    ];

    pub fn token(self) -> &'static str {
        match self {
            ClauseFlag::Dnp => "dnp",
            ClauseFlag::ExcludeFromSim => "exclude_from_sim",
            ClauseFlag::InBom => "in_bom",
            ClauseFlag::OnBoard => "on_board",
            ClauseFlag::InPosFiles => "in_pos_files",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|flag| flag.token() == token)
    }
}

/// A `(variant …)` clause of an instance row.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantClause {
    pub name: String,
    /// The quoted name token, quotes included.
    pub name_span: Span,
    pub span: Span,
    /// `span` plus the leading whitespace and line break before it.
    pub removal: Span,
    /// Whitespace before `(variant` on its line.
    pub indent: String,
    pub children: Vec<ClauseChild>,
}

impl VariantClause {
    pub fn flag(&self, flag: ClauseFlag) -> Option<bool> {
        self.children.iter().find_map(|child| match child.kind {
            ClauseChildKind::Flag(found, value) if found == flag => Some(value),
            _ => None,
        })
    }

    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| value)
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.children.iter().filter_map(|child| match &child.kind {
            ClauseChildKind::Field { name, value, .. } => Some((name.as_str(), value.as_str())),
            _ => None,
        })
    }

    /// Heads of children the grammar does not know (or malformed ones).
    pub fn unknown_tokens(&self) -> Vec<&str> {
        self.children
            .iter()
            .filter_map(|child| match &child.kind {
                ClauseChildKind::Unknown(token) => Some(token.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClauseChild {
    pub kind: ClauseChildKind,
    pub span: Span,
    pub removal: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClauseChildKind {
    Name,
    Flag(ClauseFlag, bool),
    Field {
        name: String,
        value: String,
        /// The quoted value token, quotes included.
        value_span: Span,
    },
    /// Unknown or malformed child, by its head (or the atom itself).
    Unknown(String),
}

/// Contents of a clause to be written in KiCad's layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClauseSpec {
    pub name: String,
    /// Written in KiCad's order (`ClauseFlag::ALL`), whatever order given.
    pub flags: Vec<(ClauseFlag, bool)>,
    pub fields: Vec<(String, String)>,
}

/// Scan one schematic source.
pub fn scan_schematic_variants(source: &str) -> Result<VariantScan, SexpError> {
    // Full parse first: unbalanced or malformed input is an error, not a
    // partial scan.
    parse_sexp(source)?;
    let root = source.find('(').ok_or_else(|| SexpError::Parse {
        offset: 0,
        message: "no S-expression in source".into(),
    })?;
    let mut symbols = Vec::new();
    for span in find_direct_child_blocks_at(source, root) {
        if head(source, span.0) == "symbol" {
            symbols.push(scan_symbol(source, span)?);
        }
    }
    Ok(VariantScan { symbols })
}

fn scan_symbol(source: &str, span: Span) -> Result<PlacedSymbol, SexpError> {
    let mut symbol = PlacedSymbol {
        uuid: None,
        lib_id: String::new(),
        unit: None,
        base: SymbolAttributes::default(),
        fields: Vec::new(),
        span,
        rows: Vec::new(),
    };
    for child in find_direct_child_blocks_at(source, span.0) {
        let token = head(source, child.0);
        match token {
            "lib_id" => symbol.lib_id = atom(source, child, 1)?.unwrap_or_default(),
            "uuid" => symbol.uuid = atom(source, child, 1)?,
            "unit" => symbol.unit = atom(source, child, 1)?.and_then(|unit| unit.parse().ok()),
            "property" => {
                let node = parse_sexp(&source[child.0..child.1])?;
                let offset =
                    usize::from(matches!(node.get(1), Some(SexpNode::Atom(a)) if a == "private"));
                if let (Some(name), Some(value)) = (
                    node.get(1 + offset).and_then(SexpNode::as_str),
                    node.get(2 + offset).and_then(SexpNode::as_str),
                ) {
                    symbol.fields.push((name.to_owned(), value.to_owned()));
                }
            }
            "instances" => {
                for project in find_direct_child_blocks_at(source, child.0) {
                    if head(source, project.0) != "project" {
                        continue;
                    }
                    let project_name = atom(source, project, 1)?.unwrap_or_default();
                    for path in find_direct_child_blocks_at(source, project.0) {
                        if head(source, path.0) == "path" {
                            symbol.rows.push(scan_row(source, path, &project_name)?);
                        }
                    }
                }
            }
            _ => {
                if let Some(flag) = ClauseFlag::from_token(token) {
                    if let Some(value) = yes_no(atom(source, child, 1)?.as_deref()) {
                        symbol.base.set(flag, value);
                    }
                }
            }
        }
    }
    Ok(symbol)
}

fn scan_row(source: &str, span: Span, project: &str) -> Result<InstanceRow, SexpError> {
    let (path_indent, newline) = line_layout(source, span.0);
    let mut row = InstanceRow {
        project: project.to_owned(),
        path: atom(source, span, 1)?.unwrap_or_default(),
        reference: String::new(),
        unit: None,
        span,
        insert_at: 0,
        path_indent,
        newline,
        clauses: Vec::new(),
    };
    let mut after_reference = None;
    let mut after_unit = None;
    for child in find_direct_child_blocks_at(source, span.0) {
        match head(source, child.0) {
            "reference" => {
                row.reference = atom(source, child, 1)?.unwrap_or_default();
                after_reference = Some(child.1);
            }
            "unit" => {
                row.unit = atom(source, child, 1)?.and_then(|unit| unit.parse().ok());
                after_unit = Some(child.1);
            }
            "variant" => row.clauses.push(scan_clause(source, child)?),
            _ => {}
        }
    }
    row.insert_at = row
        .clauses
        .last()
        .map(|clause| clause.span.1)
        .or(after_unit)
        .or(after_reference)
        .unwrap_or_else(|| {
            // `(path "…")` without children: right after the path string.
            source[..span.1 - 1].trim_end().len()
        });
    Ok(row)
}

fn scan_clause(source: &str, span: Span) -> Result<VariantClause, SexpError> {
    let removal = removal_of(source, span.0)?;
    let mut clause = VariantClause {
        name: String::new(),
        name_span: (0, 0),
        span,
        removal,
        indent: line_layout(source, span.0).0,
        children: Vec::new(),
    };
    // Atoms directly inside the clause (`(variant foo)`) are unknown tokens.
    let node = parse_sexp(&source[span.0..span.1])?;
    for stray in node.children().unwrap_or(&[]).iter().skip(1) {
        if let Some(text) = stray.as_str() {
            clause.children.push(ClauseChild {
                kind: ClauseChildKind::Unknown(text.to_owned()),
                span,
                removal,
            });
        }
    }
    let mut has_name = false;
    for child in find_direct_child_blocks_at(source, span.0) {
        let token = head(source, child.0);
        let node = parse_sexp(&source[child.0..child.1])?;
        let len = node.children().map_or(0, <[SexpNode]>::len);
        let kind = match token {
            "name" if !has_name && len == 2 && matches!(node.get(1), Some(SexpNode::Str(_))) => {
                has_name = true;
                clause.name = node
                    .get(1)
                    .and_then(SexpNode::as_str)
                    .unwrap_or_default()
                    .to_owned();
                clause.name_span = quoted_span(source, child).unwrap_or(child);
                ClauseChildKind::Name
            }
            "field" => match (field_override(&node), field_value_span(source, child)) {
                (Some((name, value)), Some(value_span)) => ClauseChildKind::Field {
                    name,
                    value,
                    value_span,
                },
                _ => ClauseChildKind::Unknown(token.to_owned()),
            },
            _ => match (
                ClauseFlag::from_token(token),
                yes_no(node.get(1).and_then(SexpNode::as_str)),
            ) {
                (Some(flag), Some(value)) if len == 2 => ClauseChildKind::Flag(flag, value),
                _ => ClauseChildKind::Unknown(token.to_owned()),
            },
        };
        clause.children.push(ClauseChild {
            kind,
            span: child,
            removal: removal_of(source, child.0)?,
        });
    }
    if !has_name {
        clause.children.push(ClauseChild {
            kind: ClauseChildKind::Unknown("name".into()),
            span,
            removal,
        });
    }
    Ok(clause)
}

fn field_override(node: &SexpNode) -> Option<(String, String)> {
    let children = node.children()?;
    if children.len() != 3 {
        return None;
    }
    let name = node.find("name")?;
    let value = node.find("value")?;
    if name.children()?.len() != 2 || value.children()?.len() != 2 {
        return None;
    }
    Some((
        name.get(1)?.as_str()?.to_owned(),
        value.get(1)?.as_str()?.to_owned(),
    ))
}

fn field_value_span(source: &str, field: Span) -> Option<Span> {
    let value = find_direct_child_blocks_at(source, field.0)
        .into_iter()
        .find(|child| head(source, child.0) == "value")?;
    quoted_span(source, value)
}

/// Format a new clause for `row`, including the line break and indentation
/// before it, so that inserting the result at `row.insert_at` gives KiCad's
/// own multi-line layout.
pub fn format_variant_clause(spec: &ClauseSpec, row: &InstanceRow) -> String {
    let unit = row.indent_unit();
    let nl = row.newline.as_str();
    let clause_indent = format!("{}{unit}", row.path_indent);
    let child_indent = format!("{clause_indent}{unit}");
    let mut out = format!("{nl}{clause_indent}(variant");
    out.push_str(&format_clause_name(&spec.name, &child_indent, nl));
    for flag in ClauseFlag::ALL {
        if let Some((_, value)) = spec.flags.iter().find(|(found, _)| *found == flag) {
            out.push_str(&format_clause_flag(flag, *value, &child_indent, nl));
        }
    }
    for (name, value) in &spec.fields {
        out.push_str(&format_clause_field(name, value, &child_indent, unit, nl));
    }
    out.push_str(&format!("{nl}{clause_indent})"));
    out
}

/// `{nl}{indent}(name "N")`.
pub fn format_clause_name(name: &str, indent: &str, nl: &str) -> String {
    format!("{nl}{indent}(name {})", quoted(name))
}

/// `{nl}{indent}(dnp yes)` and the like.
pub fn format_clause_flag(flag: ClauseFlag, value: bool, indent: &str, nl: &str) -> String {
    let value = if value { "yes" } else { "no" };
    format!("{nl}{indent}({} {value})", flag.token())
}

/// A multi-line `(field (name …) (value …))` child.
pub fn format_clause_field(name: &str, value: &str, indent: &str, unit: &str, nl: &str) -> String {
    let inner = format!("{indent}{unit}");
    format!(
        "{nl}{indent}(field{nl}{inner}(name {}){nl}{inner}(value {}){nl}{indent})",
        quoted(name),
        quoted(value)
    )
}

/// One indentation step matching `indent`: a tab, unless the file indents
/// with spaces.
pub fn indent_unit(indent: &str) -> &'static str {
    if !indent.is_empty() && !indent.contains('\t') {
        "  "
    } else {
        "\t"
    }
}

// ─── helpers ─────────────────────────────────────────────────────────────────

/// Head token of the list starting at `start` (`(head …`).
fn head(source: &str, start: usize) -> &str {
    let rest = &source[start + 1..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == '"')
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The n-th element of the list at `span`, as a string.
fn atom(source: &str, span: Span, n: usize) -> Result<Option<String>, SexpError> {
    // Only the header of big lists matters: parse just this list.
    let node = parse_sexp(&source[span.0..span.1])?;
    Ok(node.get(n).and_then(SexpNode::as_str).map(str::to_owned))
}

fn yes_no(value: Option<&str>) -> Option<bool> {
    match value? {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn removal_of(source: &str, start: usize) -> Result<Span, SexpError> {
    find_block_with_leading_whitespace(source, start).ok_or(SexpError::Parse {
        offset: start,
        message: "unbalanced block".into(),
    })
}

/// The quoted string (quotes included) that is the second element of the
/// list at `span`.
fn quoted_span(source: &str, span: Span) -> Option<Span> {
    let bytes = source.as_bytes();
    let start = span.0 + source[span.0..span.1].find('"')?;
    let mut i = start + 1;
    while i < span.1 {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some((start, i + 1)),
            _ => i += 1,
        }
    }
    None
}

/// Indentation before `pos` on its line, and the file's line ending there.
fn line_layout(source: &str, pos: usize) -> (String, String) {
    let line_start = source[..pos].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = source[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let crlf = if line_start > 0 {
        line_start >= 2 && source.as_bytes()[line_start - 2] == b'\r'
    } else {
        source[pos..]
            .find('\n')
            .is_some_and(|i| i > 0 && source.as_bytes()[pos + i - 1] == b'\r')
    };
    (indent, if crlf { "\r\n" } else { "\n" }.to_owned())
}

// ─── edit planning ───────────────────────────────────────────────────────────

/// What to do with a variant's `dnp` for one placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnpChange {
    Keep,
    /// The variant's effective state; written only when it differs from the
    /// base placement.
    Set(bool),
    /// Remove the clause's `dnp` child.
    Inherit,
}

/// The requested state of one variant on one placement.
#[derive(Debug, Clone, PartialEq)]
pub struct StateChange {
    pub dnp: DnpChange,
    /// `Some(value)` sets an override (not written when equal to the base
    /// value, compared case-sensitively); `None` removes it.
    pub fields: Vec<(String, Option<String>)>,
}

/// A clause's contents as reported to the caller.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClauseState {
    pub exists: bool,
    /// In KiCad's order.
    pub flags: Vec<(ClauseFlag, bool)>,
    /// In file order.
    pub fields: Vec<(String, String)>,
}

impl ClauseState {
    fn of(clause: Option<&VariantClause>) -> Self {
        let Some(clause) = clause else {
            return Self::default();
        };
        Self {
            exists: true,
            flags: ClauseFlag::ALL
                .into_iter()
                .filter_map(|flag| clause.flag(flag).map(|value| (flag, value)))
                .collect(),
            fields: clause
                .fields()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        }
    }
}

/// Splices for one placement row, and the clause before and after.
#[derive(Debug, Clone)]
pub struct ClausePlan {
    pub edits: Vec<crate::SexpEdit>,
    pub before: ClauseState,
    pub after: ClauseState,
}

/// Plan the edits that give `row` the requested state for `variant`
/// (matched exactly). Normalizes like KiCad 10.0.8: tokens equal to the base
/// are not written, a clause left with only its name is removed, a new
/// clause uses KiCad's layout. Tokens the change does not name are kept byte
/// for byte. The row must hold no unknown tokens (callers refuse those).
pub fn plan_clause_state(
    row: &InstanceRow,
    symbol: &PlacedSymbol,
    variant: &str,
    change: &StateChange,
) -> ClausePlan {
    let clause = row.clauses.iter().find(|clause| clause.name == variant);
    let before = ClauseState::of(clause);
    match clause {
        None => plan_new_clause(row, symbol, variant, change, before),
        Some(clause) => plan_existing_clause(row, symbol, clause, change, before),
    }
}

fn wanted_dnp(symbol: &PlacedSymbol, change: &StateChange) -> Option<Option<bool>> {
    // Outer None: keep. Inner None: no token.
    match change.dnp {
        DnpChange::Keep => None,
        DnpChange::Inherit => Some(None),
        DnpChange::Set(value) => Some((value != symbol.base.dnp).then_some(value)),
    }
}

fn wanted_field(symbol: &PlacedSymbol, name: &str, value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .filter(|value| symbol.field(name) != Some(value.as_str()))
        .cloned()
}

fn plan_new_clause(
    row: &InstanceRow,
    symbol: &PlacedSymbol,
    variant: &str,
    change: &StateChange,
    before: ClauseState,
) -> ClausePlan {
    let mut spec = ClauseSpec {
        name: variant.to_owned(),
        ..ClauseSpec::default()
    };
    if let Some(Some(value)) = wanted_dnp(symbol, change) {
        spec.flags.push((ClauseFlag::Dnp, value));
    }
    for (name, value) in &change.fields {
        spec.fields.retain(|(existing, _)| existing != name);
        if let Some(value) = wanted_field(symbol, name, value) {
            spec.fields.push((name.clone(), value));
        }
    }
    if spec.flags.is_empty() && spec.fields.is_empty() {
        return ClausePlan {
            edits: Vec::new(),
            after: before.clone(),
            before,
        };
    }
    let after = ClauseState {
        exists: true,
        flags: spec.flags.clone(),
        fields: spec.fields.clone(),
    };
    ClausePlan {
        edits: vec![crate::SexpEdit::insert(
            row.insert_at,
            format_variant_clause(&spec, row),
        )],
        before,
        after,
    }
}

fn plan_existing_clause(
    row: &InstanceRow,
    symbol: &PlacedSymbol,
    clause: &VariantClause,
    change: &StateChange,
    before: ClauseState,
) -> ClausePlan {
    use crate::SexpEdit;

    let unit = indent_unit(&clause.indent);
    let child_indent = format!("{}{unit}", clause.indent);
    let nl = row.newline.as_str();
    let mut edits = Vec::new();
    let mut removed = vec![false; clause.children.len()];
    // Inserted text per offset, in call order (apply_edits would reverse
    // two inserts at one offset).
    let mut inserts: Vec<(usize, String)> = Vec::new();
    let mut insert =
        |offset: usize, text: String| match inserts.iter_mut().find(|(at, _)| *at == offset) {
            Some((_, existing)) => existing.push_str(&text),
            None => inserts.push((offset, text)),
        };
    let mut after = before.clone();

    if let Some(dnp) = wanted_dnp(symbol, change) {
        let existing = clause
            .children
            .iter()
            .position(|child| matches!(child.kind, ClauseChildKind::Flag(ClauseFlag::Dnp, _)));
        match (existing, dnp) {
            (Some(index), None) => removed[index] = true,
            (Some(index), Some(value)) => {
                if clause.flag(ClauseFlag::Dnp) != Some(value) {
                    let child = &clause.children[index];
                    let text = format_clause_flag(ClauseFlag::Dnp, value, "", "");
                    edits.push(SexpEdit::replace(child.span.0, child.span.1, text));
                }
            }
            (None, Some(value)) => {
                // KiCad order: dnp directly after the name.
                let at = clause
                    .children
                    .iter()
                    .find(|child| child.kind == ClauseChildKind::Name)
                    .map_or(clause.name_span.1, |child| child.span.1);
                insert(
                    at,
                    format_clause_flag(ClauseFlag::Dnp, value, &child_indent, nl),
                );
            }
            (None, None) => {}
        }
        after.flags.retain(|(flag, _)| *flag != ClauseFlag::Dnp);
        if let Some(value) = dnp {
            after.flags.insert(0, (ClauseFlag::Dnp, value));
        }
    }

    let append_at = clause.children.iter().map(|child| child.span.1).max();
    for (name, value) in &change.fields {
        let wanted = wanted_field(symbol, name, value);
        let existing = clause.children.iter().position(
            |child| matches!(&child.kind, ClauseChildKind::Field { name: found, .. } if found == name),
        );
        match (existing, &wanted) {
            (Some(index), None) => removed[index] = true,
            (Some(index), Some(value)) => {
                if let ClauseChildKind::Field {
                    value: current,
                    value_span,
                    ..
                } = &clause.children[index].kind
                {
                    if current != value {
                        edits.push(SexpEdit::replace(value_span.0, value_span.1, quoted(value)));
                    }
                }
            }
            (None, Some(value)) => insert(
                append_at.unwrap_or(clause.name_span.1),
                format_clause_field(name, value, &child_indent, unit, nl),
            ),
            (None, None) => {}
        }
        match wanted {
            Some(value) => match after.fields.iter_mut().find(|(found, _)| found == name) {
                Some((_, current)) => *current = value,
                None => after.fields.push((name.clone(), value)),
            },
            None => after.fields.retain(|(found, _)| found != name),
        }
    }

    let survivors = clause
        .children
        .iter()
        .zip(&removed)
        .filter(|(child, gone)| !**gone && child.kind != ClauseChildKind::Name)
        .count();
    if survivors == 0 && inserts.is_empty() {
        return ClausePlan {
            edits: vec![SexpEdit::delete(clause.removal.0, clause.removal.1)],
            before,
            after: ClauseState::default(),
        };
    }
    for (child, gone) in clause.children.iter().zip(&removed) {
        if *gone {
            edits.push(SexpEdit::delete(child.removal.0, child.removal.1));
        }
    }
    edits.extend(
        inserts
            .into_iter()
            .map(|(offset, text)| SexpEdit::insert(offset, text)),
    );
    ClausePlan {
        edits,
        before,
        after,
    }
}

#[cfg(test)]
mod tests {
    use super::line_layout;

    #[test]
    fn line_layout_survives_a_multibyte_character_before_the_line() {
        let source = "(a \"Gerä\nä\n\t(path \"/x\"))";
        let pos = source.find("(path").unwrap();
        assert_eq!(line_layout(source, pos), ("\t".to_owned(), "\n".to_owned()));
        let crlf = "(a\r\n\t\t(path \"/x\"))";
        let pos = crlf.find("(path").unwrap();
        assert_eq!(
            line_layout(crlf, pos),
            ("\t\t".to_owned(), "\r\n".to_owned())
        );
    }
}
