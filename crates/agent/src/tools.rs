//! What the agent can do, and what it has to ask for first.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    model::{Call, Outcome, Tool},
    prompt, safety,
    screen::{CHILD, Decision, Screen, tr},
};

const MOST_OUTPUT: usize = 30_000;

pub fn definitions() -> Vec<Tool> {
    let text = |about: &str| json!({"type": "string", "description": about});
    let whole = |about: &str| json!({"type": "integer", "description": about});
    let flag = |about: &str| json!({"type": "boolean", "description": about});
    let tool = |name, description, required: &[&str], properties: Value| Tool {
        name,
        description,
        parameters: json!({"type": "object", "properties": properties, "required": required}),
    };
    vec![
        tool("run_shell_command", "Run a shell command in the current directory and return its output and exit code. Commands that only read run at once; others are shown to the user first.", &["command"], json!({
            "command": text("The command."),
            "timeout_secs": whole("When to give up, 1 to 600. Default 60."),
            "is_background": flag("Leave it running and return at once, for servers and watchers."),
        })),
        tool("read_file", "Read a text file, with line numbers. Reads 2000 lines unless told which.", &["path"], json!({
            "path": text("File to read."), "start_line": whole("First line, from 1."), "end_line": whole("Last line."),
        })),
        tool("write_file", "Create a file or replace all of it.", &["path", "content"], json!({
            "path": text("File to write."), "content": text("The whole new content."),
        })),
        tool("replace", "Replace text in a file. `old_string` must match the file exactly and only once, so include a few lines around the change. Read the file first.", &["path", "old_string", "new_string"], json!({
            "path": text("File to change."), "old_string": text("Exact text to replace."), "new_string": text("Text to put there."),
            "all": flag("Replace every occurrence."),
        })),
        tool("list_directory", "List a directory.", &[], json!({"path": text("Directory. Defaults to the current one.")})),
        tool("glob", "Find files by name pattern, newest first, leaving out what git ignores.", &["pattern"], json!({
            "pattern": text("For example `src/**/*.rs`."), "path": text("Where to look."),
        })),
        tool("grep_search", "Search file contents with a regular expression, leaving out what git ignores.", &["pattern"], json!({
            "pattern": text("Regular expression."), "path": text("Where to look."), "include": text("Only files matching this glob."),
            "names_only": flag("Return only file names."), "max_matches": whole("Default 100."),
        })),
        tool("ask_user", "Ask the user something and wait for the answer.", &["question"], json!({
            "question": text("One clear question."),
            "options": {"type": "array", "items": {"type": "string"}, "description": "Up to 6 answers to pick from. The user can also write their own."},
        })),
        tool("write_todos", "Keep a list of steps for longer work. Send the whole list each time.", &["todos"], json!({
            "todos": {"type": "array", "items": {"type": "object", "required": ["text", "status"], "properties": {
                "text": {"type": "string"}, "status": {"type": "string", "enum": ["pending", "in_progress", "done"]},
            }}},
        })),
        tool("save_memory", "Remember a lasting fact or preference of the user in every later conversation.", &["fact"], json!({
            "fact": text("One self-contained sentence."),
        })),
        tool("web_search", "Search the web.", &["query"], json!({"query": text("What to search for.")})),
        tool("web_fetch", "Read a web page as text.", &["url"], json!({"url": text("An http or https address.")})),
        tool("activate_skill", "Read the full instructions of a skill listed in the system prompt.", &["name"], json!({"name": text("The skill.")})),
        tool("enter_plan_mode", "Plan before changing anything. Only reading and searching is possible until the plan is approved.", &[], json!({})),
        tool("exit_plan_mode", "Show the finished plan to the user and ask to carry it out.", &["plan"], json!({"plan": text("The plan, in Markdown.")})),
    ]
}

/// Keep the beginning and the end of long text.
pub fn clip(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_owned();
    }
    let floor = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (head, tail) = (floor(most * 2 / 3), floor(text.len() - most / 3));
    format!("{}\n… {} bytes left out …\n{}", &text[..head], tail - head, &text[tail..])
}

pub struct Tools {
    cwd: PathBuf,
    config: PathBuf,
    /// What the user agreed to for the rest of this terminal.
    pub allowed: Vec<String>,
    pub planning: bool,
}

type Result<T = String> = std::result::Result<T, String>;

const REFUSED: &str = "The user declined this. Do not try it again another way.";

impl Tools {
    pub fn new(cwd: PathBuf, config: PathBuf, allowed: Vec<String>, planning: bool) -> Self {
        Self { cwd, config, allowed, planning }
    }

    pub fn run(&mut self, call: &Call, screen: &mut Screen) -> Outcome {
        let input = &call.input;
        let result = if !input.is_object() {
            Err("The arguments were not a valid JSON object.".into())
        } else {
            match call.name.as_str() {
                "run_shell_command" => self.shell(input, screen),
                "read_file" => self.read(input, screen),
                "write_file" => self.write(input, screen),
                "replace" => self.replace(input, screen),
                "list_directory" => self.list(input, screen),
                "glob" => self.glob(input, screen),
                "grep_search" => self.grep(input, screen),
                "ask_user" => ask(input, screen),
                "write_todos" => todos(input, screen),
                "save_memory" => self.remember(input, screen),
                "web_search" => search(input, screen),
                "web_fetch" => self.fetch(input, screen),
                "activate_skill" => self.skill(input, screen),
                "enter_plan_mode" => {
                    self.planning = true;
                    screen.done(true, tr("Planning first", "先做计划"), "", &[]);
                    Ok("Plan mode is on.".into())
                }
                "exit_plan_mode" => self.plan(input, screen),
                name => Err(format!("There is no tool called {name}.")),
            }
        };
        match result {
            Ok(text) => Outcome { text: clip(&text, MOST_OUTPUT), failed: false },
            Err(text) => Outcome { text: clip(&text, MOST_OUTPUT), failed: true },
        }
    }

    fn is_allowed(&self, what: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == what)
    }

    /// Ask unless it was allowed before; `None` cannot be allowed for good.
    fn permit(&mut self, screen: &mut Screen, kind: &str, what: Option<Vec<String>>, rows: &[String]) -> Result<()> {
        if what.as_ref().is_some_and(|what| !what.is_empty() && what.iter().all(|what| self.is_allowed(what))) {
            return Ok(());
        }
        match screen.ask(kind, rows) {
            Decision::Yes => Ok(()),
            Decision::Always => {
                self.allowed.extend(what.unwrap_or_default());
                Ok(())
            }
            Decision::No => Err(REFUSED.into()),
        }
    }

    /// A path the agent may touch, asking about those outside this directory.
    fn path(&mut self, text: &str, verb: &str, screen: &mut Screen) -> Result<PathBuf> {
        let path = safety::resolve(&self.cwd, text);
        // A link must not lead somewhere the name does not show.
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        if safety::is_private(&path) || safety::is_private(&real) {
            return Err(format!("{text} may hold secrets and is off limits."));
        }
        let here = self.cwd.canonicalize().unwrap_or_else(|_| self.cwd.clone());
        if !real.starts_with(&here) && !path.starts_with(&self.cwd) {
            let rows = [format!("\x1b[2m{verb}\x1b[0m {}", path.display())];
            self.permit(screen, "visit", Some(vec!["outside".into()]), &rows)?;
        }
        Ok(path)
    }

    fn short(&self, path: &Path) -> String {
        path.strip_prefix(&self.cwd).ok().filter(|path| !path.as_os_str().is_empty()).unwrap_or(path).display().to_string()
    }

    // ---- Commands

    fn shell(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let command = text(input, "command")?.trim();
        if command.is_empty() {
            return Err("The command is empty.".into());
        }
        let reads = safety::only_reads(command);
        let background = input["is_background"].as_bool().unwrap_or(false);
        if self.planning && !reads {
            return Err("Plan mode only allows commands that read.".into());
        }
        if !reads || background {
            let rows: Vec<String> = command
                .lines()
                .enumerate()
                .map(|(index, line)| format!("\x1b[2m{}\x1b[0m {line}", if index == 0 { "$" } else { " " }))
                .collect();
            self.permit(screen, "run", safety::family(command), &rows)?;
        }
        let label = command.lines().next().unwrap_or_default();
        if background {
            return self.background(command, label, screen);
        }
        let limit = Duration::from_secs(input["timeout_secs"].as_u64().unwrap_or(60).clamp(1, 600));
        let started = Instant::now();
        let mut child = shell(command, &self.cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        CHILD.store(child.id(), Ordering::Release);
        let (sender, output) = mpsc::channel::<Vec<u8>>();
        let pipes: [Option<Box<dyn Read + Send>>; 2] =
            [child.stdout.take().map(|pipe| Box::new(pipe) as _), child.stderr.take().map(|pipe| Box::new(pipe) as _)];
        for mut pipe in pipes.into_iter().flatten() {
            let sender = sender.clone();
            thread::spawn(move || {
                let mut buffer = [0; 8192];
                while let Ok(count) = pipe.read(&mut buffer) {
                    if count == 0 || sender.send(buffer[..count].to_vec()).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut heard: Vec<u8> = Vec::new();
        let mut frame = 0;
        let mut late = false;
        let status = loop {
            match output.recv_timeout(Duration::from_millis(100)) {
                Ok(bytes) => {
                    heard.extend(bytes);
                    // Enough to understand it; the rest would only fill memory.
                    if heard.len() > 4_000_000 {
                        heard.drain(..2_000_000);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(20)),
            }
            if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                // Something it left running may hold the pipes open.
                let until = Instant::now() + Duration::from_millis(300);
                while let Ok(bytes) = output.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    heard.extend(bytes);
                }
                break status;
            }
            if started.elapsed() > limit {
                late = true;
                stop(child.id());
                break child.wait().map_err(|error| error.to_string())?;
            }
            frame += 1;
            screen.going(frame, label, &if reads { Vec::new() } else { tail(&heard, 4) });
        };
        CHILD.store(0, Ordering::Release);
        let took = started.elapsed();
        let time = if took >= Duration::from_secs(1) { format!("\x1b[2m{:.1}s", took.as_secs_f32()) } else { String::new() };
        let code = status.code();
        let note = match code {
            _ if late => tr("\x1b[31mtimed out", "\x1b[31m超时").into(),
            Some(0) => time,
            Some(code) => format!("\x1b[31mexit {code}"),
            None => tr("\x1b[31mstopped", "\x1b[31m已中止").into(),
        };
        screen.done(code == Some(0) && !late, label, &note, &if reads { Vec::new() } else { tail(&heard, 4) });
        let mut result = clip(&clean(&heard), MOST_OUTPUT - 200);
        if late {
            result.push_str(&format!("\n[stopped after {} seconds]", limit.as_secs()));
        } else {
            result.push_str(&format!("\n[exit {}]", code.map_or("by signal".into(), |code| code.to_string())));
        }
        if code == Some(0) && !late { Ok(result) } else { Err(result) }
    }

    fn background(&self, command: &str, label: &str, screen: &mut Screen) -> Result {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        let log = std::env::temp_dir().join(format!("aterm-{since}.log"));
        let out = std::fs::File::create(&log).map_err(|error| error.to_string())?;
        let error = out.try_clone().map_err(|error| error.to_string())?;
        let mut child = shell(command, &self.cwd).stdout(out).stderr(error).spawn().map_err(|error| error.to_string())?;
        // Long enough for a wrong command to show itself.
        thread::sleep(Duration::from_millis(1500));
        let heard = std::fs::read(&log).unwrap_or_default();
        let output = clip(&clean(&heard), 4000);
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            screen.done(status.success(), label, "", &tail(&heard, 4));
            return Err(format!("It already ended with {status}.\n{output}"));
        }
        screen.done(true, label, tr("\x1b[2mrunning", "\x1b[2m后台运行"), &[]);
        Ok(format!("Running with pid {}. Its output goes to {}.\n{output}", child.id(), log.display()))
    }

    // ---- Files

    fn read(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let verb = tr("Read", "读取");
        let path = self.path(text(input, "path")?, verb, screen)?;
        let label = format!("{verb} {}", self.short(&path));
        let bytes = std::fs::read(&path).map_err(|error| {
            screen.done(false, &label, "", &[]);
            error.to_string()
        })?;
        if bytes.iter().take(8000).any(|byte| *byte == 0) {
            screen.done(false, &label, "", &[]);
            return Err(format!("This is a binary file of {} bytes.", bytes.len()));
        }
        let content = String::from_utf8_lossy(&bytes);
        let count = content.lines().count();
        let first = input["start_line"].as_u64().unwrap_or(1).max(1) as usize;
        let last = input["end_line"].as_u64().map_or(first + 1999, |line| line as usize).min(count);
        let mut out = String::new();
        for (index, line) in content.lines().enumerate().take(last).skip(first - 1) {
            out.push_str(&format!("{:>5}  {}\n", index + 1, clip(line, 2000)));
        }
        if last < count {
            out.push_str(&format!("[lines {first} to {last} of {count}]"));
        }
        screen.done(true, &label, "", &[]);
        Ok(if out.is_empty() { "[empty]".into() } else { out })
    }

    fn write(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let verb = tr("Write", "写入");
        let path = self.path(text(input, "path")?, verb, screen)?;
        let content = text(input, "content")?;
        let before = match std::fs::read_to_string(&path) {
            Ok(before) => before,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.to_string()),
        };
        self.change(&path, &before, content, verb, screen)
    }

    fn replace(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let verb = tr("Edit", "修改");
        let path = self.path(text(input, "path")?, verb, screen)?;
        let (old, new) = (text(input, "old_string")?, text(input, "new_string")?);
        let before = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
        if old.is_empty() {
            return Err("`old_string` is empty.".into());
        }
        let all = input["all"].as_bool().unwrap_or(false);
        let after = match before.matches(old).count() {
            0 => loosely(&before, old, new).ok_or("`old_string` is not in the file. Read it again and copy the text exactly.")?,
            1 => before.replacen(old, new, 1),
            _ if all => before.replace(old, new),
            count => return Err(format!("`old_string` appears {count} times. Include more lines around it, or set `all`.")),
        };
        self.change(&path, &before, &after, verb, screen)
    }

    fn change(&mut self, path: &Path, before: &str, after: &str, verb: &str, screen: &mut Screen) -> Result {
        if self.planning {
            return Err("Plan mode does not allow changes.".into());
        }
        if before == after {
            return Ok("Nothing to change.".into());
        }
        let label = format!("{verb} {}", self.short(path));
        let (rows, added, removed) = differences(before, after);
        let count = format!("\x1b[32m+{added}\x1b[0m \x1b[31m-{removed}\x1b[0m");
        let mut shown = vec![format!("\x1b[2m{label}\x1b[0m  {count}")];
        shown.extend(rows);
        self.permit(screen, "edit", Some(vec!["edits".into()]), &shown)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(path, after).map_err(|error| error.to_string())?;
        screen.done(true, &label, &count, &[]);
        Ok(format!("Saved, {added} lines added and {removed} removed."))
    }

    fn list(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let verb = tr("List", "列出");
        let path = self.path(input["path"].as_str().unwrap_or("."), verb, screen)?;
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&path).map_err(|error| error.to_string())?.flatten() {
            let kind = if entry.path().is_dir() { "/" } else { "" };
            names.push(format!("{}{kind}", entry.file_name().to_string_lossy()));
        }
        names.sort();
        let count = names.len();
        names.truncate(1000);
        screen.done(true, &format!("{verb} {}", self.short(&path)), "", &[]);
        Ok(format!("{}\n[{count} entries]", names.join("\n")))
    }

    fn walk(&self, path: &Path, pattern: Option<&str>) -> Result<Vec<PathBuf>> {
        let glob = match pattern {
            Some(pattern) => {
                // A bare name matches at any depth.
                let pattern = if pattern.contains('/') { pattern.to_owned() } else { format!("**/{pattern}") };
                Some(globset::Glob::new(&pattern).map_err(|error| error.to_string())?.compile_matcher())
            }
            None => None,
        };
        let walker = ignore::WalkBuilder::new(path).hidden(false).filter_entry(|entry| entry.file_name() != ".git").build();
        Ok(walker
            .flatten()
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()) && !safety::is_private(entry.path()))
            .filter(|entry| glob.as_ref().is_none_or(|glob| glob.is_match(entry.path().strip_prefix(path).unwrap_or(entry.path()))))
            .take(100_000)
            .map(ignore::DirEntry::into_path)
            .collect())
    }

    fn glob(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let verb = tr("Find", "查找");
        let pattern = text(input, "pattern")?;
        let path = self.path(input["path"].as_str().unwrap_or("."), verb, screen)?;
        let mut files: Vec<_> = self
            .walk(&path, Some(pattern))?
            .into_iter()
            .map(|file| (std::fs::metadata(&file).and_then(|meta| meta.modified()).ok(), file))
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        let count = files.len();
        screen.done(true, &format!("{verb} {pattern}"), &format!("\x1b[2m{count}"), &[]);
        let names: Vec<String> = files.iter().take(300).map(|(_, file)| self.short(file)).collect();
        Ok(format!("{}\n[{count} files]", names.join("\n")))
    }

    fn grep(&mut self, input: &Value, screen: &mut Screen) -> Result {
        use grep_searcher::sinks::Lossy;
        let verb = tr("Search", "搜索");
        let pattern = text(input, "pattern")?;
        let path = self.path(input["path"].as_str().unwrap_or("."), verb, screen)?;
        let matcher = grep_regex::RegexMatcherBuilder::new().case_smart(true).build(pattern).map_err(|error| error.to_string())?;
        let most = input["max_matches"].as_u64().unwrap_or(100).clamp(1, 1000) as usize;
        let names = input["names_only"].as_bool().unwrap_or(false);
        let files = if path.is_file() { vec![path] } else { self.walk(&path, input["include"].as_str())? };
        let mut found = Vec::new();
        let mut searcher = grep_searcher::SearcherBuilder::new().binary_detection(grep_searcher::BinaryDetection::quit(0)).line_number(true).build();
        for file in files {
            let name = self.short(&file);
            let result = searcher.search_path(&matcher, &file, Lossy(|number, line| {
                found.push(if names { name.clone() } else { format!("{name}:{number}: {}", clip(line.trim_end(), 400)) });
                Ok(!names && found.len() < most)
            }));
            if result.is_err() {
                continue;
            }
            if found.len() >= most {
                break;
            }
        }
        let more = if found.len() >= most { "+" } else { "" };
        screen.done(true, &format!("{verb} {pattern}"), &format!("\x1b[2m{}{more}", found.len()), &[]);
        Ok(if found.is_empty() { "No matches.".into() } else { found.join("\n") })
    }

    // ---- The rest

    fn remember(&self, input: &Value, screen: &mut Screen) -> Result {
        let fact = text(input, "fact")?.trim().replace('\n', " ");
        let path = self.config.join("memory.md");
        let mut memory = std::fs::read_to_string(&path).unwrap_or_default();
        memory.push_str(&format!("- {fact}\n"));
        aterm_term::config::write_private(&path, memory.as_bytes()).map_err(|error| error.to_string())?;
        screen.done(true, &format!("{} {fact}", tr("Remember", "记住")), "", &[]);
        Ok("Remembered.".into())
    }

    fn fetch(&mut self, input: &Value, screen: &mut Screen) -> Result {
        let url = text(input, "url")?.trim().to_owned();
        let host = url.split_once("://").filter(|(scheme, _)| matches!(*scheme, "http" | "https")).map(|(_, rest)| rest);
        let host = host.ok_or("Only http and https addresses work.")?.split(['/', '?', '#']).next().unwrap_or_default().to_owned();
        let rows = [format!("\x1b[2m{}\x1b[0m {url}", tr("Read", "读取"))];
        self.permit(screen, "visit", Some(vec![format!("site {host}")]), &rows)?;
        let label = format!("{} {url}", tr("Read", "读取"));
        let page = get(&url);
        screen.done(page.is_ok(), &label, "", &[]);
        let (kind, body) = page?;
        Ok(if kind.contains("html") || body.trim_start().starts_with("<!") { readable(&body) } else { body })
    }

    fn skill(&self, input: &Value, screen: &mut Screen) -> Result {
        let name = text(input, "name")?;
        let skill = prompt::skills(&self.cwd, &self.config).into_iter().find(|skill| skill.name == name);
        let skill = skill.ok_or_else(|| format!("There is no skill called {name}."))?;
        screen.done(true, &format!("{} {name}", tr("Use skill", "使用技能")), "", &[]);
        let body = std::fs::read_to_string(&skill.path).map_err(|error| error.to_string())?;
        Ok(format!("From {}:\n\n{body}", skill.path.display()))
    }

    fn plan(&mut self, input: &Value, screen: &mut Screen) -> Result {
        if !self.planning {
            return Err("Plan mode is not on.".into());
        }
        let plan = text(input, "plan")?;
        screen.text(plan);
        screen.finish_text();
        match screen.ask("plan", &[tr("Carry out this plan?", "按这个计划做？").into()]) {
            Decision::No => {
                let wish = screen.choose(tr("What should change?", "要改哪里？"), &[]);
                Err(match wish {
                    Some(wish) => format!("Not approved. The user wants: {wish}. Improve the plan and ask again."),
                    None => "Not approved. Stop here and wait for the user.".into(),
                })
            }
            _ => {
                self.planning = false;
                Ok("Approved. Carry it out.".into())
            }
        }
    }
}

fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str> {
    input[name].as_str().ok_or_else(|| format!("`{name}` is missing."))
}

fn ask(input: &Value, screen: &mut Screen) -> Result {
    let options: Vec<String> =
        input["options"].as_array().into_iter().flatten().filter_map(|option| option.as_str().map(str::to_owned)).take(6).collect();
    screen.choose(text(input, "question")?, &options).ok_or_else(|| "The user did not answer. Stop and wait.".into())
}

fn todos(input: &Value, screen: &mut Screen) -> Result {
    let todos = input["todos"].as_array().ok_or("`todos` is missing.")?;
    let is = |todo: &Value, status: &str| todo["status"].as_str() == Some(status);
    let done = todos.iter().filter(|todo| is(todo, "done")).count();
    let now = todos.iter().find(|todo| is(todo, "in_progress")).or(todos.iter().find(|todo| !is(todo, "done")));
    let label = now.and_then(|todo| todo["text"].as_str()).unwrap_or(tr("All done", "全部完成"));
    screen.done(true, label, &format!("\x1b[2m{done}/{}", todos.len()), &[]);
    Ok("Noted.".into())
}

// ---- Processes

fn shell(command: &str, cwd: &Path) -> Command {
    #[cfg(windows)]
    let mut process = {
        let program = if aterm_term::shell::which("pwsh.exe").is_some() { "pwsh" } else { "powershell" };
        let mut process = Command::new(program);
        process.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        process
    };
    #[cfg(not(windows))]
    let mut process = {
        use std::os::unix::process::CommandExt;
        let program = if aterm_term::shell::which("bash").is_some() { "bash" } else { "sh" };
        let mut process = Command::new(program);
        process.args(["-c", command]);
        // Its own group, so everything it starts can be stopped with it.
        process.process_group(0);
        process
    };
    const SECRET: [&str; 7] = ["API_KEY", "APIKEY", "SECRET", "TOKEN", "PASSWORD", "CREDENTIAL", "PRIVATE_KEY"];
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if SECRET.iter().any(|secret| upper.contains(secret)) || upper.starts_with("ATERM_") {
            process.env_remove(name);
        }
    }
    for name in ["PAGER", "GIT_PAGER", "MANPAGER"] {
        process.env(name, "cat");
    }
    process.env("NO_COLOR", "1").env("TERM", "dumb").env("GIT_TERMINAL_PROMPT", "0").current_dir(cwd).stdin(Stdio::null());
    process
}

/// End a command and everything it started.
pub fn stop(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    let kill = Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
    #[cfg(windows)]
    let kill = Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).status();
    let _ = kill;
}

/// Output as text, without colours and with only the last state of redrawn lines.
fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\x1b' => match letters.next() {
                Some('[') => while letters.next().is_some_and(|letter| !('@'..='~').contains(&letter)) {},
                Some(']') => while letters.next().is_some_and(|letter| letter != '\x07' && letter != '\x1b') {},
                _ => {}
            },
            '\r' if letters.peek() != Some(&'\n') => {
                let line = out.rfind('\n').map_or(0, |at| at + 1);
                out.truncate(line);
            }
            letter if letter.is_control() && !matches!(letter, '\n' | '\t') => {}
            letter => out.push(letter),
        }
    }
    out
}

fn tail(bytes: &[u8], lines: usize) -> Vec<String> {
    let from = bytes.len().saturating_sub(8000);
    let text = clean(&bytes[from..]);
    let mut last: Vec<String> = text.lines().rev().filter(|line| !line.trim().is_empty()).take(lines).map(str::to_owned).collect();
    last.reverse();
    last
}

// ---- Edits

/// Match line by line when only the indentation differs.
fn loosely(content: &str, old: &str, new: &str) -> Option<String> {
    let lines: Vec<&str> = content.split('\n').collect();
    let wanted: Vec<&str> = old.trim_matches('\n').split('\n').map(str::trim).collect();
    if wanted.iter().all(|line| line.is_empty()) {
        return None;
    }
    let hits: Vec<usize> =
        (0..=lines.len().checked_sub(wanted.len())?).filter(|at| wanted.iter().enumerate().all(|(index, line)| lines[at + index].trim() == *line)).collect();
    let [at] = hits[..] else { return None };
    let lead = |line: &str| line[..line.len() - line.trim_start().len()].to_owned();
    let first_old = old.trim_matches('\n').split('\n').next().unwrap_or_default();
    let (had, wrote) = (lead(lines[at]), lead(first_old));
    let mut out: Vec<String> = lines[..at].iter().map(|line| (*line).to_owned()).collect();
    for line in new.trim_matches('\n').split('\n') {
        // Shift the new lines by as much as the old ones were off.
        let line = line.strip_prefix(wrote.as_str()).map_or_else(|| line.to_owned(), |rest| format!("{had}{rest}"));
        out.push(if line.trim().is_empty() { String::new() } else { line });
    }
    out.extend(lines[at + wanted.len()..].iter().map(|line| (*line).to_owned()));
    Some(out.join("\n"))
}

fn differences(before: &str, after: &str) -> (Vec<String>, usize, usize) {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(before, after);
    let (mut rows, mut added, mut removed) = (Vec::new(), 0, 0);
    for (index, group) in diff.grouped_ops(2).iter().enumerate() {
        if index > 0 {
            rows.push("\x1b[2m   ⋯".into());
        }
        for change in group.iter().flat_map(|operation| diff.iter_changes(operation)) {
            let line = change.value().trim_end_matches(['\n', '\r']).replace('\t', "    ");
            let number = change.new_index().or(change.old_index()).map_or(0, |line| line + 1);
            rows.push(match change.tag() {
                ChangeTag::Insert => {
                    added += 1;
                    format!("\x1b[2m{number:>4}\x1b[0m \x1b[32m+ {line}")
                }
                ChangeTag::Delete => {
                    removed += 1;
                    format!("\x1b[2m{number:>4}\x1b[0m \x1b[31m- {line}")
                }
                ChangeTag::Equal => format!("\x1b[2m{number:>4}   {line}"),
            });
        }
    }
    (rows, added, removed)
}

// ---- The web

fn get(url: &str) -> Result<(String, String)> {
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(url)
        .header("user-agent", "Mozilla/5.0 (compatible; ATerm/2.0)")
        .call()
        .map_err(|error| error.to_string())?;
    let kind = response.headers().get("content-type").and_then(|kind| kind.to_str().ok()).unwrap_or_default().to_owned();
    let body = response.body_mut().with_config().limit(5_000_000).lossy_utf8(true).read_to_string().map_err(|error| error.to_string())?;
    Ok((kind, body))
}

fn search(input: &Value, screen: &mut Screen) -> Result {
    let query = text(input, "query")?;
    let label = format!("{} {query}", tr("Search the web for", "搜索网页"));
    let encoded: String = query.bytes().map(|byte| if byte.is_ascii_alphanumeric() { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect();
    let page = get(&format!("https://html.duckduckgo.com/html/?q={encoded}"));
    screen.done(page.is_ok(), &label, "", &[]);
    let (_, page) = page?;
    let mut out = String::new();
    for part in page.split("class=\"result__a\"").skip(1).take(8) {
        let address = part.split("href=\"").nth(1).and_then(|rest| rest.split('"').next()).unwrap_or_default();
        let title = part.split_once('>').and_then(|(_, rest)| rest.split("</a>").next()).unwrap_or_default();
        let about = part.split("result__snippet").nth(1).and_then(|rest| rest.split_once('>')).and_then(|(_, rest)| rest.split("</a>").next());
        // The address comes wrapped in a redirect.
        let address = address.split("uddg=").nth(1).and_then(|rest| rest.split('&').next()).map_or_else(|| address.to_owned(), decode);
        out.push_str(&format!("{}\n{address}\n{}\n\n", readable(title), readable(about.unwrap_or_default())));
    }
    if out.is_empty() { Err("The search returned nothing.".into()) } else { Ok(out) }
}

fn decode(text: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let digits: Vec<u8> = bytes.by_ref().take(2).collect();
        out.extend(std::str::from_utf8(&digits).ok().and_then(|digits| u8::from_str_radix(digits, 16).ok()));
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The words of a web page.
fn readable(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        let name: String = after.chars().take_while(|letter| letter.is_ascii_alphanumeric() || *letter == '/' || *letter == '!').collect::<String>().to_lowercase();
        if after.starts_with("!--") {
            rest = after.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }
        if matches!(name.as_str(), "script" | "style" | "svg" | "noscript" | "head") {
            let close = format!("</{name}");
            let lower = after.to_ascii_lowercase();
            rest = lower.find(&close).map_or("", |at| &after[at + close.len()..]);
            rest = rest.split_once('>').map_or("", |(_, rest)| rest);
            continue;
        }
        match name.trim_start_matches('/') {
            "p" | "div" | "br" | "tr" | "section" | "article" | "ul" | "ol" | "table" | "pre" | "blockquote" => out.push('\n'),
            "li" if !name.starts_with('/') => out.push_str("\n- "),
            "h1" | "h2" | "h3" | "h4" if !name.starts_with('/') => out.push_str("\n\n# "),
            "h1" | "h2" | "h3" | "h4" => out.push('\n'),
            "td" | "th" => out.push(' '),
            _ => {}
        }
        rest = after.split_once('>').map_or("", |(_, rest)| rest);
    }
    out.push_str(rest);
    for (code, letter) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&amp;", "&")] {
        out = out.replace(code, letter);
    }
    let mut lines: Vec<String> = Vec::new();
    for line in out.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}
