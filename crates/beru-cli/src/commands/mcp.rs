use anyhow::{Context, Result};
use clap::Args;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::process::Command;

/// Arguments for `beru mcp`.
#[derive(Debug, Args)]
pub struct McpArgs {}

/// Run Beru as a stdio JSON-RPC 2.0 MCP (Model Context Protocol) server.
pub fn exec(_args: McpArgs) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = line_res.context("failed to read MCP request from stdin")?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(out, "{}", err)?;
                out.flush()?;
                continue;
            }
        };

        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let has_id = req.get("id").is_some();
        let id = req.get("id").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "beru",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                });
                writeln!(out, "{}", resp)?;
                out.flush()?;
            }
            "notifications/initialized" | "initialized" => {}
            "ping" => {
                writeln!(
                    out,
                    "{}",
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} })
                )?;
                out.flush()?;
            }
            "tools/list" => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": tools_list() }
                });
                writeln!(out, "{}", resp)?;
                out.flush()?;
            }
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(json!({}));
                let resp = handle_tool_call(id, &params);
                writeln!(out, "{}", resp)?;
                out.flush()?;
            }
            _ => {
                if has_id {
                    let err = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("Method not found: {method}") }
                    });
                    writeln!(out, "{}", err)?;
                    out.flush()?;
                }
            }
        }
    }

    Ok(())
}

fn tools_list() -> Value {
    json!([
        {
            "name": "beru_build",
            "description": "Build a C++ project with Beru (handles dependencies, lockfile, toolchain, and CMake).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." },
                    "profile": { "type": "string", "description": "Build profile (debug or release)." },
                    "target": { "type": "string", "description": "Optional target filename." },
                    "package": { "type": "string", "description": "Optional workspace member package name." },
                    "sanitize": { "type": "boolean", "description": "Enable ASan + UBSan." },
                    "deny_unsafe": { "type": "boolean", "description": "Fail on static memory safety issues." }
                }
            }
        },
        {
            "name": "beru_test",
            "description": "Rebuild all targets (including tests/) and run CTest via Beru.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." },
                    "profile": { "type": "string", "description": "Build profile (debug or release)." },
                    "package": { "type": "string", "description": "Optional workspace member package name." },
                    "filter": { "type": "string", "description": "Optional CTest regex filter (-R)." }
                }
            }
        },
        {
            "name": "beru_audit",
            "description": "Audit C++ source files for memory safety issues with Beru.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." },
                    "explain": { "type": "string", "description": "Optional safety code to explain (e.g. E0110)." }
                }
            }
        },
        {
            "name": "beru_check",
            "description": "Check a Beru C++ project for errors without producing a binary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." }
                }
            }
        },
        {
            "name": "beru_doctor",
            "description": "Run toolchain, sanitizer, cache, and index healthcheck.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." }
                }
            }
        },
        {
            "name": "beru_metadata",
            "description": "Output machine-readable JSON metadata for the Beru project or workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." }
                }
            }
        },
        {
            "name": "beru_search",
            "description": "Search C++ packages in the Beru registry and recipes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Package name or keyword." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "beru_add",
            "description": "Add a dependency to Beru.toml.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." },
                    "package": { "type": "string", "description": "Dependency name." },
                    "version": { "type": "string", "description": "Optional semver requirement." }
                },
                "required": ["package"]
            }
        },
        {
            "name": "beru_remove",
            "description": "Remove a dependency from Beru.toml.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." },
                    "package": { "type": "string", "description": "Dependency name to remove." }
                },
                "required": ["package"]
            }
        },
        {
            "name": "beru_tree",
            "description": "Display the dependency tree of a Beru project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string", "description": "Optional project directory." }
                }
            }
        }
    ])
}

fn handle_tool_call(id: Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let cwd = args.get("cwd").and_then(Value::as_str);

    let mut cli_args: Vec<String> = Vec::new();
    match name {
        "beru_build" => {
            cli_args.push("build".into());
            if let Some(p) = args.get("profile").and_then(Value::as_str) {
                cli_args.push("--profile".into());
                cli_args.push(p.into());
            }
            if let Some(pkg) = args.get("package").and_then(Value::as_str) {
                cli_args.push("--package".into());
                cli_args.push(pkg.into());
            }
            if args
                .get("sanitize")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                cli_args.push("--sanitize".into());
            }
            if args
                .get("deny_unsafe")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                cli_args.push("--deny-unsafe".into());
            }
            if let Some(t) = args.get("target").and_then(Value::as_str) {
                cli_args.push(t.into());
            }
        }
        "beru_test" => {
            cli_args.push("test".into());
            if let Some(p) = args.get("profile").and_then(Value::as_str) {
                cli_args.push("--profile".into());
                cli_args.push(p.into());
            }
            if let Some(pkg) = args.get("package").and_then(Value::as_str) {
                cli_args.push("--package".into());
                cli_args.push(pkg.into());
            }
            if let Some(f) = args.get("filter").and_then(Value::as_str) {
                cli_args.push("--filter".into());
                cli_args.push(f.into());
            }
        }
        "beru_audit" => {
            cli_args.push("audit".into());
            if let Some(e) = args.get("explain").and_then(Value::as_str) {
                cli_args.push("--explain".into());
                cli_args.push(e.into());
            }
        }
        "beru_check" => cli_args.push("check".into()),
        "beru_doctor" => cli_args.push("doctor".into()),
        "beru_metadata" => cli_args.push("metadata".into()),
        "beru_tree" => cli_args.push("tree".into()),
        "beru_search" => {
            let Some(q) = args
                .get("query")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return tool_error(id, "Missing required argument: query");
            };
            cli_args.push("search".into());
            cli_args.push(q.into());
        }
        "beru_add" => {
            let Some(pkg) = args
                .get("package")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return tool_error(id, "Missing required argument: package");
            };
            cli_args.push("add".into());
            cli_args.push(pkg.into());
            if let Some(ver) = args
                .get("version")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                cli_args.push("--version".into());
                cli_args.push(ver.into());
            }
        }
        "beru_remove" => {
            let Some(pkg) = args
                .get("package")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return tool_error(id, "Missing required argument: package");
            };
            cli_args.push("remove".into());
            cli_args.push(pkg.into());
        }
        _ => {
            return json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Unknown tool: {name}") }
            });
        }
    }

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return tool_error(id, &format!("Failed to locate beru executable: {e}")),
    };

    let mut cmd = Command::new(exe);
    cmd.args(&cli_args);
    if let Some(dir) = cwd.filter(|s| !s.is_empty()) {
        cmd.current_dir(dir);
    }

    match cmd.output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            let err = String::from_utf8_lossy(&output.stderr);
            if !err.is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            if text.is_empty() {
                text = if output.status.success() {
                    "OK".into()
                } else {
                    format!("Command exited with code {:?}", output.status.code())
                };
            }
            let is_error = !output.status.success();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }
            })
        }
        Err(e) => tool_error(id, &format!("Failed to execute beru: {e}")),
    }
}

fn tool_error(id: Value, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": message }],
            "isError": true
        }
    })
}
