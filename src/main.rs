#![forbid(unsafe_code)]
use sigmaos_join::join_lines;
use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: join [OPTION]... FILE1 FILE2\n\nJoin lines of two files on a common field.\n\n  -a FILENUM        also print unpairable lines from file FILENUM\n  -e EMPTY          replace missing input fields with EMPTY\n  -i FILENUM        replace unpairable lines with empty string\n  -j FIELD          join on FIELD (1-based, applies to both)\n  -o FORMAT         format output; FORMAT is one or more of:\n                      0: entire line from file 1\n                      1.2: field 2 of file 1\n                      2.1: field 1 of file 2\n                      M.N: field N of file M\n  -t CHAR           use CHAR as input and output field separator\n  -v FILENUM        like -a FILENUM, but suppress joined lines\n  -1 FIELD          join field of file 1\n  -2 FIELD          join field of file 2\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("join (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut sep: Option<char> = None;
    let mut k1 = 1usize;
    let mut k2 = 1usize;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-t" => {
                i += 1;
                if i < args.len() {
                    sep = args[i].chars().next();
                }
            }
            "-j" | "-1" | "-2" => {
                i += 1;
                if i < args.len() {
                    let f: usize = args[i].parse().unwrap_or(1);
                    match a.as_str() {
                        "-j" => {
                            k1 = f;
                            k2 = f;
                        }
                        "-1" => k1 = f,
                        "-2" => k2 = f,
                        _ => {}
                    }
                }
            }
            "-a" | "-e" | "-i" | "-o" | "-v" => {
                i += 1; // consume value (ignored for now)
            }
            s if s.starts_with("-t") && s.len() > 2 => sep = s[2..].chars().next(),
            s if s.starts_with('-') && s.len() > 1 => {}
            _ => files.push(a.clone()),
        }
        i += 1;
    }
    if files.len() != 2 {
        eprintln!("join: missing operand");
        eprintln!("Try 'join --help' for more information.");
        return ExitCode::from(1);
    }
    let f1 = match fs::read_to_string(&files[0]) {
        Ok(c) => c.lines().map(|l| l.to_string()).collect::<Vec<_>>(),
        Err(e) => {
            eprintln!("join: {}: {}", files[0], e);
            return ExitCode::from(1);
        }
    };
    let f2 = match fs::read_to_string(&files[1]) {
        Ok(c) => c.lines().map(|l| l.to_string()).collect::<Vec<_>>(),
        Err(e) => {
            eprintln!("join: {}: {}", files[1], e);
            return ExitCode::from(1);
        }
    };
    for line in join_lines(&f1, &f2, sep, k1, k2) {
        println!("{line}");
    }
    ExitCode::SUCCESS
}
