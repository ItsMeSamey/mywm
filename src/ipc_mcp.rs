use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn tools() -> Vec<Value> {
    let specs = [
        ("status", "Session status", "", ""),
        ("windows", "List stable window IDs", "", ""),
        ("outputs", "List displays", "", ""),
        ("pointer_position", "Read cursor position", "", ""),
        ("workspace", "Switch workspace", "workspace:i", "workspace"),
        (
            "move_workspace",
            "Move window or group to workspace",
            "id:i workspace:i",
            "id workspace",
        ),
        (
            "launch",
            "Launch process in workspace",
            "program:s args:a workspace:i",
            "program args workspace",
        ),
        ("focus", "Focus or restore window", "id:i", "id"),
        ("close", "Close window", "id:i", "id"),
        ("minimize", "Minimize window", "id:i", "id"),
        (
            "fullscreen",
            "Set fullscreen",
            "id:i enabled:b",
            "id enabled",
        ),
        ("maximize", "Set maximized", "id:i enabled:b", "id enabled"),
        ("group", "Set group mode", "id:i enabled:b", "id enabled"),
        ("join", "Join windows", "id:i target:i", "id target"),
        ("swap", "Swap tiles", "id:i target:i", "id target"),
        (
            "geometry",
            "Set floating geometry",
            "id:i x:i y:i width:i height:i",
            "id x y width height",
        ),
        ("tile", "Return window to tiling", "id:i", "id"),
        ("pointer", "Move pointer", "x:i y:i", "x y"),
        (
            "button",
            "Mouse button event",
            "code:i pressed:b",
            "code pressed",
        ),
        (
            "key",
            "Evdev keyboard event",
            "code:i pressed:b",
            "code pressed",
        ),
        ("scroll", "Scroll pixels", "x:n y:n", "x y"),
        (
            "input_sequence",
            "Dispatch validated input batch",
            "events:e",
            "events",
        ),
        ("settings", "List settings", "", ""),
        (
            "adjust_setting",
            "Adjust setting by index",
            "index:i delta:i",
            "index delta",
        ),
        (
            "control",
            "Set hardware control",
            "name:s value:i",
            "name value",
        ),
        ("screenshot", "Request screenshot", "", ""),
        (
            "screenshot_result",
            "Get screenshot path",
            "capture_id:i",
            "capture_id",
        ),
        (
            "subscribe",
            "Wait for layout change; pass previous result as since",
            "since:o",
            "",
        ),
        ("lock", "Lock session", "", ""),
    ];
    specs.into_iter().map(|(name,description,fields,required)|{
        let properties:serde_json::Map<String,Value>=fields.split_whitespace().map(|field|{
            let (key,kind)=field.split_once(':').unwrap();
            let schema=match kind {
                "a"=>json!({"type":"array","items":{"type":"string"}}),
                "e"=>json!({"type":"array","maxItems":128,"items":{"type":"object","properties":{"action":{"enum":["key","button","pointer","scroll"]},"code":{"type":"integer"},"pressed":{"type":"boolean"},"x":{"type":"number"},"y":{"type":"number"}},"required":["action"]}}),
                _=>json!({"type":match kind{"i"=>"integer","s"=>"string","b"=>"boolean","n"=>"number",_=>"object"}})
            };
            (key.into(),schema)
        }).collect();
        json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required.split_whitespace().collect::<Vec<_>>(),"additionalProperties":false}})
    }).collect()
}
pub fn run() -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id") else { continue };
        let result = match msg["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"mywm","version":env!("CARGO_PKG_VERSION")}})
            }
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools":tools()}),
            Some("tools/call") => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let mut args = msg["params"]["arguments"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                args.insert("action".into(), json!(name));
                let value = if tools().iter().any(|t| t["name"] == name) {
                    crate::ipc::request(&Value::Object(args))
                        .unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}))
                } else {
                    json!({"ok":false,"error":"unknown tool"})
                };
                json!({"content":[{"type":"text","text":value.to_string()}],"isError":value["ok"]!=true})
            }
            _ => {
                writeln!(
                    stdout,
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                )?;
                stdout.flush()?;
                continue;
            }
        };
        writeln!(
            stdout,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"result":result})
        )?;
        stdout.flush()?;
    }
    Ok(())
}
#[test]
fn unique_tool_names() {
    let list = tools();
    let names: std::collections::HashSet<_> =
        list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), list.len());
}
