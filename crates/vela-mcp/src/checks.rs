//! Classification of observational shell commands, before the general exec policy.

use crate::{
    command::{OperatorKind, Token, mutating_check},
    path::{glob_match, normalize_lexical},
    presets::CRITICAL_DENIED_PATHS,
};

pub const COMMANDS: &[&str] = &[
    "df",
    "du",
    "lsblk",
    "findmnt",
    "stat",
    "ls",
    "find",
    "ps (without BSD e)",
    "pgrep",
    "free",
    "uptime",
    "vmstat",
    "nproc",
    "lsof",
    "top -b -n N",
    "systemctl status/is-active/is-enabled/is-failed/list-*",
    "journalctl",
    "docker ps/logs/images/stats --no-stream/compose ps",
    "nginx -t",
    "ss",
    "ip addr/route/link",
    "uname",
    "id",
    "whoami",
    "which",
    "hostname",
    "date",
    "dmesg",
];

pub(crate) enum Check {
    AllowedSyntax,
    DeniedPath,
    Other,
}

pub(crate) fn is_check_syntax(command: &str) -> bool {
    crate::command::tokenize(command)
        .is_ok_and(|tokens| !matches!(classify(&tokens, &[], None), Check::Other))
}

pub(crate) fn classify(tokens: &[Token], denied_paths: &[String], cwd: Option<&str>) -> Check {
    let mut denied = false;
    for (index, segment) in tokens
        .split(|token| token.operator == Some(OperatorKind::Chaining) && token.text == "|")
        .enumerate()
    {
        let mut words = Vec::new();
        let mut segment = segment.iter();
        while let Some(token) = segment.next() {
            match token.operator {
                None if !token.dynamic => words.push(token),
                Some(OperatorKind::Redirection)
                    if segment.next().is_some_and(|target| {
                        target.operator.is_none()
                            && !target.dynamic
                            && !target.glob
                            && matches!(
                                (token.text.as_str(), target.text.as_str()),
                                (">" | "2>", "/dev/null") | ("2>&", "1")
                            )
                    }) => {}
                _ => return Check::Other,
            }
        }
        let args: Vec<_> = words.iter().map(|token| token.text.as_str()).collect();
        let (words, args) = if args.first() == Some(&"sudo") {
            (&words[1..], &args[1..])
        } else {
            (&words[..], &args[..])
        };
        let Some((&name, operands)) = args.split_first() else {
            return Check::Other;
        };
        let has_paths = matches!(
            name,
            "ls" | "du" | "stat" | "find" | "df" | "lsblk" | "findmnt"
        );
        // Shell expansion may create extra argv entries. A rooted pathname glob
        // can only produce path operands and never new options or commands.
        if words[0].glob
            || words[1..].iter().any(|token| {
                token.glob
                    && !(has_paths && (token.text.starts_with('/') || token.text.starts_with("./")))
            })
        {
            return Check::Other;
        }
        if is_check(name, operands, &words[1..]) {
            if has_paths {
                denied |= operands
                    .iter()
                    .any(|arg| denied_path(arg, denied_paths, cwd));
            }
        } else if index == 0 || !is_filter(name, operands) {
            return Check::Other;
        }
    }
    if denied {
        Check::DeniedPath
    } else {
        Check::AllowedSyntax
    }
}

fn denied_path(operand: &str, denied_paths: &[String], cwd: Option<&str>) -> bool {
    if operand.is_empty() || operand.starts_with('-') {
        return false;
    }
    let absolute = if operand.starts_with('/') {
        operand.to_owned()
    } else if let Some(home_path) = operand.strip_prefix("~/") {
        format!("/{home_path}")
    } else {
        format!("{}/{operand}", cwd.unwrap_or(""))
    };
    let normalized = normalize_lexical(&absolute).unwrap_or(absolute);
    denied_paths
        .iter()
        .map(String::as_str)
        .chain(CRITICAL_DENIED_PATHS.iter().copied())
        .any(|pattern| glob_match(pattern, &normalized))
}

// Long options accepted by getopt may be abbreviated, including with =value.
fn long_option(args: &[&str], blocked: &[&str]) -> bool {
    args.iter().any(|arg| {
        let name = arg.split('=').next().unwrap_or_default();
        name.starts_with("--")
            && name.len() > 2
            && blocked.iter().any(|option| option.starts_with(name))
    })
}

fn short_option(args: &[&str], blocked: &str) -> bool {
    args.iter().any(|arg| {
        arg.starts_with('-')
            && !arg.starts_with("--")
            && arg[1..].chars().any(|flag| blocked.contains(flag))
    })
}

fn is_check(name: &str, args: &[&str], tokens: &[&Token]) -> bool {
    match name {
        "df" | "stat" | "ls" | "pgrep" | "free" | "uptime" | "vmstat" | "nproc" | "uname"
        | "id" | "whoami" | "which" => true,
        // The BSD-style `e` modifier (`ps auxe`, `ps eww`) prints each process's
        // environment, which often holds credentials. A bare word is only safe as
        // the value of a preceding option such as `-o etime` or `--sort start`.
        // procps may also reread `-auxe` as BSD `auxe` when no user `xe` exists, so
        // a short-option group may only use `e` (every process) as its first flag.
        "ps" => args.iter().enumerate().all(|(index, arg)| {
            arg.starts_with("--")
                || (arg.starts_with('-') && !arg[1..].contains('e'))
                || (arg.starts_with("-e") && !arg[2..].contains('e'))
                || (!arg.starts_with('-') && !arg.contains('e'))
                || index.checked_sub(1).is_some_and(|previous| {
                    let previous = args[previous];
                    matches!(
                        previous,
                        "--format"
                            | "--sort"
                            | "--pid"
                            | "--ppid"
                            | "--quick-pid"
                            | "--user"
                            | "--User"
                            | "--group"
                            | "--Group"
                            | "--tty"
                            | "--sid"
                            | "--cols"
                            | "--columns"
                            | "--rows"
                            | "--lines"
                            | "--width"
                    ) || (previous.starts_with('-')
                        && !previous.starts_with("--")
                        && previous
                            .ends_with(['o', 'O', 'p', 'q', 'u', 'U', 'g', 'G', 'C', 't', 's']))
                })
        }),
        "du" => {
            !long_option(args, &["--files0-from", "--exclude-from"]) && !short_option(args, "X")
        }
        "lsblk" => !long_option(
            args,
            &[
                "--sysroot",
                "--properties-by",
                "--filter",
                "--highlight",
                "--ct",
                "--ct-filter",
            ],
        ),
        "findmnt" => !long_option(args, &["--tab-file", "--task"]) && !short_option(args, "FN"),
        "find" => !args.iter().any(|arg| {
            matches!(
                *arg,
                "-files0-from"
                    | "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-delete"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
                    | "-fls"
            )
        }),
        "lsof" => !args.iter().any(|arg| {
            arg.starts_with(['-', '+']) && (arg[1..].contains('D') || arg[1..].contains('r'))
        }),
        "top" => {
            args.contains(&"-b")
                && args
                    .windows(2)
                    .any(|pair| pair[0] == "-n" && number(pair[1]))
        }
        "systemctl" => {
            matches!(
                args.first(),
                Some(
                    &("status"
                        | "is-active"
                        | "is-enabled"
                        | "is-failed"
                        | "list-units"
                        | "list-unit-files"
                        | "list-timers")
                )
            ) && !long_option(args, &["--host", "--machine"])
                && !short_option(args, "HM")
        }
        "journalctl" => {
            !mutating_check(&command_words(name, tokens))
                && !long_option(
                    args,
                    &[
                        "--file",
                        "--directory",
                        "--root",
                        "--image",
                        "--image-policy",
                        "--machine",
                    ],
                )
                && !short_option(args, "DM")
        }
        "ss" => {
            !mutating_check(&command_words(name, tokens))
                && !long_option(args, &["--diag", "--filter", "--bpf-maps"])
                && !short_option(args, "DF")
        }
        "docker" => match args {
            ["ps" | "logs" | "images", ..] => true,
            ["stats", rest @ ..] => rest.contains(&"--no-stream"),
            ["compose", "ps", ..] => true,
            _ => false,
        },
        "nginx" => args == ["-t"],
        "ip" => {
            let mut args = args
                .iter()
                .copied()
                .skip_while(|arg| matches!(*arg, "-br" | "-4" | "-6" | "-j"));
            if !matches!(
                args.next(),
                Some("addr" | "address" | "a" | "route" | "r" | "link" | "l")
            ) {
                return false;
            }
            // Require a reporting verb before selectors. In particular, abbreviated
            // mutation verbs must never be treated as selectors.
            match args.next() {
                None => true,
                Some("show" | "list") => !args.any(|arg| {
                    matches!(
                        arg,
                        "add" | "del" | "delete" | "set" | "flush" | "change" | "replace"
                    )
                }),
                _ => false,
            }
        }
        "hostname" => args.iter().all(|arg| {
            matches!(
                *arg,
                "-f" | "-I"
                    | "-i"
                    | "-s"
                    | "-d"
                    | "-a"
                    | "--fqdn"
                    | "--short"
                    | "--all-ip-addresses"
            )
        }),
        "date" => args.is_empty() || matches!(args, [format] if format.starts_with('+')),
        "dmesg" => {
            !short_option(args, "cCDEnF")
                && !long_option(
                    args,
                    &[
                        "--clear",
                        "--read-clear",
                        "--console-off",
                        "--console-on",
                        "--console-level",
                        "--file",
                        "--kmsg-file",
                    ],
                )
        }
        _ => false,
    }
}

fn command_words(name: &str, tokens: &[&Token]) -> Vec<String> {
    std::iter::once(name.to_owned())
        .chain(tokens.iter().map(|token| token.text.clone()))
        .collect()
}

fn number(value: &str) -> bool {
    value.parse::<u64>().is_ok()
}

/// Check options before counting positional arguments. Options with a value
/// consume exactly one argument, even when it begins with '-'.
fn filter_operands<'a>(
    args: &[&'a str],
    (switches, long_switches): (&str, &[&str]),
    (valued, long_valued): (&str, &[&str]),
) -> Option<Vec<&'a str>> {
    let mut args = args.iter().copied();
    let mut operands = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            operands.extend(args);
            break;
        }
        if arg.starts_with("--") {
            let (name, value) = arg
                .split_once('=')
                .map_or((arg, None), |(name, value)| (name, Some(value)));
            if long_valued.contains(&name) {
                value.or_else(|| args.next())?;
            } else if !long_switches.contains(&name) {
                return None;
            }
            continue;
        }
        if let Some(short) = arg.strip_prefix('-').filter(|arg| !arg.is_empty()) {
            for (index, flag) in short.char_indices() {
                if valued.contains(flag) {
                    if index + flag.len_utf8() == short.len() {
                        args.next()?;
                    }
                    break;
                }
                if !switches.contains(flag) {
                    return None;
                }
            }
        } else {
            operands.push(arg);
        }
    }
    Some(operands)
}

fn is_filter(name: &str, args: &[&str]) -> bool {
    let operands = match name {
        "sort" => filter_operands(
            args,
            (
                "bdfghimnruVszcCMR",
                &[
                    "--ignore-leading-blanks",
                    "--dictionary-order",
                    "--ignore-case",
                    "--general-numeric-sort",
                    "--human-numeric-sort",
                    "--ignore-nonprinting",
                    "--month-sort",
                    "--numeric-sort",
                    "--reverse",
                    "--version-sort",
                    "--merge",
                    "--unique",
                    "--zero-terminated",
                    "--stable",
                    "--check",
                ],
            ),
            ("ktS", &["--key", "--field-separator", "--buffer-size"]),
        ),
        "uniq" => filter_operands(
            args,
            (
                "cdiuzD",
                &[
                    "--count",
                    "--repeated",
                    "--ignore-case",
                    "--unique",
                    "--zero-terminated",
                ],
            ),
            ("fsw", &["--skip-fields", "--skip-chars", "--check-chars"]),
        ),
        "head" | "tail" => {
            let mut args = args.iter().copied();
            while let Some(arg) = args.next() {
                let Some(flag) = arg.strip_prefix('-') else {
                    return false;
                };
                if !number(flag) && !(matches!(flag, "n" | "c") && args.next().is_some_and(number))
                {
                    return false;
                }
            }
            return true;
        }
        "wc" => filter_operands(
            args,
            (
                "cmlLw",
                &[
                    "--bytes",
                    "--chars",
                    "--lines",
                    "--max-line-length",
                    "--words",
                ],
            ),
            ("", &[]),
        ),
        "grep" | "egrep" | "fgrep" => {
            return filter_operands(
                args,
                (
                    "EFGPinvowxclLqHsabIzZ",
                    &[
                        "--extended-regexp",
                        "--fixed-strings",
                        "--ignore-case",
                        "--line-number",
                        "--invert-match",
                        "--only-matching",
                        "--word-regexp",
                        "--line-regexp",
                        "--count",
                        "--quiet",
                        "--no-filename",
                        "--color",
                        "--colour",
                    ],
                ),
                (
                    "ABCm",
                    &[
                        "--after-context",
                        "--before-context",
                        "--context",
                        "--max-count",
                    ],
                ),
            )
            .is_some_and(|operands| operands.len() == 1);
        }
        "cut" => filter_operands(
            args,
            (
                "snz",
                &["--only-delimited", "--zero-terminated", "--complement"],
            ),
            (
                "bcfd",
                &[
                    "--bytes",
                    "--characters",
                    "--fields",
                    "--delimiter",
                    "--output-delimiter",
                ],
            ),
        ),
        "tr" => {
            return filter_operands(
                args,
                (
                    "cCdst",
                    &[
                        "--complement",
                        "--delete",
                        "--squeeze-repeats",
                        "--truncate-set1",
                    ],
                ),
                ("", &[]),
            )
            .is_some_and(|operands| (1..=2).contains(&operands.len()));
        }
        "column" => filter_operands(
            args,
            ("tx", &["--table", "--fillrows"]),
            (
                "cso",
                &["--output-width", "--separator", "--output-separator"],
            ),
        ),
        _ => return false,
    };
    operands.is_some_and(|operands| operands.is_empty())
}
