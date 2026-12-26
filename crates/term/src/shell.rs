//! Finds shells and teaches them to mark where commands begin and end.
//!
//! Every prompt is wrapped in OSC 133 marks, the working directory is reported
//! through OSC 7, and `__aterm_ai <id>` hands a question to the agent.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

const BASH: &str = r#"# ATerm shell integration
if [ -z "$ATERM_LOGIN" ]; then
    # Yu OS up to 0.1.0 moves every shell to the home directory from here.
    if [ -f /etc/bash.bashrc ] && ! grep -q yuos/profile.sh /etc/bash.bashrc; then . /etc/bash.bashrc; fi
    [ -f ~/.bashrc ] && . ~/.bashrc
else
    [ -f /etc/profile ] && . /etc/profile
    if [ -f ~/.bash_profile ]; then . ~/.bash_profile
    elif [ -f ~/.bash_login ]; then . ~/.bash_login
    elif [ -f ~/.profile ]; then . ~/.profile
    elif [ -f ~/.bashrc ]; then . ~/.bashrc
    fi
fi
unset ATERM_LOGIN
if [ -z "$__aterm_on" ]; then
__aterm_on=1
__aterm_status() { __aterm_code=$?; return $__aterm_code; }
__aterm_prompt() {
    printf '\e]133;D;%d\a\e]7;file://%s%s\a' "$__aterm_code" "$HOSTNAME" "$PWD"
    case "$PS1" in
        *'133;A'*) ;;
        *) PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]' ;;
    esac
}
if [ "${BASH_VERSINFO[0]}${BASH_VERSINFO[1]}" -ge 44 ]; then
    PS0='\e]133;C\a'"$PS0"
else
    trap 'printf "\e]133;C\a"' DEBUG
fi
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    PROMPT_COMMAND=(__aterm_status "${PROMPT_COMMAND[@]}" __aterm_prompt)
else
    PROMPT_COMMAND="__aterm_status
${PROMPT_COMMAND:+$PROMPT_COMMAND
}__aterm_prompt"
fi
case "$HISTCONTROL" in
    *ignorespace*|*ignoreboth*) ;;
    *) HISTCONTROL="${HISTCONTROL:+$HISTCONTROL:}ignorespace" ;;
esac
__aterm_ai() { "$ATERM_BIN" --agent "$1"; }
fi
"#;

const ZSH: &str = r#"# ATerm shell integration
ZDOTDIR="${ATERM_ZDOTDIR:-$HOME}"
unset ATERM_ZDOTDIR
[[ -f "$ZDOTDIR/.zshrc" ]] && source "$ZDOTDIR/.zshrc"
[[ "$ZDOTDIR" == "$HOME" ]] && unset ZDOTDIR
if [[ -z "$__aterm_on" ]]; then
__aterm_on=1
__aterm_precmd() {
    local code=$?
    printf '\e]133;D;%d\a\e]7;file://%s%s\a' "$code" "$HOST" "$PWD"
    case "$PS1" in
        *'133;A'*) ;;
        *) PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}' ;;
    esac
}
__aterm_preexec() { printf '\e]133;C\a' }
autoload -Uz add-zsh-hook
add-zsh-hook precmd __aterm_precmd
add-zsh-hook preexec __aterm_preexec
setopt HIST_IGNORE_SPACE
__aterm_ai() { "$ATERM_BIN" --agent "$1" }
fi
"#;

const ZSHENV: &str = r#"[[ -f "${ATERM_ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ATERM_ZDOTDIR:-$HOME}/.zshenv"
"#;

const ZPROFILE: &str = r#"[[ -f "${ATERM_ZDOTDIR:-$HOME}/.zprofile" ]] && source "${ATERM_ZDOTDIR:-$HOME}/.zprofile"
"#;

const FISH: &str = r#"# ATerm shell integration
if not set -q __aterm_on
    set -g __aterm_on 1
    functions -q fish_prompt; or function fish_prompt; printf '> '; end
    functions -c fish_prompt __aterm_inner_prompt
    function fish_prompt
        printf '\e]133;A\a'
        __aterm_inner_prompt
        printf '\e]133;B\a'
    end
    function __aterm_pre --on-event fish_preexec
        printf '\e]133;C\a'
    end
    function __aterm_post --on-event fish_postexec
        printf '\e]133;D;%d\a' $status
    end
    function __aterm_pwd --on-event fish_prompt
        printf '\e]7;file://%s%s\a' (hostname) "$PWD"
    end
    function __aterm_ai
        $ATERM_BIN --agent $argv[1]
    end
end
"#;

const PWSH: &str = r#"# ATerm shell integration
if (-not $global:__aterm_on) {
    $global:__aterm_on = $true
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    $global:__aterm_inner = $function:prompt
    function global:prompt {
        $ok = $?
        $code = if ($ok) { 0 } elseif ($LASTEXITCODE) { $LASTEXITCODE } else { 1 }
        $e = [char]27; $b = [char]7
        $dir = $PWD.ProviderPath.Replace('\', '/')
        if (-not $dir.StartsWith('/')) { $dir = "/$dir" }
        "$e]133;D;$code$b$e]7;file://$dir$b$e]133;A$b" + (& $global:__aterm_inner) + "$e]133;B$b"
    }
    if (Get-Module -ListAvailable PSReadLine) {
        $global:__aterm_read = $function:PSConsoleHostReadLine
        function global:PSConsoleHostReadLine {
            $line = & $global:__aterm_read
            [Console]::Write("$([char]27)]133;C$([char]7)")
            $line
        }
        Set-PSReadLineOption -AddToHistoryHandler {
            param([string]$line)
            -not $line.TrimStart().StartsWith('__aterm_ai')
        }
    }
    function global:__aterm_ai { & $env:ATERM_BIN --agent $args[0] }
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bash,
    Zsh,
    Fish,
    PowerShell,
    Other,
}

pub fn kind(program: &str) -> Kind {
    let name = Path::new(program).file_stem().map(|name| name.to_string_lossy().to_lowercase());
    match name.as_deref() {
        Some("bash") => Kind::Bash,
        Some("zsh") => Kind::Zsh,
        Some("fish") => Kind::Fish,
        Some("pwsh" | "powershell") => Kind::PowerShell,
        _ => Kind::Other,
    }
}

/// How to start a shell so that it reports its commands.
#[derive(Default)]
pub struct Launch {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Write the scripts once per run and return how to load them, or `None` when
/// the shell is unknown or was asked to run something else.
pub fn integrate(program: &str, args: &[String], dir: &Path) -> io::Result<Option<Launch>> {
    let login = args.iter().any(|arg| arg == "-l" || arg == "--login");
    if args.len() > usize::from(login) {
        return Ok(None);
    }
    let mut launch = Launch::default();
    let write = |name: &str, text: &str| -> io::Result<String> {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            crate::config::write_private(&path, text.as_bytes())?;
        }
        Ok(path.to_string_lossy().into_owned())
    };
    match kind(program) {
        Kind::Bash => {
            launch.args = vec!["--rcfile".into(), write("aterm.bash", BASH)?];
            if login {
                launch.env.push(("ATERM_LOGIN".into(), "1".into()));
            }
        }
        Kind::Zsh => {
            write("zsh/.zshrc", ZSH)?;
            write("zsh/.zshenv", ZSHENV)?;
            write("zsh/.zprofile", ZPROFILE)?;
            if let Some(own) = std::env::var("ZDOTDIR").ok().filter(|dir| !dir.is_empty()) {
                launch.env.push(("ATERM_ZDOTDIR".into(), own));
            }
            launch.env.push(("ZDOTDIR".into(), dir.join("zsh").to_string_lossy().into_owned()));
            launch.args = args.to_vec();
        }
        Kind::Fish => {
            launch.args = args.to_vec();
            launch.args.extend(["--init-command".into(), format!("source '{}'", write("aterm.fish", FISH)?)]);
        }
        Kind::PowerShell => {
            let script = write("aterm.ps1", PWSH)?;
            launch.args = ["-NoLogo", "-NoExit", "-ExecutionPolicy", "Bypass", "-Command"].map(String::from).to_vec();
            launch.args.push(format!(". '{script}'"));
        }
        Kind::Other => return Ok(None),
    }
    Ok(Some(launch))
}

/// The shell a new tab opens when nothing else was chosen.
pub fn default() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        let found = installed().into_iter().next();
        found.map_or_else(|| ("cmd.exe".into(), Vec::new()), |shell| (shell.program, shell.args))
    }
    #[cfg(not(windows))]
    {
        let login = if cfg!(target_os = "macos") { vec!["-l".into()] } else { Vec::new() };
        (portable_pty::CommandBuilder::new_default_prog().get_shell(), login)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
}

#[cfg(not(windows))]
pub fn installed() -> Vec<Shell> {
    let list = fs::read_to_string("/etc/shells").unwrap_or_default();
    let mut found: Vec<Shell> = Vec::new();
    for line in list.lines().map(str::trim).filter(|line| line.starts_with('/')) {
        let path = Path::new(line);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let usable = !matches!(name.as_str(), "nologin" | "false" | "rbash" | "screen" | "tmux" | "git-shell");
        if usable && path.exists() && !found.iter().any(|shell| shell.name == name) {
            found.push(Shell { name, program: line.into(), args: Vec::new() });
        }
    }
    found
}

#[cfg(windows)]
pub fn installed() -> Vec<Shell> {
    let mut found = Vec::new();
    let mut add = |name: &str, program: Option<PathBuf>, args: &[&str]| {
        if let Some(program) = program {
            found.push(Shell {
                name: name.into(),
                program: program.to_string_lossy().into_owned(),
                args: args.iter().map(|arg| arg.to_string()).collect(),
            });
        }
    };
    add("PowerShell", which("pwsh.exe"), &[]);
    add("Windows PowerShell", which("powershell.exe"), &[]);
    add("Command Prompt", which("cmd.exe"), &[]);
    let git = std::env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Git/bin/bash.exe"));
    add("Git Bash", git.filter(|path| path.exists()), &["--login"]);
    add("WSL", which("wsl.exe"), &["~"]);
    found
}

/// Find a program on `PATH`.
pub fn which(program: &str) -> Option<PathBuf> {
    if program.contains(['/', '\\']) {
        return Some(PathBuf::from(program)).filter(|path| path.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .chain(std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(format!("{program}.exe"))))
        .find(|path| path.is_file())
}
