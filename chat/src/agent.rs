//! The agent: the command-line client's way of working, inside the chat. The model
//! gets a private Linux sandbox (see `sandbox`) and tools to run commands in it,
//! write files and send files back, and works on the user's task step by step until
//! it has an answer.
//!
//! The gateway runs the loop itself: it calls the model, runs the tool calls in the
//! sandbox and feeds the results back. So the sandbox never holds an API key, and
//! every step is billed like a chat answer. Time spent running commands is billed
//! too, at `AGENT_PRICE_PER_MINUTE`.

use crate::{
    billing::{self, Usage, estimate_tokens, text_bytes},
    db::{Charge, Db, Listing},
    i18n::fill,
    sandbox::{FileError, Full, SandboxConfig, Sandboxes, WORKDIR},
    upstream::{Upstreams, parse_usage, truncate},
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};

const PROMPT: &str = include_str!("agent_prompt.md");

/// What the model sees of one command's output: the start and the end.
const TOOL_OUTPUT_CHARS: usize = 12_000;

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub sandbox: SandboxConfig,
    /// Model calls in one task.
    pub max_steps: usize,
    /// The longest one task may take, all steps together.
    pub task_timeout: Duration,
    /// Output-token cap for one step.
    pub step_max_tokens: i64,
    /// What a minute of running commands costs the user, in micro-USD.
    pub price_per_min_micro: i64,
    /// The conversation kept for the model, in bytes; the oldest tasks go first.
    pub context_bytes: usize,
    /// The largest file sent back to the chat (Telegram allows bots 50 MB).
    pub max_send_bytes: u64,
}

/// Progress, for the chat to show while the task runs.
#[derive(Debug)]
pub enum Event {
    Step(usize),
    /// What the model said alongside its tool calls.
    Note(String),
    Command(String),
    CommandDone {
        code: Option<i32>,
        secs: f64,
        timed_out: bool,
    },
    Wrote {
        path: String,
        bytes: usize,
    },
    File {
        name: String,
        data: Vec<u8>,
        caption: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
pub enum End {
    Done,
    Stopped,
    LowBalance,
    StepLimit,
    TimeLimit,
    /// The workspace holds more than allowed; nothing ran.
    DiskFull(u64),
    /// Every sandbox slot is taken; nothing ran.
    Busy,
    ModelFailed,
    SandboxFailed,
}

pub struct Outcome {
    /// The model's last words to the user.
    pub text: String,
    pub end: End,
    pub cost_micro: i64,
    pub steps: usize,
    pub commands: usize,
}

/// Everything one task needs.
pub struct Task<'a> {
    pub db: &'a Db,
    pub upstreams: &'a Upstreams,
    pub sandboxes: &'a Sandboxes,
    pub cfg: &'a AgentConfig,
    pub markup_permille: i64,
    pub brand: &'a str,
    pub tg_id: i64,
    pub bot_id: i64,
    pub listing: &'a Listing,
    pub effort: Option<&'a str>,
    /// The operator's and the user's own instructions.
    pub instructions: Vec<&'a str>,
    pub events: mpsc::Sender<Event>,
    pub stop: &'a Notify,
}

fn tools(cfg: &AgentConfig) -> Value {
    let secs = cfg.sandbox.cmd_timeout.as_secs();
    let mb = cfg.max_send_bytes / (1024 * 1024);
    json!([
        { "type": "function", "function": {
            "name": "shell",
            "description": format!("Run a bash command in the sandbox, in {WORKDIR}. Returns the exit code and the combined output (long output is cut in the middle). Commands are killed after {secs} seconds."),
            "parameters": { "type": "object", "properties": {
                "command": { "type": "string", "description": "The bash command or script to run." },
                "timeout": { "type": "integer", "description": format!("Seconds before the command is killed. At most {secs}.") }
            }, "required": ["command"] }
        }},
        { "type": "function", "function": {
            "name": "write_file",
            "description": "Create or overwrite a text file with exactly the given content. Missing folders are created.",
            "parameters": { "type": "object", "properties": {
                "path": { "type": "string", "description": format!("Relative to {WORKDIR}, or absolute.") },
                "content": { "type": "string" }
            }, "required": ["path", "content"] }
        }},
        { "type": "function", "function": {
            "name": "send_file",
            "description": format!("Send a file from the sandbox to the user's chat (up to {mb} MB): documents, images, archives, anything they should get. Zip a folder before sending it."),
            "parameters": { "type": "object", "properties": {
                "path": { "type": "string", "description": format!("Relative to {WORKDIR}, or absolute.") },
                "caption": { "type": "string", "description": "A short caption, optional." }
            }, "required": ["path"] }
        }},
    ])
}

/// The model's instructions, with the facts of this sandbox filled in.
pub fn system_prompt(cfg: &AgentConfig, brand: &str) -> String {
    let network = if cfg.sandbox.internet {
        "The sandbox can reach the internet: you can install packages, clone repositories and fetch pages with curl."
    } else {
        "The sandbox has no network access at all: you cannot install packages, clone repositories or fetch anything from the internet. Work with what is installed and with the user's files. If a task needs the internet, say so."
    };
    fill(
        PROMPT,
        &[
            ("brand", brand),
            ("workdir", WORKDIR),
            ("network", network),
            ("timeout", &cfg.sandbox.cmd_timeout.as_secs().to_string()),
            ("disk", &cfg.sandbox.disk_mb.to_string()),
            ("send_mb", &(cfg.max_send_bytes / (1024 * 1024)).to_string()),
        ],
    )
}

/// Keeps the start and the end of `text`, cutting the middle, within `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(n - half).collect();
    format!("{head}\n\n[… {} characters cut …]\n\n{tail}", n - 2 * half)
}

/// Drops the oldest tasks until the conversation fits in `max_bytes`. A task is cut
/// whole (from one user message to the next), so no tool result loses its call.
/// The current task is always kept.
pub fn trim_transcript(transcript: &mut Vec<Value>, max_bytes: usize) {
    while text_bytes(&Value::Array(transcript.clone())) > max_bytes {
        let next_task = transcript.iter().enumerate().skip(1).find(|(_, m)| m["role"] == "user").map(|(i, _)| i);
        match next_task {
            Some(i) => {
                transcript.drain(..i);
            }
            None => break,
        }
    }
}

/// Bills `micro` (at most `held`) for time spent in the sandbox.
async fn charge_time(task: &Task<'_>, hold: Option<crate::db::Hold>, micro: i64, elapsed: Duration) -> Result<()> {
    let Some(hold) = hold else { return Ok(()) };
    hold.settle(Charge {
        source: "agent",
        api_key_id: None,
        model: "sandbox",
        provider: "sandbox",
        duration_ms: elapsed.as_millis() as i64,
        usage: Usage { prompt: 0, cached: 0, completion: 0 },
        cost_micro: micro,
        upstream_micro: 0,
        use_bonus: false,
        bot_id: Some(task.bot_id),
    })
    .await?;
    Ok(())
}

/// What `secs` of sandbox time costs, rounded up to the micro-dollar.
pub fn time_cost(price_per_min_micro: i64, secs: f64) -> i64 {
    if price_per_min_micro <= 0 {
        return 0;
    }
    (price_per_min_micro as f64 * secs / 60.0).ceil() as i64
}

enum ToolResult {
    Text(String),
    Stopped,
    OutOfMoney,
}

async fn run_tool(task: &Task<'_>, name: &str, args: &Value, commands: &mut usize) -> Result<ToolResult> {
    let str_arg = |k: &str| args[k].as_str().map(str::to_string);
    task.sandboxes.ensure(task.tg_id).await?;
    Ok(ToolResult::Text(match name {
        "shell" => {
            let Some(command) = str_arg("command").filter(|c| !c.trim().is_empty()) else {
                return Ok(ToolResult::Text("Error: `command` is required.".into()));
            };
            let max = task.cfg.sandbox.cmd_timeout;
            let timeout =
                args["timeout"].as_u64().map(Duration::from_secs).unwrap_or(max).clamp(Duration::from_secs(1), max);
            // Hold the longest the command could cost, then bill what it took.
            let hold_micro = time_cost(task.cfg.price_per_min_micro, timeout.as_secs_f64() + 5.0);
            let hold = if hold_micro > 0 {
                match task.db.reserve(task.tg_id, hold_micro, false).await? {
                    Some(h) => Some(h),
                    None => return Ok(ToolResult::OutOfMoney),
                }
            } else {
                None
            };
            let _ = task.events.send(Event::Command(command.clone())).await;
            *commands += 1;
            let exec = task.sandboxes.exec(task.tg_id, &command, timeout, task.stop).await?;
            let secs = exec.elapsed.as_secs_f64();
            charge_time(task, hold, time_cost(task.cfg.price_per_min_micro, secs).min(hold_micro), exec.elapsed)
                .await?;
            let _ = task.events.send(Event::CommandDone { code: exec.code, secs, timed_out: exec.timed_out }).await;
            if exec.code.is_none() && !exec.timed_out {
                return Ok(ToolResult::Stopped);
            }
            let output = clip(exec.output.trim_end(), TOOL_OUTPUT_CHARS);
            match exec.code {
                _ if exec.timed_out => format!("Timed out after {}s and was killed.\n{output}", timeout.as_secs()),
                Some(code) => format!("exit code: {code}\n{output}"),
                None => output,
            }
        }
        "write_file" => {
            let (Some(path), Some(content)) = (str_arg("path"), str_arg("content")) else {
                return Ok(ToolResult::Text("Error: `path` and `content` are required.".into()));
            };
            if content.len() as u64 > task.cfg.sandbox.disk_mb * 1024 * 1024 {
                return Ok(ToolResult::Text("Error: that is larger than the whole workspace may be.".into()));
            }
            match task.sandboxes.write_file(task.tg_id, &path, content.as_bytes()).await {
                Ok(()) => {
                    let _ = task.events.send(Event::Wrote { path: path.clone(), bytes: content.len() }).await;
                    format!("Wrote {} bytes to {path}.", content.len())
                }
                Err(e) => format!("Error: could not write {path}: {e:#}"),
            }
        }
        "send_file" => {
            let Some(path) = str_arg("path") else {
                return Ok(ToolResult::Text("Error: `path` is required.".into()));
            };
            match task.sandboxes.read_file(task.tg_id, &path, task.cfg.max_send_bytes).await {
                Ok(data) => {
                    let name = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("file").to_string();
                    let bytes = data.len();
                    let caption = str_arg("caption").filter(|c| !c.trim().is_empty());
                    let _ = task.events.send(Event::File { name, data, caption }).await;
                    format!("Sent {path} ({bytes} bytes) to the user.")
                }
                Err(e) => match e.downcast_ref::<FileError>() {
                    Some(FileError::Missing) => {
                        format!("Error: {path} does not exist or is not a file.")
                    }
                    Some(FileError::TooBig(n)) => format!(
                        "Error: {path} is {n} bytes; the most that can be sent is {} bytes. Compress or split it.",
                        task.cfg.max_send_bytes
                    ),
                    None => format!("Error: could not read {path}: {e:#}"),
                },
            }
        }
        other => {
            format!("Error: there is no tool named {other:?}. Use shell, write_file or send_file.")
        }
    }))
}

/// One model call with the tools, waiting and retrying when every provider is busy.
async fn call_model(upstreams: &Upstreams, listing: &Listing, body: &Value) -> Result<(usize, Value)> {
    let mut retries = 0;
    loop {
        match upstreams.send(&listing.offers, "chat/completions", body, Some(Duration::from_secs(600)), None).await {
            Ok((i, resp)) => {
                let v: Value = resp.json().await?;
                if v["choices"][0]["message"].is_object() {
                    return Ok((i, v));
                }
                bail!("{} answered without a message: {}", listing.offers[i].provider, truncate(&v.to_string(), 300));
            }
            Err(f) if f.status == Some(429) && retries < 2 => {
                retries += 1;
                tokio::time::sleep(Duration::from_secs(f.retry_after.unwrap_or(15).min(30))).await;
            }
            Err(f) => bail!("{} returned {:?}: {}", f.provider, f.status, truncate(&f.body, 300)),
        }
    }
}

/// Works on `text`, the user's next message, continuing `transcript`.
pub async fn run(task: Task<'_>, transcript: &mut Vec<Value>, text: &str) -> Outcome {
    let mut out = Outcome { text: String::new(), end: End::Done, cost_micro: 0, steps: 0, commands: 0 };
    let deadline = Instant::now() + task.cfg.task_timeout;

    // Nothing runs in a sandbox that can't start or is over its size.
    let ready = async {
        task.sandboxes.ensure(task.tg_id).await?;
        task.sandboxes.disk_used_mb(task.tg_id).await
    };
    match ready.await {
        Ok(used) if used > task.cfg.sandbox.disk_mb => {
            out.end = End::DiskFull(used);
            return out;
        }
        Ok(_) => {}
        Err(e) if e.downcast_ref::<Full>().is_some() => {
            out.end = End::Busy;
            return out;
        }
        Err(e) => {
            tracing::error!(tg_id = task.tg_id, "the sandbox did not start: {e:#}");
            out.end = End::SandboxFailed;
            return out;
        }
    }

    transcript.push(json!({ "role": "user", "content": text }));
    trim_transcript(transcript, task.cfg.context_bytes);
    let mut system = system_prompt(task.cfg, task.brand);
    for extra in &task.instructions {
        system.push_str("\n\n");
        system.push_str(extra);
    }
    let tools = tools(task.cfg);

    loop {
        if out.steps >= task.cfg.max_steps {
            out.end = End::StepLimit;
            break;
        }
        if Instant::now() >= deadline {
            out.end = End::TimeLimit;
            break;
        }
        out.steps += 1;
        let _ = task.events.send(Event::Step(out.steps)).await;

        let mut messages = vec![json!({ "role": "system", "content": system })];
        messages.extend(transcript.iter().cloned());
        let mut body =
            json!({ "model": task.listing.name, "messages": messages, "tools": tools, "tool_choice": "auto" });
        if let Some(e) = task.effort {
            body["reasoning_effort"] = json!(e);
        }

        // Size the step to the balance and hold its worst case, as for a chat answer.
        // Agent work is paid from the paid balance only, never from trial credit.
        let est_prompt = estimate_tokens(text_bytes(&body));
        let available = match task.db.available_micro(task.tg_id).await {
            Ok(a) => a,
            Err(e) => {
                tracing::error!("reading the balance failed: {e:#}");
                out.end = End::ModelFailed;
                break;
            }
        };
        let plan = billing::plan(
            &task.listing.card,
            task.markup_permille,
            available,
            est_prompt,
            None,
            task.cfg.step_max_tokens,
        );
        let hold = match plan {
            Some(ref p) => task.db.reserve(task.tg_id, p.hold_micro, false).await.ok().flatten(),
            None => None,
        };
        let (Some(plan), Some(hold)) = (plan, hold) else {
            out.end = End::LowBalance;
            break;
        };
        body["max_tokens"] = json!(plan.max_tokens);

        let started = Instant::now();
        let answer = tokio::select! {
            r = call_model(task.upstreams, task.listing, &body) => r,
            _ = task.stop.notified() => {
                out.end = End::Stopped;
                break; // The hold is released as it drops.
            }
        };
        let (i, v) = match answer {
            Ok(a) => a,
            Err(e) => {
                tracing::error!(tg_id = task.tg_id, "agent model call failed: {e:#}");
                out.end = End::ModelFailed;
                break;
            }
        };
        let offer = &task.listing.offers[i];
        let message = &v["choices"][0]["message"];
        let content = message["content"].as_str().unwrap_or("").trim().to_string();
        let calls: Vec<Value> = message["tool_calls"].as_array().cloned().unwrap_or_default();

        let usage = parse_usage(&v).unwrap_or(Usage {
            prompt: est_prompt,
            cached: 0,
            completion: estimate_tokens(content.len() + text_bytes(&Value::Array(calls.clone()))),
        });
        let cost = billing::price(&task.listing.card, usage, task.markup_permille);
        let settled = hold
            .settle(Charge {
                source: "agent",
                api_key_id: None,
                model: &task.listing.name,
                provider: &offer.provider,
                duration_ms: started.elapsed().as_millis() as i64,
                usage,
                cost_micro: cost,
                upstream_micro: billing::upstream_cost(offer, usage),
                use_bonus: false,
                bot_id: Some(task.bot_id),
            })
            .await;
        if let Err(e) = settled {
            tracing::error!(tg_id = task.tg_id, "billing an agent step failed: {e:#}");
        }
        out.cost_micro += cost;

        // The assistant's turn goes into the conversation as it came, with its calls.
        let mut turn =
            json!({ "role": "assistant", "content": if content.is_empty() { Value::Null } else { json!(content) } });
        if !calls.is_empty() {
            turn["tool_calls"] = json!(calls);
        }
        transcript.push(turn);

        if calls.is_empty() {
            out.text = content;
            out.end = End::Done;
            break;
        }
        if !content.is_empty() {
            let _ = task.events.send(Event::Note(content)).await;
        }

        let mut halt = None;
        for call in &calls {
            let id = call["id"].as_str().unwrap_or("").to_string();
            let name = call["function"]["name"].as_str().unwrap_or("");
            let raw = call["function"]["arguments"].as_str().unwrap_or("{}");
            // Once the task is over, the remaining calls still need an answer each.
            let result = if halt.is_some() {
                "Not run: the task was stopped.".to_string()
            } else {
                match serde_json::from_str::<Value>(if raw.trim().is_empty() { "{}" } else { raw }) {
                    Err(e) => {
                        format!("Error: the arguments are not valid JSON ({e}). Send them again as a JSON object.")
                    }
                    Ok(args) => match run_tool(&task, name, &args, &mut out.commands).await {
                        Ok(ToolResult::Text(t)) => t,
                        Ok(ToolResult::Stopped) => {
                            halt = Some(End::Stopped);
                            "Stopped by the user.".to_string()
                        }
                        Ok(ToolResult::OutOfMoney) => {
                            halt = Some(End::LowBalance);
                            "Not run: the user's balance ran out.".to_string()
                        }
                        Err(e) if e.downcast_ref::<Full>().is_some() => {
                            halt = Some(End::Busy);
                            "Not run: no sandbox is free right now.".to_string()
                        }
                        Err(e) => {
                            tracing::error!(tg_id = task.tg_id, tool = name, "agent tool failed: {e:#}");
                            format!("Error: the sandbox failed to run this ({e:#}).")
                        }
                    },
                }
            };
            transcript.push(json!({ "role": "tool", "tool_call_id": id, "content": result }));
        }
        if let Some(end) = halt {
            out.end = end;
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_keeps_its_start_and_end() {
        assert_eq!(clip("short", 100), "short");
        let long: String = (0..1000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        let c = clip(&long, 100);
        assert!(c.starts_with(&long[..50]));
        assert!(c.ends_with(&long[950..]));
        assert!(c.contains("900 characters cut"));
        // Never splits a character.
        let korean = "가".repeat(500);
        assert!(clip(&korean, 10).starts_with("가가가가가\n"));
    }

    #[test]
    fn old_tasks_are_dropped_whole() {
        let big = "x".repeat(1000);
        let mut t = vec![
            json!({ "role": "user", "content": "first" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "a" }] }),
            json!({ "role": "tool", "tool_call_id": "a", "content": big }),
            json!({ "role": "assistant", "content": "done" }),
            json!({ "role": "user", "content": "second" }),
            json!({ "role": "assistant", "content": "ok" }),
        ];
        trim_transcript(&mut t, 500);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["content"], "second");
        // The task in progress stays, however large.
        let mut only = vec![json!({ "role": "user", "content": big })];
        trim_transcript(&mut only, 10);
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn sandbox_time_is_billed_by_the_second() {
        assert_eq!(time_cost(0, 100.0), 0);
        assert_eq!(time_cost(10_000, 60.0), 10_000); // $0.01 a minute
        assert_eq!(time_cost(10_000, 1.5), 250);
        assert_eq!(time_cost(10_000, 0.001), 1); // rounded up
    }

    #[test]
    fn the_prompt_states_the_sandbox_as_it_is() {
        let mut cfg = AgentConfig {
            sandbox: SandboxConfig {
                image: "i".into(),
                runtime: None,
                internet: false,
                cpus: 1.0,
                memory_mb: 1024,
                pids: 256,
                disk_mb: 2048,
                cmd_timeout: Duration::from_secs(120),
                max_running: 1,
                idle_stop: Duration::from_secs(60),
            },
            max_steps: 30,
            task_timeout: Duration::from_secs(900),
            step_max_tokens: 8192,
            price_per_min_micro: 0,
            context_bytes: 200_000,
            max_send_bytes: 50 * 1024 * 1024,
        };
        let p = system_prompt(&cfg, "Acme");
        assert!(p.contains("Acme"));
        assert!(p.contains("no network access"));
        assert!(p.contains("120 seconds"));
        assert!(!p.contains('{'), "unfilled placeholder in the agent prompt");
        cfg.sandbox.internet = true;
        assert!(system_prompt(&cfg, "Acme").contains("can reach the internet"));
        assert_eq!(tools(&cfg).as_array().unwrap().len(), 3);
    }
}
