// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for the SigmaOS `join` port (AAA pattern).
//!
//! Unit-level coverage of field splitting, key comparison, `-o` spec
//! parsing, and `join_data`; plus binary-level tests that diff
//! `sigmaos-join` against the system GNU `join` byte-for-byte
//! (stdout, stderr, and exit status).

use sigmaos_join::{join_data, parse_format_into, string_to_field, FieldSpec, JoinOpts, OrderMode};
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn opts() -> JoinOpts {
    JoinOpts::default()
}

fn run(data1: &[u8], data2: &[u8], o: &JoinOpts) -> (Vec<u8>, Vec<String>, i32) {
    let r = join_data(data1, data2, "f1", "f2", o);
    let diags: Vec<String> = r
        .diags
        .iter()
        .map(|d| match d {
            sigmaos_join::Diag::NotSorted {
                file,
                line,
                content,
            } => format!("{}:{}:{}", file, line, String::from_utf8_lossy(content)),
            sigmaos_join::Diag::Unsorted => "input is not in sorted order".to_string(),
        })
        .collect();
    (r.stdout, diags, r.exit)
}

// ---------------------------------------------------------------------------
// -o FORMAT parsing (decode_field_spec / add_field_list)
// ---------------------------------------------------------------------------

#[test]
fn format_specs_decode() {
    // Arrange
    let mut out = Vec::new();
    // Act
    parse_format_into("0,1.2,2.10 1.1", &mut out).unwrap();
    // Assert
    assert_eq!(
        out,
        vec![
            FieldSpec::Join,
            FieldSpec::Field(1, 1),
            FieldSpec::Field(2, 9),
            FieldSpec::Field(1, 0),
        ]
    );
}

#[test]
fn format_spec_errors_match_gnu_messages() {
    // Arrange & Act & Assert
    assert_eq!(
        parse_format_into("x", &mut Vec::new()).unwrap_err(),
        "invalid file number in field spec: ‘x’"
    );
    assert_eq!(
        parse_format_into("3.1", &mut Vec::new()).unwrap_err(),
        "invalid file number in field spec: ‘3.1’"
    );
    assert_eq!(
        parse_format_into("1x", &mut Vec::new()).unwrap_err(),
        "invalid field specifier: ‘1x’"
    );
    assert_eq!(
        parse_format_into("0x", &mut Vec::new()).unwrap_err(),
        "invalid field specifier: ‘0x’"
    );
    assert_eq!(
        parse_format_into("1.0", &mut Vec::new()).unwrap_err(),
        "invalid field number: ‘0’"
    );
    assert_eq!(
        parse_format_into("1.1,,2.2", &mut Vec::new()).unwrap_err(),
        "invalid file number in field spec: ‘’"
    );
    assert_eq!(
        parse_format_into("1.1,", &mut Vec::new()).unwrap_err(),
        "invalid file number in field spec: ‘’"
    );
}

#[test]
fn field_numbers_validate() {
    // Arrange & Act & Assert
    assert_eq!(string_to_field("1").unwrap(), 0);
    assert_eq!(string_to_field("42").unwrap(), 41);
    assert_eq!(string_to_field(" 7").unwrap(), 6);
    assert_eq!(string_to_field("+3").unwrap(), 2);
    assert!(string_to_field("0").is_err());
    assert!(string_to_field("-1").is_err());
    assert!(string_to_field("abc").is_err());
    assert!(string_to_field("").is_err());
    // overflow saturates rather than erroring
    assert_eq!(
        string_to_field("99999999999999999999").unwrap(),
        i64::MAX as usize - 1
    );
}

// ---------------------------------------------------------------------------
// join_data — merge semantics
// ---------------------------------------------------------------------------

#[test]
fn basic_join_default_format() {
    // Arrange
    let d1 = b"1 a x\n2 b y\n";
    let d2 = b"1 p q\n2 r s\n";
    // Act
    let (out, diags, code) = run(d1, d2, &opts());
    // Assert
    assert_eq!(out, b"1 a x p q\n2 b y r s\n");
    assert!(diags.is_empty());
    assert_eq!(code, 0);
}

#[test]
fn unpairable_lines_dropped_by_default() {
    // Arrange
    let d1 = b"1 a\n3 c\n";
    let d2 = b"1 x\n2 y\n";
    // Act
    let (out, _, code) = run(d1, d2, &opts());
    // Assert
    assert_eq!(out, b"1 a x\n");
    assert_eq!(code, 0);
}

#[test]
fn unpairable_printed_with_a_flags() {
    // Arrange
    let mut o = opts();
    o.unpairable1 = true;
    o.unpairable2 = true;
    let d1 = b"1 a\n3 c\n";
    let d2 = b"1 x\n2 y\n";
    // Act
    let (out, _, code) = run(d1, d2, &o);
    // Assert — unpairable lines are reformatted through prjoin
    assert_eq!(out, b"1 a x\n2 y\n3 c\n");
    assert_eq!(code, 0);
}

#[test]
fn duplicate_keys_cartesian_product() {
    // Arrange
    let d1 = b"1 a1\n1 a2\n";
    let d2 = b"1 x1\n1 x2\n1 x3\n";
    // Act
    let (out, _, _) = run(d1, d2, &opts());
    // Assert — file1 outer, file2 inner
    assert_eq!(
        out,
        b"1 a1 x1\n1 a1 x2\n1 a1 x3\n1 a2 x1\n1 a2 x2\n1 a2 x3\n"
    );
}

#[test]
fn v_flag_suppresses_pairs_keeps_unpairable() {
    // Arrange
    let mut o = opts();
    o.unpairable1 = true;
    o.suppress_pairs = true;
    let d1 = b"1 a\n3 c\n";
    let d2 = b"1 x\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert
    assert_eq!(out, b"3 c\n");
}

#[test]
fn field_split_blank_mode_collapses_and_trims() {
    // Arrange — multiple blanks collapse; leading blanks ignored
    let d1 = b"1   a  b\n";
    let d2 = b"1 x\n";
    let mut o = opts();
    o.unpairable1 = true;
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — default format emits fields re-separated by single space
    assert_eq!(out, b"1 a b x\n");
}

#[test]
fn custom_join_fields() {
    // Arrange — join on field 2 of file1, field 1 of file2
    let mut o = opts();
    o.join1 = 2;
    o.join2 = 1;
    let d1 = b"x 1 a\ny 2 b\n";
    let d2 = b"1 p\n2 q\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — join field emitted is file1's field 2
    assert_eq!(out, b"1 x a p\n2 y b q\n");
}

#[test]
fn output_format_specs() {
    // Arrange
    let mut o = opts();
    o.formats = vec![
        FieldSpec::Field(2, 2),
        FieldSpec::Join,
        FieldSpec::Field(1, 1),
    ];
    let d1 = b"1 a x\n";
    let d2 = b"1 p q\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert
    assert_eq!(out, b"q 1 a\n");
}

#[test]
fn autoformat_uses_first_line_arity() {
    // Arrange
    let mut o = opts();
    o.autoformat = true;
    let d1 = b"1 a x\n2 b\n";
    let d2 = b"1 p\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — file1 emits 3 fields worth (join + 2 rest), file2 emits its 1
    assert_eq!(out, b"1 a x p\n");
}

#[test]
fn empty_field_replacement() {
    // Arrange — file2 line has only the join field
    let mut o = opts();
    o.empty = Some(b"-".to_vec());
    let d1 = b"1 a x\n";
    let d2 = b"1\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — missing fields in -o output get the filler
    assert_eq!(out, b"1 a x\n");

    let mut o2 = opts();
    o2.empty = Some(b"-".to_vec());
    o2.formats = vec![FieldSpec::Field(2, 0), FieldSpec::Field(2, 1)];
    let (out2, _, _) = run(d1, d2, &o2);
    assert_eq!(out2, b"1 -\n");
}

#[test]
fn ignore_case_compares_ascii() {
    // Arrange
    let mut o = opts();
    o.ignore_case = true;
    let d1 = b"A a\n";
    let d2 = b"a x\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert
    assert_eq!(out, b"A a x\n");
}

#[test]
fn empty_lines_pair_with_empty_keys() {
    // Arrange — blank lines have zero fields → empty join key
    let d1 = b"\n1 a\n";
    let d2 = b"\nx y\n";
    // Act
    let (out, _, code) = run(d1, d2, &opts());
    // Assert — the two empty-key lines pair; output is a bare newline
    assert_eq!(out, b"\n");
    assert_eq!(code, 0);
}

#[test]
fn tab_delimiter_preserves_empty_fields() {
    // Arrange — -t ':' splits on every colon
    let mut o = opts();
    o.delim = Some(b':');
    let d1 = b"1:a:\n";
    let d2 = b"1:x:y\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert
    assert_eq!(out, b"1:a::x:y\n");
}

#[test]
fn whole_line_delimiter_dash_t_empty() {
    // Arrange — -t '' (mapped to '\n') → whole line is one field
    let mut o = opts();
    o.delim = Some(b'\n');
    let d1 = b"abc\n";
    let d2 = b"abc\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — join field is the whole line, separator is '\n'… but with a
    // single field there are no remaining fields, so output is the line.
    assert_eq!(out, b"abc\n");
}

#[test]
fn zero_terminated_lines() {
    // Arrange
    let mut o = opts();
    o.zero = true;
    let d1 = b"1 a\x002 b\0";
    let d2 = b"1 x\0";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert
    assert_eq!(out, b"1 a x\0");
}

#[test]
fn header_lines_print_unpaired() {
    // Arrange
    let mut o = opts();
    o.header = true;
    let d1 = b"h1 a b\n1 x y\n";
    let d2 = b"h2 p q\n1 r s\n";
    // Act
    let (out, _, _) = run(d1, d2, &o);
    // Assert — header line joins h1's fields with h2's fields
    assert_eq!(out, b"h1 a b p q\n1 x y r s\n");
}

#[test]
fn disorder_warns_once_and_exits_1() {
    // Arrange — file1 is out of order; the third unpairable line is the
    // first read after seen_unpairable engages, so it is checked.
    let mut o = opts();
    o.unpairable1 = true;
    o.unpairable2 = true;
    let d1 = b"2 b\n1 a\n0 c\n";
    let d2 = b"9 z\n";
    // Act
    let (out, diags, code) = run(d1, d2, &o);
    // Assert
    assert_eq!(code, 1);
    assert!(diags.contains(&"f1:3:0 c".to_string()));
    assert!(diags.contains(&"input is not in sorted order".to_string()));
    assert_eq!(out, b"2 b\n1 a\n0 c\n9 z\n");
}

#[test]
fn check_order_is_fatal() {
    // Arrange
    let mut o = opts();
    o.order = OrderMode::Check;
    let d1 = b"2 b\n1 a\n";
    let d2 = b"1 x\n";
    // Act
    let (_, diags, code) = run(d1, d2, &o);
    // Assert — fatal stops at the first out-of-order line
    assert_eq!(code, 1);
    assert!(diags.contains(&"f1:2:1 a".to_string()));
    assert!(!diags.contains(&"input is not in sorted order".to_string()));
}

#[test]
fn nocheck_order_never_warns() {
    // Arrange
    let mut o = opts();
    o.order = OrderMode::NoCheck;
    o.unpairable1 = true;
    o.unpairable2 = true;
    let d1 = b"2 b\n1 a\n";
    let d2 = b"1 x\n";
    // Act
    let (_, diags, code) = run(d1, d2, &o);
    // Assert
    assert!(diags.is_empty());
    assert_eq!(code, 0);
}

#[test]
fn sorted_input_no_warnings() {
    // Arrange
    let mut o = opts();
    o.unpairable1 = true;
    let d1 = b"1 a\n2 b\n";
    let d2 = b"1 x\n";
    // Act
    let (_, diags, code) = run(d1, d2, &o);
    // Assert
    assert!(diags.is_empty());
    assert_eq!(code, 0);
}

#[test]
fn missing_join_field_is_empty_key() {
    // Arrange — file1 line has only one field; join field 2 missing → ""
    let mut o = opts();
    o.join1 = 2;
    o.join2 = 1;
    let d1 = b"solo\n";
    let d2 = b"\nrest\n";
    // Act — f1's missing field 2 is the empty key, pairing with f2's ""
    let (out, _, _) = run(d1, d2, &o);
    // Assert — join field missing → nothing; f1 field 1 "solo" emitted
    assert_eq!(out, b" solo\n");
}

#[test]
fn stdin_marker_is_just_a_name_in_lib() {
    // join_data treats inputs as byte blobs; "-" handling lives in main.
    let (out, _, _) = run(b"1 a\n", b"1 x\n", &opts());
    assert_eq!(out, b"1 a x\n");
}

// ---------------------------------------------------------------------------
// Binary-level differential tests vs GNU join
// ---------------------------------------------------------------------------

fn join_shim_dir() -> std::path::PathBuf {
    static SHIM: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    SHIM.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("sigmaos-join-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("join");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_join"), &link).unwrap();
        dir
    })
    .clone()
}

fn gnu_shim_dir() -> std::path::PathBuf {
    static SHIM: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    SHIM.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("sigmaos-gnu-join-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("join");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/usr/bin/join", &link).unwrap();
        dir
    })
    .clone()
}

fn shimmed_path(first: &std::path::Path) -> String {
    format!("{}:/usr/bin:/bin", first.display())
}

fn sys_join(args: &[&str], cwd: &std::path::Path) -> Output {
    let shim = gnu_shim_dir();
    Command::new("join")
        .args(args)
        .current_dir(cwd)
        .env("PATH", shimmed_path(&shim))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

fn our_join(args: &[&str], cwd: &std::path::Path) -> Output {
    let shim = join_shim_dir();
    let path = shimmed_path(&shim);
    Command::new("join")
        .args(args)
        .current_dir(cwd)
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

/// Compare GNU join vs sigmaos-join on file-based args: stdout, stderr,
/// and exit code must all be byte-identical.
/// GNU join reports `errno` leftover from startup probing on the
/// both-stdin diagnostic; the suffix is environment-dependent, so
/// comparisons keep only the stable message prefix for that case.
fn stderr_for_compare(args: &[&str], stderr: &[u8]) -> Vec<u8> {
    if args != ["-", "-"] {
        return stderr.to_vec();
    }
    const MARK: &[u8] = b"standard input";
    match stderr.windows(MARK.len()).position(|w| w == MARK) {
        Some(pos) => {
            let mut v = stderr[..pos + MARK.len()].to_vec();
            v.push(b'\n');
            v
        }
        None => stderr.to_vec(),
    }
}

fn assert_same(args: &[&str], dir: &std::path::Path) {
    let gnu = sys_join(args, dir);
    let ours = our_join(args, dir);
    assert_eq!(
        ours.status.code(),
        gnu.status.code(),
        "exit code differs for {args:?}: ours={:?} gnu={:?}",
        ours.status.code(),
        gnu.status.code()
    );
    assert_eq!(
        ours.stdout,
        gnu.stdout,
        "stdout differs for {args:?}\ngnu: {:?}\nours: {:?}",
        String::from_utf8_lossy(&gnu.stdout),
        String::from_utf8_lossy(&ours.stdout)
    );
    let gnu_err = stderr_for_compare(args, &gnu.stderr);
    let our_err = stderr_for_compare(args, &ours.stderr);
    assert_eq!(
        our_err,
        gnu_err,
        "stderr differs for {args:?}\ngnu: {:?}\nours: {:?}",
        String::from_utf8_lossy(&gnu.stderr),
        String::from_utf8_lossy(&ours.stderr)
    );
}

#[test]
fn binary_matches_gnu_option_matrix() {
    // Arrange — fixture files in a temp dir
    let dir = std::env::temp_dir().join(format!("sigmaos-join-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("f1"), "1 a x\n2 b y\n3 c z\n").unwrap();
    std::fs::write(dir.join("f2"), "1 p q\n2 r s\n4 t u\n").unwrap();
    std::fs::write(dir.join("dup1"), "1 a1\n1 a2\n2 b\n").unwrap();
    std::fs::write(dir.join("dup2"), "1 x1\n1 x2\n1 x3\n2 y\n").unwrap();
    std::fs::write(dir.join("uns1"), "2 b\n1 a\n").unwrap();
    std::fs::write(dir.join("uns2"), "2 y\n1 x\n").unwrap();
    std::fs::write(dir.join("hd1"), "k1 h1a h1b\nk2 h2a\n").unwrap();
    std::fs::write(dir.join("hd2"), "k1 g1a\nk2 g2a g2b\n").unwrap();
    std::fs::write(dir.join("col1"), "1:a:x\n2:b:y\n").unwrap();
    std::fs::write(dir.join("col2"), "1:p:q\n2:r:s\n").unwrap();
    std::fs::write(dir.join("empty1"), "\n1 a\n").unwrap();
    std::fs::write(dir.join("empty2"), "\nx y\n").unwrap();
    std::fs::write(dir.join("wide1"), "1 a b c d\n").unwrap();
    std::fs::write(dir.join("wide2"), "1 w x y z\n").unwrap();

    let cases: &[&[&str]] = &[
        &["f1", "f2"],
        &["-a1", "f1", "f2"],
        &["-a2", "f1", "f2"],
        &["-a1", "-a2", "f1", "f2"],
        &["-v1", "f1", "f2"],
        &["-v2", "f1", "f2"],
        &["-a1", "-v2", "f1", "f2"],
        &["-o", "0,1.2,2.2", "f1", "f2"],
        &["-o", "auto", "f1", "f2"],
        &["-o", "1.2", "-o", "2.1", "f1", "f2"],
        &["-o", "0 1.2", "wide1", "wide2"],
        &["-1", "2", "-2", "1", "f1", "f2"],
        &["-j", "2", "f1", "f2"],
        &["-j1", "1", "f1", "f2"],
        &["-j2", "2", "f1", "f2"],
        &["-j1", "f1", "f2"],
        &["-t", ":", "col1", "col2"],
        &["-t", "\\0", "col1", "col2"],
        &["-e", "EMPTY", "-o", "1.3,2.3", "f1", "f2"],
        &["--header", "hd1", "hd2"],
        &["--header", "-o", "auto", "hd1", "hd2"],
        &["-i", "f1", "f2"],
        &["--ignore-case", "f1", "f2"],
        &["dup1", "dup2"],
        &["-a1", "-a2", "dup1", "dup2"],
        &["-o", "auto", "dup1", "dup2"],
        &["uns1", "uns2"],
        &["-a1", "-a2", "uns1", "uns2"],
        &["--check-order", "uns1", "uns2"],
        &["--nocheck-order", "-a1", "-a2", "uns1", "uns2"],
        &["--check-order", "f1", "f2"],
        &["empty1", "empty2"],
        &["-a1", "-a2", "empty1", "empty2"],
        &["-1", "3", "-2", "2", "f1", "f2"],
        &["-j", "99", "f1", "f2"],
    ];
    for args in cases {
        assert_same(args, &dir);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_matches_gnu_error_paths() {
    // Arrange
    let dir = std::env::temp_dir().join(format!("sigmaos-join-err-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("f1"), "1 a\n").unwrap();
    std::fs::write(dir.join("f2"), "1 b\n").unwrap();

    let cases: &[&[&str]] = &[
        &[],
        &["f1"],
        &["f1", "f2", "f1"],
        &["--bogus", "f1", "f2"],
        &["-o", "x", "f1", "f2"],
        &["-o", "3.1", "f1", "f2"],
        &["-o", "1x", "f1", "f2"],
        &["-o", "0x", "f1", "f2"],
        &["-o", "1.1,,2.2", "f1", "f2"],
        &["-o", "1.1,", "f1", "f2"],
        &["-a", "3", "f1", "f2"],
        &["-v", "0", "f1", "f2"],
        &["-e", "x", "-e", "y", "f1", "f2"],
        &["-e", "x", "-e", "x", "f1", "f2"],
        &["-t", "xx", "f1", "f2"],
        &["-t", ":", "-t", ";", "f1", "f2"],
        &["-t", ":", "-t", ":", "f1", "f2"],
        &["-1", "2", "-1", "3", "f1", "f2"],
        &["-j", "2", "-1", "3", "f1", "f2"],
        &["-1", "x", "f1", "f2"],
        &["-1", "0", "f1", "f2"],
        &["--check-order=x", "f1", "f2"],
        &["--help"],
        &["--version"],
        &["-t", "", "f1", "f2"],
        &["--he"],
        &["--header=x", "f1", "f2"],
        &["-o", "1.1", "f1", "f2", "extra"],
        &["nonexistent", "f2"],
        &["f1", "nonexistent"],
        &["-", "-"],
    ];
    for args in cases {
        assert_same(args, &dir);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_matches_gnu_misc() {
    // Arrange — -z NUL-delimited and stdin cases
    let dir = std::env::temp_dir().join(format!("sigmaos-join-misc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("z1"), b"1 a\x002 b\0").unwrap();
    std::fs::write(dir.join("z2"), b"1 x\0").unwrap();

    let cases: &[&[&str]] = &[
        &["-z", "z1", "z2"],
        &["-z", "-a1", "-a2", "z1", "z2"],
        &["--zero-terminated", "z1", "z2"],
    ];
    for args in cases {
        assert_same(args, &dir);
    }

    // stdin: "-" as file1 with identical piped input for both binaries.
    std::fs::write(dir.join("f1"), "1 x\n2 y\n").unwrap();
    let gnu_path = shimmed_path(&gnu_shim_dir());
    let run_stdin = |prog: &str, path_env: Option<&str>| -> Output {
        let mut cmd = Command::new(prog);
        cmd.args(["-a1", "-", "f1"])
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = path_env {
            cmd.env("PATH", p);
        }
        cmd.spawn()
            .and_then(|mut c| {
                c.stdin.take().unwrap().write_all(b"1 s\n3 t\n").unwrap();
                c.wait_with_output()
            })
            .unwrap()
    };
    let shim = join_shim_dir();
    let path = format!("{}:/usr/bin:/bin", shim.display());
    let gnu = run_stdin("join", Some(&gnu_path));
    let ours = run_stdin("join", Some(&path));
    assert_eq!(ours.status.code(), gnu.status.code());
    assert_eq!(ours.stdout, gnu.stdout);
    assert_eq!(ours.stderr, gnu.stderr);

    let _ = std::fs::remove_dir_all(&dir);
}
