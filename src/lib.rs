//! join — join lines of two files on a common field.
#![forbid(unsafe_code)]

use std::collections::HashMap;

/// Join two sets of lines by key field.
/// `sep`: field separator (None = whitespace runs).
/// `key1`, `key2`: 1-based field indices for join keys.
/// Returns joined lines "a_rest <sep> b_rest".
pub fn join_lines(
    file1: &[String],
    file2: &[String],
    sep: Option<char>,
    key1: usize,
    key2: usize,
) -> Vec<String> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for line in file2 {
        let fields = split_fields(line, sep);
        if let Some(k) = fields.get(key2 - 1) {
            map.entry(k.clone()).or_default().push(line.clone());
        }
    }
    let mut out = Vec::new();
    for line in file1 {
        let fields = split_fields(line, sep);
        if let Some(k) = fields.get(key1 - 1) {
            if let Some(matches) = map.get(k) {
                for m in matches {
                    out.push(join_pair(line, m, sep, key1, key2));
                }
            }
        }
    }
    out
}

fn split_fields(line: &str, sep: Option<char>) -> Vec<String> {
    match sep {
        Some(c) => line.split(c).map(|s| s.to_string()).collect(),
        None => line.split_whitespace().map(|s| s.to_string()).collect(),
    }
}

fn join_pair(a: &str, b: &str, sep: Option<char>, ka: usize, kb: usize) -> String {
    let fa: Vec<&str> = match sep {
        Some(c) => a.split(c).collect(),
        None => a.split_whitespace().collect(),
    };
    let fb: Vec<&str> = match sep {
        Some(c) => b.split(c).collect(),
        None => b.split_whitespace().collect(),
    };
    // output: fields of a except key, then fields of b except key
    let a_rest: Vec<&str> = fa
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != ka - 1)
        .map(|(_, s)| *s)
        .collect();
    let b_rest: Vec<&str> = fb
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != kb - 1)
        .map(|(_, s)| *s)
        .collect();
    let sepch = sep.unwrap_or(' ');
    let mut parts = a_rest;
    parts.extend(b_rest);
    parts.join(&sepch.to_string())
}
