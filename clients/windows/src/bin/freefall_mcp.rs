//! Native stdio MCP bridge to an explicitly approved private session.
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn tools() -> Value {
    json!({"tools":[
        {"name":"saiva_observe","description":"Read the approved private screenshot","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_tasks","description":"List current session tasks","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_task_status","description":"Inspect one task","inputSchema":{"type":"object","properties":{"id":{"type":"integer","minimum":1}},"required":["id"],"additionalProperties":false}},
        {"name":"saiva_run_task","description":"Submit a question or task in the approved private session; actions require Background MCP mode","inputSchema":{"type":"object","properties":{"text":{"type":"string","maxLength":2048}},"required":["text"],"additionalProperties":false}},
        {"name":"saiva_stop","description":"Cancel the current task","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_session_status","description":"Read approved session mode and task state","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_pause","description":"Cancel current task and pause MCP actions","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_resume","description":"Re-enable MCP task submission without replay","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_list_elements","description":"List visible accessibility elements and table ID in approved Background mode","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"saiva_element_action","description":"Press, focus or type into one element of the observed table in approved Background mode; native safety confirmation applies","inputSchema":{"type":"object","properties":{"table":{"type":"string","maxLength":64},"n":{"type":"integer","minimum":1,"maximum":999999},"action":{"enum":["press","focus","type"]},"text":{"type":"string","maxLength":2000}},"required":["table","n","action"],"additionalProperties":false}}
    ]})
}

fn operation(params: &Value) -> Result<Value, &'static str> {
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let args = args.as_object().ok_or("invalid arguments")?;
    match params["name"].as_str() {
        Some("saiva_observe") if args.is_empty() => Ok(json!({"op":"observe"})),
        Some("saiva_tasks") if args.is_empty() => Ok(json!({"op":"tasks"})),
        Some("saiva_session_status") if args.is_empty() => Ok(json!({"op":"session_status"})),
        Some("saiva_stop") if args.is_empty() => Ok(json!({"op":"stop"})),
        Some("saiva_pause") if args.is_empty() => Ok(json!({"op":"pause"})),
        Some("saiva_resume") if args.is_empty() => Ok(json!({"op":"resume"})),
        Some("saiva_list_elements") if args.is_empty() => Ok(json!({"op":"list_elements"})),
        Some("saiva_element_action") => {
            let table = args
                .get("table")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty() && t.chars().count() <= 64 && !t.chars().any(char::is_control))
                .ok_or("invalid table")?;
            let n = args
                .get("n")
                .and_then(Value::as_u64)
                .filter(|n| (1..=999999).contains(n))
                .ok_or("invalid element id")?;
            let action = args.get("action").and_then(Value::as_str).ok_or("invalid action")?;
            match action {
                "press" | "focus" if args.len() == 3 => {
                    Ok(json!({"op":"element_action","table":table,"n":n,"action":action}))
                }
                "type" if args.len() == 4 => {
                    let value = args
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty() && t.chars().count() <= 2000 && !t.chars().any(char::is_control))
                        .ok_or("invalid typed text")?;
                    Ok(json!({"op":"element_action","table":table,"n":n,"action":action,"text":value}))
                }
                _ => Err("invalid action arguments"),
            }
        }
        Some("saiva_task_status")
            if args.len() == 1 && args.get("id").and_then(Value::as_u64).is_some_and(|id| id > 0) =>
        {
            Ok(json!({"op":"task_status","id":args["id"]}))
        }
        Some("saiva_run_task")
            if args.len() == 1
                && args
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.trim().is_empty() && t.chars().count() <= 2048) =>
        {
            Ok(json!({"op":"run_task","text":args["text"]}))
        }
        _ => Err("unknown tool or invalid arguments"),
    }
}

fn dispatch(request: Value, call: impl FnOnce(Value) -> Result<Value, String>) -> Option<Value> {
    if request["jsonrpc"] != "2.0" || !request["method"].is_string() {
        return Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request"}}));
    }
    let id = request.get("id")?;
    let result = match request["method"].as_str()? {
        "initialize" => {
            json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"SaiVa AI","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => tools(),
        "tools/call" => {
            let op = match operation(&request["params"]) {
                Ok(op) => op,
                Err(message) => {
                    return Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":message}}));
                }
            };
            let observe = op["op"] == "observe";
            match call(op) {
                Ok(mut value) if observe => {
                    let jpeg = value.get_mut("jpeg").map(Value::take).unwrap_or(Value::Null);
                    json!({"content":[{"type":"text","text":value.to_string()},{"type":"image","data":jpeg,"mimeType":"image/jpeg"}]})
                }
                Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
                Err(_) => {
                    json!({"isError":true,"content":[{"type":"text","text":"Approved private session unavailable or request refused."}]})
                }
            }
        }
        _ => return Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[cfg(windows)]
fn forward(path: &std::path::Path, mut request: Value) -> Result<Value, String> {
    use std::io::Read;
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Duration;
    let metadata = std::fs::metadata(path).map_err(|_| "session unavailable")?;
    if metadata.len() > 4096 {
        return Err("invalid session descriptor".into());
    }
    let data: Value = serde_json::from_slice(&std::fs::read(path).map_err(|_| "session unavailable")?)
        .map_err(|_| "invalid session descriptor")?;
    let port = data["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| *n != 0)
        .ok_or("invalid port")?;
    let pid = data["pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n != 0)
        .ok_or("invalid pid")?;
    let token = data["token"]
        .as_str()
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("invalid token")?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let timeout = Duration::from_secs(10);
    let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(|_| "session unavailable")?;
    freefall_windows::owned_brain::owns_connection(&stream, pid)?;
    let read_timeout = if request["op"] == "element_action" {
        Duration::from_secs(110)
    } else {
        timeout
    };
    stream
        .set_read_timeout(Some(read_timeout))
        .map_err(|_| "session unavailable")?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|_| "session unavailable")?;
    request["token"] = json!(token);
    let mut encoded = serde_json::to_vec(&request).map_err(|_| "invalid request")?;
    encoded.push(b'\n');
    stream.write_all(&encoded).map_err(|_| "session unavailable")?;
    let mut line = String::new();
    io::BufReader::new(stream)
        .take(16 << 20)
        .read_line(&mut line)
        .map_err(|_| "session unavailable")?;
    let reply: Value = serde_json::from_str(&line).map_err(|_| "invalid response")?;
    reply.get("value").cloned().ok_or("session unavailable".into())
}

#[cfg(not(windows))]
fn forward(_: &std::path::Path, _: Value) -> Result<Value, String> {
    Err("Windows private session required".into())
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let print_config = first.as_deref() == Some(std::ffi::OsStr::new("--print-config"));
    let path = if print_config { args.next() } else { first }.map(std::path::PathBuf::from);
    let Some(path) = path.filter(|p| {
        p.is_absolute()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("desktop-mcp-") && n.ends_with(".json"))
    }) else {
        eprintln!("usage: SaiVaAI-mcp ABSOLUTE_SESSION_DESCRIPTOR");
        std::process::exit(2);
    };
    if args.next().is_some() {
        std::process::exit(2);
    }
    if print_config {
        let exe = std::env::current_exe()?;
        let config = json!({"mcpServers":{"saiva-ai":{"command":exe,"args":[path]}}});
        serde_json::to_writer_pretty(io::stdout().lock(), &config)?;
        println!();
        return Ok(());
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    use std::io::Read;
    loop {
        let mut line = String::new();
        if input.by_ref().take(65537).read_line(&mut line)? == 0 {
            break;
        }
        if line.len() > 65536 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request exceeds limit"));
        }
        let reply = match serde_json::from_str(&line) {
            Ok(request) => dispatch(request, |op| forward(&path, op)),
            Err(_) => Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_actions_require_exact_arguments() {
        let valid = json!({"name":"saiva_element_action","arguments":{"table":"t1","n":3,"action":"press"}});
        assert_eq!(
            operation(&valid).unwrap(),
            json!({"op":"element_action","table":"t1","n":3,"action":"press"})
        );
        for invalid in [
            json!({"name":"saiva_element_action","arguments":{"table":"t1","n":3,"action":"click"}}),
            json!({"name":"saiva_element_action","arguments":{"table":"t1","n":3,"action":"press","text":"extra"}}),
            json!({"name":"saiva_element_action","arguments":{"table":"t1","n":3,"action":"type","text":"line\nbreak"}}),
        ] {
            assert!(operation(&invalid).is_err());
        }
    }

    #[test]
    fn only_read_only_operations_and_explicit_requests() {
        assert_eq!(
            operation(&json!({"name":"saiva_run_task","arguments":{"text":"Describe the app"}})).unwrap(),
            json!({"op":"run_task","text":"Describe the app"})
        );
        for params in [
            json!({"name":"saiva_act","arguments":{"lines":["click 1 1"]}}),
            json!({"name":"saiva_run_task","arguments":{"text":"test","mode":"drive"}}),
            json!({"name":"saiva_observe","arguments":{"display":2}}),
        ] {
            assert!(operation(&params).is_err());
        }
        assert!(
            dispatch(
                json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"saiva_stop"}}),
                |_| panic!("notification acted")
            )
            .is_none()
        );
    }
}
