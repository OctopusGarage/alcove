use serde_json::{json, Value};
use std::{
    env, fs, io,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::Path,
    process::{Command as Exec, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    signal::unix::{signal, SignalKind},
    time::timeout,
};

mod session;
use session::Session;

const MAX_FRAME: usize = 128 << 20;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

// Never trust discovery data for a different command or a replaced build.
fn manifest(path: &Path, command: &[String]) -> Option<Value> {
    let data: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    if data.get("command")? != &json!(command) || data["versions"].as_object()?.is_empty() {
        return None;
    }
    data["tools"]["tools"].as_array()?;
    let files = data["files"].as_object()?;
    if files.is_empty() {
        return None;
    }
    for (file, stamp) in files {
        let meta = fs::metadata(file).ok()?;
        let ns = meta
            .mtime()
            .checked_mul(1_000_000_000)?
            .checked_add(meta.mtime_nsec())?;
        if stamp != &json!([meta.size(), ns, meta.ino()]) {
            return None;
        }
    }
    Some(data)
}

// read_until keeps partial input in the caller's buffer when select cancels it.
async fn frame(reader: &mut (impl AsyncBufRead + Unpin), buf: &mut Vec<u8>) -> io::Result<bool> {
    let mut bounded = (&mut *reader).take((MAX_FRAME + 1 - buf.len()) as u64);
    let n = bounded.read_until(b'\n', buf).await?;
    if buf.len() > MAX_FRAME {
        return Err(invalid("MCP frame too large"));
    }
    Ok(n != 0 || !buf.is_empty())
}

async fn output(raw: &[u8]) -> io::Result<()> {
    let mut out = tokio::io::stdout();
    out.write_all(raw).await?;
    out.flush().await
}

struct Backend {
    child: Child,
    reader: BufReader<ChildStdout>,
    buf: Vec<u8>,
}

impl Backend {
    fn spawn(cmd: &[String]) -> io::Result<Self> {
        let mut child = Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let reader = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self {
            child,
            reader,
            buf: Vec::new(),
        })
    }

    async fn send(&mut self, raw: &[u8]) -> io::Result<()> {
        self.child
            .stdin
            .as_mut()
            .expect("piped stdin")
            .write_all(raw)
            .await
    }

    async fn read(&mut self) -> io::Result<bool> {
        frame(&mut self.reader, &mut self.buf).await
    }

    async fn close(mut self) -> io::Result<()> {
        drop(self.child.stdin.take());
        drop(self.reader);
        if timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            self.child.kill().await?;
        }
        Ok(())
    }
}

async fn serve(
    command: &[String],
    catalog: Option<Value>,
    cold: Duration,
    idle: Duration,
) -> io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut session = Session::new(command, catalog, cold, idle);
    let result = tokio::select! {
        result = session.run() => result,
        _ = term.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    };
    session.close().await?;
    result
}

fn main() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let mut cold = Duration::from_secs(12);
    let mut idle = Duration::from_secs(600);
    let mut path = None;
    loop {
        match args.next().as_deref() {
            Some("--") => break,
            Some("--catalog") => {
                path = Some(args.next().ok_or_else(|| invalid("missing catalog"))?)
            }
            Some(flag @ ("--cold-ms" | "--idle-ms")) => {
                let ms = args
                    .next()
                    .and_then(|x| x.parse::<u64>().ok())
                    .filter(|x| (1..=86_400_000).contains(x))
                    .ok_or_else(|| invalid("invalid timeout"))?;
                if flag == "--cold-ms" {
                    cold = Duration::from_millis(ms);
                } else {
                    idle = Duration::from_millis(ms);
                }
            }
            _ => {
                return Err(invalid(
                    "usage: mcp-stdio [--catalog PATH] -- COMMAND [ARG...]",
                ))
            }
        }
    }
    let cmd: Vec<_> = args.collect();
    if cmd.is_empty() {
        return Err(invalid("missing backend command"));
    }
    let catalog = match path {
        None => None,
        Some(file) => match manifest(Path::new(&file), &cmd) {
            Some(data) => Some(data),
            None => return Err(Exec::new(&cmd[0]).args(&cmd[1..]).exec()),
        },
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(serve(&cmd, catalog, cold, idle));
    // A blocking stdin read can outlive SIGTERM while the client still holds its pipe.
    rt.shutdown_background();
    result
}
