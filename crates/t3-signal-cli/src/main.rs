mod socket;

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use t3_signal_core::{ExitStatus, Format, RefusedInput, Request, Response, ThreadId};

enum Command {
    Daemon,
    Client(Request),
}

enum InputError {
    Usage,
    UnresolvedThread,
    Refused(RefusedInput),
}

fn thread(id: Option<&str>) -> Result<ThreadId, InputError> {
    match id {
        Some(value) => ThreadId::new(value).map_err(InputError::Refused),
        None => {
            let value = env::var("T3CODE_THREAD_ID").map_err(|_| InputError::UnresolvedThread)?;
            ThreadId::new(value).map_err(|_| InputError::UnresolvedThread)
        }
    }
}

fn parse(args: &[&str]) -> Result<Command, InputError> {
    let request = match args {
        ["daemon"] => return Ok(Command::Daemon),
        [
            op @ ("subscribe" | "unsubscribe"),
            source,
            target,
            rest @ ..,
        ] if rest.len() <= 1 => {
            let source = (*source).to_owned();
            let target = (*target).to_owned();
            let thread = thread(rest.first().copied())?;
            if *op == "subscribe" {
                Request::Subscribe {
                    source,
                    target,
                    thread,
                }
            } else {
                Request::Unsubscribe {
                    source,
                    target,
                    thread,
                }
            }
        }
        ["list", rest @ ..] => {
            let (id, format) = match rest {
                [] => (None, "text"),
                ["--format"] => return Err(InputError::Usage),
                [id] if !id.starts_with('-') => (Some(*id), "text"),
                ["--format", value] => (None, *value),
                ["--format", value, id] | [id, "--format", value] if !id.starts_with('-') => {
                    (Some(*id), *value)
                }
                _ => return Err(InputError::Usage),
            };
            Request::List {
                thread: thread(id)?,
                format: Format::parse(format).map_err(InputError::Refused)?,
            }
        }
        _ => return Err(InputError::Usage),
    };
    Ok(Command::Client(request))
}

fn command() -> Result<Command, InputError> {
    let args = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| InputError::Usage))
        .collect::<Result<Vec<_>, _>>()?;
    parse(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

fn emit(response: Response) -> io::Result<ExitCode> {
    io::stdout().lock().write_all(response.stdout.as_bytes())?;
    io::stderr().lock().write_all(response.stderr.as_bytes())?;
    Ok(response.exit_status.code().into())
}

fn error(line: &str) -> io::Result<ExitCode> {
    writeln!(io::stderr().lock(), "{line}")?;
    Ok(ExitStatus::Error.code().into())
}

fn run() -> io::Result<ExitCode> {
    match command() {
        Err(InputError::Usage) => error(
            "usage: t3-signal {subscribe|unsubscribe} <source> <target> [thread] | list [--format <format>] [thread] | daemon",
        ),
        Err(InputError::UnresolvedThread) => {
            error("cannot resolve thread: set T3CODE_THREAD_ID or pass a thread id")
        }
        Err(InputError::Refused(reason)) => emit(Response::refused(&reason)),
        Ok(Command::Client(request)) => match socket::exchange(request) {
            Ok(response) => emit(response),
            Err(_) => error("daemon unreachable"),
        },
        Ok(Command::Daemon) => match socket::serve() {
            Ok(()) => Ok(ExitCode::SUCCESS),
            Err(_) => error("cannot serve daemon socket"),
        },
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(_) => ExitStatus::Error.code().into(),
    }
}
