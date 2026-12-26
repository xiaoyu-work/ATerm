//! Opens what a tab talks to: a program on this machine, an SSH host, a serial
//! port or a telnet server. All of them look the same afterwards.

use std::{
    ffi::OsString,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::config::Target;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell: (u16, u16),
}

impl Size {
    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols.saturating_mul(self.cell.0),
            pixel_height: self.rows.saturating_mul(self.cell.1),
        }
    }
}

/// What every session on this machine needs to know about its host.
#[derive(Clone, Default)]
pub struct Host {
    pub env: Vec<(OsString, OsString)>,
    /// Variables that describe ATerm's own process, not the user's shell.
    pub env_remove: Vec<String>,
    pub shell: String,
    pub cwd: Option<PathBuf>,
    /// Where the shell integration scripts live; `None` turns it off.
    pub integration: Option<PathBuf>,
    /// The socket an SSH session shares with its file panel.
    pub ssh_control: Option<PathBuf>,
}

pub struct Session {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub control: Control,
    /// Resolves once the other end is gone.
    pub wait: Box<dyn FnOnce() -> Option<i32> + Send>,
    /// Whether the shell will report its commands.
    pub integrated: bool,
}

pub enum Control {
    Pty { master: Box<dyn MasterPty + Send>, killer: Box<dyn ChildKiller + Send + Sync>, pid: Option<u32> },
    Socket { stream: TcpStream, size: Option<Arc<Mutex<(u16, u16)>>> },
    Serial(Arc<std::sync::atomic::AtomicBool>),
}

impl Control {
    pub fn resize(&self, size: Size) {
        match self {
            Self::Pty { master, .. } => {
                if let Err(error) = master.resize(size.pty()) {
                    log::warn!("cannot resize the session: {error}");
                }
            }
            Self::Socket { stream, size: Some(known) } => {
                *known.lock().unwrap() = (size.cols, size.rows);
                let mut stream = stream;
                let _ = stream.write_all(&naws(size.cols, size.rows));
            }
            _ => {}
        }
    }

    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Pty { pid, .. } => *pid,
            _ => None,
        }
    }

    pub fn close(&mut self) {
        match self {
            Self::Pty { killer, .. } => {
                let _ = killer.kill();
            }
            Self::Socket { stream, .. } => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Serial(closed) => closed.store(true, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

pub fn open(target: &Target, size: Size, host: &Host) -> io::Result<Session> {
    match target {
        Target::Local { command, args, cwd } => {
            let (program, args) = match (command.is_empty(), host.shell.is_empty()) {
                (false, _) => (command.clone(), args.clone()),
                (true, false) => (host.shell.clone(), Vec::new()),
                (true, true) => crate::shell::default(),
            };
            let launch = match &host.integration {
                Some(dir) => crate::shell::integrate(&program, &args, dir)?,
                None => None,
            };
            let integrated = launch.is_some();
            let launch = launch.unwrap_or(crate::shell::Launch { args, env: Vec::new() });
            let mut builder = CommandBuilder::new(program);
            builder.args(launch.args);
            let cwd = cwd.clone().or_else(|| host.cwd.clone()).filter(|dir| dir.is_dir()).or_else(dirs::home_dir);
            if let Some(cwd) = cwd {
                if integrated {
                    builder.env("ATERM_CWD", &cwd);
                }
                builder.cwd(cwd);
            }
            for (name, value) in launch.env {
                builder.env(name, value);
            }
            spawn(builder, size, host, integrated)
        }
        Target::Ssh { .. } => {
            let mut builder = CommandBuilder::new("ssh");
            if let Some(path) = host.ssh_control.as_ref().filter(|_| cfg!(unix)) {
                builder.args(["-o", "ControlMaster=yes", "-o"]);
                builder.arg(format!("ControlPath={}", path.display()));
            }
            builder.args(ssh_args(target));
            spawn(builder, size, host, false)
        }
        Target::Serial { port, baud } => serial(port, *baud),
        Target::Telnet { host, port, raw } => telnet(host, *port, *raw, size),
    }
}

/// The arguments that reach an SSH target, ending with the host itself.
pub fn ssh_args(target: &Target) -> Vec<String> {
    let Target::Ssh { host, user, port, key, jump, forwards } = target else {
        return Vec::new();
    };
    let mut args = Vec::new();
    if *port != 22 {
        args.extend(["-p".into(), port.to_string()]);
    }
    if !key.is_empty() {
        args.extend(["-i".into(), key.clone()]);
    }
    if !jump.is_empty() {
        args.extend(["-J".into(), jump.clone()]);
    }
    for forward in forwards {
        let (kind, rest) = forward.split_at(forward.chars().next().map_or(0, char::len_utf8));
        if matches!(kind, "L" | "R" | "D") {
            args.extend([format!("-{kind}"), rest.trim().to_owned()]);
        }
    }
    args.push("--".into());
    args.push(if user.is_empty() { host.clone() } else { format!("{user}@{host}") });
    args
}

fn spawn(mut builder: CommandBuilder, size: Size, host: &Host, integrated: bool) -> io::Result<Session> {
    for name in &host.env_remove {
        builder.env_remove(name);
    }
    for (name, value) in &host.env {
        builder.env(name, value);
    }
    let pair = native_pty_system().openpty(size.pty()).map_err(io::Error::other)?;
    let mut child = pair.slave.spawn_command(builder).map_err(io::Error::other)?;
    drop(pair.slave);
    let reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
    let writer = pair.master.take_writer().map_err(io::Error::other)?;
    let control = Control::Pty { killer: child.clone_killer(), pid: child.process_id(), master: pair.master };
    let wait = Box::new(move || child.wait().ok().map(|status| status.exit_code() as i32));
    Ok(Session { reader, writer, control, wait, integrated })
}

fn serial(port: &str, baud: u32) -> io::Result<Session> {
    let opened = serialport::new(port, baud).timeout(Duration::from_millis(200)).open()?;
    let writer = opened.try_clone()?;
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = SerialReader { port: opened, closed: closed.clone() };
    Ok(Session {
        reader: Box::new(reader),
        writer: Box::new(writer),
        control: Control::Serial(closed),
        wait: Box::new(|| None),
        integrated: false,
    })
}

struct SerialReader {
    port: Box<dyn serialport::SerialPort>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl Read for SerialReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(0);
            }
            match self.port.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
                result => return result,
            }
        }
    }
}

fn telnet(host: &str, port: u16, raw: bool, size: Size) -> io::Result<Session> {
    let stream = TcpStream::connect((host, port))?;
    stream.set_nodelay(true)?;
    let known = (!raw).then(|| Arc::new(Mutex::new((size.cols, size.rows))));
    let reader: Box<dyn Read + Send> = match &known {
        None => Box::new(stream.try_clone()?),
        Some(size) => Box::new(TelnetReader { stream: stream.try_clone()?, size: size.clone(), state: Iac::Data }),
    };
    let writer: Box<dyn Write + Send> =
        if raw { Box::new(stream.try_clone()?) } else { Box::new(TelnetWriter(stream.try_clone()?)) };
    Ok(Session {
        reader,
        writer,
        control: Control::Socket { stream, size: known },
        wait: Box::new(|| None),
        integrated: false,
    })
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const GO_AHEAD: u8 = 3;
const TERMINAL: u8 = 24;
const WINDOW: u8 = 31;

fn naws(cols: u16, rows: u16) -> Vec<u8> {
    let mut out = vec![IAC, SB, WINDOW];
    for byte in cols.to_be_bytes().into_iter().chain(rows.to_be_bytes()) {
        out.push(byte);
        if byte == IAC {
            out.push(IAC);
        }
    }
    out.extend([IAC, SE]);
    out
}

struct TelnetWriter(TcpStream);

impl Write for TelnetWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut out = Vec::with_capacity(bytes.len());
        for byte in bytes {
            out.push(*byte);
            match byte {
                &IAC => out.push(IAC),
                b'\r' => out.push(0),
                _ => {}
            }
        }
        self.0.write_all(&out)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

enum Iac {
    Data,
    Command,
    Option(u8),
    Sub(Vec<u8>),
}

struct TelnetReader {
    stream: TcpStream,
    size: Arc<Mutex<(u16, u16)>>,
    state: Iac,
}

impl TelnetReader {
    fn answer(&mut self, verb: u8, option: u8) -> io::Result<()> {
        let accept = match verb {
            WILL => matches!(option, ECHO | GO_AHEAD),
            DO => matches!(option, TERMINAL | WINDOW | GO_AHEAD),
            _ => return Ok(()),
        };
        let reply = match (verb, accept) {
            (WILL, true) => DO,
            (WILL, false) => DONT,
            (_, true) => WILL,
            (_, false) => WONT,
        };
        self.stream.write_all(&[IAC, reply, option])?;
        if verb == DO && option == WINDOW {
            let (cols, rows) = *self.size.lock().unwrap();
            self.stream.write_all(&naws(cols, rows))?;
        }
        Ok(())
    }
}

impl Read for TelnetReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut raw = vec![0; buffer.len()];
            let count = self.stream.read(&mut raw)?;
            if count == 0 {
                return Ok(0);
            }
            let mut out = 0;
            for byte in raw[..count].iter().copied() {
                match std::mem::replace(&mut self.state, Iac::Data) {
                    Iac::Data if byte == IAC => self.state = Iac::Command,
                    Iac::Data => {
                        buffer[out] = byte;
                        out += 1;
                    }
                    Iac::Command => match byte {
                        IAC => {
                            buffer[out] = byte;
                            out += 1;
                        }
                        WILL..=DONT => self.state = Iac::Option(byte),
                        SB => self.state = Iac::Sub(Vec::new()),
                        _ => {}
                    },
                    Iac::Option(verb) => self.answer(verb, byte)?,
                    Iac::Sub(mut body) => {
                        body.push(byte);
                        if !body.ends_with(&[IAC, SE]) {
                            self.state = Iac::Sub(body);
                        } else if body.starts_with(&[TERMINAL, 1]) {
                            let mut reply = vec![IAC, SB, TERMINAL, 0];
                            reply.extend(b"xterm-256color");
                            reply.extend([IAC, SE]);
                            self.stream.write_all(&reply)?;
                        }
                    }
                }
            }
            if out > 0 {
                return Ok(out);
            }
        }
    }
}
