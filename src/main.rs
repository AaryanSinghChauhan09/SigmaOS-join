// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! CLI for the SigmaOS `join` port — faithful to GNU coreutils join:
//! getopt_long (RETURN_IN_ORDER) emulation, the add_file_name operand
//! state machine (-j1/-j2/-o deferred arguments), and join diagnostics.

use sigmaos_join::{
    lquote, parse_format_into, string_to_field, Diag, FieldSpec, JoinOpts, OrderMode,
};
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

const VERSION: &str = "join (GNU coreutils) 9.4
Copyright (C) 2023 Free Software Foundation, Inc.
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.
This is free software: you are free to change and redistribute it.
There is NO WARRANTY, to the extent permitted by law.

Written by Mike Haertel.
";

fn prog() -> String {
    env::args_os()
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "join".into())
}

fn usage_full() -> String {
    let p = prog();
    HELP_TEMPLATE.replace("{prog}", &p)
}

const HELP_TEMPLATE: &str = r#"Usage: {prog} [OPTION]... FILE1 FILE2
For each pair of input lines with identical join fields, write a line to
standard output.  The default join field is the first, delimited by blanks.

When FILE1 or FILE2 (not both) is -, read standard input.

  -a FILENUM             also print unpairable lines from file FILENUM, where
                           FILENUM is 1 or 2, corresponding to FILE1 or FILE2
  -e STRING              replace missing (empty) input fields with STRING;
                           I.e., missing fields specified with '-12jo' options
  -i, --ignore-case      ignore differences in case when comparing fields
  -j FIELD               equivalent to '-1 FIELD -2 FIELD'
  -o FORMAT              obey FORMAT while constructing output line
  -t CHAR                use CHAR as input and output field separator
  -v FILENUM             like -a FILENUM, but suppress joined output lines
  -1 FIELD               join on this FIELD of file 1
  -2 FIELD               join on this FIELD of file 2
      --check-order      check that the input is correctly sorted, even
                           if all input lines are pairable
      --nocheck-order    do not check that the input is correctly sorted
      --header           treat the first line in each file as field headers,
                           print them without trying to pair them
  -z, --zero-terminated  line delimiter is NUL, not newline
      --help        display this help and exit
      --version     output version information and exit

Unless -t CHAR is given, leading blanks separate fields and are ignored,
else fields are separated by CHAR.  Any FIELD is a field number counted
from 1.  FORMAT is one or more comma or blank separated specifications,
each being 'FILENUM.FIELD' or '0'.  Default FORMAT outputs the join field,
the remaining fields from FILE1, the remaining fields from FILE2, all
separated by CHAR.  If FORMAT is the keyword 'auto', then the first
line of each file determines the number of fields output for each line.

Important: FILE1 and FILE2 must be sorted on the join fields.
E.g., use "sort -k 1b,1" if 'join' has no options,
or use "join -t ''" if 'sort' has no options.
Note, comparisons honor the rules specified by 'LC_COLLATE'.
If the input is not sorted and some lines cannot be joined, a
warning message will be given.

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/join>
or available locally via: info '(coreutils) join invocation'
"#;
/// Try-help trailer for getopt/usage errors (usage(EXIT_FAILURE)).
fn try_help() -> ! {
    eprintln!("Try '{} --help' for more information.", prog());
    std::process::exit(1);
}

/// error(EXIT_FAILURE): diagnostic only, no Try line.
fn fatal(msg: &str) -> ! {
    eprintln!("{}: {}", prog(), msg);
    std::process::exit(1);
}

/// error(0,0,msg) + usage(EXIT_FAILURE): diagnostic plus Try line.
fn usage_fail(msg: &str) -> ! {
    eprintln!("{}: {}", prog(), msg);
    try_help();
}

/// quote(): locale quoting style → ‘…’
fn q(s: &[u8]) -> String {
    lquote(&String::from_utf8_lossy(s))
}

/// quoteaf(): shell-escape style → '…'
fn qaf(s: &[u8]) -> String {
    format!("'{}'", String::from_utf8_lossy(s))
}

/// strerror text without Rust's " (os error N)" suffix.
fn os_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error ") {
        Some(p) if s.ends_with(')') => s[..p].to_string(),
        _ => s,
    }
}

// ---- getopt_long emulation (RETURN_IN_ORDER: "-a:e:i1:2:j:o:t:v:z") ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LongKind {
    IgnoreCase,
    CheckOrder,
    NoCheckOrder,
    Header,
    ZeroTerminated,
    Help,
    Version,
}

fn canonical_name(k: LongKind) -> &'static str {
    match k {
        LongKind::IgnoreCase => "ignore-case",
        LongKind::CheckOrder => "check-order",
        LongKind::NoCheckOrder => "nocheck-order",
        LongKind::Header => "header",
        LongKind::ZeroTerminated => "zero-terminated",
        LongKind::Help => "help",
        LongKind::Version => "version",
    }
}

const LONGOPTS: &[(&str, LongKind)] = &[
    ("ignore-case", LongKind::IgnoreCase),
    ("check-order", LongKind::CheckOrder),
    ("nocheck-order", LongKind::NoCheckOrder),
    ("zero-terminated", LongKind::ZeroTerminated),
    ("header", LongKind::Header),
    ("help", LongKind::Help),
    ("version", LongKind::Version),
];

/// Short options taking a required argument.
fn short_takes_arg(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'1' | b'2' | b'j' | b'o' | b't' | b'v')
}

fn getopt_error(msg: String) -> ! {
    eprintln!("{}: {}", prog(), msg);
    try_help();
}

fn resolve_long(name: &[u8], disp: &[u8]) -> Result<LongKind, String> {
    let n = String::from_utf8_lossy(name);
    let matches: Vec<LongKind> = LONGOPTS
        .iter()
        .filter(|(lname, _)| lname.starts_with(n.as_ref()))
        .map(|(_, k)| *k)
        .collect();
    // unique by kind; --zero-terminated shares 'z' but is distinct name
    let names: Vec<&str> = LONGOPTS
        .iter()
        .filter(|(lname, _)| lname.starts_with(n.as_ref()))
        .map(|(lname, _)| *lname)
        .collect();
    match names.len() {
        0 => Err(format!("unrecognized option '--{}'", n)),
        1 => Ok(matches[0]),
        _ => {
            let poss: Vec<String> = names.iter().map(|s| format!("'--{}'", s)).collect();
            Err(format!(
                "option '--{}' is ambiguous; possibilities: {}",
                String::from_utf8_lossy(disp),
                poss.join(" ")
            ))
        }
    }
}

// ---- operand state machine (add_file_name) ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OStatus {
    MustBeOperand,
    MightBeJ1Arg,
    MightBeJ2Arg,
    MightBeOArg,
}

struct Parser {
    // join field values, 0-based; None = unset
    jf: [Option<i64>; 2],
    joption_count: [i64; 2],
    names: [Vec<u8>; 2],
    ostatus: [OStatus; 2],
    nfiles: usize,
    prev_optc_status: OStatus,
    optc_status: OStatus,

    delim: Option<u8>,
    tab_set: bool,
    unpair1: bool,
    unpair2: bool,
    suppress_pairs: bool,
    ignore_case: bool,
    empty: Option<Vec<u8>>,
    formats: Vec<FieldSpec>,
    autoformat: bool,
    header: bool,
    order: OrderMode,
    zero: bool,
    help: bool,
    version: bool,
}

impl Parser {
    fn new() -> Self {
        Self {
            jf: [None, None],
            joption_count: [0, 0],
            names: [Vec::new(), Vec::new()],
            ostatus: [OStatus::MustBeOperand, OStatus::MustBeOperand],
            nfiles: 0,
            prev_optc_status: OStatus::MustBeOperand,
            optc_status: OStatus::MustBeOperand,
            delim: None,
            tab_set: false,
            unpair1: false,
            unpair2: false,
            suppress_pairs: false,
            ignore_case: false,
            empty: None,
            formats: Vec::new(),
            autoformat: false,
            header: false,
            order: OrderMode::Default,
            zero: false,
            help: false,
            version: false,
        }
    }

    /// set_join_field: error when already set to a different value.
    fn set_join_field(&mut self, which: usize, val: i64) {
        if let Some(old) = self.jf[which] {
            if old != val {
                fatal(&format!("incompatible join fields {}, {}", old, val));
            }
        }
        self.jf[which] = Some(val);
    }

    /// add_file_name: store NAME as an operand, reinterpreting a stored
    /// name as a deferred option argument when a third operand arrives.
    fn add_file_name(&mut self, name: Vec<u8>) {
        let mut n = self.nfiles;
        if n == 2 {
            let op0 = self.ostatus[0] == OStatus::MustBeOperand;
            let slot = op0 as usize; // might-be slot index (1 if op0)
            let arg = self.names[slot].clone();
            match self.ostatus[slot] {
                OStatus::MustBeOperand => {
                    usage_fail(&format!("extra operand {}", qaf(&name)));
                }
                OStatus::MightBeJ1Arg => {
                    self.joption_count[0] -= 1;
                    let v = string_to_field(&String::from_utf8_lossy(&arg))
                        .unwrap_or_else(|m| fatal(&m));
                    self.set_join_field(0, v as i64);
                }
                OStatus::MightBeJ2Arg => {
                    self.joption_count[1] -= 1;
                    let v = string_to_field(&String::from_utf8_lossy(&arg))
                        .unwrap_or_else(|m| fatal(&m));
                    self.set_join_field(1, v as i64);
                }
                OStatus::MightBeOArg => {
                    self.add_field_list(&arg);
                }
            }
            if !op0 {
                self.ostatus[0] = self.ostatus[1];
                self.names[0] = std::mem::take(&mut self.names[1]);
            }
            n = 1;
        }
        self.ostatus[n] = self.prev_optc_status;
        self.names[n] = name;
        self.nfiles = n + 1;
        if self.prev_optc_status == OStatus::MightBeOArg {
            self.optc_status = OStatus::MightBeOArg;
        }
    }

    /// add_field_list: comma/blank separated -o specs; every token is
    /// decoded, so empty tokens are an error.
    fn add_field_list(&mut self, arg: &[u8]) {
        let s = String::from_utf8_lossy(arg).into_owned();
        if s == "auto" {
            // handled by caller before this point
            return;
        }
        parse_format_into(&s, &mut self.formats).unwrap_or_else(|m| fatal(&m));
    }
}

/// Apply one parsed option (short char or long kind) with its argument.
#[allow(clippy::too_many_arguments)]
fn apply(p: &mut Parser, c: u8, long: Option<LongKind>, arg: Option<&[u8]>, attached_j: bool) {
    let av = |d: &'static [u8]| -> Vec<u8> { arg.unwrap_or(d).to_vec() };
    match c {
        b'a' | b'v' => {
            // xstrtol: strict decimal, value must be 1 or 2.
            let s = String::from_utf8_lossy(&av(b"")).into_owned();
            let t = s.trim_start();
            let t = t.strip_prefix('+').unwrap_or(t);
            let val: i64 =
                if !t.is_empty() && !t.starts_with('-') && t.bytes().all(|b| b.is_ascii_digit()) {
                    t.parse().unwrap_or(i64::MAX)
                } else {
                    i64::MIN
                };
            if val != 1 && val != 2 {
                fatal(&format!("invalid field number: {}", q(av(b"").as_slice())));
            }
            p.suppress_pairs |= c == b'v';
            if val == 1 {
                p.unpair1 = true;
            } else {
                p.unpair2 = true;
            }
        }
        b'e' => {
            let v = av(b"");
            if let Some(old) = &p.empty {
                if *old != v {
                    fatal("conflicting empty-field replacement strings");
                }
            } else {
                p.empty = Some(v);
            }
        }
        b'i' => p.ignore_case = true,
        b'1' | b'2' => {
            let s = String::from_utf8_lossy(&av(b"")).into_owned();
            let v = string_to_field(&s).unwrap_or_else(|m| fatal(&m));
            p.set_join_field((c - b'1') as usize, v as i64);
        }
        b'j' => {
            let s = String::from_utf8_lossy(&av(b"")).into_owned();
            // "-j1"/"-j2" attached form defers the operand.
            if attached_j && (s == "1" || s == "2") {
                let is_j2 = s == "2";
                p.joption_count[is_j2 as usize] += 1;
                p.optc_status = if is_j2 {
                    OStatus::MightBeJ2Arg
                } else {
                    OStatus::MightBeJ1Arg
                };
            } else {
                let v = string_to_field(&s).unwrap_or_else(|m| fatal(&m));
                p.set_join_field(0, v as i64);
                let v2 = p.jf[0].unwrap();
                p.set_join_field(1, v2);
            }
        }
        b'o' => {
            let s = String::from_utf8_lossy(&av(b"")).into_owned();
            if s == "auto" {
                p.autoformat = true;
            } else {
                p.add_field_list(av(b"").as_slice());
                p.optc_status = OStatus::MightBeOArg;
            }
        }
        b't' => {
            let a = av(b"");
            let newtab: u8 = if a.is_empty() {
                b'\n' // '' => process the whole line
            } else if a.len() == 1 {
                a[0]
            } else if a == b"\\0" {
                0
            } else {
                fatal(&format!("multi-character tab {}", q(&a)));
            };
            if p.tab_set && p.delim != Some(newtab) {
                fatal("incompatible tabs");
            }
            p.tab_set = true;
            p.delim = Some(newtab);
        }
        b'z' => p.zero = true,
        _ => {
            if let Some(lk) = long {
                match lk {
                    LongKind::IgnoreCase => p.ignore_case = true,
                    LongKind::CheckOrder => p.order = OrderMode::Check,
                    LongKind::NoCheckOrder => p.order = OrderMode::NoCheck,
                    LongKind::Header => p.header = true,
                    LongKind::ZeroTerminated => p.zero = true,
                    LongKind::Help => p.help = true,
                    LongKind::Version => p.version = true,
                }
            }
        }
    }
}

fn parse_args(args: &[OsString]) -> Parser {
    let mut p = Parser::new();
    let raw: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();

    let mut i = 1usize;
    let mut end_opts = false;
    while i < raw.len() {
        let a = raw[i];
        p.optc_status = OStatus::MustBeOperand;

        if !end_opts && a.len() > 1 && a[0] == b'-' && a != b"--" {
            if a == b"--" {
                end_opts = true;
                p.prev_optc_status = OStatus::MustBeOperand;
                i += 1;
                continue;
            }
            if a.starts_with(b"--") {
                // long option
                let body = &a[2..];
                let eq = body.iter().position(|&b| b == b'=');
                let (name, inline) = match eq {
                    Some(pos) => (&body[..pos], Some(&body[pos + 1..])),
                    None => (body, None),
                };
                let disp = match inline {
                    Some(v) => {
                        let mut d = name.to_vec();
                        d.push(b'=');
                        d.extend_from_slice(v);
                        d
                    }
                    None => name.to_vec(),
                };
                let kind = match resolve_long(name, &disp) {
                    Ok(k) => k,
                    Err(mut e) => {
                        if e.starts_with("unrecognized option") {
                            e = format!(
                                "unrecognized option '--{}'",
                                String::from_utf8_lossy(&disp)
                            );
                        }
                        getopt_error(e);
                    }
                };
                if inline.is_some() {
                    getopt_error(format!(
                        "option '--{}' doesn't allow an argument",
                        canonical_name(kind)
                    ));
                }
                apply(&mut p, 0, Some(kind), None, false);
            } else {
                // short option cluster
                let mut j = 1usize;
                while j < a.len() {
                    let c = a[j];
                    if !short_takes_arg(c) && !matches!(c, b'i' | b'z') {
                        getopt_error(format!("invalid option -- '{}'", (c as char)));
                    }
                    if short_takes_arg(c) {
                        let (v, attached_at2): (Vec<u8>, bool) = if j + 1 < a.len() {
                            (a[j + 1..].to_vec(), a.len() == 3 && c == b'j')
                        } else if i + 1 < raw.len() {
                            i += 1;
                            (raw[i].to_vec(), false)
                        } else {
                            getopt_error(format!(
                                "option requires an argument -- '{}'",
                                (c as char)
                            ));
                        };
                        apply(&mut p, c, None, Some(&v), attached_at2 && c == b'j');
                        break;
                    }
                    apply(&mut p, c, None, None, false);
                    j += 1;
                }
            }
            p.prev_optc_status = p.optc_status;
            i += 1;
            continue;
        }

        // operand (RETURN_IN_ORDER non-option)
        if end_opts || a.is_empty() || a == b"-" || a[0] != b'-' {
            p.add_file_name(a.to_vec());
            if !end_opts {
                p.prev_optc_status = p.optc_status;
            }
            i += 1;
            continue;
        }
        // unreachable: lone "-" handled above; "--" handled above
        i += 1;
    }

    // Operands after "--" were already consumed in-loop? No: getopt stops
    // at "--" and the remaining argv are operands with prev=MUST_BE.
    // Our loop above treats post-"--" args via the operand branch since
    // end_opts is set — equivalent.

    p
}

/// Whether the resolved LC_MESSAGES locale name starts with "en_", which
/// suppresses the translation-bugs line in GNU --help output
/// (coreutils emit_ancillary_info). LC_ALL > LC_MESSAGES > LANG; an
/// "en_*" locale that is not installed resolves to "C" instead.
fn lc_messages_is_en() -> bool {
    let candidate = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| "C".to_string());
    candidate.starts_with("en_") && locale_installed(&candidate)
}

fn locale_installed(name: &str) -> bool {
    use std::sync::OnceLock;
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    let list = LIST.get_or_init(|| {
        std::process::Command::new("locale")
            .arg("-a")
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    });
    let want = split_locale(name);
    list.iter()
        .map(|e| split_locale(e.trim()))
        .any(|(l, c)| l == want.0 && c == want.1)
}

fn split_locale(name: &str) -> (String, String) {
    match name.split_once('.') {
        Some((l, c)) => (l.to_string(), normalize_codeset(c)),
        None => (name.to_string(), String::new()),
    }
}

fn normalize_codeset(codeset: &str) -> String {
    codeset
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Insert the translation-bugs line after the online-help footer when
/// the locale calls for it, mirroring coreutils emit_ancillary_info().
fn with_translation_line(help: &str) -> String {
    if lc_messages_is_en() {
        return help.to_string();
    }
    const ANCHOR: &str = "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n";
    help.replacen(
        ANCHOR,
        &format!("{ANCHOR}Report any translation bugs to <https://translationproject.org/team/>\n"),
        1,
    )
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().collect();
    let mut p = parse_args(&args);

    if p.help {
        print!("{}", with_translation_line(&usage_full()));
        return ExitCode::SUCCESS;
    }
    if p.version {
        print!("{}", VERSION);
        return ExitCode::SUCCESS;
    }

    if p.nfiles == 0 {
        usage_fail("missing operand");
    }
    if p.nfiles == 1 {
        // missing operand after LAST argv element, locale-quoted
        let last = args.last().map(|a| a.as_bytes()).unwrap_or(b"");
        usage_fail(&format!("missing operand after {}", q(last)));
    }

    // Deferred -j1/-j2 that never got an argument act as -j 1 / -j 2.
    for i in 0..2 {
        if p.joption_count[i] != 0 {
            p.set_join_field(0, i as i64);
            p.set_join_field(1, i as i64);
        }
    }

    let jf1 = p.jf[0].unwrap_or(0);
    let jf2 = p.jf[1].unwrap_or(0);
    let opts = JoinOpts {
        join1: (jf1 + 1) as u64,
        join2: (jf2 + 1) as u64,
        delim: p.delim,
        unpairable1: p.unpair1,
        unpairable2: p.unpair2,
        suppress_pairs: p.suppress_pairs,
        ignore_case: p.ignore_case,
        empty: p.empty.clone(),
        formats: p.formats.clone(),
        autoformat: p.autoformat,
        header: p.header,
        order: p.order,
        zero: p.zero,
    };

    // Open both inputs first (fopen order), then read fully.
    let name1 = p.names[0].clone();
    let name2 = p.names[1].clone();
    if name1 == b"-" && name2 == b"-" {
        fatal("both files cannot be standard input");
    }
    let open_one = |name: &[u8]| -> Result<Option<File>, (Vec<u8>, String)> {
        if name == b"-" {
            Ok(None)
        } else {
            File::open(std::ffi::OsStr::from_bytes(name))
                .map(Some)
                .map_err(|e| (name.to_vec(), os_msg(&e)))
        }
    };
    let f1 = match open_one(&name1) {
        Ok(f) => f,
        Err((n, e)) => fatal(&format!("{}: {}", String::from_utf8_lossy(&n), e)),
    };
    let f2 = match open_one(&name2) {
        Ok(f) => f,
        Err((n, e)) => fatal(&format!("{}: {}", String::from_utf8_lossy(&n), e)),
    };
    let read_all = |f: Option<File>| -> Vec<u8> {
        let mut v = Vec::new();
        let res = match f {
            Some(mut file) => file.read_to_end(&mut v),
            None => io::stdin().lock().read_to_end(&mut v),
        };
        if let Err(e) = res {
            // error(EXIT_FAILURE, errno, _("read error")) — no filename.
            fatal(&format!("read error: {}", os_msg(&e)));
        }
        v
    };
    let data1 = read_all(f1);
    let data2 = read_all(f2);

    let n1 = String::from_utf8_lossy(&name1).into_owned();
    let n2 = String::from_utf8_lossy(&name2).into_owned();
    let res = sigmaos_join::join_data(&data1, &data2, &n1, &n2, &opts);

    let mut so = io::stdout().lock();
    let _ = so.write_all(&res.stdout);
    let _ = so.flush();

    let mut se = io::stderr().lock();
    for d in &res.diags {
        match d {
            Diag::NotSorted {
                file,
                line,
                content,
            } => {
                let _ = se.write_all(
                    format!("{}: {}:{}: is not sorted: ", prog(), file, line).as_bytes(),
                );
                let _ = se.write_all(content);
                let _ = se.write_all(b"\n");
            }
            Diag::Unsorted => {
                let _ =
                    se.write_all(format!("{}: input is not in sorted order\n", prog()).as_bytes());
            }
        }
    }
    ExitCode::from(res.exit as u8)
}
