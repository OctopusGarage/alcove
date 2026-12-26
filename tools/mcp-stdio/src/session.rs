use super::{frame, invalid, output, Backend};
use serde_json::{json, Value};
use std::{collections::HashSet, io, time::Duration};
use tokio::{
    io::BufReader,
    time::{sleep_until, timeout, Instant},
};

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

#[derive(Default)]
struct Handshake {
    init: Vec<u8>,
    id: Value,
    result: Option<Value>,
    ready: Vec<u8>,
    modern: bool,
}

pub struct Session<'a> {
    command: &'a [String],
    catalog: Option<Value>,
    child: Option<Backend>,
    handshake: Handshake,
    prelude: Vec<Vec<u8>>,
    pending: HashSet<Value>,
    sticky: bool,
    discovered: bool,
    used: bool,
    cold: Duration,
    idle: Duration,
    deadline: Option<Instant>,
}

async fn reply(msg: Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&msg)?;
    bytes.push(b'\n');
    output(&bytes).await
}

impl<'a> Session<'a> {
    pub fn new(
        command: &'a [String],
        catalog: Option<Value>,
        cold: Duration,
        idle: Duration,
    ) -> Self {
        Self {
            command,
            catalog,
            child: None,
            handshake: Handshake::default(),
            prelude: vec![],
            pending: HashSet::new(),
            sticky: false,
            discovered: false,
            used: false,
            cold,
            idle,
            deadline: None,
        }
    }

    pub async fn close(&mut self) -> io::Result<()> {
        self.deadline = None;
        if let Some(child) = self.child.take() {
            child.close().await?;
        }
        Ok(())
    }

    // Only replay the handshake. A tool call is sent once, even on child failure.
    async fn connect(&mut self) -> io::Result<()> {
        if self.child.is_some() {
            return Ok(());
        }
        let child = self.child.insert(Backend::spawn(self.command)?);
        for raw in self.prelude.drain(..) {
            child.send(&raw).await?;
        }
        let h = &self.handshake;
        if h.init.is_empty() {
            return Ok(());
        }
        child.send(&h.init).await?;
        timeout(Duration::from_secs(90), async {
            while child.read().await? {
                let msg: Value = serde_json::from_slice(&child.buf)?;
                if msg.get("id") == Some(&h.id) && msg.get("method").is_none() {
                    let result = msg
                        .get("result")
                        .ok_or_else(|| invalid("backend refused initialization"))?;
                    if Some(result) != h.result.as_ref() {
                        self.sticky = true;
                        self.catalog = None;
                    }
                    child.buf.clear();
                    return Ok(());
                }
                if msg.get("id").is_some() {
                    return Err(invalid("unexpected request during replay"));
                }
                output(&child.buf).await?;
                child.buf.clear();
            }
            Err(invalid("backend exited during initialization"))
        })
        .await??;
        if !h.ready.is_empty() {
            child.send(&h.ready).await?;
        }
        Ok(())
    }

    async fn client(&mut self, raw: &[u8]) -> io::Result<()> {
        let msg: Value = serde_json::from_slice(raw)?;
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];
        let id = &msg["id"];
        let discovery = matches!(
            method,
            "tools/list" | "resources/list" | "resources/templates/list" | "prompts/list"
        );
        let before = self.handshake.init.is_empty();
        if method != "ping" {
            self.deadline = None;
        }
        if before && discovery && params["_meta"][VERSION_KEY] == "2026-07-28" {
            self.handshake.modern = true;
        }
        if before && self.child.is_none() && !self.handshake.modern {
            if self.catalog.is_some() && method == "server/discover" && !id.is_null() {
                return reply(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})).await;
            }
            if id.is_null() && method.starts_with("notifications/") && self.prelude.len() < 16 {
                self.prelude.push(raw.to_vec());
                return Ok(());
            }
        }
        if self.child.is_none()
            && method == "ping"
            && !id.is_null()
            && (before || self.handshake.result.is_some())
        {
            return reply(json!({"jsonrpc":"2.0","id":id,"result":{}})).await;
        }
        if method == "initialize" && before {
            self.handshake.id = id.clone();
            if self.child.is_none() {
                if let Some(result) = self
                    .catalog
                    .as_ref()
                    .and_then(|c| c["versions"].get(params["protocolVersion"].as_str()?))
                {
                    self.handshake.init = raw.to_vec();
                    self.handshake.result = Some(result.clone());
                    return reply(json!({"jsonrpc":"2.0","id":id,"result":result})).await;
                }
            }
            self.catalog = None;
            self.connect().await?;
            self.handshake.init = raw.to_vec();
        } else if method == "notifications/initialized" && !before {
            self.handshake.ready = raw.to_vec();
            if self.child.is_none() {
                return Ok(());
            }
        } else if method == "tools/list"
            && self.child.is_none()
            && !self.handshake.ready.is_empty()
            && params["cursor"].is_null()
            && params["task"].is_null()
            && !id.is_null()
        {
            if let Some(c) = &self.catalog {
                return reply(json!({"jsonrpc":"2.0","id":id,"result":c["tools"]})).await;
            }
        } else if !discovery
            && !matches!(
                method,
                "server/discover"
                    | "ping"
                    | "tools/call"
                    | "resources/read"
                    | "prompts/get"
                    | "completion/complete"
            )
        {
            self.sticky = true;
        }
        if !params["task"].is_null() {
            self.sticky = true;
        }
        if !discovery
            && !matches!(
                method,
                "ping" | "initialize" | "notifications/initialized" | "server/discover"
            )
        {
            self.used = true;
        }
        if !id.is_null() && !method.is_empty() {
            if !self.pending.insert(id.clone()) {
                self.sticky = true;
            }
            self.discovered |= discovery;
        }
        self.connect().await?;
        self.child.as_mut().unwrap().send(raw).await
    }

    async fn server(&mut self) -> io::Result<()> {
        let child = self.child.as_mut().unwrap();
        let msg: Value = serde_json::from_slice(&child.buf)?;
        if msg.get("method").is_some() {
            // Server requests, subscriptions and changing tool lists can carry state.
            self.sticky = true;
            self.catalog = None;
        } else if let Some(id) = msg.get("id") {
            if id == &self.handshake.id && self.handshake.result.is_none() {
                self.handshake.result = msg.get("result").cloned();
            }
            self.pending.remove(id);
        }
        output(&child.buf).await?;
        child.buf = Vec::new();
        Ok(())
    }

    fn parkable(&self) -> bool {
        let h = &self.handshake;
        !self.sticky
            && self.pending.is_empty()
            && (self.discovered || self.used)
            && (h.modern && h.init.is_empty() || !h.ready.is_empty() && h.result.is_some())
            && self
                .child
                .as_ref()
                .is_some_and(|c| c.buf.is_empty() && c.reader.buffer().is_empty())
    }

    pub async fn run(&mut self) -> io::Result<()> {
        let mut input = BufReader::new(tokio::io::stdin());
        let mut buf = Vec::new();
        loop {
            let can_park = self.parkable();
            if can_park && self.deadline.is_none() {
                self.deadline =
                    Some(Instant::now() + if self.used { self.idle } else { self.cold });
            }
            tokio::select! {
                // Drain ready replies and input before acting on the idle timer.
                biased;
                result=async {self.child.as_mut().unwrap().read().await}, if self.child.is_some() => {
                    if !result? {return Ok(());}
                    self.server().await?;
                }
                result=frame(&mut input,&mut buf)=>{
                    if !result? {return Ok(());}
                    self.client(&buf).await?;
                    buf=Vec::new();
                }
                _=async {sleep_until(self.deadline.unwrap()).await}, if can_park => {
                    self.close().await?;
                }
            }
        }
    }
}
