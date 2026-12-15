// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of GNU coreutils `join` (join.c).
//!
//! Merge-join of two sorted inputs on a common field: `-a`/`-v`
//! unpairable lines, `-e` empty-field filler, `-i` case-insensitive
//! comparison, `-o` output field lists (including `auto`), `-t`
//! separator, `--header`, order checking, and `-z` NUL delimiters.
#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// One `-o` output-field specification (0-based field index internally).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldSpec {
    /// `0` — the join field of the (single) contributing line.
    Join,
    /// `M.N` — field N of file M (1-based N stored 0-based).
    Field(u8, usize),
}

/// Input order checking mode (`--check-order` / `--nocheck-order`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderMode {
    /// Warn only when unpairable lines exist.
    Default,
    /// Fatal on first out-of-order line.
    Check,
    /// Never check.
    NoCheck,
}

#[derive(Clone, Debug)]
pub struct JoinOpts {
    /// 1-based join field numbers for file1 / file2.
    pub join1: u64,
    pub join2: u64,
    /// Field separator: `None` = blank-separated fields; `Some(d)` = `d`.
    /// `-t ''` maps to `Some(b'\n')` (whole line is one field).
    pub delim: Option<u8>,
    /// `-a`/`-v`: print unpairable lines from file1 / file2.
    pub unpairable1: bool,
    pub unpairable2: bool,
    /// `-v` seen: suppress all joined output lines.
    pub suppress_pairs: bool,
    /// `-i`/`--ignore-case`.
    pub ignore_case: bool,
    /// `-e STRING`: replacement for missing/empty fields.
    pub empty: Option<Vec<u8>>,
    /// `-o` field specs in order (appended across multiple `-o`).
    pub formats: Vec<FieldSpec>,
    /// `-o auto`: first line of each file fixes the output arity.
    pub autoformat: bool,
    /// `--header`: first line of each file is a header, printed unpaired.
    pub header: bool,
    pub order: OrderMode,
    /// `-z`: NUL line delimiter.
    pub zero: bool,
}

impl Default for JoinOpts {
    fn default() -> Self {
        Self {
            join1: 1,
            join2: 1,
            delim: None,
            unpairable1: false,
            unpairable2: false,
            suppress_pairs: false,
            ignore_case: false,
            empty: None,
            formats: Vec::new(),
            autoformat: false,
            header: false,
            order: OrderMode::Default,
            zero: false,
        }
    }
}

/// A diagnostic line for stderr.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Diag {
    /// `file:line: is not sorted: <content>` (per-file, once).
    NotSorted {
        file: String,
        line: u64,
        content: Vec<u8>,
    },
    /// `input is not in sorted order` (final, exit 1).
    Unsorted,
}

/// Everything `join` produces for one run.
pub struct JoinResult {
    pub stdout: Vec<u8>,
    pub diags: Vec<Diag>,
    /// Process exit status: 0 or 1.
    pub exit: i32,
    /// Set when `--check-order` hit a fatal disorder mid-stream; stdout
    /// holds only what was emitted before the fatal diagnostic.
    pub fatal: bool,
}

// ---------------------------------------------------------------------------
// Field splitting (xfields)
// ---------------------------------------------------------------------------

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

/// Split a raw line (without terminator) into fields, mirroring xfields:
/// blank mode skips leading blanks and collapses runs; `-t` mode splits
/// on every delimiter preserving empties; `tab == '\n'` (-t '') yields a
/// single field for the whole line. An empty line yields zero fields.
fn split_fields(line: &[u8], delim: Option<u8>) -> Vec<&[u8]> {
    if line.is_empty() {
        return Vec::new();
    }
    match delim {
        Some(d) if d != b'\n' => {
            let mut out = Vec::new();
            let mut start = 0usize;
            for (i, &b) in line.iter().enumerate() {
                if b == d {
                    out.push(&line[start..i]);
                    start = i + 1;
                }
            }
            out.push(&line[start..]);
            out
        }
        Some(_) => vec![line], // -t '': whole line is one field
        None => {
            let mut out = Vec::new();
            let mut i = 0usize;
            while i < line.len() && is_blank(line[i]) {
                i += 1;
            }
            while i < line.len() {
                let start = i;
                while i < line.len() && !is_blank(line[i]) {
                    i += 1;
                }
                out.push(&line[start..i]);
                while i < line.len() && is_blank(line[i]) {
                    i += 1;
                }
            }
            out
        }
    }
}

// ---------------------------------------------------------------------------
// Lines, keys, comparison
// ---------------------------------------------------------------------------

struct Line<'a> {
    /// Raw line bytes without the terminator.
    #[allow(dead_code)]
    raw: &'a [u8],
    /// 1-based line number.
    no: u64,
    fields: Vec<&'a [u8]>,
}

impl<'a> Line<'a> {
    fn new(raw: &'a [u8], no: u64, delim: Option<u8>) -> Self {
        Self {
            raw,
            no,
            fields: split_fields(raw, delim),
        }
    }
}

/// Join key at 0-based field index; missing field is the empty key.
fn key_at<'a>(l: &'a Line<'a>, jf: usize) -> &'a [u8] {
    l.fields.get(jf).copied().unwrap_or(b"")
}

/// keycmp: missing join field behaves as a zero-length field, which
/// compares less than any nonempty field and equal to another empty one.
fn keycmp(l1: &Line, l2: &Line, jf1: usize, jf2: usize, ignore_case: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let a = key_at(l1, jf1);
    let b = key_at(l2, jf2);
    if a.is_empty() {
        return if b.is_empty() {
            Ordering::Equal
        } else {
            Ordering::Less
        };
    }
    if b.is_empty() {
        return Ordering::Greater;
    }
    if ignore_case {
        a.iter()
            .map(|c| c.to_ascii_uppercase())
            .cmp(b.iter().map(|c| c.to_ascii_uppercase()))
    } else {
        a.cmp(b)
    }
}

fn read_lines<'a>(data: &'a [u8], eol: u8, delim: Option<u8>) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut no = 1u64;
    for (i, &b) in data.iter().enumerate() {
        if b == eol {
            out.push(Line::new(&data[start..i], no, delim));
            start = i + 1;
            no += 1;
        }
    }
    if start < data.len() {
        out.push(Line::new(&data[start..], no, delim));
    }
    out
}

// ---------------------------------------------------------------------------
// -o FORMAT parsing (decode_field_spec / add_field_list)
// ---------------------------------------------------------------------------

/// Parse a `-o FORMAT` argument, appending specs to `out`.
/// Specs are comma/blank separated; empty items are an error
/// (add_field_list decodes every strpbrk-delimited token).
pub fn parse_format_into(spec: &str, out: &mut Vec<FieldSpec>) -> Result<(), String> {
    if spec == "auto" {
        // handled by caller (autoformat flag)
        return Ok(());
    }
    for item in spec.split([',', ' ', '\t']) {
        out.push(decode_field_spec(item)?);
    }
    Ok(())
}

/// `0` alone → join field; `1.N`/`2.N` → field N (1-based) of file M.
fn decode_field_spec(s: &str) -> Result<FieldSpec, String> {
    let b = s.as_bytes();
    match b.first().copied().unwrap_or(0) {
        b'0' => {
            if b.len() > 1 {
                Err(format!("invalid field specifier: {}", lquote(s)))
            } else {
                Ok(FieldSpec::Join)
            }
        }
        b'1' | b'2' => {
            if b.len() < 2 || b[1] != b'.' {
                return Err(format!("invalid field specifier: {}", lquote(s)));
            }
            let file = b[0] - b'0';
            let num = string_to_field(&s[2..])?;
            Ok(FieldSpec::Field(file, num))
        }
        _ => Err(format!("invalid file number in field spec: {}", lquote(s))),
    }
}

/// string_to_join_field: positive decimal → 0-based index; invalid or
/// non-positive → "invalid field number"; overflowing values saturate
/// at PTRDIFF_MAX-1 like xstrtoimax + the PTRDIFF_MAX clamp.
pub fn string_to_field(s: &str) -> Result<usize, String> {
    // xstrtoimax: skip leading blanks, optional sign, digits only.
    let t = s.trim_start();
    let t = t.strip_prefix('+').unwrap_or(t);
    if t.is_empty() || t.starts_with('-') || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid field number: {}", lquote(s)));
    }
    let mut v: u128 = 0;
    let mut overflow = false;
    for b in t.bytes() {
        v = v.saturating_mul(10).saturating_add((b - b'0') as u128);
        if v > i64::MAX as u128 {
            overflow = true;
        }
    }
    if overflow {
        // val = PTRDIFF_MAX, return val - 1
        return Ok((i64::MAX - 1) as usize);
    }
    if v == 0 {
        return Err(format!("invalid field number: {}", lquote(s)));
    }
    Ok((v - 1) as usize)
}

/// Locale-ish quoting for diagnostics (UTF-8 curly quotes).
pub fn lquote(s: &str) -> String {
    format!("‘{}’", s)
}

// ---------------------------------------------------------------------------
// Output (prfield / prfields / prjoin)
// ---------------------------------------------------------------------------

struct Out {
    buf: Vec<u8>,
    sep: u8,
    eol: u8,
    empty: Option<Vec<u8>>,
    autoformat: bool,
}

impl Out {
    /// prfield: print field bytes when present and nonempty, else the
    /// -e filler when configured.
    fn prfield(&mut self, line: Option<&Line>, idx: usize) {
        let bytes = line.and_then(|l| l.fields.get(idx)).copied();
        match bytes {
            Some(b) if !b.is_empty() => self.buf.extend_from_slice(b),
            _ => {
                if let Some(e) = &self.empty {
                    self.buf.extend_from_slice(e);
                }
            }
        }
    }

    /// prfields: all fields except the join field, padded to `autocount`
    /// under `-o auto`; separators precede every emitted field.
    fn prfields(&mut self, line: Option<&Line>, jf: usize, autocount: usize) {
        let nfields = if self.autoformat {
            autocount
        } else {
            line.map(|l| l.fields.len()).unwrap_or(0)
        };
        for i in 0..jf.min(nfields) {
            self.buf.push(self.sep);
            self.prfield(line, i);
        }
        if jf < nfields {
            for i in (jf + 1)..nfields {
                self.buf.push(self.sep);
                self.prfield(line, i);
            }
        }
    }

    /// prjoin: one output line for a pair or a single-sided line.
    /// `l1`/`l2` are `None` for the uni_blank side.
    #[allow(clippy::too_many_arguments)]
    fn prjoin(
        &mut self,
        l1: Option<&Line>,
        l2: Option<&Line>,
        jf1: usize,
        jf2: usize,
        ac1: usize,
        ac2: usize,
        formats: &[FieldSpec],
    ) {
        // Join field comes from file1's line, or file2's when line1 is blank.
        let (jline, jidx) = match l1 {
            Some(l) => (Some(l), jf1),
            None => (l2, jf2),
        };
        if !formats.is_empty() {
            for (k, spec) in formats.iter().enumerate() {
                if k > 0 {
                    self.buf.push(self.sep);
                }
                match *spec {
                    FieldSpec::Join => self.prfield(jline, jidx),
                    FieldSpec::Field(1, n) => self.prfield(l1, n),
                    FieldSpec::Field(2, n) => self.prfield(l2, n),
                    _ => unreachable!(),
                }
            }
        } else {
            self.prfield(jline, jidx);
            self.prfields(l1, jf1, ac1);
            self.prfields(l2, jf2, ac2);
        }
        self.buf.push(self.eol);
    }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// Per-file read cursor: owns the order-check state (prevline, warned).
struct Cur<'a> {
    lines: Vec<Line<'a>>,
    idx: usize,
    prev: Option<usize>,
    warned: bool,
}

impl<'a> Cur<'a> {
    fn new(lines: Vec<Line<'a>>) -> Self {
        Self {
            lines,
            idx: 0,
            prev: None,
            warned: false,
        }
    }

    fn line(&self, i: usize) -> &Line<'a> {
        &self.lines[i]
    }
}

enum Step {
    Line(usize),
    Eof,
    /// --check-order fatal disorder.
    Fatal(Diag),
}

/// get_line: read the next line index, running the order check against
/// the previously read line of the same file.
fn get_line(
    cur: &mut Cur,
    opts: &JoinOpts,
    jf: usize,
    seen_unpaired: bool,
    name: &str,
    diags: &mut Vec<Diag>,
) -> Step {
    if cur.idx >= cur.lines.len() {
        return Step::Eof;
    }
    let i = cur.idx;
    cur.idx += 1;
    let lno = cur.line(i).no;
    let check =
        opts.order != OrderMode::NoCheck && (opts.order == OrderMode::Check || seen_unpaired);
    // prevline is tracked on every read; only the comparison is gated.
    let prev = cur.prev.take();
    cur.prev = Some(i);
    if check {
        if let Some(p) = prev {
            if keycmp(cur.line(p), cur.line(i), jf, jf, opts.ignore_case)
                == std::cmp::Ordering::Greater
            {
                if opts.order == OrderMode::Check {
                    return Step::Fatal(Diag::NotSorted {
                        file: name.to_string(),
                        line: lno,
                        content: cur.line(i).raw.to_vec(),
                    });
                }
                if !cur.warned {
                    cur.warned = true;
                    diags.push(Diag::NotSorted {
                        file: name.to_string(),
                        line: lno,
                        content: cur.line(i).raw.to_vec(),
                    });
                }
            }
        }
    }
    Step::Line(i)
}

/// getseq/advance_seq: append the next line index to `seq`.
#[allow(clippy::too_many_arguments)]
fn advance(
    cur: &mut Cur,
    seq: &mut Vec<usize>,
    first: bool,
    opts: &JoinOpts,
    jf: usize,
    seen_unpaired: bool,
    name: &str,
    diags: &mut Vec<Diag>,
) -> Result<bool, Diag> {
    if first {
        seq.clear();
    }
    match get_line(cur, opts, jf, seen_unpaired, name, diags) {
        Step::Line(i) => {
            seq.push(i);
            Ok(true)
        }
        Step::Eof => Ok(false),
        Step::Fatal(d) => Err(d),
    }
}

/// Run the join. `data1`/`data2` are raw file contents; `name1`/`name2`
/// are display names used in diagnostics.
#[allow(clippy::too_many_arguments)]
pub fn join_data<'a>(
    data1: &'a [u8],
    data2: &'a [u8],
    name1: &str,
    name2: &str,
    opts: &JoinOpts,
) -> JoinResult {
    let eol = if opts.zero { 0 } else { b'\n' };
    let sep = opts.delim.unwrap_or(b' ');
    let mut out = Out {
        buf: Vec::new(),
        sep,
        eol,
        empty: opts.empty.clone(),
        autoformat: opts.autoformat,
    };
    let jf1 = (opts.join1.saturating_sub(1)).min(usize::MAX as u64) as usize;
    let jf2 = (opts.join2.saturating_sub(1)).min(usize::MAX as u64) as usize;

    let mut c1 = Cur::new(read_lines(data1, eol, opts.delim));
    let mut c2 = Cur::new(read_lines(data2, eol, opts.delim));
    let mut diags: Vec<Diag> = Vec::new();
    let mut seen_unpaired = false;
    let mut fatal = false;

    let mut s1: Vec<usize> = Vec::new();
    let mut s2: Vec<usize> = Vec::new();

    // Prime both sequences.
    if let Err(d) = advance(&mut c1, &mut s1, false, opts, jf1, false, name1, &mut diags) {
        fatal = true;
        diags.push(d);
        return finish(out, diags, fatal);
    }
    if let Err(d) = advance(&mut c2, &mut s2, false, opts, jf2, false, name2, &mut diags) {
        fatal = true;
        diags.push(d);
        return finish(out, diags, fatal);
    }

    // autocount: field count of the first line of each file (0 if empty).
    let ac1 = s1.first().map(|&i| c1.line(i).fields.len()).unwrap_or(0);
    let ac2 = s2.first().map(|&i| c2.line(i).fields.len()).unwrap_or(0);

    // --header: first line of each file printed as an unpaired header.
    if opts.header && (!s1.is_empty() || !s2.is_empty()) {
        let h1 = s1.first().copied();
        let h2 = s2.first().copied();
        out.prjoin(
            h1.map(|i| c1.line(i)),
            h2.map(|i| c2.line(i)),
            jf1,
            jf2,
            ac1,
            ac2,
            &opts.formats,
        );
        // prevline reset: headers are exempt from order checks.
        c1.prev = None;
        c2.prev = None;
        if let Err(d) = advance(
            &mut c1,
            &mut s1,
            true,
            opts,
            jf1,
            seen_unpaired,
            name1,
            &mut diags,
        ) {
            fatal = true;
            diags.push(d);
            return finish(out, diags, fatal);
        }
        if let Err(d) = advance(
            &mut c2,
            &mut s2,
            true,
            opts,
            jf2,
            seen_unpaired,
            name2,
            &mut diags,
        ) {
            fatal = true;
            diags.push(d);
            return finish(out, diags, fatal);
        }
    }

    // Merge loop.
    while !s1.is_empty() && !s2.is_empty() {
        let i1 = s1[0];
        let i2 = s2[0];
        match keycmp(c1.line(i1), c2.line(i2), jf1, jf2, opts.ignore_case) {
            std::cmp::Ordering::Less => {
                if opts.unpairable1 {
                    out.prjoin(Some(c1.line(i1)), None, jf1, jf2, ac1, ac2, &opts.formats);
                }
                if let Err(d) = advance(
                    &mut c1,
                    &mut s1,
                    true,
                    opts,
                    jf1,
                    seen_unpaired,
                    name1,
                    &mut diags,
                ) {
                    fatal = true;
                    diags.push(d);
                    return finish(out, diags, fatal);
                }
                seen_unpaired = true;
            }
            std::cmp::Ordering::Greater => {
                if opts.unpairable2 {
                    out.prjoin(None, Some(c2.line(i2)), jf1, jf2, ac1, ac2, &opts.formats);
                }
                if let Err(d) = advance(
                    &mut c2,
                    &mut s2,
                    true,
                    opts,
                    jf2,
                    seen_unpaired,
                    name2,
                    &mut diags,
                ) {
                    fatal = true;
                    diags.push(d);
                    return finish(out, diags, fatal);
                }
                seen_unpaired = true;
            }
            std::cmp::Ordering::Equal => {
                // Accumulate file1 lines matching the file2 head key.
                let mut eof1 = false;
                loop {
                    match advance(
                        &mut c1,
                        &mut s1,
                        false,
                        opts,
                        jf1,
                        seen_unpaired,
                        name1,
                        &mut diags,
                    ) {
                        Ok(true) => {
                            let last = *s1.last().unwrap();
                            if keycmp(c1.line(last), c2.line(s2[0]), jf1, jf2, opts.ignore_case)
                                != std::cmp::Ordering::Equal
                            {
                                break;
                            }
                        }
                        Ok(false) => {
                            eof1 = true;
                            break;
                        }
                        Err(d) => {
                            fatal = true;
                            diags.push(d);
                            return finish(out, diags, fatal);
                        }
                    }
                }
                // Accumulate file2 lines matching the file1 head key.
                let mut eof2 = false;
                loop {
                    match advance(
                        &mut c2,
                        &mut s2,
                        false,
                        opts,
                        jf2,
                        seen_unpaired,
                        name2,
                        &mut diags,
                    ) {
                        Ok(true) => {
                            let last = *s2.last().unwrap();
                            if keycmp(c1.line(s1[0]), c2.line(last), jf1, jf2, opts.ignore_case)
                                != std::cmp::Ordering::Equal
                            {
                                break;
                            }
                        }
                        Ok(false) => {
                            eof2 = true;
                            break;
                        }
                        Err(d) => {
                            fatal = true;
                            diags.push(d);
                            return finish(out, diags, fatal);
                        }
                    }
                }

                if !opts.suppress_pairs {
                    let g1 = if eof1 { s1.len() } else { s1.len() - 1 };
                    let g2 = if eof2 { s2.len() } else { s2.len() - 1 };
                    for &x in s1.iter().take(g1) {
                        for &y in s2.iter().take(g2) {
                            out.prjoin(
                                Some(c1.line(x)),
                                Some(c2.line(y)),
                                jf1,
                                jf2,
                                ac1,
                                ac2,
                                &opts.formats,
                            );
                        }
                    }
                }

                // Lookahead line becomes the new head; EOF clears the seq.
                if !eof1 {
                    let la = s1.pop().unwrap();
                    s1.clear();
                    s1.push(la);
                } else {
                    s1.clear();
                }
                if !eof2 {
                    let la = s2.pop().unwrap();
                    s2.clear();
                    s2.push(la);
                } else {
                    s2.clear();
                }
            }
        }
    }

    // Tails: print remaining unpairable heads and verify order of the rest.
    let warned1 = c1.warned;
    let warned2 = c2.warned;
    let checktail = opts.order != OrderMode::NoCheck && !(warned1 && warned2);

    if (opts.unpairable1 || checktail) && !s1.is_empty() {
        if opts.unpairable1 {
            out.prjoin(
                Some(c1.line(s1[0])),
                None,
                jf1,
                jf2,
                ac1,
                ac2,
                &opts.formats,
            );
        }
        if !s2.is_empty() {
            seen_unpaired = true;
        }
        loop {
            match get_line(&mut c1, opts, jf1, seen_unpaired, name1, &mut diags) {
                Step::Line(i) => {
                    if opts.unpairable1 {
                        out.prjoin(Some(c1.line(i)), None, jf1, jf2, ac1, ac2, &opts.formats);
                    }
                    if c1.warned && !opts.unpairable1 {
                        break;
                    }
                }
                Step::Eof => break,
                Step::Fatal(d) => {
                    fatal = true;
                    diags.push(d);
                    return finish(out, diags, fatal);
                }
            }
        }
    }
    if (opts.unpairable2 || checktail) && !s2.is_empty() {
        if opts.unpairable2 {
            out.prjoin(
                None,
                Some(c2.line(s2[0])),
                jf1,
                jf2,
                ac1,
                ac2,
                &opts.formats,
            );
        }
        if !s1.is_empty() {
            seen_unpaired = true;
        }
        loop {
            match get_line(&mut c2, opts, jf2, seen_unpaired, name2, &mut diags) {
                Step::Line(i) => {
                    if opts.unpairable2 {
                        out.prjoin(None, Some(c2.line(i)), jf1, jf2, ac1, ac2, &opts.formats);
                    }
                    if c2.warned && !opts.unpairable2 {
                        break;
                    }
                }
                Step::Eof => break,
                Step::Fatal(d) => {
                    fatal = true;
                    diags.push(d);
                    return finish(out, diags, fatal);
                }
            }
        }
    }

    // Final disorder verdict (default mode only reaches here).
    let issued = diags.iter().any(|d| matches!(d, Diag::NotSorted { .. }));
    if issued && !fatal {
        diags.push(Diag::Unsorted);
    }
    finish(out, diags, fatal)
}

fn finish(mut out: Out, diags: Vec<Diag>, fatal: bool) -> JoinResult {
    let unsorted = diags.iter().any(|d| matches!(d, Diag::Unsorted));
    JoinResult {
        stdout: std::mem::take(&mut out.buf),
        diags,
        exit: if fatal || unsorted { 1 } else { 0 },
        fatal,
    }
}

// ---------------------------------------------------------------------------
// Convenience IO
// ---------------------------------------------------------------------------

pub fn read_all<R: Read>(mut r: R) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    r.read_to_end(&mut v)?;
    Ok(v)
}

pub fn write_all<W: Write>(mut w: W, buf: &[u8]) -> io::Result<()> {
    w.write_all(buf)
}
