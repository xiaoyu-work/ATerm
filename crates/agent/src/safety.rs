//! Decides what may run without asking.

use std::path::{Component, Path, PathBuf};

/// Read-only whatever their arguments are.
const READS: &str = " cat head tail nl tac ls dir pwd stat file which whereis type echo printf wc cut tr rev paste \
column fold expand unexpand fmt pr comm diff cmp strings od grep egrep fgrep uname whoami id groups uptime arch \
nproc free lsb_release true false expr seq bc printenv getconf basename dirname readlink realpath md5sum sha1sum \
sha256sum sha512sum cksum b2sum du df numfmt locate whatis apropos hexdump jq tree ps ";

/// Only their version is worth knowing without asking.
const VERSIONED: &str = " node python python3 ruby java cargo rustc go npm yarn pnpm dotnet gcc g++ clang make cmake \
docker bun deno uv pip php perl ";

const PRIVATE: [&str; 19] = [
    ".env", ".env.local", ".env.production", ".env.development", ".env.staging", ".ssh", ".gnupg", ".npmrc", ".pypirc",
    ".netrc", ".docker", ".aws", ".azure", ".gcloud", ".kube", ".git-credentials", ".bash_history", ".zsh_history",
    "id_rsa",
];

/// Whether a path is, or is inside, somewhere secrets are kept.
pub fn is_private(path: &Path) -> bool {
    path.components().any(|part| match part {
        Component::Normal(name) => PRIVATE.contains(&name.to_string_lossy().to_lowercase().as_str()),
        _ => false,
    })
}

/// Resolve a path the model wrote, without asking the disk.
pub fn resolve(cwd: &Path, text: &str) -> PathBuf {
    let text = match text.strip_prefix("~/").or(if text == "~" { Some("") } else { None }) {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(text),
    };
    let mut out = PathBuf::new();
    for part in cwd.join(text).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// Whether every part of a command only looks at things.
pub fn only_reads(command: &str) -> bool {
    split(command).is_some_and(|parts| !parts.is_empty() && parts.iter().all(|words| reads(words)))
}

/// What "always allow" remembers: the program, and the verb of those that take
/// one, so allowing `git add` says nothing about `git push`.
pub fn family(command: &str) -> Option<Vec<String>> {
    let parts = split(command)?;
    let mut families = Vec::new();
    for words in parts.iter().filter(|words| !reads(words)) {
        let program = words.first()?;
        if program.contains('=') || matches!(program.as_str(), "sudo" | "su" | "eval" | "exec" | "env" | "sh" | "bash" | "zsh" | "rm" | "dd") {
            return None;
        }
        let verb = words.get(1).filter(|word| word.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '-' || letter == ':'));
        families.push(match verb.filter(|word| !word.starts_with('-')) {
            Some(verb) => format!("{program} {verb}"),
            None => program.clone(),
        });
    }
    Some(families)
}

fn reads(words: &[String]) -> bool {
    let Some(first) = words.first() else { return false };
    let rest = &words[1..];
    if first.starts_with('.') || first.contains('=') {
        return false;
    }
    let program = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if rest.iter().any(|word| is_private(Path::new(word.trim_start_matches("--file=")))) {
        return false;
    }
    let has = |bad: &[&str]| rest.iter().any(|word| bad.iter().any(|bad| word == bad || word.starts_with(&format!("{bad}="))));
    let listed = |list: &str| list.contains(&format!(" {program} "));
    match program {
        "git" => git(rest),
        "find" => !has(&["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fls", "-fprint", "-fprint0", "-fprintf"]),
        "sed" => rest.first().is_some_and(|word| word == "-n") && rest.get(1).is_some_and(|script| prints(script)),
        "rg" => !has(&["--pre", "--hostname-bin", "--search-zip", "-z"]),
        "sort" => !rest.iter().any(|word| word.starts_with("-o") || word.starts_with("--output") || word.starts_with("--compress") || (word.starts_with('-') && !word.starts_with("--") && word.contains('o'))),
        // A second name is a file to write.
        "uniq" => rest.iter().filter(|word| !word.starts_with('-')).count() <= 1,
        "base64" => !has(&["-o", "--output"]),
        "xxd" => !has(&["-r", "-revert"]),
        "date" => !has(&["-s", "--set"]) && rest.iter().all(|word| word.starts_with(['+', '-'])),
        "hostname" => rest.iter().all(|word| word.starts_with('-') && word != "-F" && word != "-b"),
        "env" => rest.is_empty(),
        "tail" => !has(&["-f", "-F", "--follow", "--retry"]),
        "tree" => !has(&["-o"]),
        _ if listed(VERSIONED) => rest.len() == 1 && matches!(rest[0].as_str(), "--version" | "-v" | "-V" | "version" | "-version"),
        _ => listed(READS),
    }
}

fn prints(script: &str) -> bool {
    script.strip_suffix('p').is_some_and(|range| {
        !range.is_empty() && range.split(',').count() <= 2 && range.split(',').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn git(rest: &[String]) -> bool {
    let mut at = 0;
    while let Some(word) = rest.get(at) {
        match word.as_str() {
            "-C" | "--git-dir" | "--work-tree" | "--namespace" => at += 2,
            "--no-pager" => at += 1,
            word if word.starts_with('-') => return false,
            _ => break,
        }
    }
    let Some(verb) = rest.get(at) else { return false };
    let args = &rest[at + 1..];
    let bad = ["--output", "--ext-diff", "--textconv", "--exec", "--paginate", "-O", "--open-files-in-pager"];
    if args.iter().any(|arg| bad.iter().any(|bad| arg == bad || arg.starts_with(&format!("{bad}=")))) {
        return false;
    }
    let all = |known: &[&str]| args.iter().all(|arg| known.contains(&arg.as_str()));
    match verb.as_str() {
        "status" | "log" | "diff" | "show" | "cat-file" | "rev-parse" | "ls-files" | "blame" | "describe" | "shortlog" => true,
        "branch" => all(&["--list", "-l", "--show-current", "-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "--no-color"]),
        "remote" => all(&["-v", "--verbose"]),
        "stash" => args.first().is_some_and(|arg| arg == "list") && args.len() == 1,
        _ => false,
    }
}

/// Split a line into commands and words. `None` when the shell would do more
/// with it than run them: expansions, redirections, subshells, background jobs.
fn split(line: &str) -> Option<Vec<Vec<String>>> {
    if line.len() > 2000 {
        return None;
    }
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut letters = line.trim().chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match letters.next()? {
                        '\'' => break,
                        letter => word.push(letter),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match letters.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '\\' => word.push(letters.next()?),
                        letter => word.push(letter),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(letters.next()?),
            '>' => {
                // Silencing output or joining both kinds changes no file.
                let rest: String = letters.clone().skip_while(|letter| *letter == ' ' || *letter == '>').collect();
                let target = ["/dev/null", "&1", "&2"].into_iter().find(|target| {
                    rest.strip_prefix(target).is_some_and(|after| after.is_empty() || after.starts_with([' ', ';', '|', '&', '\n']))
                })?;
                if word.as_ref().is_some_and(|word| word.len() == 1 && word.as_bytes()[0].is_ascii_digit()) {
                    word = None;
                }
                words.extend(word.take());
                while letters.next_if(|letter| *letter == ' ' || *letter == '>').is_some() {}
                letters.nth(target.len() - 1);
            }
            '$' | '`' | '<' | '(' | ')' | '{' | '}' => return None,
            ' ' | '\t' => words.extend(word.take()),
            '&' if letters.peek() != Some(&'&') => return None,
            '&' | '|' | ';' | '\n' => {
                if matches!(letter, '&' | '|') && letters.peek() == Some(&letter) {
                    letters.next();
                }
                words.extend(word.take());
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            letter => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    if !words.is_empty() {
        commands.push(words);
    }
    Some(commands)
}
