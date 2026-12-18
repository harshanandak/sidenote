//! JSON command-line transport for the shared agent tool catalog.
use meetings_tools::{Access, ToolScope};
use serde_json::{Value, json};
use std::ffi::OsString;

fn print_error(message: impl AsRef<str>, code: i32) -> i32 {
    println!("{}", json!({"error": message.as_ref()}));
    code
}
fn value(text: Option<&str>) -> Result<Value, String> {
    match text {
        None => Ok(json!({})),
        Some(text) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|_| "--args must be one JSON object".to_owned())?;
            if value.is_object() {
                Ok(value)
            } else {
                Err("--args must be one JSON object".to_owned())
            }
        }
    }
}
fn schema(name: &str) -> Result<Value, String> {
    crate::mcp::tools()
        .into_iter()
        .find(|tool| tool.name == name)
        .and_then(|tool| serde_json::to_value(tool).ok())
        .ok_or_else(|| "Unknown tool. Run sidenote tools --json for the available names.".into())
}
fn usage() -> String {
    "Usage: sidenote tools --json | sidenote tool <name> --json [--args '<json>'] [--scope <scope>] | sidenote tool <name> --schema".into()
}

/// Runs the `tools`/`tool` argv path. The first positional argument is still part of `args`.
pub fn run(args: &[OsString]) -> i32 {
    let fields: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    if fields.len() != args.len() {
        return print_error("Tool CLI arguments must be UTF-8.", 2);
    }
    match fields.as_slice() {
        ["tools", "--json"] => match serde_json::to_string(&crate::mcp::tools()) {
            Ok(text) => {
                println!("{text}");
                0
            }
            Err(_) => print_error("Could not serialize the tool catalog.", 1),
        },
        ["tool", name, "--schema"] => match schema(name) {
            Ok(tool) => {
                println!("{tool}");
                0
            }
            Err(message) => print_error(message, 2),
        },
        ["tool", name, rest @ ..] => {
            let mut json = false;
            let mut arguments = None;
            let mut scope = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i] {
                    "--json" if !json => json = true,
                    "--args" if arguments.is_none() && i + 1 < rest.len() => {
                        arguments = Some(rest[i + 1]);
                        i += 1;
                    }
                    "--scope" if scope.is_none() && i + 1 < rest.len() => {
                        scope = Some(rest[i + 1]);
                        i += 1;
                    }
                    _ => return print_error(usage(), 2),
                }
                i += 1;
            }
            if !json {
                return print_error(usage(), 2);
            }
            let arguments = match value(arguments) {
                Ok(arguments) => arguments,
                Err(message) => return print_error(message, 2),
            };
            let access = match scope {
                Some(text) => match ToolScope::parse(text) {
                    Ok(scope) => Access::scoped(scope),
                    Err(error) => return print_error(error.message(), 2),
                },
                None => Access::local_all(),
            };
            match crate::core::agent_tools::call_with_access(name, arguments, &access) {
                Ok(result) => {
                    println!("{result}");
                    0
                }
                Err(message) => print_error(message, 1),
            }
        }
        _ => print_error(usage(), 2),
    }
}

/// Direct function used by integration tests; it is intentionally the same implementation
/// transport as argv execution, without depending on a process spawn.
pub fn call_json(name: &str, arguments: Value, access: &Access) -> Result<Value, String> {
    crate::core::agent_tools::call_with_access(name, arguments, access)
}
